// SPDX-License-Identifier: GPL-3.0-or-later
//! Untyped memory: all RAM the kernel does not keep for itself, cut into naturally aligned
//! power-of-two blocks, the way seL4 does it (`create_untypeds_for_region`).
//!
//! A block is described by its base address and its size as a power of two: 16 bytes of
//! bookkeeping for a block of any size. Free memory therefore costs a few entries however big
//! it is: cutting a region greedily, always taking the largest block that fits and that its
//! start address is aligned for, needs at most about two blocks per power of two spanned. A
//! 64 GiB machine needs a few dozen entries, where one bit per 4 KiB page would need 2 MiB.
//!
//! Nothing in the kernel touches this memory until it is retyped (`UntypedObjects`, below). The table is what a later phase hands to the
//! first user task (the root task) as the right to carve kernel objects and mappings out of it
//! (ADR-0009, ADR-0011).

use crate::regions::RegionSet;

/// Smallest block: one page.
pub const MIN_UNTYPED_BITS: u32 = 12;
/// Largest block. Sv39 can identity-map physical addresses below 2^38 and no more, so no block
/// can be bigger.
pub const MAX_UNTYPED_BITS: u32 = 38;
/// Most blocks the table holds (seL4's default is 230).
pub const MAX_UNTYPEDS: usize = 256;

/// The block of `1 << bits` bytes starting at `base`, which is a multiple of its size.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Untyped {
    pub base: u64,
    pub bits: u8,
}

impl Untyped {
    pub const EMPTY: Untyped = Untyped { base: 0, bits: 0 };

    pub const fn size(&self) -> u64 {
        1 << self.bits
    }

    pub const fn end(&self) -> u64 {
        self.base + (1 << self.bits)
    }
}

/// The blocks, in address order.
pub struct UntypedTable {
    blocks: [Untyped; MAX_UNTYPEDS],
    len: usize,
    dropped: u64,
}

impl UntypedTable {
    pub const fn new() -> Self {
        Self {
            blocks: [Untyped::EMPTY; MAX_UNTYPEDS],
            len: 0,
            dropped: 0,
        }
    }

    pub fn blocks(&self) -> &[Untyped] {
        &self.blocks[..self.len]
    }

    /// Bytes in all blocks together.
    pub fn total(&self) -> u64 {
        self.blocks().iter().map(Untyped::size).sum()
    }

    /// Bytes that did not fit in the table. They are not lost silently: the caller reports them.
    pub fn dropped_bytes(&self) -> u64 {
        self.dropped
    }

    fn push(&mut self, base: u64, bits: u32) {
        if self.len < MAX_UNTYPEDS {
            self.blocks[self.len] = Untyped {
                base,
                bits: bits as u8,
            };
            self.len += 1;
        } else {
            self.dropped += 1 << bits;
        }
    }
}

impl Default for UntypedTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Fill `table` with the blocks that make up `regions`, replacing what it held.
///
/// For each region, repeatedly take the largest block that fits in what is left and is aligned
/// to its own size, and move past it. The pieces grow from the start of the region while its
/// address gets more aligned, and shrink again towards its end.
pub fn carve(regions: &RegionSet, table: &mut UntypedTable) {
    table.len = 0;
    table.dropped = 0;
    for r in regions.ranges() {
        let mut start = r.start;
        while start < r.end {
            let remaining = r.end - start;
            let mut bits = 63 - remaining.leading_zeros();
            if start != 0 {
                bits = bits.min(start.trailing_zeros());
            }
            bits = bits.min(MAX_UNTYPED_BITS);
            if bits < MIN_UNTYPED_BITS {
                // Not reachable for page-aligned ranges, which is all a RegionSet holds; if it
                // ever happens the rest of the range is reported as dropped, not forgotten.
                table.dropped += remaining;
                break;
            }
            table.push(start, bits);
            start += 1 << bits;
        }
    }
}

