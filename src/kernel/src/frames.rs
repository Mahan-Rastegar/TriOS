// SPDX-License-Identifier: GPL-3.0-or-later
//! Physical frame allocator.
//!
//! A bitmap over 4 KiB frames with statically sized storage (no heap, see ADR-0009).
//! One bit per frame: 1 = used, 0 = free. Every frame is in exactly one state, which
//! is what `invariant_holds` states and the tests check.
//!
//! Addresses handled here are **physical addresses** (plain `u64`).

pub const PAGE_SIZE: u64 = 4096;

/// Largest amount of RAM the allocator can manage: 1 GiB (2^18 frames). The bitmap costs
/// `MAX_FRAMES / 8` = 32 KiB of static memory; raise the constant for machines with more RAM.
pub const MAX_FRAMES: usize = 1 << 18;
const WORDS: usize = MAX_FRAMES / 64;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum FrameError {
    /// The address is not a multiple of the page size.
    NotAligned,
    /// The address is outside the managed range.
    OutOfRange,
    /// The frame is not currently allocated (double free).
    NotAllocated,
}

/// Anything that can hand out physical frames (used by the page-table code).
pub trait FrameSource {
    /// Allocate one frame and return its physical address, or `None` if memory is exhausted.
    fn alloc_frame(&mut self) -> Option<u64>;
}

pub struct FrameAllocator {
    /// Physical address of frame 0.
    base: u64,
    /// Number of frames managed (frames `0..nframes`).
    nframes: usize,
    /// Number of free frames.
    free: usize,
    /// Word of the bitmap where the next search starts.
    hint: usize,
    bitmap: [u64; WORDS],
}

impl FrameAllocator {
    /// An allocator that manages nothing (every frame "used"). Call `init` before use.
    pub const fn new() -> Self {
        Self {
            base: 0,
            nframes: 0,
            free: 0,
            hint: 0,
            bitmap: [u64::MAX; WORDS],
        }
    }

    /// Manage the physical range `[base, base + size)`: every whole frame in it becomes free.
    ///
    /// `base` must be page aligned. Ranges larger than `MAX_FRAMES` frames are truncated.
    pub fn init(&mut self, base: u64, size: u64) -> Result<(), FrameError> {
        if base & (PAGE_SIZE - 1) != 0 {
            return Err(FrameError::NotAligned);
        }
        let nframes = core::cmp::min((size / PAGE_SIZE) as usize, MAX_FRAMES);
        self.base = base;
        self.nframes = nframes;
        self.free = nframes;
        self.hint = 0;
        // Frames beyond the managed range stay marked used so they are never handed out.
        self.bitmap = [u64::MAX; WORDS];
        for frame in 0..nframes {
            self.clear(frame);
        }
        Ok(())
    }

    /// Mark every frame that overlaps `[start, end)` as used (kernel image, firmware, ...).
    /// Parts outside the managed range are ignored; frames already used stay used.
    pub fn reserve(&mut self, start: u64, end: u64) {
        if end <= start || self.nframes == 0 {
            return;
        }
        let first = start.saturating_sub(self.base) / PAGE_SIZE;
        let last = (end.saturating_sub(self.base)).div_ceil(PAGE_SIZE);
        let last = core::cmp::min(last as usize, self.nframes);
        for frame in (first as usize)..last {
            if !self.is_set(frame) {
                self.set(frame);
                self.free -= 1;
            }
        }
    }

