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
//! Nothing in the kernel touches this memory. The table is what a later phase hands to the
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
}