/// Smallest kernel object that can be accounted for inside an untyped object (16 bytes).
pub const MIN_OBJECT_BITS: u32 = 4;

/// Largest number of untyped objects that can exist at once: the blocks from boot, and a few
/// more made by splitting a block into smaller ones (`retype` to `Untyped`).
pub const MAX_UT_OBJECTS: usize = MAX_UNTYPEDS + 64;

/// Why a retype was refused.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum RetypeError {
    /// No such untyped object.
    NoObject,
    /// The size is not allowed for this kind of object.
    BadSize,
    /// The object has too little room left, or the table of objects is full.
    NoMemory,
}

#[derive(Copy, Clone)]
struct UtObject {
    base: u64,
    bits: u8,
    /// Bytes of the block handed out so far, counted from `base` (seL4's "free index").
    watermark: u64,
    used: bool,
    /// Made by splitting another object (and so can be released again), not a block from boot.
    child: bool,
}

const UT_EMPTY: UtObject = UtObject {
    base: 0,
    bits: 0,
    watermark: 0,
    used: false,
    child: false,
};

/// The untyped objects the kernel knows about, and how much of each has been handed out.
///
/// Memory is given out by moving a watermark up, as in seL4: a request is aligned to its own
/// size and placed at or above the watermark, so memory is never handed out twice. The
/// watermark goes back to 0 only when no capability to anything carved from the block exists
/// any more (`reset`); the caller decides that, because it is the one who sees the capabilities.
pub struct UntypedObjects {
    objs: [UtObject; MAX_UT_OBJECTS],
}

impl UntypedObjects {
    pub const fn new() -> Self {
        Self {
            objs: [UT_EMPTY; MAX_UT_OBJECTS],
        }
    }

    /// Replace the contents with the blocks of the boot table (objects `0..n`, in order).
    pub fn load(&mut self, table: &UntypedTable) -> usize {
        *self = Self::new();
        for (o, b) in self.objs.iter_mut().zip(table.blocks()) {
            *o = UtObject {
                base: b.base,
                bits: b.bits,
                watermark: 0,
                used: true,
                child: false,
            };
        }
        table.blocks().len().min(MAX_UT_OBJECTS)
    }

    /// Base address and size (as a power of two) of an object.
    pub fn get(&self, idx: usize) -> Option<(u64, u8)> {
        self.objs
            .get(idx)
            .filter(|o| o.used)
            .map(|o| (o.base, o.bits))
    }

    /// Bytes of the object handed out so far.
    pub fn watermark(&self, idx: usize) -> Option<u64> {
        self.objs.get(idx).filter(|o| o.used).map(|o| o.watermark)
    }

    /// Where a block of `1 << bits` bytes would go in object `idx`, if it fits.
    fn place(&self, idx: usize, bits: u32) -> Result<u64, RetypeError> {
        let o = self
            .objs
            .get(idx)
            .filter(|o| o.used)
            .ok_or(RetypeError::NoObject)?;
        let size = 1u64 << bits;
        let start = o
            .base
            .checked_add(o.watermark)
            .and_then(|a| a.checked_add(size - 1))
            .ok_or(RetypeError::NoMemory)?
            & !(size - 1);
        let end = start.checked_add(size).ok_or(RetypeError::NoMemory)?;
        if end > o.base + (1u64 << o.bits) {
            return Err(RetypeError::NoMemory);
        }
        Ok(start)
    }

    /// Take `1 << bits` bytes, aligned to that size, from object `idx`. Returns the address.
    pub fn alloc(&mut self, idx: usize, bits: u32) -> Result<u64, RetypeError> {
        if !(MIN_UNTYPED_BITS..=MAX_UNTYPED_BITS).contains(&bits) {
            return Err(RetypeError::BadSize);
        }
        self.alloc_any(idx, bits)
    }

