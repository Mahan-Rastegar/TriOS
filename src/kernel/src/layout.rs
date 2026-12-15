// SPDX-License-Identifier: GPL-3.0-or-later
//! The kernel's own address space: which part of memory is mapped how.
//!
//! The kernel runs identity-mapped (virtual == physical). Policy:
//!
//! | region                         | permissions                    |
//! |--------------------------------|--------------------------------|
//! | firmware (RAM start..image)    | **unmapped**                   |
//! | kernel text                    | R X (kernel only)              |
//! | user text (templates, see below)| R (kernel only; copied per thread) |
//! | read-only data                 | R                              |
//! | data + bss                     | R W                            |
//! | stack guard page               | **unmapped**                   |
//! | kernel stack                   | R W                            |
//! | usable RAM: the frame pool and untyped memory, in every RAM bank | R W (never executable) |
//! | device tree, reserved ranges   | **unmapped**                   |
//! | device registers (MMIO list)   | R W                            |
//! | the user window, incl. page 0 and everything else | **unmapped** |
//!
//! No page is ever both writable and executable (W^X).
//!
//! Usable RAM is a list of ranges from the boot memory plan (`meminit`), not one range: a
//! machine can have several banks, and the device tree and reserved areas can leave holes. It is
//! mapped with the largest pages that fit, so 64 GiB cost a few page tables, not 64 GiB / 2 MiB
//! entries. Every region is checked before anything is mapped (`check_regions`).

use crate::aspace::{USER_BASE, USER_LIMIT};
use crate::frames::{FrameSource, PAGE_SIZE};
use crate::regions::Range;
use crate::sv39::{self, MapError, Perm, PhysMem, IDENTITY_LIMIT};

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

/// One region of the map as `[start, end)`.
type Span = (u64, u64);

/// Page aligned, not backwards, and within what Sv39 can identity-map. Empty spans are only
/// allowed where `may_be_empty` says so (an image section can be empty, a RAM range cannot).
fn check_span(start: u64, end: u64, may_be_empty: bool) -> Result<(), MapError> {
    if (start | end) & (PAGE_SIZE - 1) != 0 {
        return Err(MapError::Misaligned);
    }
    if start > end || (start == end && !may_be_empty) || end > IDENTITY_LIMIT {
        return Err(MapError::BadRegion);
    }
    Ok(())
}

/// Check every region that is about to be mapped, before mapping any: each must be a sane
/// span, none may overlap another, and none may touch the user window, which has to stay empty
/// in the kernel map because every user space shares the kernel's root entries (`aspace`).
fn check_regions(
    image: &ImageLayout,
    usable: &[Range],
    mmio: &[MmioRegion],
) -> Result<(), MapError> {
    let sections: [Span; 5] = [
        (image.text_start, image.text_end),
        (image.user_text_start, image.user_text_end),
        (image.rodata_start, image.rodata_end),
        (image.data_start, image.data_end),
        (image.stack_bottom, image.stack_top),
    ];
    for &(s, e) in &sections {
        check_span(s, e, true)?;
    }
    for r in usable {
        check_span(r.start, r.end, false)?;
    }
    for r in mmio {
        let end = r.base.checked_add(r.len).ok_or(MapError::BadRegion)?;
        check_span(r.base, end, false)?;
    }

    let all = sections
        .into_iter()
        .chain(usable.iter().map(|r| (r.start, r.end)))
        .chain(mmio.iter().map(|r| (r.base, r.base.saturating_add(r.len))));
    for (i, a) in all.clone().enumerate() {
        if a.0 == a.1 {
            continue;
        }
        if a.0 < USER_LIMIT && USER_BASE < a.1 {
            return Err(MapError::Overlap);
        }
        for b in all.clone().skip(i + 1) {
            if b.0 != b.1 && a.0 < b.1 && b.0 < a.1 {
                return Err(MapError::Overlap);
            }
        }
    }
    Ok(())
}

