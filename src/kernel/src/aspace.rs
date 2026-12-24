// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-thread user address spaces.
//!
//! Every user thread gets its own root page table. The kernel's mappings (all of them
//! supervisor-only) are shared by copying the kernel root's entries, so a trap can run
//! kernel code without switching `satp`. User memory sits in the 1 GiB window
//! `0x4000_0000..0x8000_0000` (root slot 1), which the kernel map leaves empty.
//!
//! ```text
//!   0x4000_0000  USER_BASE        start of the window; programs are linked here (user/user.ld)
//!   ...          the program's own segments, placed where its ELF headers say
//!   0x4010_0000  USER_DATA        where user.ld puts .data and .bss (a convention, not a rule)
//!   0x401f_c000  STACK_BOTTOM     four stack pages (R W) ...
//!   0x4020_0000  USER_STACK_TOP   ... ending here; this is the initial sp
//!   0x401f_b000  stack guard      unmapped: overflow faults
//! ```
//!
//! Spaces are built from ELF programs (`build_user_space_elf`, task T3.2) and given back
//! with `destroy_user_space` (task T3.3).

use crate::elf::{self, ElfError, Image};
use crate::frames::{FrameSource, PAGE_SIZE};
use crate::sv39::{self, MapError, PageSize, Perm, PhysMem};

pub const USER_BASE: u64 = 0x4000_0000;
pub const USER_DATA: u64 = 0x4010_0000;
pub const USER_STACK_TOP: u64 = 0x4020_0000;
/// First address above the user window.
pub const USER_LIMIT: u64 = 0x8000_0000;

/// Pages of user stack an ELF program gets (16 KiB). The page below them stays unmapped, so
/// running off the end of the stack faults.
pub const STACK_PAGES: u64 = 4;
/// Lowest mapped stack address.
pub const STACK_BOTTOM: u64 = USER_STACK_TOP - STACK_PAGES * PAGE_SIZE;
/// The program's pages must end at or below this address: the guard page under the stack
/// starts here.
pub const PROGRAM_LIMIT: u64 = STACK_BOTTOM - PAGE_SIZE;

/// Why a program could not be loaded.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum LoadError {
    /// The ELF image was refused (see `elf`).
    Elf(ElfError),
    /// Building the page tables failed (usually: no frames left).
    Map(MapError),
}

impl From<MapError> for LoadError {
    fn from(e: MapError) -> Self {
        LoadError::Map(e)
    }
}

/// A user address space that has been built.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct UserSpace {
    pub root: u64,
    pub satp: u64,
}

impl UserSpace {
    /// The space a `satp` value refers to (the inverse of `satp_value`, mode and ASID aside).
    pub const fn from_satp(satp: u64) -> Self {
        Self {
            root: (satp & ((1 << 44) - 1)) << 12,
            satp,
        }
    }
}

/// Copy `bytes` into the frame at `pa` (zero-padding the tail) using 8-byte writes.
fn fill_frame<M: PhysMem>(mem: &mut M, pa: u64, bytes: &[u8]) {
    for (i, chunk) in bytes.chunks(8).enumerate() {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        mem.write_u64(pa + i as u64 * 8, u64::from_le_bytes(word));
    }
}

/// Take every page of `image` out of the ELF bytes into fresh frames of the space at `root`.
fn load_segments<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    root: u64,
    bytes: &[u8],
    image: &Image,
) -> Result<(), MapError> {
    for seg in image.segments() {
        let perm = Perm::new(seg.read, seg.write, seg.exec, true);
        let file_start = seg.vaddr;
        let file_end = seg.vaddr + seg.filesz as u64;
        let mut page = seg.first_page();
        while page < seg.end_page() {
            let frame = frames.alloc_frame().ok_or(MapError::OutOfMemory)?;
            mem.zero_frame(frame);
            // Map first: if the table walk fails the frame is still ours to give back.
            if let Err(e) = sv39::map(mem, frames, root, page, frame, PageSize::Size4K, perm) {
                frames.free_frame(frame);
                return Err(e);
            }
            // The part of this page that the file provides.
            let from = file_start.max(page);
            let to = file_end.min(page + PAGE_SIZE);
            if from < to {
                let mut buf = [0u8; PAGE_SIZE as usize];
                let src = seg.offset + (from - file_start) as usize;
                let n = (to - from) as usize;
                let at = (from - page) as usize;
                buf[at..at + n].copy_from_slice(&bytes[src..src + n]);
                fill_frame(mem, frame, &buf);
            }
            page += PAGE_SIZE;
        }
    }
    Ok(())
}

/// Build an address space from a statically linked ELF program (task T3.2).
///
/// Every `PT_LOAD` segment gets fresh zeroed frames, the file bytes are copied in and the
/// rest (`.bss`) stays zero, and each page gets the permissions of its segment (never write
/// and execute together; see `elf`). The stack is `STACK_PAGES` pages ending at
/// `USER_STACK_TOP`, with an unmapped guard page below. On success returns the space and the
/// entry point. On failure every frame taken so far is returned, so a refused program costs
/// nothing.
pub fn build_user_space_elf<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    kernel_root: u64,
    bytes: &[u8],
    asid: u16,
) -> Result<(UserSpace, u64), LoadError> {
    let image = elf::parse(bytes, USER_BASE, PROGRAM_LIMIT).map_err(LoadError::Elf)?;
    let root = sv39::new_root(mem, frames).ok_or(MapError::OutOfMemory)?;
    let built = (|| -> Result<(), MapError> {
        // Share the kernel's mappings (see `build_user_space`).
        for slot in 0..512u64 {
            let pte = mem.read_u64(kernel_root + slot * 8);
            if pte & sv39::PTE_V != 0 {
                if (USER_BASE >> 30) == slot {
                    return Err(MapError::AlreadyMapped);
                }
                mem.write_u64(root + slot * 8, pte);
            }
        }
        load_segments(mem, frames, root, bytes, &image)?;
        for page in 0..STACK_PAGES {
            let frame = frames.alloc_frame().ok_or(MapError::OutOfMemory)?;
            mem.zero_frame(frame);
            if let Err(e) = sv39::map(
                mem,
                frames,
                root,
                STACK_BOTTOM + page * PAGE_SIZE,
                frame,
                PageSize::Size4K,
                Perm::USER_RW,
            ) {
                frames.free_frame(frame);
                return Err(e);
            }
        }
        Ok(())
    })();
    let space = UserSpace {
        root,
        satp: sv39::satp_value(root, asid),
    };
    match built {
        Ok(()) => Ok((space, image.entry)),
        Err(e) => {
            destroy_user_space(mem, frames, space);
            Err(LoadError::Map(e))
        }
    }
}