    /// Like `alloc`, for the small objects the kernel keeps in its own tables (an endpoint is 16
    /// bytes): the memory is only accounted for, so that the object has a place in the untyped
    /// object and is released with it.
    pub fn alloc_object(&mut self, idx: usize, bits: u32) -> Result<u64, RetypeError> {
        if !(MIN_OBJECT_BITS..MIN_UNTYPED_BITS).contains(&bits) {
            return Err(RetypeError::BadSize);
        }
        self.alloc_any(idx, bits)
    }

    fn alloc_any(&mut self, idx: usize, bits: u32) -> Result<u64, RetypeError> {
        let start = self.place(idx, bits)?;
        self.objs[idx].watermark = start + (1u64 << bits) - self.objs[idx].base;
        Ok(start)
    }

    /// Split off a new untyped object of `1 << bits` bytes from object `idx` and return its
    /// index and base. The new object is strictly smaller than its parent.
    pub fn split(&mut self, idx: usize, bits: u32) -> Result<(usize, u64), RetypeError> {
        let parent_bits = u32::from(
            self.objs
                .get(idx)
                .filter(|o| o.used)
                .ok_or(RetypeError::NoObject)?
                .bits,
        );
        if bits >= parent_bits {
            return Err(RetypeError::BadSize);
        }
        if !(MIN_UNTYPED_BITS..=MAX_UNTYPED_BITS).contains(&bits) {
            return Err(RetypeError::BadSize);
        }
        let free = self
            .objs
            .iter()
            .position(|o| !o.used)
            .ok_or(RetypeError::NoMemory)?;
        let base = self.alloc(idx, bits)?;
        self.objs[free] = UtObject {
            base,
            bits: bits as u8,
            watermark: 0,
            used: true,
            child: true,
        };
        Ok((free, base))
    }

    /// Give all of object `idx` back: its watermark returns to 0 and every object split from it
    /// (inside its address range) disappears. Only call this when no capability to any of
    /// them is left.
    pub fn reset(&mut self, idx: usize) {
        let Some((lo, bits)) = self.get(idx) else {
            return;
        };
        let hi = lo + (1u64 << bits);
        for (i, o) in self.objs.iter_mut().enumerate() {
            if i != idx && o.used && o.child && o.base >= lo && o.base + (1u64 << o.bits) <= hi {
                *o = UT_EMPTY;
            }
        }
        self.objs[idx].watermark = 0;
    }

    /// Rules that must hold (checked in tests): every used object is aligned to its size and
    /// inside Sv39's identity map; its watermark does not exceed its size.
    pub fn invariant_holds(&self) -> bool {
        self.objs.iter().all(|o| {
            !o.used
                || ((MIN_UNTYPED_BITS..=MAX_UNTYPED_BITS).contains(&u32::from(o.bits))
                    && o.base & ((1u64 << o.bits) - 1) == 0
                    && o.watermark <= 1u64 << o.bits)
        })
    }
}

impl Default for UntypedObjects {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::PAGE_SIZE as P;
    use crate::testutil::XorShift;

    fn carve_one(start: u64, end: u64) -> Vec<(u64, u8)> {
        let mut set = RegionSet::new();
        set.insert(start, end).unwrap();
        let mut table = UntypedTable::new();
        carve(&set, &mut table);
        assert_eq!(table.dropped_bytes(), 0);
        table.blocks().iter().map(|b| (b.base, b.bits)).collect()
    }

    #[test]
    fn an_aligned_power_of_two_region_is_one_block() {
        assert_eq!(carve_one(0x8000_0000, 0x8800_0000), [(0x8000_0000, 27)]);
        assert_eq!(carve_one(0x1000, 0x2000), [(0x1000, 12)]);
    }