/// Build the kernel page table and return its root.
///
/// `usable` is the RAM the kernel may touch (the boot plan's usable ranges): mapped read-write,
/// never executable. Everything else, including firmware and the device tree, is left unmapped.
pub fn build_kernel_map<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    image: &ImageLayout,
    usable: &[Range],
    mmio: &[MmioRegion],
) -> Result<u64, MapError> {
    image.check()?;
    check_regions(image, usable, mmio)?;
    let root = sv39::new_root(mem, frames).ok_or(MapError::OutOfMemory)?;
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
        Perm::KERNEL_RO,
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
    for r in usable {
        map_section(mem, frames, root, r.start, r.end, Perm::KERNEL_RW)?;
    }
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

    const RAM_END: u64 = 0x8000_0000 + (128 << 20);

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

    /// RAM above the image, as the boot plan would list it for a bank ending at `end`.
    fn usable_to(end: u64) -> [Range; 1] {
        [Range {
            start: image().image_end,
            end,
        }]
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

    /// A 16 MiB pool right above the image, like the boot plan's.
    fn pool() -> Box<FrameAllocator> {
        let mut fa = Box::new(FrameAllocator::new());
        fa.init(image().image_end, 16 << 20).unwrap();
        fa
    }

    fn build() -> (SimMem, Box<FrameAllocator>, u64) {
        let mut mem = SimMem::default();
        let mut fa = pool();
        let root =
            build_kernel_map(&mut mem, &mut *fa, &image(), &usable_to(RAM_END), &MMIO).unwrap();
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
        assert_eq!(perm(&mem, root, 0x8020_3000), Some(Perm::KERNEL_RO));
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
    fn no_page_of_the_kernel_map_is_user_accessible() {
        let (mem, _fa, root) = build();
        let mut va = 0x8000_0000u64;
        while va < 0x8800_0000 {
            if let Some(p) = perm(&mem, root, va) {
                assert!(!p.user, "{va:#x}");
            }
            va += 0x1000;
        }
    }

    #[test]
    fn page_tables_come_from_the_pool() {
        let (_mem, fa, _root) = build();
        let used_for_tables = fa.total_frames() - fa.free_count();
        // root + a handful of tables; certainly not hundreds.
        assert!((3..16).contains(&used_for_tables), "{used_for_tables}");
    }

    #[test]
    fn bad_layouts_are_refused() {
        let mut mem = SimMem::default();
        let mut fa = pool();
        let usable = usable_to(RAM_END);
        let mut im = image();
        im.rodata_start += 8;
        assert_eq!(
            build_kernel_map(&mut mem, &mut *fa, &im, &usable, &[]),
            Err(MapError::Misaligned)
        );
        let mut im = image();
        im.data_end = im.text_start;
        assert_eq!(
            build_kernel_map(&mut mem, &mut *fa, &im, &usable, &[]),
            Err(MapError::BadPerm)
        );
        let mut im = image();
        im.stack_bottom += 0x1000; // gap between guard and stack
        assert_eq!(
            build_kernel_map(&mut mem, &mut *fa, &im, &usable, &[]),
            Err(MapError::BadPerm)
        );
    }

    #[test]
    fn out_of_frames_is_reported() {
        let mut mem = SimMem::default();
        let mut fa = Box::new(FrameAllocator::new());
        fa.init(0x9000_0000, 3 * PAGE_SIZE).unwrap();
        let r = build_kernel_map(&mut mem, &mut *fa, &image(), &usable_to(RAM_END), &MMIO);
        assert_eq!(r, Err(MapError::OutOfMemory));
    }

    // ---- RAM in any amount and any shape ------------------------------------------------

    #[test]
    fn sixty_four_gib_of_ram_cost_a_handful_of_page_tables() {
        let mut mem = SimMem::default();
        let mut fa = pool();
        let end = 0x10_8000_0000; // 66 GiB: RAM from 2 GiB up, 64 GiB of it
        let root = build_kernel_map(&mut mem, &mut *fa, &image(), &usable_to(end), &MMIO).unwrap();
        let tables = fa.total_frames() - fa.free_count();
        // root, the level-1 table under 0x8000_0000, and one level-0 table for the image's
        // first 2 MiB, plus the MMIO windows' tables.
        assert!(tables <= 10, "{tables} frames of page tables");
        for va in [
            0x8021_9000u64,
            0x8040_0000,
            0xc000_0000,
            0x1_0000_0000,
            0x8_0000_0000,
            0x10_7fff_f000,
        ] {
            assert_eq!(perm(&mem, root, va), Some(Perm::KERNEL_RW), "{va:#x}");
        }
        assert_eq!(perm(&mem, root, end), None, "one page past the end");
        assert_eq!(
            perm(&mem, root, 0x4000_0000),
            None,
            "the user window stays empty"
        );
        assert_eq!(perm(&mem, root, 0x8020_0000), Some(Perm::KERNEL_RX));
        assert_eq!(perm(&mem, root, 0x8000_0000), None, "firmware");
    }

    #[test]
    fn the_largest_ram_sv39_can_identity_map_works_and_one_page_more_is_refused() {
        let mut mem = SimMem::default();
        let mut fa = pool();
        let root = build_kernel_map(
            &mut mem,
            &mut *fa,
            &image(),
            &usable_to(IDENTITY_LIMIT),
            &[],
        )
        .unwrap();
        assert_eq!(
            perm(&mem, root, IDENTITY_LIMIT - PAGE_SIZE),
            Some(Perm::KERNEL_RW)
        );
        assert_eq!(perm(&mem, root, IDENTITY_LIMIT), None);
        let tables = fa.total_frames() - fa.free_count();
        assert!(tables <= 8, "{tables} frames of page tables");

        let mut mem = SimMem::default();
        let mut fa = pool();
        assert_eq!(
            build_kernel_map(
                &mut mem,
                &mut *fa,
                &image(),
                &usable_to(IDENTITY_LIMIT + PAGE_SIZE),
                &[]
            ),
            Err(MapError::BadRegion)
        );
    }

    #[test]
    fn a_hole_for_the_device_tree_stays_unmapped_and_either_side_is_mapped() {
        // QEMU with 4 GiB: the blob sits at 0xbfe00000, inside RAM.
        let usable = [
            Range {
                start: image().image_end,
                end: 0xbfe0_0000,
            },
            Range {
                start: 0xbfe0_2000,
                end: 0x1_8000_0000,
            },
        ];
        let mut mem = SimMem::default();
        let mut fa = pool();
        let root = build_kernel_map(&mut mem, &mut *fa, &image(), &usable, &[]).unwrap();
        assert_eq!(perm(&mem, root, 0xbfdf_f000), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0xbfe0_0000), None);
        assert_eq!(perm(&mem, root, 0xbfe0_1fff), None);
        assert_eq!(perm(&mem, root, 0xbfe0_2000), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0x1_7fff_f000), Some(Perm::KERNEL_RW));
        assert_eq!(perm(&mem, root, 0x1_8000_0000), None);
        let tables = fa.total_frames() - fa.free_count();
        assert!(tables <= 10, "{tables} frames of page tables");
    }

    #[test]
    fn other_banks_are_mapped_too() {
        let usable = [
            Range {
                start: image().image_end,
                end: 0xc000_0000,
            },
            Range {
                start: 0x2_0000_0000,
                end: 0x2_4000_0000,
            },
        ];
        let mut mem = SimMem::default();
        let mut fa = pool();
        let root = build_kernel_map(&mut mem, &mut *fa, &image(), &usable, &MMIO).unwrap();
        for va in [0x2_0000_0000u64, 0x2_3fff_f000] {
            assert_eq!(perm(&mem, root, va), Some(Perm::KERNEL_RW), "{va:#x}");
        }
        assert_eq!(perm(&mem, root, 0x1_ffff_f000), None);
        assert_eq!(perm(&mem, root, 0x2_4000_0000), None);
        // No mapping of RAM is executable or user accessible.
        for va in [0x8030_0000u64, 0xbfff_f000, 0x2_0000_0000] {
            let p = perm(&mem, root, va).unwrap();
            assert!(!p.exec && !p.user, "{va:#x}");
        }
    }

    #[test]
    fn regions_that_cannot_be_mapped_are_refused_before_anything_is_mapped() {
        let mut mem = SimMem::default();
        let mut fa = pool();
        let free_before = fa.free_count();
        let r = |start, end| Range { start, end };
        let m = |base, len| MmioRegion { base, len };
        let ram = usable_to(RAM_END)[0];

        let cases: [(&str, Vec<Range>, Vec<MmioRegion>, MapError); 14] = [
            (
                "empty RAM range",
                vec![r(0x9000_0000, 0x9000_0000)],
                vec![],
                MapError::BadRegion,
            ),
            (
                "backwards RAM range",
                vec![r(0x9000_1000, 0x9000_0000)],
                vec![],
                MapError::BadRegion,
            ),
            (
                "unaligned RAM range",
                vec![r(0x9000_0800, 0x9100_0000)],
                vec![],
                MapError::Misaligned,
            ),
            (
                "RAM past the identity limit",
                vec![r(0x3f_ffff_f000, 0x40_0000_1000)],
                vec![],
                MapError::BadRegion,
            ),
            (
                "RAM wholly above the limit",
                vec![r(0x40_0000_0000, 0x40_4000_0000)],
                vec![],
                MapError::BadRegion,
            ),
            (
                "RAM in the user window",
                vec![r(0x4000_0000, 0x4010_0000)],
                vec![],
                MapError::Overlap,
            ),
            (
                "RAM straddling the window's end",
                vec![r(0x7fff_f000, 0x8000_1000)],
                vec![],
                MapError::Overlap,
            ),
            (
                "RAM over the kernel text",
                vec![r(0x8020_0000, 0x8030_0000)],
                vec![],
                MapError::Overlap,
            ),
            (
                "RAM overlapping other RAM",
                vec![ram, r(0x8400_0000, 0x8900_0000)],
                vec![],
                MapError::Overlap,
            ),
            (
                "empty MMIO window",
                vec![ram],
                vec![m(0x1000_0000, 0)],
                MapError::BadRegion,
            ),
            (
                "MMIO that wraps the address space",
                vec![ram],
                vec![m(0xffff_ffff_ffff_f000, 0x2000)],
                MapError::BadRegion,
            ),
            (
                "MMIO inside RAM",
                vec![ram],
                vec![m(0x8100_0000, 0x1000)],
                MapError::Overlap,
            ),
            (
                "MMIO in the user window",
                vec![ram],
                vec![m(0x5000_0000, 0x1000)],
                MapError::Overlap,
            ),
            (
                "MMIO windows that overlap",
                vec![ram],
                vec![m(0x1000_0000, 0x2000), m(0x1000_1000, 0x1000)],
                MapError::Overlap,
            ),
        ];
        for (name, usable, mmio, want) in cases {
            let got = build_kernel_map(&mut mem, &mut *fa, &image(), &usable, &mmio);
            assert_eq!(got, Err(want), "{name}");
        }
        assert_eq!(
            fa.free_count(),
            free_before,
            "a refused map must not have taken any frame"
        );
    }

    #[test]
    fn ram_touching_the_user_window_from_outside_is_fine() {
        // One range ends where the window starts, another starts where it ends (and stops at
        // the kernel image).
        let usable = [
            Range {
                start: 0x20_0000,
                end: USER_BASE,
            },
            Range {
                start: USER_LIMIT,
                end: image().text_start,
            },
        ];
        let mut mem = SimMem::default();
        let mut fa = pool();
        let root = build_kernel_map(&mut mem, &mut *fa, &image(), &usable, &[]).unwrap();
        assert_eq!(
            perm(&mem, root, USER_BASE - PAGE_SIZE),
            Some(Perm::KERNEL_RW)
        );
        assert_eq!(perm(&mem, root, USER_BASE), None);
        assert_eq!(perm(&mem, root, USER_LIMIT - PAGE_SIZE), None);
        assert_eq!(perm(&mem, root, USER_LIMIT), Some(Perm::KERNEL_RW));
    }

    #[test]
    fn the_whole_map_has_no_executable_ram_for_any_size() {
        // Probe a spread of addresses in a 64 GiB map; only the kernel text is executable.
        let mut mem = SimMem::default();
        let mut fa = pool();
        let root = build_kernel_map(
            &mut mem,
            &mut *fa,
            &image(),
            &usable_to(0x10_8000_0000),
            &MMIO,
        )
        .unwrap();
        let mut va = 0x8020_0000u64;
        let mut executable = 0;
        while va < 0x10_8000_0000 {
            if let Some(p) = perm(&mem, root, va) {
                assert!(!p.user && !(p.write && p.exec), "{va:#x}");
                executable += usize::from(p.exec);
            }
            va += 0x20_0000 + 0x1000;
        }
        assert_eq!(
            executable, 1,
            "only the first probe, in the kernel text, is executable"
        );
    }
}
