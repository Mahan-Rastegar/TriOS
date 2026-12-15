// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-thread user address spaces.
//!
//! Every user thread gets its own root page table. The kernel's mappings (all of them
//! supervisor-only) are shared by copying the kernel root's entries, so a trap can run
//! kernel code without switching `satp`. User memory sits in the 1 GiB window
//! `0x4000_0000..0x8000_0000` (root slot 1), which the kernel map leaves empty.
//!
//! ```text
//!   0x4000_0000  USER_BASE        code (R X), copied from the kernel image's .user.text
//!   0x4010_0000  USER_DATA        one page, R W, zero-filled
//!   0x401f_f000  stack page       R W; USER_STACK_TOP = 0x4020_0000 is the initial sp
//!   0x401f_e000  below the stack  unmapped: overflow faults
//! ```
//!
//! This layout is provisional: the Phase 3 ELF loader decides placement from program
//! headers. The copy-from-image step goes away with it.

use crate::frames::{FrameSource, PAGE_SIZE};
use crate::sv39::{self, MapError, PageSize, Perm, PhysMem};

pub const USER_BASE: u64 = 0x4000_0000;
pub const USER_DATA: u64 = 0x4010_0000;
pub const USER_STACK_TOP: u64 = 0x4020_0000;
/// First address above the user window.
pub const USER_LIMIT: u64 = 0x8000_0000;

/// A user address space that has been built.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct UserSpace {
    pub root: u64,
    pub satp: u64,
}

/// Copy `bytes` into the frame at `pa` (zero-padding the tail) using 8-byte writes.
fn fill_frame<M: PhysMem>(mem: &mut M, pa: u64, bytes: &[u8]) {
    for (i, chunk) in bytes.chunks(8).enumerate() {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        mem.write_u64(pa + i as u64 * 8, u64::from_le_bytes(word));
    }
}