    #[test]
    fn blocks_grow_with_the_alignment_of_the_start_and_shrink_towards_the_end() {
        // 0x1000 is only aligned to 4 KiB, 0x2000 to 8 KiB, 0x4000 to 16 KiB.
        assert_eq!(
            carve_one(0x1000, 0x8000),
            [(0x1000, 12), (0x2000, 13), (0x4000, 14)]
        );
        // A region that starts well aligned and ends badly.
        assert_eq!(
            carve_one(0x4000, 0x7000),
            [(0x4000, 13), (0x6000, 12)],
            "0x3000 bytes: an 8 KiB block, then a page"
        );
    }

    #[test]
    fn address_zero_is_not_limited_by_its_alignment() {
        assert_eq!(carve_one(0, 0x7000), [(0, 14), (0x4000, 13), (0x6000, 12)]);
    }

    #[test]
    fn no_block_is_bigger_than_the_largest_the_identity_map_can_reach() {
        let blocks = carve_one(0, 1 << 39);
        assert_eq!(blocks, [(0, 38), (1 << 38, 38)]);
    }

    #[test]
    fn the_default_qemu_machine_needs_a_few_dozen_blocks() {
        // 128 MiB at 0x8000_0000 with the firmware and the kernel image cut out, a 16 MiB pool
        // taken from the front and the device tree at the end.
        let mut set = RegionSet::new();
        set.insert(0x8120_0000, 0x87e0_0000).unwrap();
        set.insert(0x87e0_2000, 0x8800_0000).unwrap();
        let mut table = UntypedTable::new();
        carve(&set, &mut table);
        assert_eq!(table.dropped_bytes(), 0);
        assert_eq!(table.total(), set.total());
        assert!(table.blocks().len() < 40, "{}", table.blocks().len());
    }

    /// Every property a consumer relies on, for any input.
    fn assert_exact_partition(set: &RegionSet, table: &UntypedTable) {
        let blocks = table.blocks();
        for b in blocks {
            assert!(
                (MIN_UNTYPED_BITS..=MAX_UNTYPED_BITS).contains(&(b.bits as u32)),
                "{b:?}"
            );
            assert_eq!(b.base % b.size(), 0, "{b:?} is not aligned to its size");
            assert!(
                set.ranges()
                    .iter()
                    .any(|r| r.start <= b.base && b.end() <= r.end),
                "{b:?} is not inside one range of the set"
            );
        }
        assert!(
            blocks.windows(2).all(|w| w[0].end() <= w[1].base),
            "blocks overlap or are out of order"
        );
        assert_eq!(table.total() + table.dropped_bytes(), set.total());
    }

    #[test]
    fn random_regions_are_covered_exactly_once() {
        const PAGES: usize = 4096; // 16 MiB: small enough to check page by page
        let mut rng = XorShift(0x0123_4567_89ab_cdef);
        for round in 0..400 {
            let mut set = RegionSet::new();
            for _ in 0..1 + rng.next() % 6 {
                let a = rng.next() % PAGES as u64;
                let len = 1 + rng.next() % (PAGES as u64 / 2);
                let b = (a + len).min(PAGES as u64);
                set.insert(a * P, b * P).unwrap();
            }
            let mut table = UntypedTable::new();
            carve(&set, &mut table);
            assert_eq!(table.dropped_bytes(), 0, "round {round}");
            assert_exact_partition(&set, &table);
            let mut covered = [0u8; PAGES];
            for b in table.blocks() {
                for page in (b.base / P)..(b.end() / P) {
                    covered[page as usize] += 1;
                }
            }
            for (page, &n) in covered.iter().enumerate() {
                let want = u8::from(set.contains(page as u64 * P));
                assert_eq!(n, want, "round {round}: page {page}");
            }
        }
    }