    /// Allocate one frame; returns its physical address.
    pub fn alloc(&mut self) -> Option<u64> {
        if self.free == 0 {
            return None;
        }
        let words = self.nframes.div_ceil(64);
        for step in 0..words {
            let w = (self.hint + step) % words;
            let word = self.bitmap[w];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let frame = w * 64 + bit;
                // Bits past `nframes` are always set, so a zero bit is a real frame.
                self.set(frame);
                self.free -= 1;
                self.hint = w;
                return Some(self.base + frame as u64 * PAGE_SIZE);
            }
        }
        None
    }

    /// Return a frame to the allocator.
    pub fn free(&mut self, pa: u64) -> Result<(), FrameError> {
        let frame = self.frame_index(pa)?;
        if !self.is_set(frame) {
            return Err(FrameError::NotAllocated);
        }
        self.clear(frame);
        self.free += 1;
        self.hint = frame / 64;
        Ok(())
    }

    pub fn is_allocated(&self, pa: u64) -> bool {
        match self.frame_index(pa) {
            Ok(frame) => self.is_set(frame),
            Err(_) => false,
        }
    }

    pub fn free_count(&self) -> usize {
        self.free
    }

    pub fn total_frames(&self) -> usize {
        self.nframes
    }

    /// Physical address range managed: `[base, base + total * PAGE_SIZE)`.
    pub fn range(&self) -> (u64, u64) {
        (self.base, self.base + self.nframes as u64 * PAGE_SIZE)
    }

    /// The allocator invariant, checked by tests.
    ///
    /// 1. `free` equals the number of clear bits among the managed frames.
    /// 2. Every bit beyond the managed frames is set, so such frames are never allocated.
    pub fn invariant_holds(&self) -> bool {
        let clear = (0..self.nframes).filter(|&f| !self.is_set(f)).count();
        let tail_all_set = (self.nframes..MAX_FRAMES).all(|f| self.is_set(f));
        self.free == clear && tail_all_set
    }

    fn frame_index(&self, pa: u64) -> Result<usize, FrameError> {
        if pa & (PAGE_SIZE - 1) != 0 {
            return Err(FrameError::NotAligned);
        }
        if pa < self.base {
            return Err(FrameError::OutOfRange);
        }
        let frame = ((pa - self.base) / PAGE_SIZE) as usize;
        if frame >= self.nframes {
            return Err(FrameError::OutOfRange);
        }
        Ok(frame)
    }

    fn is_set(&self, frame: usize) -> bool {
        self.bitmap[frame / 64] & (1 << (frame % 64)) != 0
    }

    fn set(&mut self, frame: usize) {
        self.bitmap[frame / 64] |= 1 << (frame % 64);
    }

    fn clear(&mut self, frame: usize) {
        self.bitmap[frame / 64] &= !(1 << (frame % 64));
    }
}