/// Build an address space holding `code` at `USER_BASE`, a data page and a stack page.
///
/// `kernel_root` is the root table whose entries are shared. `asid` becomes the ASID in
/// `satp`. On error, frames already taken are not returned (this runs once at boot and a
/// failure there is fatal).
pub fn build_user_space<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    kernel_root: u64,
    code: &[u8],
    asid: u16,
) -> Result<UserSpace, MapError> {
    let code_pages = (code.len() as u64).div_ceil(PAGE_SIZE);
    if code_pages == 0 || USER_BASE + code_pages * PAGE_SIZE > USER_DATA {
        return Err(MapError::Misaligned);
    }
    let root = sv39::new_root(mem, frames).ok_or(MapError::OutOfMemory)?;

    // Share the kernel's mappings. Their sub-tables are shared too, which is fine because
    // the kernel map never changes after boot.
    for slot in 0..512u64 {
        let pte = mem.read_u64(kernel_root + slot * 8);
        if pte & sv39::PTE_V != 0 {
            if (USER_BASE >> 30) == slot {
                return Err(MapError::AlreadyMapped);
            }
            mem.write_u64(root + slot * 8, pte);
        }
    }

    for page in 0..code_pages {
        let frame = frames.alloc_frame().ok_or(MapError::OutOfMemory)?;
        mem.zero_frame(frame);
        let start = (page * PAGE_SIZE) as usize;
        let end = code.len().min(start + PAGE_SIZE as usize);
        fill_frame(mem, frame, &code[start..end]);
        sv39::map(
            mem,
            frames,
            root,
            USER_BASE + page * PAGE_SIZE,
            frame,
            PageSize::Size4K,
            Perm::USER_RX,
        )?;
    }
    for va in [USER_DATA, USER_STACK_TOP - PAGE_SIZE] {
        let frame = frames.alloc_frame().ok_or(MapError::OutOfMemory)?;
        mem.zero_frame(frame);
        sv39::map(
            mem,
            frames,
            root,
            va,
            frame,
            PageSize::Size4K,
            Perm::USER_RW,
        )?;
    }
    Ok(UserSpace {
        root,
        satp: sv39::satp_value(root, asid),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::FrameAllocator;
    use crate::layout::{build_kernel_map, ImageLayout};
    use crate::regions::Range;
    use crate::testutil::SimMem;

    /// End of a 16 MiB RAM that starts at 0x8000_0000.
    const RAM_END: u64 = 0x8100_0000;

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

    fn kernel() -> (SimMem, Box<FrameAllocator>, u64) {
        let mut mem = SimMem::default();
        let mut fa = Box::new(FrameAllocator::new());
        // The usable RAM is everything above the image; here it is all the frame pool.
        let usable = [Range {
            start: image().image_end,
            end: RAM_END,
        }];
        fa.init(usable[0].start, usable[0].len()).unwrap();
        let root = build_kernel_map(&mut mem, &mut *fa, &image(), &usable, &[]).unwrap();
        (mem, fa, root)
    }

    fn code() -> Vec<u8> {
        (0..100u8).collect()
    }

    fn read_bytes(mem: &SimMem, root: u64, va: u64, n: usize) -> Vec<u8> {
        (0..n as u64)
            .map(|i| {
                let (pa, _) = sv39::translate(mem, root, va + i).expect("mapped");
                let w = mem.read_u64(pa & !7).to_le_bytes();
                w[(pa & 7) as usize]
            })
            .collect()
    }

    #[test]
    fn code_is_copied_to_user_base_and_the_rest_is_zero() {
        let (mut mem, mut fa, kroot) = kernel();
        let s = build_user_space(&mut mem, &mut *fa, kroot, &code(), 1).unwrap();
        assert_eq!(read_bytes(&mem, s.root, USER_BASE, 100), code());
        assert_eq!(read_bytes(&mem, s.root, USER_BASE + 100, 4), [0, 0, 0, 0]);
    }

    #[test]
    fn user_pages_have_the_right_permissions_and_nothing_else_is_user_accessible() {
        let (mut mem, mut fa, kroot) = kernel();
        let s = build_user_space(&mut mem, &mut *fa, kroot, &code(), 1).unwrap();
        let p = |va| sv39::translate(&mem, s.root, va).map(|x| x.1);
        assert_eq!(p(USER_BASE), Some(Perm::USER_RX));
        assert_eq!(p(USER_DATA), Some(Perm::USER_RW));
        assert_eq!(p(USER_STACK_TOP - 1), Some(Perm::USER_RW));
        assert_eq!(p(USER_STACK_TOP - PAGE_SIZE - 1), None, "stack guard");
        assert_eq!(p(USER_STACK_TOP), None);
        assert_eq!(p(USER_BASE + PAGE_SIZE), None);
        assert_eq!(p(0), None);
        // No page in the first 4 MiB of the window other than the three above is mapped,
        // and the rest of the window is empty at its edges too.
        let mapped = (0..1024u64)
            .map(|i| USER_BASE + i * PAGE_SIZE)
            .filter(|&va| p(va).is_some())
            .count();
        assert_eq!(mapped, 3);
        assert!(p(USER_LIMIT - PAGE_SIZE).is_none());
        assert!(p(USER_BASE + (64 << 20)).is_none());
        // Outside the window every mapping is supervisor-only.
        for va in [0x8020_0000u64, 0x8020_5000, 0x8030_0000] {
            assert!(!sv39::translate(&mem, s.root, va).unwrap().1.user);
        }
    }

    #[test]
    fn kernel_mappings_are_shared_with_every_space() {
        let (mut mem, mut fa, kroot) = kernel();
        let a = build_user_space(&mut mem, &mut *fa, kroot, &code(), 1).unwrap();
        let b = build_user_space(&mut mem, &mut *fa, kroot, &code(), 2).unwrap();
        for s in [a, b] {
            for va in [0x8020_0000u64, 0x8020_5000, 0x8021_8000, 0x8030_0000] {
                assert_eq!(
                    sv39::translate(&mem, s.root, va),
                    sv39::translate(&mem, kroot, va),
                    "{va:#x}"
                );
            }
            // The stack guard of the kernel stack stays unmapped in user spaces too.
            assert!(sv39::translate(&mem, s.root, 0x8020_8000).is_none());
        }
    }

    #[test]
    fn two_spaces_share_no_user_frame_and_writes_do_not_leak() {
        let (mut mem, mut fa, kroot) = kernel();
        let a = build_user_space(&mut mem, &mut *fa, kroot, &code(), 1).unwrap();
        let b = build_user_space(&mut mem, &mut *fa, kroot, &code(), 2).unwrap();
        assert_ne!(a.root, b.root);
        assert_ne!(a.satp, b.satp);
        for va in [USER_BASE, USER_DATA, USER_STACK_TOP - PAGE_SIZE] {
            let pa = sv39::translate(&mem, a.root, va).unwrap().0;
            let pb = sv39::translate(&mem, b.root, va).unwrap().0;
            assert_ne!(pa, pb, "{va:#x} backed by the same frame");
        }
        let pa = sv39::translate(&mem, a.root, USER_DATA).unwrap().0;
        mem.write_u64(pa, 0x1111);
        let pb = sv39::translate(&mem, b.root, USER_DATA).unwrap().0;
        assert_eq!(mem.read_u64(pb), 0);
    }

    #[test]
    fn satp_carries_mode_asid_and_root() {
        let (mut mem, mut fa, kroot) = kernel();
        let s = build_user_space(&mut mem, &mut *fa, kroot, &code(), 7).unwrap();
        assert_eq!(s.satp >> 60, 8);
        assert_eq!((s.satp >> 44) & 0xffff, 7);
        assert_eq!((s.satp & ((1 << 44) - 1)) << 12, s.root);
    }

    #[test]
    fn multi_page_code_and_oversize_code() {
        let (mut mem, mut fa, kroot) = kernel();
        let big: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let s = build_user_space(&mut mem, &mut *fa, kroot, &big, 1).unwrap();
        assert_eq!(read_bytes(&mem, s.root, USER_BASE, 5000), big);
        let huge = vec![0u8; (USER_DATA - USER_BASE) as usize + 1];
        assert_eq!(
            build_user_space(&mut mem, &mut *fa, kroot, &huge, 1),
            Err(MapError::Misaligned)
        );
        assert_eq!(
            build_user_space(&mut mem, &mut *fa, kroot, &[], 1),
            Err(MapError::Misaligned)
        );
    }

    #[test]
    fn running_out_of_frames_is_an_error_not_a_panic() {
        let (mut mem, mut fa, kroot) = kernel();
        while fa.free_count() > 3 {
            fa.alloc();
        }
        assert_eq!(
            build_user_space(&mut mem, &mut *fa, kroot, &code(), 1),
            Err(MapError::OutOfMemory)
        );
    }

    #[test]
    fn sixteen_threads_fit_comfortably_and_cost_six_frames_each() {
        let (mut mem, mut fa, kroot) = kernel();
        let before = fa.free_count();
        for i in 0..16 {
            build_user_space(&mut mem, &mut *fa, kroot, &code(), i + 1).unwrap();
        }
        // root + level-1 + level-0 tables, one code page, one data page, one stack page.
        assert_eq!(before - fa.free_count(), 16 * 6);
    }
}