    #[test]
    fn a_huge_machine_needs_blocks_in_proportion_to_the_log_of_its_size() {
        // 255 GiB starting just above the 2 GiB mark, with a badly aligned start.
        let start = 0x8000_0000 + 0x22_2000;
        let end = 0x3f_ffff_f000; // just below 2^38
        let blocks = carve_one(start, end);
        // At most one block per power of two on the way up and one on the way down.
        assert!(
            blocks.len() <= 2 * (MAX_UNTYPED_BITS - MIN_UNTYPED_BITS) as usize,
            "{}",
            blocks.len()
        );
        let mut set = RegionSet::new();
        set.insert(start, end).unwrap();
        let mut table = UntypedTable::new();
        carve(&set, &mut table);
        assert_exact_partition(&set, &table);
    }

    #[test]
    fn what_does_not_fit_in_the_table_is_counted_not_forgotten() {
        // Many ranges, each starting one page past a gigabyte boundary and ending one page
        // short of the next, so each needs about 34 blocks.
        let mut set = RegionSet::new();
        for i in 0..crate::regions::MAX_REGIONS as u64 {
            let base = 0x8000_0000 + i * (2 << 30);
            set.insert(base + P, base + (1 << 30) - P).unwrap();
        }
        let mut table = UntypedTable::new();
        carve(&set, &mut table);
        assert_eq!(table.blocks().len(), MAX_UNTYPEDS);
        assert!(table.dropped_bytes() > 0);
        assert_exact_partition(&set, &table);
        // The table is refilled, not appended to, when carved again.
        carve(&RegionSet::new(), &mut table);
        assert_eq!(table.blocks().len(), 0);
        assert_eq!(table.dropped_bytes(), 0);
    }

    #[test]
    fn carving_sets_with_huge_addresses_does_not_overflow() {
        let top = !(P - 1); // last page boundary
        let mut set = RegionSet::new();
        set.insert(top - 8 * P, top).unwrap();
        let mut table = UntypedTable::new();
        carve(&set, &mut table);
        assert_exact_partition(&set, &table);
    }

    fn objects_with(blocks: &[(u64, u32)]) -> UntypedObjects {
        let mut t = UntypedTable::new();
        for &(b, n) in blocks {
            t.push(b, n);
        }
        let mut o = UntypedObjects::new();
        assert_eq!(o.load(&t), blocks.len());
        o
    }

    #[test]
    fn alloc_moves_the_watermark_and_aligns_to_the_size() {
        let mut o = objects_with(&[(0x8000_0000, 20)]);
        assert_eq!(o.alloc(0, 12), Ok(0x8000_0000));
        assert_eq!(o.watermark(0), Some(0x1000));
        // A bigger block is aligned up, wasting the gap.
        assert_eq!(o.alloc(0, 16), Ok(0x8001_0000));
        assert_eq!(o.watermark(0), Some(0x2_0000));
        assert_eq!(o.alloc(0, 12), Ok(0x8002_0000));
        assert!(o.invariant_holds());
    }

