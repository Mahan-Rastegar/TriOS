// SPDX-License-Identifier: GPL-3.0-or-later
//! Sv39 page tables.
//!
//! Pure logic over two small traits so it can be unit-tested on the host:
//! [`PhysMem`] reads and writes physical memory, [`FrameSource`] supplies fresh frames.
//! On the target, `PhysMem` is an identity-mapped pointer access (kernel runs with VA == PA).
//!
//! Rules enforced here (RISC-V privileged spec, Sv39):
//! * a leaf has at least one of R/W/X; `W` without `R` is reserved and refused;
//! * `A` and `D` are always set on leaves, because QEMU (and many cores) raise a page
//!   fault instead of updating them;
//! * a table pointer has only `V` set.

use crate::frames::{FrameSource, PAGE_SIZE};

pub const PTE_V: u64 = 1 << 0;
pub const PTE_R: u64 = 1 << 1;
pub const PTE_W: u64 = 1 << 2;
pub const PTE_X: u64 = 1 << 3;
pub const PTE_U: u64 = 1 << 4;
pub const PTE_G: u64 = 1 << 5;
pub const PTE_A: u64 = 1 << 6;
pub const PTE_D: u64 = 1 << 7;

const ENTRIES: u64 = 512;
const PPN_MASK: u64 = (1 << 44) - 1;

/// `satp` mode field for Sv39.
pub const SATP_MODE_SV39: u64 = 8 << 60;

/// First physical address the kernel cannot identity-map: 2^38 (256 GiB). Sv39 virtual
/// addresses have 39 bits and only `0..2^38` is in the lower canonical half. The kernel runs
/// with virtual == physical, so memory at or above this address is out of its reach.
pub const IDENTITY_LIMIT: u64 = 1 << 38;

/// Access rights of a mapping.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Perm {
    pub read: bool,
    pub write: bool,
    pub exec: bool,
    pub user: bool,
}

impl Perm {
    pub const fn new(read: bool, write: bool, exec: bool, user: bool) -> Self {
        Self {
            read,
            write,
            exec,
            user,
        }
    }
    pub const KERNEL_RO: Perm = Perm::new(true, false, false, false);
    pub const KERNEL_RW: Perm = Perm::new(true, true, false, false);
    pub const KERNEL_RX: Perm = Perm::new(true, false, true, false);
    pub const USER_RO: Perm = Perm::new(true, false, false, true);
    pub const USER_RW: Perm = Perm::new(true, true, false, true);
    pub const USER_RX: Perm = Perm::new(true, false, true, true);

    fn bits(self) -> u64 {
        let mut b = PTE_V | PTE_A | PTE_D;
        if self.read {
            b |= PTE_R;
        }
        if self.write {
            b |= PTE_W;
        }
        if self.exec {
            b |= PTE_X;
        }
        if self.user {
            b |= PTE_U;
        }
        b
    }

    fn from_bits(pte: u64) -> Self {
        Self {
            read: pte & PTE_R != 0,
            write: pte & PTE_W != 0,
            exec: pte & PTE_X != 0,
            user: pte & PTE_U != 0,
        }
    }

    fn valid(self) -> bool {
        (self.read || self.exec) && !(self.write && !self.read)
    }
}

/// Size of a leaf mapping. The discriminant is the page-table level of the leaf.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum PageSize {
    Size4K = 0,
    Size2M = 1,
    Size1G = 2,
}

