// SPDX-License-Identifier: GPL-3.0-or-later
//! Physical address ranges: the boot-time record of which RAM is free.
//!
//! seL4 keeps its free memory as a short array of regions (`ndks_boot.freemem`), cuts the
//! kernel image, the device tree and its own boot objects out of them, and hands what is left
//! to the first user task. TriOS does the same (ADR-0011). The size of the record depends on
//! how fragmented memory is, never on how much of it there is, so static storage is enough
//! for any amount of RAM.
//!
//! Everything here is in whole pages and has no `unsafe`, so it can be tested on the host.

use crate::frames::PAGE_SIZE;

/// Most ranges a [`RegionSet`] can hold. A machine has a handful of RAM banks, and each thing
/// cut out of them (firmware, kernel image, device tree, reserved areas) can split one range
/// in two.
pub const MAX_REGIONS: usize = 32;

/// A range of physical addresses `[start, end)`.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}

impl Range {
    pub const EMPTY: Range = Range { start: 0, end: 0 };

    pub const fn len(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    pub const fn contains(&self, addr: u64) -> bool {
        self.start <= addr && addr < self.end
    }

    /// True if the two ranges have at least one address in common.
    pub const fn overlaps(&self, other: &Range) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// The pages that lie wholly inside `[start, end)` (start rounded up, end rounded down), or
/// `None` if there are none. Use this for memory the kernel may use.
pub fn pages_within(start: u64, end: u64) -> Option<Range> {
    let s = start.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
    let e = end & !(PAGE_SIZE - 1);
    (s < e).then_some(Range { start: s, end: e })
}

/// The pages that overlap `[start, end)` (start rounded down, end rounded up), or `None` if the
/// range is empty or the rounding overflows. Use this for memory the kernel must not touch.
pub fn pages_covering(start: u64, end: u64) -> Option<Range> {
    if start >= end {
        return None;
    }
    let s = start & !(PAGE_SIZE - 1);
    let e = end.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
    Some(Range { start: s, end: e })
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum RegionError {
    /// The change would need more than [`MAX_REGIONS`] ranges. The set is unchanged.
    Full,
    /// An end is not page aligned, or `start` is above `end`. The set is unchanged.
    Invalid,
}

/// A set of page-aligned ranges, kept sorted, disjoint and merged: no two ranges overlap or
/// touch, and none is empty.
#[derive(Clone)]
pub struct RegionSet {
    ranges: [Range; MAX_REGIONS],
    len: usize,
}

impl RegionSet {
    pub const fn new() -> Self {
        Self {
            ranges: [Range::EMPTY; MAX_REGIONS],
            len: 0,
        }
    }

    /// The ranges, lowest address first.
    pub fn ranges(&self) -> &[Range] {
        &self.ranges[..self.len]
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of bytes in all ranges together.
    pub fn total(&self) -> u64 {
        self.ranges().iter().map(Range::len).sum()
    }

    pub fn contains(&self, addr: u64) -> bool {
        self.ranges().iter().any(|r| r.contains(addr))
    }

    fn check(start: u64, end: u64) -> Result<(), RegionError> {
        if start > end || (start | end) & (PAGE_SIZE - 1) != 0 {
            return Err(RegionError::Invalid);
        }
        Ok(())
    }

    /// Add `[start, end)`. Ranges that overlap or touch it are merged into one.
    pub fn insert(&mut self, start: u64, end: u64) -> Result<(), RegionError> {
        Self::check(start, end)?;
        if start == end {
            return Ok(());
        }
        let mut out = [Range::EMPTY; MAX_REGIONS + 1];
        let mut n = 0;
        let (mut lo, mut hi) = (start, end);
        let mut placed = false;
        for r in self.ranges() {
            if r.end < start {
                out[n] = *r;
                n += 1;
            } else if r.start > end {
                if !placed {
                    out[n] = Range { start: lo, end: hi };
                    n += 1;
                    placed = true;
                }
                out[n] = *r;
                n += 1;
            } else {
                lo = lo.min(r.start);
                hi = hi.max(r.end);
            }
        }
        if !placed {
            out[n] = Range { start: lo, end: hi };
            n += 1;
        }
        self.commit(&out[..n])
    }

    /// Remove `[start, end)` from wherever it overlaps the set. A range that contains it is
    /// split in two; addresses that are not in the set are ignored.
    pub fn remove(&mut self, start: u64, end: u64) -> Result<(), RegionError> {
        Self::check(start, end)?;
        if start == end {
            return Ok(());
        }
        let mut out = [Range::EMPTY; MAX_REGIONS + 1];
        let mut n = 0;
        for r in self.ranges() {
            if r.end <= start || r.start >= end {
                out[n] = *r;
                n += 1;
                continue;
            }
            if r.start < start {
                out[n] = Range {
                    start: r.start,
                    end: start,
                };
                n += 1;
            }
            if r.end > end {
                out[n] = Range {
                    start: end,
                    end: r.end,
                };
                n += 1;
            }
        }
        self.commit(&out[..n])
    }

    fn commit(&mut self, new: &[Range]) -> Result<(), RegionError> {
        if new.len() > MAX_REGIONS {
            return Err(RegionError::Full);
        }
        self.ranges[..new.len()].copy_from_slice(new);
        self.len = new.len();
        Ok(())
    }

    /// The set's invariant, checked by tests: sorted, disjoint, not touching, page aligned,
    /// no empty range.
    pub fn invariant_holds(&self) -> bool {
        let r = self.ranges();
        r.iter()
            .all(|x| x.start < x.end && (x.start | x.end) & (PAGE_SIZE - 1) == 0)
            && r.windows(2).all(|w| w[0].end < w[1].start)
    }
}

impl Default for RegionSet {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::XorShift;

    const P: u64 = PAGE_SIZE;

    fn set(ranges: &[(u64, u64)]) -> RegionSet {
        let mut s = RegionSet::new();
        for &(a, b) in ranges {
            s.insert(a * P, b * P).unwrap();
        }
        s
    }

    fn pages(s: &RegionSet) -> Vec<(u64, u64)> {
        s.ranges()
            .iter()
            .map(|r| (r.start / P, r.end / P))
            .collect()
    }

    #[test]
    fn a_new_set_is_empty() {
        let s = RegionSet::new();
        assert!(s.is_empty());
        assert_eq!(s.total(), 0);
        assert!(s.invariant_holds());
    }

    #[test]
    fn insert_keeps_ranges_sorted_and_merges_overlapping_and_touching_ones() {
        let mut s = set(&[(10, 20), (30, 40), (1, 5)]);
        assert_eq!(pages(&s), [(1, 5), (10, 20), (30, 40)]);
        s.insert(5 * P, 10 * P).unwrap(); // touches both neighbours
        assert_eq!(pages(&s), [(1, 20), (30, 40)]);
        s.insert(15 * P, 35 * P).unwrap(); // overlaps both
        assert_eq!(pages(&s), [(1, 40)]);
        s.insert(2 * P, 3 * P).unwrap(); // already inside
        assert_eq!(pages(&s), [(1, 40)]);
        assert_eq!(s.total(), 39 * P);
        assert!(s.invariant_holds());
    }

    #[test]
    fn remove_trims_splits_and_drops() {
        let mut s = set(&[(0, 100)]);
        s.remove(10 * P, 20 * P).unwrap();
        assert_eq!(pages(&s), [(0, 10), (20, 100)]);
        s.remove(0, 5 * P).unwrap();
        assert_eq!(pages(&s), [(5, 10), (20, 100)]);
        s.remove(90 * P, 200 * P).unwrap();
        assert_eq!(pages(&s), [(5, 10), (20, 90)]);
        s.remove(8 * P, 25 * P).unwrap(); // trims one range and the start of the next
        assert_eq!(pages(&s), [(5, 8), (25, 90)]);
        s.remove(0, 1000 * P).unwrap();
        assert!(s.is_empty());
    }

    #[test]
    fn removing_what_is_not_there_changes_nothing() {
        let mut s = set(&[(10, 20)]);
        s.remove(0, 10 * P).unwrap();
        s.remove(20 * P, 30 * P).unwrap();
        s.remove(15 * P, 15 * P).unwrap();
        assert_eq!(pages(&s), [(10, 20)]);
    }

    #[test]
    fn unaligned_or_inverted_ranges_are_refused_and_change_nothing() {
        let mut s = set(&[(10, 20)]);
        assert_eq!(s.insert(1, P), Err(RegionError::Invalid));
        assert_eq!(s.insert(P, P + 1), Err(RegionError::Invalid));
        assert_eq!(s.insert(2 * P, P), Err(RegionError::Invalid));
        assert_eq!(s.remove(1, P), Err(RegionError::Invalid));
        assert_eq!(pages(&s), [(10, 20)]);
        s.insert(P, P).unwrap(); // empty: a no-op
        assert_eq!(pages(&s), [(10, 20)]);
    }

    #[test]
    fn a_full_set_refuses_changes_that_need_another_slot_and_stays_intact() {
        // MAX_REGIONS ranges of three pages each, with a gap of five pages between them.
        let mut s = RegionSet::new();
        for i in 0..MAX_REGIONS as u64 {
            s.insert(i * 8 * P, (i * 8 + 3) * P).unwrap();
        }
        let before = pages(&s);
        assert_eq!(s.insert(1000 * P, 1001 * P), Err(RegionError::Full));
        // Cutting out the middle page of range 0 would split it, which needs a slot.
        assert_eq!(s.remove(P, 2 * P), Err(RegionError::Full));
        assert_eq!(pages(&s), before);
        // Changes that do not need a slot still work.
        s.insert(3 * P, 4 * P).unwrap(); // extends range 0
        s.remove(0, P).unwrap(); // trims range 0
        s.remove(8 * P, 11 * P).unwrap(); // drops range 1
        assert_eq!(s.ranges().len(), MAX_REGIONS - 1);
        assert!(s.invariant_holds());
    }

    #[test]
    fn rounding_helpers() {
        assert_eq!(
            pages_within(P + 1, 5 * P + 7),
            Some(Range {
                start: 2 * P,
                end: 5 * P
            })
        );
        assert_eq!(pages_within(P + 1, 2 * P - 1), None);
        assert_eq!(pages_within(u64::MAX - 3, u64::MAX), None);
        assert_eq!(
            pages_covering(P + 1, 5 * P + 7),
            Some(Range {
                start: P,
                end: 6 * P
            })
        );
        assert_eq!(pages_covering(5, 5), None);
        assert_eq!(
            pages_covering(u64::MAX - 3, u64::MAX),
            None,
            "end rounds past 2^64"
        );
    }

    /// Insert and remove random page ranges and compare with one flag per page.
    #[test]
    fn random_operations_match_a_page_model() {
        const PAGES: usize = 300;
        let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
        let mut s = RegionSet::new();
        let mut model = [false; PAGES];
        let mut full_seen = 0;
        for step in 0..20_000 {
            // Short ranges, so the set becomes fragmented enough to reach its capacity.
            let a = (rng.next() % PAGES as u64) as usize;
            let len = 1 + (rng.next() % 3) as usize;
            let b = (a + len).min(PAGES);
            let before = s.clone();
            let insert = rng.below(2) == 0;
            let r = if insert {
                s.insert(a as u64 * P, b as u64 * P)
            } else {
                s.remove(a as u64 * P, b as u64 * P)
            };
            match r {
                Ok(()) => model[a..b].fill(insert),
                Err(RegionError::Full) => {
                    full_seen += 1;
                    assert_eq!(
                        s.ranges(),
                        before.ranges(),
                        "step {step}: Full must not change the set"
                    );
                }
                Err(e) => panic!("step {step}: {e:?}"),
            }
            assert!(s.invariant_holds(), "step {step}");
            for (i, &want) in model.iter().enumerate() {
                assert_eq!(s.contains(i as u64 * P), want, "step {step}, page {i}");
            }
            assert_eq!(s.total(), model.iter().filter(|&&x| x).count() as u64 * P);
        }
        // Keep the test honest: the capacity limit was reached, so that path was exercised.
        assert!(
            full_seen > 0,
            "the random walk never hit the capacity limit"
        );
    }
}