    #[test]
    fn alloc_never_hands_out_memory_twice_and_refuses_when_full() {
        let mut o = objects_with(&[(0x8000_0000, 14)]); // 16 KiB
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(o.alloc(0, 12).unwrap());
        }
        assert_eq!(seen, [0x8000_0000, 0x8000_1000, 0x8000_2000, 0x8000_3000]);
        assert_eq!(o.alloc(0, 12), Err(RetypeError::NoMemory));
        assert_eq!(o.alloc(0, 14), Err(RetypeError::NoMemory));
        assert_eq!(o.watermark(0), Some(0x4000), "a refusal changes nothing");
    }

    #[test]
    fn a_request_that_is_too_big_is_refused_even_on_an_empty_object() {
        let mut o = objects_with(&[(0x8000_0000, 14)]);
        assert_eq!(o.alloc(0, 15), Err(RetypeError::NoMemory));
        assert_eq!(o.alloc(0, 11), Err(RetypeError::BadSize));
        assert_eq!(o.alloc(0, 39), Err(RetypeError::BadSize));
        assert_eq!(o.alloc(1, 12), Err(RetypeError::NoObject));
        assert_eq!(o.alloc(MAX_UT_OBJECTS, 12), Err(RetypeError::NoObject));
    }

    #[test]
    fn split_makes_a_smaller_object_inside_the_parent() {
        let mut o = objects_with(&[(0x8000_0000, 20)]);
        let (c, base) = o.split(0, 16).unwrap();
        assert_eq!((c, base), (1, 0x8000_0000));
        assert_eq!(o.get(1), Some((0x8000_0000, 16)));
        assert_eq!(o.watermark(0), Some(0x1_0000));
        let (c2, base2) = o.split(0, 16).unwrap();
        assert_eq!((c2, base2), (2, 0x8001_0000));
        // Same size or bigger is not a split.
        assert_eq!(o.split(0, 20), Err(RetypeError::BadSize));
        assert_eq!(o.split(1, 16), Err(RetypeError::BadSize));
        // A child can be split again.
        let (c3, base3) = o.split(1, 12).unwrap();
        assert_eq!((c3, base3), (3, 0x8000_0000));
        assert!(o.invariant_holds());
    }

    #[test]
    fn split_refuses_when_the_object_table_is_full_and_changes_nothing() {
        let mut o = objects_with(&[(0x8000_0000, 30)]);
        for _ in 0..MAX_UT_OBJECTS - 1 {
            o.split(0, 12).unwrap();
        }
        let mark = o.watermark(0);
        assert_eq!(o.split(0, 12), Err(RetypeError::NoMemory));
        assert_eq!(
            o.watermark(0),
            mark,
            "no memory was taken by the failed split"
        );
    }

    #[test]
    fn reset_gives_the_memory_back_and_removes_the_children() {
        let mut o = objects_with(&[(0x8000_0000, 20), (0x9000_0000, 20)]);
        let (c, _) = o.split(0, 16).unwrap();
        o.alloc(1, 12).unwrap();
        o.reset(0);
        assert_eq!(o.watermark(0), Some(0));
        assert_eq!(o.get(c), None, "the child object is gone");
        assert_eq!(o.watermark(1), Some(0x1000), "other objects are untouched");
        assert_eq!(
            o.alloc(0, 12),
            Ok(0x8000_0000),
            "the memory is available again"
        );
        // A block from boot is never removed by a reset of another.
        o.reset(1);
        assert_eq!(o.get(0), Some((0x8000_0000, 20)));
        o.reset(MAX_UT_OBJECTS); // out of range: nothing happens
    }

    #[test]
    fn reset_never_removes_a_block_from_boot_even_one_inside_the_range() {
        // Not something `carve` produces, but the rule must not depend on it.
        let mut o = objects_with(&[(0x8000_0000, 20), (0x8000_0000, 16)]);
        o.reset(0);
        assert_eq!(o.get(1), Some((0x8000_0000, 16)));
    }

    #[test]
    fn a_new_child_reuses_a_freed_object_number() {
        let mut o = objects_with(&[(0x8000_0000, 20)]);
        let (c, _) = o.split(0, 16).unwrap();
        o.reset(0);
        let (c2, base) = o.split(0, 16).unwrap();
        assert_eq!((c, c2, base), (1, 1, 0x8000_0000));
    }

    #[test]
    fn random_allocation_never_overlaps() {
        let mut o = objects_with(&[(0x8000_0000, 24), (0xA000_0000, 22)]);
        let mut rng = XorShift(77);
        let mut got: Vec<(u64, u64)> = Vec::new();
        for _ in 0..2000 {
            let idx = (rng.next() % 2) as usize;
            let bits = 12 + (rng.next() % 6) as u32;
            if let Ok(b) = o.alloc(idx, bits) {
                let r = (b, b + (1u64 << bits));
                assert!(
                    got.iter().all(|&(lo, hi)| r.1 <= lo || r.0 >= hi),
                    "{r:x?} overlaps"
                );
                got.push(r);
            }
            assert!(o.invariant_holds());
        }
        assert!(got.len() > 20);
    }
}