impl PageSize {
    pub const fn bytes(self) -> u64 {
        match self {
            PageSize::Size4K => 1 << 12,
            PageSize::Size2M => 1 << 21,
            PageSize::Size1G => 1 << 30,
        }
    }
    const fn level(self) -> u32 {
        self as u32
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum MapError {
    /// VA or PA is not aligned to the page size.
    Misaligned,
    /// VA is not a canonical Sv39 address (bits 63:39 must equal bit 38).
    NonCanonical,
    /// Permissions are unusable (no R/X, or W without R).
    BadPerm,
    /// Something is already mapped there (or a bigger page covers it).
    AlreadyMapped,
    /// No frame available for a page table.
    OutOfMemory,
    /// Nothing is mapped at the address (unmap).
    NotMapped,
    /// A region handed to the kernel map is empty, runs past the end of the address space, or
    /// reaches beyond what Sv39 can identity-map (`IDENTITY_LIMIT`).
    BadRegion,
    /// Two regions of the kernel map overlap, or one lies in the user window.
    Overlap,
}

/// Physical memory access used by the page-table walker.
pub trait PhysMem {
    fn read_u64(&self, pa: u64) -> u64;
    fn write_u64(&mut self, pa: u64, value: u64);
    /// Set a whole frame to zero.
    fn zero_frame(&mut self, pa: u64);
}

/// True if `va` is a canonical Sv39 address.
pub const fn is_canonical(va: u64) -> bool {
    let top = (va as i64) >> 38;
    top == 0 || top == -1
}

fn index(va: u64, level: u32) -> u64 {
    (va >> (12 + 9 * level)) & (ENTRIES - 1)
}

fn pte_addr(table: u64, va: u64, level: u32) -> u64 {
    table + index(va, level) * 8
}

pub(crate) fn pte_pa(pte: u64) -> u64 {
    ((pte >> 10) & PPN_MASK) << 12
}

fn make_pte(pa: u64, flags: u64) -> u64 {
    ((pa >> 12) << 10) | flags
}

pub(crate) fn is_leaf(pte: u64) -> bool {
    pte & (PTE_R | PTE_W | PTE_X) != 0
}

/// Allocate and zero a root table.
pub fn new_root<M: PhysMem, F: FrameSource>(mem: &mut M, frames: &mut F) -> Option<u64> {
    let root = frames.alloc_frame()?;
    mem.zero_frame(root);
    Some(root)
}

/// The value to write to `satp` for `root` with address-space id `asid`.
pub const fn satp_value(root: u64, asid: u16) -> u64 {
    SATP_MODE_SV39 | ((asid as u64) << 44) | (root >> 12)
}

/// Map one page of `size` at `va` to `pa`.
pub fn map<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    root: u64,
    va: u64,
    pa: u64,
    size: PageSize,
    perm: Perm,
) -> Result<(), MapError> {
    if !is_canonical(va) {
        return Err(MapError::NonCanonical);
    }
    let align = size.bytes() - 1;
    if va & align != 0 || pa & align != 0 {
        return Err(MapError::Misaligned);
    }
    if !perm.valid() {
        return Err(MapError::BadPerm);
    }
    let mut table = root;
    let mut level = 2;
    while level > size.level() {
        let addr = pte_addr(table, va, level);
        let pte = mem.read_u64(addr);
        if pte & PTE_V == 0 {
            let next = frames.alloc_frame().ok_or(MapError::OutOfMemory)?;
            mem.zero_frame(next);
            mem.write_u64(addr, make_pte(next, PTE_V));
            table = next;
        } else if is_leaf(pte) {
            return Err(MapError::AlreadyMapped);
        } else {
            table = pte_pa(pte);
        }
        level -= 1;
    }
    let addr = pte_addr(table, va, size.level());
    if mem.read_u64(addr) & PTE_V != 0 {
        return Err(MapError::AlreadyMapped);
    }
    mem.write_u64(addr, make_pte(pa, perm.bits()));
    Ok(())
}

/// Map `[va, va+len)` to `[pa, pa+len)` using the largest pages that fit.
/// `va`, `pa` and `len` must be multiples of 4 KiB. On error, pages mapped so far stay mapped.
pub fn map_range<M: PhysMem, F: FrameSource>(
    mem: &mut M,
    frames: &mut F,
    root: u64,
    va: u64,
    pa: u64,
    len: u64,
    perm: Perm,
) -> Result<(), MapError> {
    if (va | pa | len) & (PAGE_SIZE - 1) != 0 {
        return Err(MapError::Misaligned);
    }
    let mut off = 0;
    while off < len {
        let (v, p, left) = (va + off, pa + off, len - off);
        let size = [PageSize::Size1G, PageSize::Size2M]
            .into_iter()
            .find(|s| (v | p) & (s.bytes() - 1) == 0 && left >= s.bytes())
            .unwrap_or(PageSize::Size4K);
        map(mem, frames, root, v, p, size, perm)?;
        off += size.bytes();
    }
    Ok(())
}

/// Remove the leaf mapping that covers `va`. Returns the physical base and size of the
/// page that was removed. Page-table frames are not freed (the caller owns them).
pub fn unmap<M: PhysMem>(mem: &mut M, root: u64, va: u64) -> Result<(u64, PageSize), MapError> {
    if !is_canonical(va) {
        return Err(MapError::NonCanonical);
    }
    let mut table = root;
    for level in (0..=2).rev() {
        let addr = pte_addr(table, va, level);
        let pte = mem.read_u64(addr);
        if pte & PTE_V == 0 {
            return Err(MapError::NotMapped);
        }
        if is_leaf(pte) {
            mem.write_u64(addr, 0);
            let size = match level {
                0 => PageSize::Size4K,
                1 => PageSize::Size2M,
                _ => PageSize::Size1G,
            };
            return Ok((pte_pa(pte), size));
        }
        table = pte_pa(pte);
    }
    Err(MapError::NotMapped)
}

/// Where the entry that points at the table of `level` (1 or 0) for `va` is: in the root table, or
/// in the level-1 table linked there.
fn table_slot<M: PhysMem>(mem: &M, root: u64, va: u64, level: u32) -> Option<u64> {
    let top = pte_addr(root, va, 2);
    if level == 1 {
        return Some(top);
    }
    let pte = mem.read_u64(top);
    (pte & PTE_V != 0 && !is_leaf(pte)).then(|| pte_addr(pte_pa(pte), va, 1))
}

/// Point the entry for `va` at the page table at `table` (`level` 1 or 0). Returns `false` if the
/// entry's own table is missing or the entry is in use.
pub fn link_table<M: PhysMem>(mem: &mut M, root: u64, va: u64, level: u32, table: u64) -> bool {
    match table_slot(mem, root, va, level) {
        Some(addr) if mem.read_u64(addr) & PTE_V == 0 => {
            mem.write_u64(addr, make_pte(table, PTE_V));
            true
        }
        _ => false,
    }
}

/// Clear the entry that `link_table` wrote.
pub fn unlink_table<M: PhysMem>(mem: &mut M, root: u64, va: u64, level: u32) -> bool {
    match table_slot(mem, root, va, level) {
        Some(addr) => {
            mem.write_u64(addr, 0);
            true
        }
        None => false,
    }
}

/// Software page walk: the physical address `va` maps to, and the permissions, if any.
pub fn translate<M: PhysMem>(mem: &M, root: u64, va: u64) -> Option<(u64, Perm)> {
    if !is_canonical(va) {
        return None;
    }
    let mut table = root;
    for level in (0..=2).rev() {
        let pte = mem.read_u64(pte_addr(table, va, level));
        if pte & PTE_V == 0 {
            return None;
        }
        if is_leaf(pte) {
            let span = 1u64 << (12 + 9 * level);
            return Some((pte_pa(pte) + (va & (span - 1)), Perm::from_bits(pte)));
        }
        table = pte_pa(pte);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::FrameAllocator;
    use crate::testutil::SimMem;
    use std::collections::HashMap;

    const RAM: u64 = 0x8000_0000;

    fn setup(nframes: u64) -> (SimMem, Box<FrameAllocator>, u64) {
        let mut mem = SimMem::default();
        let mut fa = Box::new(FrameAllocator::new());
        fa.init(RAM, nframes * PAGE_SIZE).unwrap();
        let root = new_root(&mut mem, &mut *fa).unwrap();
        (mem, fa, root)
    }

    #[test]
    fn tables_are_linked_level_by_level_and_only_into_free_entries() {
        let mut mem = SimMem::default();
        let (root, l1, l0, va) = (RAM, RAM + PAGE_SIZE, RAM + 2 * PAGE_SIZE, 0x4020_0000);
        assert!(
            !link_table(&mut mem, root, va, 0, l0),
            "no level-1 table yet"
        );
        assert!(!unlink_table(&mut mem, root, va, 0));
        assert!(link_table(&mut mem, root, va, 1, l1));
        assert!(!link_table(&mut mem, root, va, 1, l0), "entry in use");
        assert!(link_table(&mut mem, root, va, 0, l0));
        assert!(!link_table(&mut mem, root, va, 0, l1), "entry in use");
        assert_eq!(mem.read_u64(l1 + 8), make_pte(l0, PTE_V));
        assert_eq!(translate(&mem, root, va), None);
        assert!(unlink_table(&mut mem, root, va, 0));
        assert_eq!(mem.read_u64(l1 + 8), 0);
        assert!(unlink_table(&mut mem, root, va, 1));
        assert_eq!(mem.read_u64(root + 8), 0);
    }

    #[test]
    fn canonical_addresses() {
        assert!(is_canonical(0));
        assert!(is_canonical(0x3f_ffff_ffff));
        assert!(!is_canonical(0x40_0000_0000));
        assert!(is_canonical(0xffff_ffc0_0000_0000));
        assert!(is_canonical(0xffff_ffff_ffff_ffff));
        assert!(!is_canonical(0x0000_8000_0000_0000));
    }

    #[test]
    fn satp_encoding() {
        assert_eq!(satp_value(0x8020_0000, 3), (8 << 60) | (3 << 44) | 0x80200);
    }

    #[test]
    fn map_then_translate_4k() {
        let (mut mem, mut fa, root) = setup(64);
        let (va, pa) = (0x4000_1000, 0x9000_0000);
        map(
            &mut mem,
            &mut *fa,
            root,
            va,
            pa,
            PageSize::Size4K,
            Perm::USER_RW,
        )
        .unwrap();
        assert_eq!(translate(&mem, root, va), Some((pa, Perm::USER_RW)));
        assert_eq!(
            translate(&mem, root, va + 0x123),
            Some((pa + 0x123, Perm::USER_RW))
        );
        assert_eq!(translate(&mem, root, va + 0x1000), None);
        assert_eq!(translate(&mem, root, 0), None);
    }

    #[test]
    fn leaves_always_have_a_and_d_set_and_tables_only_v() {
        let (mut mem, mut fa, root) = setup(64);
        map(
            &mut mem,
            &mut *fa,
            root,
            0x4000_0000,
            0x9000_0000,
            PageSize::Size4K,
            Perm::KERNEL_RX,
        )
        .unwrap();
        let l2 = mem.read_u64(root + 8);
        assert_eq!(l2 & 0x3ff, PTE_V);
        let l1 = mem.read_u64(pte_pa(l2));
        assert_eq!(l1 & 0x3ff, PTE_V);
        let l0 = mem.read_u64(pte_pa(l1));
        assert_eq!(l0 & 0xff, PTE_V | PTE_R | PTE_X | PTE_A | PTE_D);
    }

    #[test]
    fn huge_pages_translate_with_offsets() {
        let (mut mem, mut fa, root) = setup(64);
        map(
            &mut mem,
            &mut *fa,
            root,
            0x20_0000,
            0x8020_0000,
            PageSize::Size2M,
            Perm::KERNEL_RW,
        )
        .unwrap();
        map(
            &mut mem,
            &mut *fa,
            root,
            0x4000_0000,
            0x4000_0000,
            PageSize::Size1G,
            Perm::KERNEL_RO,
        )
        .unwrap();
        assert_eq!(translate(&mem, root, 0x20_1234).unwrap().0, 0x8020_1234);
        assert_eq!(translate(&mem, root, 0x7fff_ffff).unwrap().0, 0x7fff_ffff);
    }

    #[test]
    fn argument_errors() {
        let (mut mem, mut fa, root) = setup(64);
        let m = |mem: &mut SimMem, fa: &mut FrameAllocator, va, pa, s, p| {
            map(mem, fa, root_of(root), va, pa, s, p)
        };
        fn root_of(r: u64) -> u64 {
            r
        }
        assert_eq!(
            m(
                &mut mem,
                &mut fa,
                0x1001,
                0x1000,
                PageSize::Size4K,
                Perm::USER_RW
            ),
            Err(MapError::Misaligned)
        );
        assert_eq!(
            m(
                &mut mem,
                &mut fa,
                0x1000,
                0x1800,
                PageSize::Size4K,
                Perm::USER_RW
            ),
            Err(MapError::Misaligned)
        );
        assert_eq!(
            m(
                &mut mem,
                &mut fa,
                0x1000,
                0x20_0000,
                PageSize::Size2M,
                Perm::USER_RW
            ),
            Err(MapError::Misaligned)
        );
        assert_eq!(
            m(
                &mut mem,
                &mut fa,
                1 << 40,
                0,
                PageSize::Size4K,
                Perm::USER_RW
            ),
            Err(MapError::NonCanonical)
        );
        assert_eq!(
            m(
                &mut mem,
                &mut fa,
                0,
                0,
                PageSize::Size4K,
                Perm::new(false, true, false, true)
            ),
            Err(MapError::BadPerm)
        );
        assert_eq!(
            m(
                &mut mem,
                &mut fa,
                0,
                0,
                PageSize::Size4K,
                Perm::new(false, false, false, true)
            ),
            Err(MapError::BadPerm)
        );
        // Nothing was allocated beyond the root by the failed calls.
        assert_eq!(fa.free_count(), 63);
    }

    #[test]
    fn double_map_and_overlap_with_huge_page_are_refused() {
        let (mut mem, mut fa, root) = setup(64);
        map(
            &mut mem,
            &mut *fa,
            root,
            0x4000_0000,
            0x9000_0000,
            PageSize::Size4K,
            Perm::USER_RW,
        )
        .unwrap();
        assert_eq!(
            map(
                &mut mem,
                &mut *fa,
                root,
                0x4000_0000,
                0x9000_1000,
                PageSize::Size4K,
                Perm::USER_RW
            ),
            Err(MapError::AlreadyMapped)
        );
        // A 2 MiB page over a region that already has a 4K table.
        assert_eq!(
            map(
                &mut mem,
                &mut *fa,
                root,
                0x4000_0000,
                0x9020_0000,
                PageSize::Size2M,
                Perm::USER_RW
            ),
            Err(MapError::AlreadyMapped)
        );
        // A 4K page inside an existing huge page.
        map(
            &mut mem,
            &mut *fa,
            root,
            0x8000_0000,
            0x8000_0000,
            PageSize::Size2M,
            Perm::KERNEL_RW,
        )
        .unwrap();
        assert_eq!(
            map(
                &mut mem,
                &mut *fa,
                root,
                0x8000_1000,
                0x9000_0000,
                PageSize::Size4K,
                Perm::USER_RW
            ),
            Err(MapError::AlreadyMapped)
        );
    }

    #[test]
    fn out_of_memory_for_page_tables() {
        let (mut mem, mut fa, root) = setup(2); // root + one more frame
        assert_eq!(
            map(
                &mut mem,
                &mut *fa,
                root,
                0x4000_0000,
                0x9000_0000,
                PageSize::Size4K,
                Perm::USER_RW
            ),
            Err(MapError::OutOfMemory)
        );
    }

    #[test]
    fn unmap_removes_exactly_one_leaf() {
        let (mut mem, mut fa, root) = setup(64);
        for i in 0..3u64 {
            map(
                &mut mem,
                &mut *fa,
                root,
                0x4000_0000 + i * 0x1000,
                0x9000_0000 + i * 0x1000,
                PageSize::Size4K,
                Perm::USER_RW,
            )
            .unwrap();
        }
        assert_eq!(
            unmap(&mut mem, root, 0x4000_1000),
            Ok((0x9000_1000, PageSize::Size4K))
        );
        assert!(translate(&mem, root, 0x4000_1000).is_none());
        assert!(translate(&mem, root, 0x4000_0000).is_some());
        assert!(translate(&mem, root, 0x4000_2000).is_some());
        assert_eq!(unmap(&mut mem, root, 0x4000_1000), Err(MapError::NotMapped));
        assert_eq!(unmap(&mut mem, root, 0x5000_0000), Err(MapError::NotMapped));
        assert_eq!(unmap(&mut mem, root, 1 << 40), Err(MapError::NonCanonical));
    }

    #[test]
    fn unmap_reports_huge_page_size() {
        let (mut mem, mut fa, root) = setup(64);
        map(
            &mut mem,
            &mut *fa,
            root,
            0x20_0000,
            0x8020_0000,
            PageSize::Size2M,
            Perm::KERNEL_RW,
        )
        .unwrap();
        assert_eq!(
            unmap(&mut mem, root, 0x20_1000),
            Ok((0x8020_0000, PageSize::Size2M))
        );
    }

    #[test]
    fn map_range_mixes_4k_and_2m_pages_at_the_right_boundaries() {
        let (mut mem, mut fa, root) = setup(64);
        // One 4K page up to the 2M boundary, one 2M page, then two 4K pages.
        let (va, pa) = (0x1f_f000, 0x801f_f000);
        map_range(
            &mut mem,
            &mut *fa,
            root,
            va,
            pa,
            0x1000 + 0x20_0000 + 0x2000,
            Perm::KERNEL_RW,
        )
        .unwrap();
        for off in [0u64, 0x1000, 0x20_0fff, 0x20_1000, 0x20_2fff] {
            assert_eq!(
                translate(&mem, root, va + off).unwrap().0,
                pa + off,
                "off {off:#x}"
            );
        }
        assert_eq!(
            translate(&mem, root, va + 0x1000 + 0x20_0000 + 0x2000),
            None
        );
        // The middle page is a single 2M leaf.
        assert_eq!(
            unmap(&mut mem, root, 0x20_0000).unwrap().1,
            PageSize::Size2M
        );
    }

    #[test]
    fn map_range_gigapage_and_megapage_counts() {
        let (mut mem, mut fa, root) = setup(64);
        map_range(
            &mut mem,
            &mut *fa,
            root,
            0x4000_0000,
            0x4000_0000,
            1 << 30,
            Perm::KERNEL_RW,
        )
        .unwrap();
        // root + nothing else: a gigapage needs no lower tables.
        assert_eq!(fa.free_count(), 63);
        assert_eq!(
            unmap(&mut mem, root, 0x4000_0000).unwrap().1,
            PageSize::Size1G
        );

        let (mut mem, mut fa, root) = setup(64);
        map_range(
            &mut mem,
            &mut *fa,
            root,
            0x20_0000,
            0x8020_0000,
            4 << 20,
            Perm::KERNEL_RW,
        )
        .unwrap();
        // root + level-1 table, two megapages.
        assert_eq!(fa.free_count(), 62);
        assert_eq!(translate(&mem, root, 0x5f_ffff).unwrap().0, 0x805f_ffff);
        assert_eq!(translate(&mem, root, 0x60_0000), None);
    }

    #[test]
    fn map_range_rejects_unaligned_arguments() {
        let (mut mem, mut fa, root) = setup(8);
        assert_eq!(
            map_range(
                &mut mem,
                &mut *fa,
                root,
                0x1000,
                0x1000,
                0x800,
                Perm::USER_RW
            ),
            Err(MapError::Misaligned)
        );
    }

    struct XorShift(u64);
    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn random_map_unmap_translate_matches_a_model() {
        let mut rng = XorShift(0xdead_beef_cafe_f00d);
        let (mut mem, mut fa, root) = setup(200);
        // Model: va page -> (pa page, perm). VAs drawn from a window spanning several
        // level-1 and level-0 tables so table creation is exercised.
        let mut model: HashMap<u64, (u64, Perm)> = HashMap::new();
        let perms = [Perm::USER_RW, Perm::USER_RX, Perm::KERNEL_RO, Perm::USER_RO];
        for step in 0..10_000 {
            let va = 0x4000_0000 + (rng.next() % 3000) * 0x1000 * 7; // spread over ~84 MiB
            let pa = RAM + (rng.next() % 50_000) * 0x1000;
            match rng.next() % 3 {
                0 | 1 => {
                    let perm = perms[(rng.next() % 4) as usize];
                    let r = map(&mut mem, &mut *fa, root, va, pa, PageSize::Size4K, perm);
                    let present = model.contains_key(&va);
                    if present {
                        assert_eq!(r, Err(MapError::AlreadyMapped), "step {step}");
                    } else if r.is_ok() {
                        model.insert(va, (pa, perm));
                    } else {
                        assert_eq!(r, Err(MapError::OutOfMemory), "step {step}");
                    }
                }
                _ => {
                    let r = unmap(&mut mem, root, va);
                    match model.remove(&va) {
                        Some((p, _)) => assert_eq!(r, Ok((p, PageSize::Size4K)), "step {step}"),
                        None => assert_eq!(r, Err(MapError::NotMapped), "step {step}"),
                    }
                }
            }
            let probe = 0x4000_0000 + (rng.next() % 3000) * 0x1000 * 7 + (rng.next() % 0x1000);
            let expect = model
                .get(&(probe & !0xfff))
                .map(|&(p, perm)| (p + (probe & 0xfff), perm));
            assert_eq!(translate(&mem, root, probe), expect, "step {step}");
        }
        for (&va, &(pa, perm)) in &model {
            assert_eq!(translate(&mem, root, va), Some((pa, perm)));
        }
    }
}