impl Default for FrameAllocator {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameSource for FrameAllocator {
    fn alloc_frame(&mut self) -> Option<u64> {
        self.alloc()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const BASE: u64 = 0x8000_0000;

    fn allocator(frames: usize) -> Box<FrameAllocator> {
        let mut a = Box::new(FrameAllocator::new());
        a.init(BASE, frames as u64 * PAGE_SIZE).unwrap();
        a
    }

    #[test]
    fn a_new_allocator_has_nothing_to_give() {
        let mut a = FrameAllocator::new();
        assert_eq!(a.alloc(), None);
        assert_eq!(a.total_frames(), 0);
    }

    #[test]
    fn init_makes_every_whole_frame_free() {
        let a = allocator(100);
        assert_eq!(a.total_frames(), 100);
        assert_eq!(a.free_count(), 100);
        assert_eq!(a.range(), (BASE, BASE + 100 * PAGE_SIZE));
        assert!(a.invariant_holds());
    }

    #[test]
    fn init_ignores_a_partial_last_frame_and_rejects_an_unaligned_base() {
        let mut a = Box::new(FrameAllocator::new());
        a.init(BASE, 10 * PAGE_SIZE + 123).unwrap();
        assert_eq!(a.total_frames(), 10);
        assert_eq!(a.init(BASE + 1, PAGE_SIZE), Err(FrameError::NotAligned));
    }

    #[test]
    fn init_truncates_to_the_maximum() {
        let mut a = Box::new(FrameAllocator::new());
        a.init(BASE, (MAX_FRAMES as u64 + 5) * PAGE_SIZE).unwrap();
        assert_eq!(a.total_frames(), MAX_FRAMES);
        assert!(a.invariant_holds());
    }

    #[test]
    fn alloc_returns_distinct_aligned_frames_inside_the_range_until_exhausted() {
        let mut a = allocator(130); // not a multiple of 64 on purpose
        let mut seen = HashSet::new();
        while let Some(pa) = a.alloc() {
            assert_eq!(pa % PAGE_SIZE, 0);
            assert!((BASE..BASE + 130 * PAGE_SIZE).contains(&pa));
            assert!(seen.insert(pa), "frame {pa:#x} handed out twice");
        }
        assert_eq!(seen.len(), 130);
        assert_eq!(a.free_count(), 0);
        assert!(a.invariant_holds());
    }

    #[test]
    fn free_makes_a_frame_available_again() {
        let mut a = allocator(4);
        let frames: Vec<u64> = (0..4).map(|_| a.alloc().unwrap()).collect();
        assert_eq!(a.alloc(), None);
        a.free(frames[2]).unwrap();
        assert!(!a.is_allocated(frames[2]));
        assert_eq!(a.alloc(), Some(frames[2]));
    }

    #[test]
    fn bad_frees_are_rejected_and_change_nothing() {
        let mut a = allocator(4);
        let f = a.alloc().unwrap();
        assert_eq!(a.free(f + 1), Err(FrameError::NotAligned));
        assert_eq!(a.free(BASE - PAGE_SIZE), Err(FrameError::OutOfRange));
        assert_eq!(a.free(BASE + 4 * PAGE_SIZE), Err(FrameError::OutOfRange));
        assert_eq!(a.free(f + PAGE_SIZE), Err(FrameError::NotAllocated));
        a.free(f).unwrap();
        assert_eq!(a.free(f), Err(FrameError::NotAllocated), "double free");
        assert_eq!(a.free_count(), 4);
        assert!(a.invariant_holds());
    }

    #[test]
    fn reserve_removes_frames_from_circulation() {
        let mut a = allocator(16);
        a.reserve(BASE, BASE + 3 * PAGE_SIZE + 1); // touches 4 frames
        assert_eq!(a.free_count(), 12);
        assert!(a.is_allocated(BASE + 3 * PAGE_SIZE));
        let first = a.alloc().unwrap();
        assert_eq!(first, BASE + 4 * PAGE_SIZE);
        // Reserving again, or partly outside the range, changes nothing more than needed.
        a.reserve(BASE, BASE + 2 * PAGE_SIZE);
        a.reserve(BASE + 15 * PAGE_SIZE, BASE + 100 * PAGE_SIZE);
        assert_eq!(a.free_count(), 10);
        assert!(a.invariant_holds());
    }

    #[test]
    fn reserve_before_the_range_or_empty_does_nothing() {
        let mut a = allocator(8);
        a.reserve(0, BASE);
        a.reserve(BASE + PAGE_SIZE, BASE + PAGE_SIZE);
        assert_eq!(a.free_count(), 8);
    }

    /// Small deterministic generator so the randomized test is reproducible.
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
    fn ten_thousand_random_operations_match_a_simple_model() {
        let mut rng = XorShift(0x1234_5678_9abc_def1);
        let mut a = allocator(300);
        let mut model: HashSet<u64> = HashSet::new();
        for step in 0..10_000 {
            match rng.next() % 3 {
                0 | 1 => match a.alloc() {
                    Some(pa) => assert!(model.insert(pa), "step {step}: {pa:#x} already in use"),
                    None => assert_eq!(model.len(), 300, "step {step}: spurious exhaustion"),
                },
                _ => {
                    if let Some(&pa) = model
                        .iter()
                        .nth((rng.next() % 64) as usize % model.len().max(1))
                    {
                        model.remove(&pa);
                        a.free(pa).unwrap();
                    }
                }
            }
            assert_eq!(a.free_count(), 300 - model.len(), "step {step}");
            if step % 500 == 0 {
                assert!(a.invariant_holds(), "step {step}");
            }
        }
        assert!(a.invariant_holds());
        for pa in &model {
            assert!(a.is_allocated(*pa));
        }
    }
}
