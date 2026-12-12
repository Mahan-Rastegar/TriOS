//! The kernel's own address space: which part of memory is mapped how.
//!
//! The kernel runs identity-mapped (virtual == physical). Policy:
//!
//! | region                         | permissions                    |
//! |--------------------------------|--------------------------------|
//! | firmware (RAM start..image)    | **unmapped**                   |
//! | kernel text                    | R X (kernel only)              |
//! | user text (temporary, T2.5)    | R X, user-accessible           |
//! | read-only data                 | R                              |
//! | data + bss                     | R W                            |
//! | stack guard page               | **unmapped**                   |
//! | kernel stack                   | R W                            |
//! | rest of RAM (frames)           | R W (never executable)         |
//! | device registers (MMIO list)   | R W                            |
//! | everything else, incl. page 0  | **unmapped**                   |
//!
//! No page is ever both writable and executable (W^X).

use crate::dtb::MemRegion;
use crate::frames::{FrameSource, PAGE_SIZE};
use crate::sv39::{self, MapError, Perm, PhysMem};

/// A contiguous device register window.
#[repr(C)]
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct MmioRegion {
    pub base: u64,
    pub len: u64,
}

/// Section boundaries of the kernel image, taken from the linker script
/// (`src/arch/riscv/linker.lds`). Layout and field order are shared with C.
#[repr(C)]
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct ImageLayout {
    pub text_start: u64,
    pub text_end: u64,
    pub user_text_start: u64,
    pub user_text_end: u64,
    pub rodata_start: u64,
    pub rodata_end: u64,
    pub data_start: u64,
    pub data_end: u64,
    pub stack_guard_start: u64,
    pub stack_guard_end: u64,
    pub stack_bottom: u64,
    pub stack_top: u64,
    pub image_end: u64,
}

impl ImageLayout {
    /// Boundaries must be page aligned and in increasing order, with the guard page
    /// directly below the stack.
    fn check(&self) -> Result<(), MapError> {
        let b = [
            self.text_start,
            self.text_end,
            self.user_text_start,
            self.user_text_end,
            self.rodata_start,
            self.rodata_end,
            self.data_start,
            self.data_end,
            self.stack_guard_start,
            self.stack_guard_end,
            self.stack_bottom,
            self.stack_top,
            self.image_end,
        ];
        if b.iter().any(|x| x & (PAGE_SIZE - 1) != 0) {
            return Err(MapError::Misaligned);
        }
        if b.windows(2).any(|w| w[0] > w[1]) || self.stack_guard_end != self.stack_bottom {
            return Err(MapError::BadPerm);
        }
        Ok(())
    }
}

fn map_section<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    root: u64,
    start: u64,
    end: u64,
    perm: Perm,
) -> Result<(), MapError> {
    sv39::map_range(mem, frames, root, start, start, end - start, perm)
}

