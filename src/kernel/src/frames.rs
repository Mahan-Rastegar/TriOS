// SPDX-License-Identifier: GPL-3.0-or-later
//! Physical frame allocator for the kernel's own needs: page tables and the address spaces
//! built at boot.
//!
//! A bitmap over 4 KiB frames with statically sized storage (no heap, see ADR-0009).
//! One bit per frame: **1 = free**, 0 = used. Every frame is in exactly one state, which is
//! what `invariant_holds` states and the tests check. With this polarity the state "manages
//! nothing" is all zeros, so the static lives in `.bss` and costs nothing in the image.
//!
//! The allocator manages one *pool*: a bounded slice of RAM picked at boot (`meminit`). It does
//! not manage all of RAM. The rest is recorded as untyped blocks (`untyped`), whose size in
//! memory does not depend on how much RAM there is (ADR-0011). That is why the bitmap can stay
//! small however big the machine is. A pool that does not fit is refused (`TooLarge`), never
//! silently cut.
//!
//! Addresses handled here are **physical addresses** (plain `u64`).

pub const PAGE_SIZE: u64 = 4096;

/// Most frames the pool can hold: 8192 frames, 32 MiB. The bitmap costs `MAX_FRAMES / 8` =
/// 1 KiB of static memory. The boot code picks at most `meminit::POOL_MAX` (16 MiB) plus up to
/// 2 MiB of alignment padding, which is checked at compile time to fit.
pub const MAX_FRAMES: usize = 1 << 13;
const WORDS: usize = MAX_FRAMES / 64;

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum FrameError {
    /// The address is not a multiple of the page size.
    NotAligned,
    /// The address is outside the managed range.
    OutOfRange,
    /// The frame is not currently allocated (double free).
    NotAllocated,
    /// The pool has more than `MAX_FRAMES` frames.
    TooLarge,
}

/// Anything that can hand out physical frames (used by the page-table code).
pub trait FrameSource {
    /// Allocate one frame and return its physical address, or `None` if memory is exhausted.
    fn alloc_frame(&mut self) -> Option<u64>;
    /// Give a frame back. Returns `false` (and changes nothing) if `pa` is not an allocated frame
    /// of this source.
    fn free_frame(&mut self, pa: u64) -> bool;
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
    /// Bit set = frame free. Bits at and beyond `nframes` are always clear.
    bitmap: [u64; WORDS],
}

impl FrameAllocator {
    /// An allocator that manages nothing. Call `init` before use. All fields are zero.
    pub const fn new() -> Self {
        Self {
            base: 0,
            nframes: 0,
            free: 0,
            hint: 0,
            bitmap: [0; WORDS],
        }
    }