/// Give back every frame of a user address space: its pages, its page tables and its root.
/// Returns how many frames were freed. The kernel's shared mappings (all root slots except the
/// user window's) are not touched: their tables belong to the kernel.
///
/// The space must not be the active one (`satp`) when this is called, and no thread may run in
/// it afterwards.
pub fn destroy_user_space<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    space: UserSpace,
) -> usize {
    let mut freed = 0;
    let slot_addr = space.root + (USER_BASE >> 30) * 8;
    let l1_pte = mem.read_u64(slot_addr);
    if l1_pte & sv39::PTE_V != 0 && !sv39::is_leaf(l1_pte) {
        let l1 = sv39::pte_pa(l1_pte);
        for i in 0..512u64 {
            let pte = mem.read_u64(l1 + i * 8);
            if pte & sv39::PTE_V == 0 || sv39::is_leaf(pte) {
                // Huge pages are never created in user spaces; leave anything odd alone.
                continue;
            }
            let l0 = sv39::pte_pa(pte);
            for j in 0..512u64 {
                let leaf = mem.read_u64(l0 + j * 8);
                if leaf & sv39::PTE_V != 0 && sv39::is_leaf(leaf) {
                    freed += usize::from(frames.free_frame(sv39::pte_pa(leaf)));
                }
            }
            freed += usize::from(frames.free_frame(l0));
        }
        freed += usize::from(frames.free_frame(l1));
    }
    mem.write_u64(slot_addr, 0);
    freed += usize::from(frames.free_frame(space.root));
    freed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{frame_base, frame_object, Cap, CapSpace, ObjectType, Rights};
    use crate::frames::FrameAllocator;
    use crate::layout::{build_kernel_map, ImageLayout};
    use crate::mapping::{self, Mapping, MAP_R};
    use crate::regions::{Range, RegionSet};
    use crate::sched::{
        Event, KernelState, ThreadInit, ThreadState, ERR_OK, SCAUSE_ECALL_FROM_U, SYS_CAP_COPY,
        SYS_CAP_DELETE, SYS_CAP_GIVE, SYS_EXIT, SYS_FRAME_MAP, SYS_PT_MAP, SYS_THREAD_CONFIGURE,
        SYS_UNTYPED_RETYPE, SYS_YIELD,
    };
    use crate::testutil::SimMem;
    use crate::threads::{satp_root, OWN_SPACE};
    use crate::untyped::UntypedTable;

    /// End of a 16 MiB RAM that starts at 0x8000_0000.
    const RAM_END: u64 = 0x8100_0000;

    fn image() -> ImageLayout {
        ImageLayout {
            text_start: 0x8020_0000,
            text_end: 0x8020_3000,
            rodata_start: 0x8020_3000,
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

    fn read_bytes(mem: &SimMem, root: u64, va: u64, n: usize) -> Vec<u8> {
        (0..n as u64)
            .map(|i| {
                let (pa, _) = sv39::translate(mem, root, va + i).expect("mapped");
                let w = mem.read_u64(pa & !7).to_le_bytes();
                w[(pa & 7) as usize]
            })
            .collect()
    }

    // ---- programs loaded from ELF images (task T3.2) ----

    use crate::elf::build::{write, Seg, Spec, RO, RW, RX};

    /// code (1 page), read-only data (1 page), data + bss (the data starts 0x10 into its page
    /// and the segment is 0x2000 bytes long: 3 pages).
    fn program() -> (Vec<u8>, u64) {
        let code: Vec<u8> = (0..100u8).collect();
        let ro = b"read-only".to_vec();
        let data = vec![0xab; 24];
        let spec = Spec::new(
            vec![
                Seg::load(RX, USER_BASE, &code, code.len() as u64),
                Seg::load(RO, USER_BASE + 0x1000, &ro, ro.len() as u64),
                Seg::load(RW, USER_BASE + 0x4010, &data, 0x2000),
            ],
            USER_BASE + 4,
        );
        (write(&spec), USER_BASE + 4)
    }

    /// Frames a loaded program takes: root, level-1 and level-0 tables, 1 + 1 + 3 program
    /// pages and the stack.
    const PROGRAM_FRAMES: usize = 3 + 5 + STACK_PAGES as usize;

    #[test]
    fn an_elf_program_is_loaded_where_its_headers_say() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, entry) = program();
        let (s, e) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 3).unwrap();
        assert_eq!(e, entry);
        assert_eq!(
            read_bytes(&mem, s.root, USER_BASE, 100),
            (0..100u8).collect::<Vec<_>>()
        );
        assert_eq!(
            read_bytes(&mem, s.root, USER_BASE + 100, 4),
            [0; 4],
            "the rest of the code page is zero"
        );
        assert_eq!(
            read_bytes(&mem, s.root, USER_BASE + 0x1000, 9),
            b"read-only"
        );
        // The data segment: file bytes at +0x10 in the page, zeroes after, then bss pages.
        assert_eq!(read_bytes(&mem, s.root, USER_BASE + 0x4010, 24), [0xab; 24]);
        assert_eq!(read_bytes(&mem, s.root, USER_BASE + 0x4000, 16), [0; 16]);
        assert_eq!(read_bytes(&mem, s.root, USER_BASE + 0x4028, 8), [0; 8]);
        assert_eq!(read_bytes(&mem, s.root, USER_BASE + 0x5ff8, 8), [0; 8]);
        assert_eq!((s.satp >> 44) & 0xffff, 3);
    }

    #[test]
    fn elf_pages_get_their_segments_permissions_and_the_rest_is_unmapped() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let (s, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        let p = |va| sv39::translate(&mem, s.root, va).map(|x| x.1);
        assert_eq!(p(USER_BASE), Some(Perm::USER_RX));
        assert_eq!(p(USER_BASE + 0x1000), Some(Perm::USER_RO));
        assert_eq!(p(USER_BASE + 0x4010), Some(Perm::USER_RW));
        assert_eq!(p(USER_BASE + 0x5fff), Some(Perm::USER_RW));
        // 0x2000 bytes starting 0x10 into a page end 0x10 into the third page.
        assert_eq!(p(USER_BASE + 0x6000), Some(Perm::USER_RW));
        for va in [
            USER_BASE + 0x2000,
            USER_BASE + 0x3fff,
            USER_BASE + 0x7000,
            USER_BASE - PAGE_SIZE,
            USER_DATA,
            0,
        ] {
            assert_eq!(p(va), None, "{va:#x}");
        }
        // The stack: exactly STACK_PAGES pages ending at USER_STACK_TOP, a guard below.
        for i in 0..STACK_PAGES {
            assert_eq!(p(STACK_BOTTOM + i * PAGE_SIZE), Some(Perm::USER_RW));
        }
        assert_eq!(p(USER_STACK_TOP - 1), Some(Perm::USER_RW));
        assert_eq!(p(STACK_BOTTOM - 1), None, "guard page");
        assert_eq!(p(STACK_BOTTOM - PAGE_SIZE), None);
        assert_eq!(p(USER_STACK_TOP), None);
        // Nothing writable is executable, and everything outside the window is kernel-only.
        let mut pages = 0;
        for i in 0..(USER_LIMIT - USER_BASE) / PAGE_SIZE {
            if let Some(perm) = p(USER_BASE + i * PAGE_SIZE) {
                pages += 1;
                assert!(perm.user && !(perm.write && perm.exec));
            }
        }
        assert_eq!(pages, 5 + STACK_PAGES);
        for va in [0x8020_0000u64, 0x8020_5000, 0x8030_0000] {
            assert!(!sv39::translate(&mem, s.root, va).unwrap().1.user);
        }
    }

    #[test]
    fn a_loaded_program_costs_exactly_the_frames_it_uses() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let before = fa.free_count();
        build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        assert_eq!(before - fa.free_count(), PROGRAM_FRAMES);
    }

    #[test]
    fn two_loads_of_one_program_share_nothing() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let (a, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        let (b, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 2).unwrap();
        for va in [
            USER_BASE,
            USER_BASE + 0x1000,
            USER_BASE + 0x4010,
            USER_STACK_TOP - 8,
        ] {
            let pa = sv39::translate(&mem, a.root, va).unwrap().0;
            let pb = sv39::translate(&mem, b.root, va).unwrap().0;
            assert_ne!(pa, pb, "{va:#x}");
        }
        let pa = sv39::translate(&mem, a.root, USER_BASE + 0x4010).unwrap().0;
        mem.write_u64(pa & !7, 0x1111);
        let pb = sv39::translate(&mem, b.root, USER_BASE + 0x4010).unwrap().0;
        assert_eq!(read_bytes(&mem, b.root, USER_BASE + 0x4010, 8), [0xab; 8]);
        assert_ne!(pa, pb);
    }

    #[test]
    fn refused_images_cost_nothing() {
        let (mut mem, mut fa, kroot) = kernel();
        let before = fa.free_count();
        let cases: Vec<(Vec<u8>, ElfError)> = vec![
            (vec![0; 10], ElfError::Truncated),
            (
                // Reaches into the stack guard: a program may not touch the stack region.
                write(&Spec::new(
                    vec![Seg::load(RX, PROGRAM_LIMIT, &[0; 4], 0x1000)],
                    PROGRAM_LIMIT,
                )),
                ElfError::OutOfWindow,
            ),
            (
                // Below the user window.
                write(&Spec::new(vec![Seg::load(RX, 0x1000, &[0; 4], 4)], 0x1000)),
                ElfError::OutOfWindow,
            ),
            (
                write(&Spec::new(
                    vec![Seg::load(RX, USER_BASE, &[0; 4], 4)],
                    USER_BASE + 4,
                )),
                ElfError::BadEntry,
            ),
        ];
        for (bytes, want) in cases {
            assert_eq!(
                build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1),
                Err(LoadError::Elf(want))
            );
            assert_eq!(fa.free_count(), before);
        }
    }

    #[test]
    fn a_program_may_end_exactly_below_the_guard_page() {
        let (mut mem, mut fa, kroot) = kernel();
        let spec = Spec::new(
            vec![
                Seg::load(RX, USER_BASE, &[0; 4], 4),
                Seg::load(RW, PROGRAM_LIMIT - PAGE_SIZE, &[], PAGE_SIZE),
            ],
            USER_BASE,
        );
        let (s, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &write(&spec), 1).unwrap();
        assert!(sv39::translate(&mem, s.root, PROGRAM_LIMIT - 1).is_some());
        assert!(sv39::translate(&mem, s.root, PROGRAM_LIMIT).is_none());
    }

    #[test]
    fn running_out_of_frames_at_any_point_gives_every_frame_back() {
        let (bytes, _) = program();
        // Try every budget from nothing up to a little more than the program needs. Each
        // attempt either fails and leaves the allocator exactly as it was, or succeeds
        // and uses exactly PROGRAM_FRAMES.
        for budget in 0..=PROGRAM_FRAMES + 2 {
            let (mut mem, mut fa, kroot) = kernel();
            while fa.free_count() > budget {
                fa.alloc();
            }
            let r = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1);
            if budget < PROGRAM_FRAMES {
                assert_eq!(
                    r,
                    Err(LoadError::Map(MapError::OutOfMemory)),
                    "budget {budget}"
                );
                assert_eq!(fa.free_count(), budget, "leak with budget {budget}");
            } else {
                assert!(r.is_ok(), "budget {budget}");
                assert_eq!(fa.free_count(), budget - PROGRAM_FRAMES);
            }
        }
    }

    #[test]
    fn destroying_a_space_returns_every_frame_and_leaves_the_kernel_map_alone() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let before = fa.free_count();
        let (a, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        let (b, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 2).unwrap();
        assert_eq!(destroy_user_space(&mut mem, &mut *fa, a), PROGRAM_FRAMES);
        assert_eq!(
            before - fa.free_count(),
            PROGRAM_FRAMES,
            "only a's frames came back"
        );
        // b still works; the kernel's own mappings are untouched.
        assert_eq!(read_bytes(&mem, b.root, USER_BASE, 4), [0, 1, 2, 3]);
        for va in [0x8020_0000u64, 0x8020_5000, 0x8030_0000] {
            assert!(sv39::translate(&mem, kroot, va).is_some());
            assert_eq!(
                sv39::translate(&mem, b.root, va),
                sv39::translate(&mem, kroot, va)
            );
        }
        assert_eq!(destroy_user_space(&mut mem, &mut *fa, b), PROGRAM_FRAMES);
        assert_eq!(fa.free_count(), before);
    }

    #[test]
    fn destroying_twice_or_a_space_that_is_not_ours_frees_nothing_more() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let (a, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        let free_after_build = fa.free_count();
        assert_eq!(destroy_user_space(&mut mem, &mut *fa, a), PROGRAM_FRAMES);
        let free_after = fa.free_count();
        assert_eq!(free_after, free_after_build + PROGRAM_FRAMES);
        // The root frame is already free and its slot is cleared: nothing else is freed.
        assert_eq!(destroy_user_space(&mut mem, &mut *fa, a), 0);
        assert_eq!(fa.free_count(), free_after);
    }

    #[test]
    fn boot_space_cleanup_runs_before_destroy_and_returns_only_kernel_pool_frames() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let before = fa.free_count();
        let (space, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        let after_build = fa.free_count();
        assert_eq!(after_build, before - PROGRAM_FRAMES);

        let boot_l1_pte = mem.read_u64(space.root + (USER_BASE >> 30) * 8);
        assert_ne!(boot_l1_pte & sv39::PTE_V, 0);
        let boot_l1 = sv39::pte_pa(boot_l1_pte);
        let mut k = KernelState::new();
        assert!(k.maps.add_boot_space(space.root, boot_l1));
        // Untyped memory outside the kernel's frame pool: a table and a frame.
        const USER_L0: u64 = 0x9000_0000;
        const USER_PAGE: u64 = 0x9000_1000;
        assert!(k.maps.add_table(USER_L0));
        assert!(k
            .caps
            .insert_root(
                0,
                crate::notify::BOOT_SPACE_SLOT,
                Cap {
                    kind: ObjectType::AddressSpace,
                    object: space.root,
                    rights: Rights(Rights::READ.0 | Rights::WRITE.0),
                    badge: 0,
                },
            )
            .is_ok());
        assert!(k
            .caps
            .copy((0, crate::notify::BOOT_SPACE_SLOT), (1, 3), Rights::READ,)
            .is_ok());
        assert!(k
            .caps
            .insert_root(
                0,
                1,
                Cap {
                    kind: ObjectType::PageTable,
                    object: USER_L0,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .is_ok());
        assert!(k
            .caps
            .insert_root(
                0,
                2,
                Cap {
                    kind: ObjectType::Frame,
                    object: frame_object(USER_PAGE, 12),
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .is_ok());
        assert_eq!(
            k.maps
                .link(USER_L0, space.root, mapping::BOOT_RESERVED_END, 0),
            Ok(mapping::Link {
                space: space.root,
                va: mapping::BOOT_RESERVED_END,
                level: 0,
            })
        );
        let m = Mapping {
            space: space.root,
            va: mapping::BOOT_RESERVED_END,
            frame: USER_PAGE,
            size: mapping::PAGE,
            perm: MAP_R,
            cap: crate::caps::CapSpace::index_of(0, 2).unwrap(),
        };
        assert_eq!(k.maps.map(m), Ok(()));
        assert!(mapping::apply(
            &mut mem,
            kroot,
            Event::LinkTable {
                root: space.root,
                va: mapping::BOOT_RESERVED_END,
                level: 0,
                table: USER_L0,
            }
        ));
        assert!(mapping::apply(
            &mut mem,
            kroot,
            Event::MapPage {
                root: space.root,
                va: mapping::BOOT_RESERVED_END,
                pa: USER_PAGE,
                size: mapping::PAGE,
                perm: MAP_R,
            }
        ));
        assert!(sv39::translate(&mem, space.root, USER_BASE).is_some());
        assert!(sv39::translate(&mem, space.root, mapping::BOOT_RESERVED_END).is_some());
        assert!(k.maps.backed_by(&k.caps));

        // Cleanup first: capabilities and records go, but the untyped objects stay and no
        // untyped frame or table is returned to the pool.
        k.purge_boot_space(space.root);
        assert!(!k
            .caps
            .any(|c| c.kind == ObjectType::AddressSpace && c.object == space.root));
        assert!(k.caps.lookup(0, crate::notify::BOOT_SPACE_SLOT).is_err());
        assert!(k.caps.lookup(1, 3).is_err());
        assert_eq!(k.caps.lookup(0, 1).unwrap().kind, ObjectType::PageTable);
        assert_eq!(k.caps.lookup(0, 2).unwrap().kind, ObjectType::Frame);
        assert!(!k.maps.is_space(space.root));
        assert_eq!(k.maps.mapping_count(), 0);
        assert_eq!(k.maps.link_of(USER_L0), None);
        assert!(!k.maps.has_removals());
        assert!(k.maps.invariant_holds());
        assert!(k.maps.backed_by(&k.caps));
        assert_eq!(fa.free_count(), after_build, "purge frees no frames");
        assert_ne!(mem.read_u64(USER_L0) & sv39::PTE_V, 0);

        // Then normal boot-space destruction returns exactly the kernel's boot frames, once.
        assert_eq!(
            destroy_user_space(&mut mem, &mut *fa, space),
            PROGRAM_FRAMES
        );
        assert_eq!(fa.free_count(), after_build + PROGRAM_FRAMES);
        assert_eq!(fa.free_count(), before);
        assert!(fa.invariant_holds());
        assert!(sv39::translate(&mem, space.root, USER_BASE).is_none());
        assert!(sv39::translate(&mem, space.root, mapping::BOOT_RESERVED_END).is_none());
        assert_eq!(destroy_user_space(&mut mem, &mut *fa, space), 0);
        assert_eq!(fa.free_count(), before);
        // The untyped capabilities and memory were not touched by destruction.
        assert_eq!(k.caps.lookup(0, 1).unwrap().object, USER_L0);
        assert_eq!(
            k.caps.lookup(0, 2).unwrap().object,
            frame_object(USER_PAGE, 12)
        );
        assert_ne!(mem.read_u64(USER_L0) & sv39::PTE_V, 0);
    }

    /// Make a system call as the current thread, carry out the page-table event it asked for,
    /// return `a0`.
    fn call_ecall(
        k: &mut KernelState,
        mem: &mut SimMem,
        kroot: u64,
        number: u64,
        a: [u64; 4],
    ) -> u64 {
        let cur = k.current;
        assert_eq!(k.threads[cur].state, ThreadState::Running);
        {
            let f = &mut k.threads[cur].frame;
            f.x[17] = number;
            f.x[10..14].copy_from_slice(&a);
        }
        let (action, event) = k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        let changes_tables = matches!(
            event,
            Event::LinkTable { .. }
                | Event::UnlinkTable { .. }
                | Event::MapPage { .. }
                | Event::UnmapPage { .. }
        );
        assert!(
            !changes_tables || action.flush_tlb != 0,
            "TLB flush for call {number}"
        );
        match event {
            Event::ZeroMemory { base, len } => {
                for pa in (base..base + len).step_by(8) {
                    mem.write_u64(pa, 0);
                }
            }
            other => assert!(mapping::apply(mem, kroot, other), "{other:?}"),
        }
        while let Some(e) = k.maps.take_removal() {
            assert_eq!(action.flush_tlb, 1, "TLB flush for removals");
            assert!(mapping::apply(mem, kroot, e), "{e:?}");
        }
        assert!(k.invariant_holds(), "invariant broken by call {number}");
        assert!(
            k.caps.invariant_holds(),
            "capability tree broken by call {number}"
        );
        k.threads[cur].frame.x[10]
    }

    #[test]
    fn root_exit_reaps_the_boot_space_and_returns_only_kernel_frames_once() {
        const UNTYPED_BASE: u64 = 0x9000_0000;
        const UNTYPED_SIZE: u64 = 0x20_0000;
        const BOOT_SPACE: u64 = crate::notify::BOOT_SPACE_SLOT as u64;
        const THREAD1_CAP: u64 = crate::notify::BOOT_THREAD_FIRST as u64;
        const PAGE_TABLE_CAP: u64 = 11;
        const FRAME_CAP: u64 = 12;
        const HELPER_CAP: u64 = 13;
        const ROOT_COPY: u64 = 15;
        const T1_BOOT_CAP: u64 = 3;
        const T1_HELPER_CAP: u64 = 4;
        const T1_BOOT_COPY: u64 = 5;
        const T1_PAGE_TABLE: u64 = 6;
        const T1_FRAME: u64 = 7;
        const HELPER: usize = 2;
        const BOOT_RW: u64 = Rights::READ.0 as u64 | Rights::WRITE.0 as u64;
        const VA: u64 = mapping::BOOT_RESERVED_END;
        const OTHER_SPACE: u64 = 0x8f00_0000;

        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let free_before_build = fa.free_count();
        let (space, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        // This is the same accounting as `SPACE_COST` in `ffi.rs`.
        let space_cost = free_before_build - fa.free_count();
        assert_eq!(space_cost, PROGRAM_FRAMES);
        let free_after_build = fa.free_count();

        let boot_l1_pte = mem.read_u64(space.root + (USER_BASE >> 30) * 8);
        assert_ne!(boot_l1_pte & sv39::PTE_V, 0);
        let boot_l1 = sv39::pte_pa(boot_l1_pte);

        let mut k = KernelState::new();
        assert_eq!(
            k.init_threads(&[
                ThreadInit {
                    entry: USER_BASE,
                    sp: USER_STACK_TOP,
                    satp: space.satp,
                },
                ThreadInit {
                    entry: USER_BASE,
                    sp: USER_STACK_TOP,
                    satp: sv39::satp_value(OTHER_SPACE, 2),
                },
            ]),
            0
        );
        let mut regions = RegionSet::new();
        regions
            .insert(UNTYPED_BASE, UNTYPED_BASE + UNTYPED_SIZE)
            .unwrap();
        let mut untyped_table = UntypedTable::new();
        crate::untyped::carve(&regions, &mut untyped_table);
        assert_eq!(k.load_untyped(&untyped_table), 1);
        assert!(k.maps.add_boot_space(space.root, boot_l1));
        k.give_boot_caps(0);

        // Root retypes a page table, a frame and a helper thread from its untyped block, then
        // configures the helper to run in root's own boot space.
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_UNTYPED_RETYPE,
                [1, 8, 12, PAGE_TABLE_CAP]
            ),
            ERR_OK
        );
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_UNTYPED_RETYPE,
                [1, 2, 12, FRAME_CAP]
            ),
            ERR_OK
        );
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_UNTYPED_RETYPE,
                [1, 3, 10, HELPER_CAP]
            ),
            ERR_OK
        );
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_THREAD_CONFIGURE,
                [HELPER_CAP, OWN_SPACE, USER_BASE, USER_STACK_TOP]
            ),
            ERR_OK
        );
        assert_eq!(k.threads[HELPER].state, ThreadState::Stopped);
        assert_eq!(satp_root(k.threads[HELPER].satp), space.root);
        let user_l0 = k.caps.lookup(0, PAGE_TABLE_CAP as usize).unwrap().object;
        let user_frame_object = k.caps.lookup(0, FRAME_CAP as usize).unwrap().object;
        let user_page = frame_base(user_frame_object);

        // Root keeps a copy of the boot capability, transfers one to the other boot thread
        // (twice), and gives it, the page table, the frame and the helper to that thread.
        // The helper also gets a copy of the boot capability.
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_CAP_COPY,
                [BOOT_SPACE, ROOT_COPY, 1, 0]
            ),
            ERR_OK
        );
        for (src, dst, mask) in [
            (BOOT_SPACE, T1_BOOT_CAP, BOOT_RW),
            (BOOT_SPACE, T1_BOOT_COPY, BOOT_RW),
            (PAGE_TABLE_CAP, T1_PAGE_TABLE, BOOT_RW),
            (FRAME_CAP, T1_FRAME, BOOT_RW),
            (HELPER_CAP, T1_HELPER_CAP, Rights::ALL.0 as u64),
        ] {
            assert_eq!(
                call_ecall(
                    &mut k,
                    &mut mem,
                    kroot,
                    SYS_CAP_GIVE,
                    [THREAD1_CAP, src, dst, mask]
                ),
                ERR_OK
            );
        }
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_CAP_GIVE,
                [HELPER_CAP, BOOT_SPACE, 0, BOOT_RW]
            ),
            ERR_OK
        );

        // Let the other boot thread run; it maps the untyped page table and frame into root's
        // boot space through its transferred boot capability, using its own capability slots.
        assert_eq!(
            call_ecall(&mut k, &mut mem, kroot, SYS_YIELD, [0; 4]),
            ERR_OK
        );
        assert_eq!(k.current, 1);
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_PT_MAP,
                [T1_PAGE_TABLE, T1_BOOT_CAP, VA, 0]
            ),
            ERR_OK
        );
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_FRAME_MAP,
                [T1_FRAME, T1_BOOT_CAP, VA, mapping::MAP_R | mapping::MAP_W]
            ),
            ERR_OK
        );
        assert_eq!(
            sv39::translate(&mem, space.root, VA),
            Some((user_page, Perm::USER_RW))
        );
        assert!(sv39::translate(&mem, space.root, USER_BASE).is_some());
        assert_eq!(k.maps.link_of(user_l0).unwrap().space, space.root);
        assert_eq!(
            k.maps.mapping_at(space.root, VA).unwrap().cap,
            CapSpace::index_of(1, T1_FRAME as usize).unwrap()
        );
        assert!(k.maps.invariant_holds());
        assert!(k.maps.backed_by(&k.caps));

        // Back to root, which exits while the helper is still live in the boot space and the
        // transferred boot capability and user mappings remain in the other thread.
        assert_eq!(
            call_ecall(&mut k, &mut mem, kroot, SYS_YIELD, [0; 4]),
            ERR_OK
        );
        assert_eq!(k.current, 0);
        assert_eq!(
            call_ecall(&mut k, &mut mem, kroot, SYS_EXIT, [7, 0, 0, 0]),
            ERR_OK
        );
        assert_eq!(k.current, 1);
        assert_eq!(k.threads[0].state, ThreadState::Dead);
        assert_eq!(k.threads[0].exit_status, 7);
        assert_eq!(satp_root(k.threads[0].satp), space.root);
        assert!(k.threads[HELPER].is_live());
        assert_eq!(satp_root(k.threads[HELPER].satp), space.root);
        assert_eq!(
            k.caps.lookup(1, T1_BOOT_CAP as usize).unwrap().object,
            space.root
        );
        assert_eq!(
            k.caps.lookup(1, T1_BOOT_COPY as usize).unwrap().object,
            space.root
        );
        assert_eq!(k.caps.lookup(HELPER, 0).unwrap().object, space.root);
        assert_eq!(k.maps.mapping_at(space.root, VA).unwrap().frame, user_page);
        assert!(k.maps.link_of(user_l0).is_some());
        assert!(k.maps.link_of(boot_l1).is_some());

        // The boot space is not reaped while a live thread runs in it.
        assert_eq!(k.reap_dead_space(&mut mem, &mut fa), None);
        assert_eq!(fa.free_count(), free_after_build);
        assert_ne!(k.threads[0].satp, 0);
        assert_eq!(
            k.caps.lookup(1, T1_BOOT_CAP as usize).unwrap().object,
            space.root
        );
        assert!(k.maps.is_space(space.root));
        assert!(k.maps.mapping_at(space.root, VA).is_some());

        // The other thread deletes the last capability naming the helper; the helper is gone.
        assert_eq!(
            call_ecall(
                &mut k,
                &mut mem,
                kroot,
                SYS_CAP_DELETE,
                [T1_HELPER_CAP, 0, 0, 0]
            ),
            ERR_OK
        );
        assert!(!k.threads[HELPER].is_live());
        assert_eq!(k.threads[HELPER].state, ThreadState::Inactive);
        let used_before_reap = k.untyped.watermark(0).unwrap();
        assert!(used_before_reap > 0);
        assert_ne!(mem.read_u64(user_l0) & sv39::PTE_V, 0);

        // Now the boot space is reaped: capabilities and records naming it are purged before
        // its kernel frames are returned, exactly once and matching the recorded cost.
        let reaped = k
            .reap_dead_space(&mut mem, &mut fa)
            .expect("root's boot space is reap-able once the helper is gone");
        assert_eq!(reaped.tid, 0);
        assert_eq!(reaped.freed, space_cost);
        assert_eq!(reaped.returned, space_cost);
        assert!(reaped.matches_cost(space_cost));
        assert_eq!(fa.free_count(), free_after_build + space_cost);
        assert_eq!(fa.free_count(), free_before_build);
        assert!(fa.invariant_holds());
        assert_eq!(k.threads[0].satp, 0);
        assert_eq!(k.reap_dead_space(&mut mem, &mut fa), None);
        assert_eq!(fa.free_count(), free_before_build);

        // No capability in any thread names the boot space.
        assert!(!k
            .caps
            .any(|c| c.kind == ObjectType::AddressSpace && c.object == space.root));
        assert!(k.caps.lookup(1, T1_BOOT_CAP as usize).is_err());
        assert!(k.caps.lookup(1, T1_BOOT_COPY as usize).is_err());
        assert!(k.caps.lookup(1, T1_PAGE_TABLE as usize).is_ok());
        assert!(k.caps.lookup(1, T1_FRAME as usize).is_ok());
        // No MapState space, table or mapping record names the boot space.
        assert!(!k.maps.is_space(space.root));
        assert_eq!(k.maps.link_of(boot_l1), None);
        assert_eq!(k.maps.link_of(user_l0), None);
        assert_eq!(k.maps.mapping_at(space.root, VA), None);
        assert_eq!(k.maps.mapping_count(), 0);
        assert!(!k.maps.has_removals());
        assert!(k.maps.invariant_holds());
        assert!(k.maps.backed_by(&k.caps));

        // The untyped page table and frame stay with their capabilities and untyped memory;
        // neither was returned to the kernel frame pool or reset.
        assert_eq!(
            k.caps.lookup(1, T1_PAGE_TABLE as usize).unwrap().kind,
            ObjectType::PageTable
        );
        assert_eq!(
            k.caps.lookup(1, T1_PAGE_TABLE as usize).unwrap().object,
            user_l0
        );
        assert_eq!(
            k.caps.lookup(1, T1_FRAME as usize).unwrap().kind,
            ObjectType::Frame
        );
        assert_eq!(
            k.caps.lookup(1, T1_FRAME as usize).unwrap().object,
            user_frame_object
        );
        assert_eq!(k.untyped.watermark(0), Some(used_before_reap));
        assert_ne!(mem.read_u64(user_l0) & sv39::PTE_V, 0);
        assert!(sv39::translate(&mem, space.root, USER_BASE).is_none());
        assert!(sv39::translate(&mem, space.root, VA).is_none());
        assert!(k.caps.invariant_holds());
        assert!(k.invariant_holds());
    }

    #[test]
    fn plan_untyped_memory_is_never_returned_to_the_pool_or_cleared_before_destruction() {
        let mut mem = SimMem::default();
        let mut input = crate::dtb::DtbMemory::empty();
        input.add_ram(0x8000_0000, 128 << 20);
        let kernel = Range {
            start: 0x8020_0000,
            end: image().image_end,
        };
        let dtb = Some(Range {
            start: 0x87e0_0000,
            end: 0x87e0_2000,
        });
        let mut plan = Box::new(crate::meminit::MemoryPlan::new());
        crate::meminit::plan(&input, kernel, dtb, &mut plan).expect("plan builds");
        crate::meminit::verify(&plan, &input, kernel, dtb).expect("plan verifies");
        let pool = plan.pool;
        assert_eq!(pool.start, image().image_end);
        let mut fa = Box::new(FrameAllocator::new());
        fa.init(pool.start, pool.len()).unwrap();
        let before_kernel = fa.free_count();
        let kroot =
            build_kernel_map(&mut mem, &mut *fa, &image(), plan.usable.ranges(), &[]).unwrap();
        let after_kernel = fa.free_count();
        assert!(after_kernel < before_kernel);

        // Untyped memory as the real plan places it: outside the pool, page 0 as a table and
        // page 1 as a frame.
        let block = plan.untyped.blocks()[0];
        assert!(block.bits >= 13, "untyped block too small: {block:?}");
        let untyped_l0 = block.base;
        let untyped_page = block.base + PAGE_SIZE;
        assert!(untyped_l0 >= pool.end);
        assert!(untyped_page >= pool.end);
        assert!(!(pool.start..pool.end).contains(&untyped_l0));
        assert!(!(pool.start..pool.end).contains(&untyped_page));

        let (bytes, _) = program();
        let (space, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1).unwrap();
        let after_build = fa.free_count();
        assert_eq!(after_kernel - after_build, PROGRAM_FRAMES);
        let boot_l1 = sv39::pte_pa(mem.read_u64(space.root + (USER_BASE >> 30) * 8));

        let mut k = KernelState::new();
        assert!(k.maps.add_boot_space(space.root, boot_l1));
        assert!(k.maps.add_table(untyped_l0));
        assert!(k
            .caps
            .insert_root(
                0,
                crate::notify::BOOT_SPACE_SLOT,
                Cap {
                    kind: ObjectType::AddressSpace,
                    object: space.root,
                    rights: Rights(Rights::READ.0 | Rights::WRITE.0),
                    badge: 0,
                },
            )
            .is_ok());
        assert!(k
            .caps
            .copy((0, crate::notify::BOOT_SPACE_SLOT), (1, 3), Rights::READ)
            .is_ok());
        assert!(k
            .caps
            .insert_root(
                0,
                1,
                Cap {
                    kind: ObjectType::PageTable,
                    object: untyped_l0,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .is_ok());
        assert!(k
            .caps
            .insert_root(
                0,
                2,
                Cap {
                    kind: ObjectType::Frame,
                    object: frame_object(untyped_page, 12),
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .is_ok());
        assert_eq!(
            k.maps
                .link(untyped_l0, space.root, mapping::BOOT_RESERVED_END, 0),
            Ok(mapping::Link {
                space: space.root,
                va: mapping::BOOT_RESERVED_END,
                level: 0,
            })
        );
        let m = Mapping {
            space: space.root,
            va: mapping::BOOT_RESERVED_END,
            frame: untyped_page,
            size: mapping::PAGE,
            perm: MAP_R,
            cap: crate::caps::CapSpace::index_of(0, 2).unwrap(),
        };
        assert_eq!(k.maps.map(m), Ok(()));
        assert!(mapping::apply(
            &mut mem,
            kroot,
            Event::LinkTable {
                root: space.root,
                va: mapping::BOOT_RESERVED_END,
                level: 0,
                table: untyped_l0,
            }
        ));
        assert!(mapping::apply(
            &mut mem,
            kroot,
            Event::MapPage {
                root: space.root,
                va: mapping::BOOT_RESERVED_END,
                pa: untyped_page,
                size: mapping::PAGE,
                perm: MAP_R,
            }
        ));
        let leaf = untyped_l0 + ((mapping::BOOT_RESERVED_END >> 12) & 0x1ff) * 8;
        assert_eq!(
            sv39::translate(&mem, space.root, mapping::BOOT_RESERVED_END),
            Some((untyped_page, Perm::USER_RO))
        );
        assert!(k.maps.backed_by(&k.caps));

        // Boot-space cleanup forgets capabilities and records, but does not free the pool's
        // frames, write or clear the untyped table, or return untyped addresses to the pool.
        k.purge_boot_space(space.root);
        assert_eq!(fa.free_count(), after_build, "purge frees no frames");
        assert_ne!(mem.read_u64(leaf) & sv39::PTE_V, 0);
        assert_eq!(
            sv39::translate(&mem, space.root, mapping::BOOT_RESERVED_END),
            Some((untyped_page, Perm::USER_RO)),
            "the untyped mapping stays until destruction"
        );
        assert_eq!(
            fa.free(untyped_l0),
            Err(crate::frames::FrameError::OutOfRange)
        );
        assert_eq!(
            fa.free(untyped_page),
            Err(crate::frames::FrameError::OutOfRange)
        );
        assert_eq!(fa.free_count(), after_build, "refused frees change nothing");
        assert_eq!(k.caps.lookup(0, 1).unwrap().object, untyped_l0);
        assert_eq!(
            k.caps.lookup(0, 2).unwrap().object,
            frame_object(untyped_page, 12)
        );
        assert!(!k.maps.is_space(space.root));
        assert_eq!(k.maps.link_of(untyped_l0), None);
        assert_eq!(k.maps.mapping_count(), 0);
        assert!(!k.maps.has_removals());
        assert!(k.maps.invariant_holds());
        assert!(k.maps.backed_by(&k.caps));

        // Destruction returns only the pool frames the space took, once. The untyped table and
        // frame remain outside the pool and their memory is not written or cleared.
        let program_pa = sv39::translate(&mem, space.root, USER_BASE).unwrap().0;
        assert_eq!(
            destroy_user_space(&mut mem, &mut *fa, space),
            PROGRAM_FRAMES
        );
        assert_eq!(fa.free_count(), after_kernel);
        assert_eq!(
            fa.free(program_pa),
            Err(crate::frames::FrameError::NotAllocated),
            "a kernel-taken frame is returned once"
        );
        assert_eq!(fa.free_count(), after_kernel);
        assert_eq!(
            fa.free(untyped_l0),
            Err(crate::frames::FrameError::OutOfRange)
        );
        assert_eq!(
            fa.free(untyped_page),
            Err(crate::frames::FrameError::OutOfRange)
        );
        assert_eq!(fa.free_count(), after_kernel);
        assert_ne!(mem.read_u64(leaf) & sv39::PTE_V, 0);
        assert_eq!(
            sv39::translate(&mem, space.root, mapping::BOOT_RESERVED_END),
            None
        );
        assert_eq!(destroy_user_space(&mut mem, &mut *fa, space), 0);
        assert_eq!(fa.free_count(), after_kernel);
        assert!(fa.invariant_holds());
        assert!(sv39::translate(&mem, kroot, 0x8020_0000).is_some());
        assert_eq!(
            k.caps.lookup(0, 1).unwrap().object,
            untyped_l0,
            "untyped capabilities survive destruction"
        );
    }

    #[test]
    fn space_ids_and_frames_can_be_reused_after_destroy() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let before = fa.free_count();
        for round in 0..50u16 {
            let (s, _) =
                build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, round + 1).unwrap();
            // A reused frame must not leak the previous owner's data: bss reads as zero.
            assert_eq!(read_bytes(&mem, s.root, USER_BASE + 0x5000, 8), [0; 8]);
            let pa = sv39::translate(&mem, s.root, USER_BASE + 0x5000).unwrap().0;
            mem.write_u64(pa, 0xdead_beef);
            destroy_user_space(&mut mem, &mut *fa, s);
        }
        assert_eq!(fa.free_count(), before);
    }

    #[test]
    fn kernel_mappings_are_shared_with_every_space() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let a = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 1)
            .unwrap()
            .0;
        let b = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 2)
            .unwrap()
            .0;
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
    fn satp_carries_mode_asid_and_root() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let s = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 7)
            .unwrap()
            .0;
        assert_eq!(s.satp >> 60, 8);
        assert_eq!((s.satp >> 44) & 0xffff, 7);
        assert_eq!((s.satp & ((1 << 44) - 1)) << 12, s.root);
    }

    #[test]
    fn a_space_is_recovered_from_its_satp() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let (s, _) = build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, 9).unwrap();
        assert_eq!(UserSpace::from_satp(s.satp), s);
    }

    #[test]
    fn sixteen_programs_fit_comfortably() {
        let (mut mem, mut fa, kroot) = kernel();
        let (bytes, _) = program();
        let before = fa.free_count();
        for i in 0..16 {
            build_user_space_elf(&mut mem, &mut *fa, kroot, &bytes, i + 1).unwrap();
        }
        assert_eq!(before - fa.free_count(), 16 * PROGRAM_FRAMES);
    }
}