/// Build the kernel page table and return its root.
pub fn build_kernel_map<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    image: &ImageLayout,
    ram: MemRegion,
    mmio: &[MmioRegion],
) -> Result<u64, MapError> {
    image.check()?;
    let ram_end = ram.base + ram.size;
    if image.image_end > ram_end {
        return Err(MapError::BadPerm);
    }
    let root = sv39::new_root(mem, frames).ok_or(MapError::OutOfMemory)?;
    let user_text = Perm::USER_RX;
    map_section(
        mem,
        frames,
        root,
        image.text_start,
        image.text_end,
        Perm::KERNEL_RX,
    )?;
    map_section(
        mem,
        frames,
        root,
        image.user_text_start,
        image.user_text_end,
        user_text,
    )?;
    map_section(
        mem,
        frames,
        root,
        image.rodata_start,
        image.rodata_end,
        Perm::KERNEL_RO,
    )?;
    map_section(
        mem,
        frames,
        root,
        image.data_start,
        image.data_end,
        Perm::KERNEL_RW,
    )?;
    // [stack_guard_start, stack_guard_end) is deliberately left out.
    map_section(
        mem,
        frames,
        root,
        image.stack_bottom,
        image.stack_top,
        Perm::KERNEL_RW,
    )?;
    map_section(
        mem,
        frames,
        root,
        image.image_end,
        ram_end & !(PAGE_SIZE - 1),
        Perm::KERNEL_RW,
    )?;
    for r in mmio {
        map_section(mem, frames, root, r.base, r.base + r.len, Perm::KERNEL_RW)?;
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::FrameAllocator;
    use crate::testutil::SimMem;

    const RAM: MemRegion = MemRegion {
        base: 0x8000_0000,
        size: 128 << 20,
    };

    fn image() -> ImageLayout {
        ImageLayout {
            text_start: 0x8020_0000,
            text_end: 0x8020_3000,
            user_text_start: 0x8020_3000,
            user_text_end: 0x8020_4000,
            rodata_start: 0x8020_4000,
            rodata_end: 0x8020_5000,
            data_start: 0x8020_5000,
            data_end: 0x8020_8000,
            stack_guard_start: 0x8020_8000,
            stack_guard_end: 0x8020_9000,
            stack_bottom: 0x8020_9000,
            stack_top: 0x8021_9000,
            image_end: 0x8021_9000,
        }
    }

    const MMIO: [MmioRegion; 3] = [
        MmioRegion {
            base: 0x10_0000,
            len: 0x1000,
        },
        MmioRegion {
            base: 0x0c00_0000,
            len: 0x20_2000,
        },
        MmioRegion {
            base: 0x1000_0000,
            len: 0x1000,
        },
    ];

    fn build() -> (SimMem, Box<FrameAllocator>, u64) {
        let mut mem = SimMem::default();
        let mut fa = Box::new(FrameAllocator::new());
        fa.init(RAM.base, RAM.size).unwrap();
        fa.reserve(RAM.base, image().image_end);
        let root = build_kernel_map(&mut mem, &mut *fa, &image(), RAM, &MMIO).unwrap();
        (mem, fa, root)
    }

    fn perm(mem: &SimMem, root: u64, va: u64) -> Option<Perm> {
        sv39::translate(mem, root, va).map(|(pa, p)| {
            assert_eq!(pa, va, "kernel map must be an identity map");
            p
        })
    }

    #[test]
    fn each_section_has_exactly_its_permissions() {
        let (mem, _fa, root) = build();
        assert_eq!(perm(&mem, root, 0x8020_0000), Some(Perm::KERNEL_RX));
        assert_eq!(perm(&mem, root, 0x8020_2fff), Some(Perm::KERNEL_RX));
        assert_eq!(perm(&mem, root, 0x8020_3000), Some(Perm::USER_RX));
        assert_eq!(perm(&mem, root, 0x8020_4000), Some(Perm::KERNEL_RO));
        assert_eq!(perm(&mem, root, 0x8020_5000), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0x8020_7fff), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0x8020_9000), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0x8021_8fff), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0x8021_9000), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0x87ff_f000), Some(Perm::KERNEL_RW));
    }

    #[test]
    fn guard_page_firmware_null_and_beyond_ram_are_unmapped() {
        let (mem, _fa, root) = build();
        assert_eq!(perm(&mem, root, 0x8020_8000), None);
        assert_eq!(perm(&mem, root, 0x8020_8fff), None);
        assert_eq!(perm(&mem, root, 0x8000_0000), None, "firmware");
        assert_eq!(perm(&mem, root, 0x801f_f000), None);
        assert_eq!(perm(&mem, root, 0), None, "null page");
        assert_eq!(perm(&mem, root, 0x8800_0000), None, "just past RAM");
        assert_eq!(
            perm(&mem, root, 0x4000_0000),
            None,
            "user area starts empty"
        );
    }

    #[test]
    fn devices_are_mapped_read_write_and_nothing_around_them() {
        let (mem, _fa, root) = build();
        for r in MMIO {
            assert_eq!(perm(&mem, root, r.base), Some(Perm::KERNEL_RW));
            assert_eq!(perm(&mem, root, r.base + r.len - 1), Some(Perm::KERNEL_RW));
            assert_eq!(perm(&mem, root, r.base + r.len), None, "{:#x}", r.base);
        }
        assert_eq!(
            perm(&mem, root, 0x0c20_1004),
            Some(Perm::KERNEL_RW),
            "PLIC claim register"
        );
    }

    #[test]
    fn nothing_is_both_writable_and_executable() {
        let (mem, _fa, root) = build();
        let mut pages = 0;
        for base in [0u64, 0x0c00_0000, 0x1000_0000, 0x8000_0000] {
            let end = if base == 0x8000_0000 {
                0x8800_0000
            } else {
                base + 0x30_0000
            };
            let mut va = base;
            while va < end {
                if let Some(p) = perm(&mem, root, va) {
                    assert!(!(p.write && p.exec), "W+X at {va:#x}");
                    pages += 1;
                }
                va += 0x1000;
            }
        }
        assert!(pages > 30_000);
    }

    #[test]
    fn user_pages_are_only_the_user_text() {
        let (mem, _fa, root) = build();
        let mut va = 0x8000_0000u64;
        while va < 0x8800_0000 {
            if let Some(p) = perm(&mem, root, va) {
                assert_eq!(p.user, (0x8020_3000..0x8020_4000).contains(&va), "{va:#x}");
            }
            va += 0x1000;
        }
    }

    #[test]
    fn page_tables_come_from_ram_above_the_image() {
        let (_mem, fa, _root) = build();
        let used_for_tables = (RAM.size / PAGE_SIZE) as usize
            - ((image().image_end - RAM.base) / PAGE_SIZE) as usize
            - fa.free_count();
        // root + a handful of tables; certainly not hundreds.
        assert!((3..16).contains(&used_for_tables), "{used_for_tables}");
    }

    #[test]
    fn bad_layouts_are_refused() {
        let mut mem = SimMem::default();
        let mut fa = Box::new(FrameAllocator::new());
        fa.init(RAM.base, RAM.size).unwrap();
        let mut im = image();
        im.rodata_start += 8;
        assert_eq!(
            build_kernel_map(&mut mem, &mut *fa, &im, RAM, &[]),
            Err(MapError::Misaligned)
        );
        let mut im = image();
        im.data_end = im.text_start;
        assert_eq!(
            build_kernel_map(&mut mem, &mut *fa, &im, RAM, &[]),
            Err(MapError::BadPerm)
        );
        let mut im = image();
        im.stack_bottom += 0x1000; // gap between guard and stack
        assert_eq!(
            build_kernel_map(&mut mem, &mut *fa, &im, RAM, &[]),
            Err(MapError::BadPerm)
        );
        let mut im = image();
        im.image_end = RAM.base + RAM.size + 0x1000;
        assert_eq!(
            build_kernel_map(&mut mem, &mut *fa, &im, RAM, &[]),
            Err(MapError::BadPerm)
        );
    }

    #[test]
    fn out_of_frames_is_reported() {
        let mut mem = SimMem::default();
        let mut fa = Box::new(FrameAllocator::new());
        fa.init(RAM.base, 3 * PAGE_SIZE).unwrap();
        // image sits outside the tiny allocator; only 3 frames for tables.
        let r = build_kernel_map(&mut mem, &mut *fa, &image(), RAM, &MMIO);
        assert_eq!(r, Err(MapError::OutOfMemory));
    }
}