    /// Manage the physical range `[base, base + size)`: every whole frame in it becomes free.
    ///
    /// `base` must be page aligned. A range of more than `MAX_FRAMES` frames, or one that runs
    /// past the end of the address space, is an error and leaves the allocator unchanged.
    pub fn init(&mut self, base: u64, size: u64) -> Result<(), FrameError> {
        if base & (PAGE_SIZE - 1) != 0 {
            return Err(FrameError::NotAligned);
        }
        let nframes = size / PAGE_SIZE;
        if nframes > MAX_FRAMES as u64 {
            return Err(FrameError::TooLarge);
        }
        if base.checked_add(nframes * PAGE_SIZE).is_none() {
            return Err(FrameError::OutOfRange);
        }
        let nframes = nframes as usize;
        self.base = base;
        self.nframes = nframes;
        self.free = nframes;
        self.hint = 0;
        self.bitmap = [0; WORDS];
        let whole = nframes / 64;
        for word in &mut self.bitmap[..whole] {
            *word = u64::MAX;
        }
        let rest = nframes % 64;
        if rest != 0 {
            self.bitmap[whole] = (1u64 << rest) - 1;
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
        let last = core::cmp::min(last, self.nframes as u64) as usize;
        for frame in (first as usize)..last {
            if self.is_free_frame(frame) {
                self.mark_used(frame);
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
            if word != 0 {
                let bit = word.trailing_zeros() as usize;
                let frame = w * 64 + bit;
                // Bits at and past `nframes` are always clear, so a set bit is a real frame.
                self.mark_used(frame);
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
        if self.is_free_frame(frame) {
            return Err(FrameError::NotAllocated);
        }
        self.mark_free(frame);
        self.free += 1;
        self.hint = frame / 64;
        Ok(())
    }

    pub fn is_allocated(&self, pa: u64) -> bool {
        match self.frame_index(pa) {
            Ok(frame) => !self.is_free_frame(frame),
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

    /// The allocator invariant, checked by tests and by the in-kernel test build.
    ///
    /// 1. `free` equals the number of set bits.
    /// 2. Every bit beyond the managed frames is clear, so such frames are never allocated.
    pub fn invariant_holds(&self) -> bool {
        let set: usize = self.bitmap.iter().map(|w| w.count_ones() as usize).sum();
        let tail_clear = (self.nframes..MAX_FRAMES).all(|f| !self.is_free_frame(f));
        self.nframes <= MAX_FRAMES && self.free == set && tail_clear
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

    fn is_free_frame(&self, frame: usize) -> bool {
        self.bitmap[frame / 64] & (1 << (frame % 64)) != 0
    }

    fn mark_free(&mut self, frame: usize) {
        self.bitmap[frame / 64] |= 1 << (frame % 64);
    }

    fn mark_used(&mut self, frame: usize) {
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
    fn free_frame(&mut self, pa: u64) -> bool {
        self.free(pa).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::XorShift;
    use std::collections::HashSet;

    const BASE: u64 = 0x8000_0000;

    fn allocator(frames: usize) -> Box<FrameAllocator> {
        let mut a = Box::new(FrameAllocator::new());
        a.init(BASE, frames as u64 * PAGE_SIZE).unwrap();
        a
    }

    #[test]
    fn a_new_allocator_has_nothing_to_give_and_is_all_zeros() {
        let mut a = FrameAllocator::new();
        assert_eq!(a.alloc(), None);
        assert_eq!(a.total_frames(), 0);
        assert!(a.invariant_holds());
        // All zeros means a zero-initialised static (`.bss`) is a valid empty allocator.
        assert!(a.bitmap.iter().all(|&w| w == 0));
        assert_eq!((a.base, a.nframes, a.free, a.hint), (0, 0, 0, 0));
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
    fn init_with_nothing_manages_nothing() {
        let mut a = Box::new(FrameAllocator::new());
        a.init(BASE, 0).unwrap();
        assert_eq!(a.alloc(), None);
        a.init(BASE, PAGE_SIZE - 1).unwrap();
        assert_eq!(a.total_frames(), 0);
        assert!(a.invariant_holds());
    }

    #[test]
    fn init_takes_the_largest_pool_and_refuses_a_bigger_one_without_changing_anything() {
        let mut a = Box::new(FrameAllocator::new());
        a.init(BASE, MAX_FRAMES as u64 * PAGE_SIZE).unwrap();
        assert_eq!(a.total_frames(), MAX_FRAMES);
        assert_eq!(a.free_count(), MAX_FRAMES);
        assert!(a.invariant_holds());
        let first = a.alloc().unwrap();

        // One frame too many is an error, not a silent cut, and the pool is untouched.
        let too_big = (MAX_FRAMES as u64 + 1) * PAGE_SIZE;
        assert_eq!(a.init(BASE, too_big), Err(FrameError::TooLarge));
        assert_eq!(a.init(BASE, u64::MAX), Err(FrameError::TooLarge));
        assert_eq!(a.total_frames(), MAX_FRAMES);
        assert_eq!(a.free_count(), MAX_FRAMES - 1);
        assert!(a.is_allocated(first));
        assert!(a.invariant_holds());
    }

    #[test]
    fn init_refuses_a_range_that_wraps_the_address_space() {
        let mut a = Box::new(FrameAllocator::new());
        let top = 0u64.wrapping_sub(PAGE_SIZE); // last page of the address space
        assert_eq!(a.init(top, 2 * PAGE_SIZE), Err(FrameError::OutOfRange));
        // The end of the last page is 2^64, which `range()` could not return: refused too.
        assert_eq!(a.init(top, PAGE_SIZE), Err(FrameError::OutOfRange));
        assert_eq!(a.total_frames(), 0);
        // The page before it is fine.
        a.init(top - PAGE_SIZE, PAGE_SIZE).unwrap();
        assert_eq!(a.alloc(), Some(top - PAGE_SIZE));
        assert_eq!(a.range(), (top - PAGE_SIZE, top));
    }

    #[test]
    fn pools_around_a_word_boundary_work() {
        for frames in [
            1usize,
            63,
            64,
            65,
            127,
            128,
            129,
            MAX_FRAMES - 1,
            MAX_FRAMES,
        ] {
            let mut a = allocator(frames);
            assert!(a.invariant_holds(), "{frames} frames");
            let mut seen = HashSet::new();
            while let Some(pa) = a.alloc() {
                assert!(seen.insert(pa), "{frames} frames: {pa:#x} twice");
            }
            assert_eq!(seen.len(), frames);
            assert_eq!(a.alloc(), None);
            assert!(a.invariant_holds(), "{frames} frames");
        }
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

    #[test]
    fn reserve_with_huge_bounds_does_not_overflow() {
        let mut a = allocator(8);
        a.reserve(0, u64::MAX);
        assert_eq!(a.free_count(), 0);
        assert!(a.invariant_holds());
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
