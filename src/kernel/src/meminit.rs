// SPDX-License-Identifier: GPL-3.0-or-later
//! Boot-time memory plan: from what the firmware says to what the kernel does with each page.
//!
//! This is the way seL4 starts up (`init_freemem`, then `create_untypeds`) written as pure
//! functions, so it can be tested on the host with any amount of RAM (ADR-0011):
//!
//! 1. The RAM banks come from the device tree: every `memory` node and every `reg` entry, not
//!    only the first.
//! 2. What the kernel must not use is cut out: the firmware and the kernel image (everything
//!    from the start of the kernel's bank to the end of the image), the device tree blob, every
//!    range the tree reserves, RAM above what Sv39 can identity-map, and RAM that falls in the
//!    user window (`aspace`).
//! 3. A small *pool* is taken from the lowest free range that is big enough. The frame
//!    allocator manages only the pool, and the kernel takes its page tables from it.
//! 4. Everything that is left is cut into power-of-two untyped blocks (`untyped`).
//!
//! Nothing is dropped silently. Each thing that had to be ignored is counted in
//! [`Diagnostics`], and the boot code prints it. Every size involved is fixed at compile time,
//! so the code uses the same static memory on a 128 MiB machine and on a 64 GiB one.
//!
//! No `unsafe` here: the unsafe part (reading the blob, printing) is in `ffi`.

use crate::aspace::{USER_BASE, USER_LIMIT};
use crate::dtb::{DtbError, DtbMemory, MemRegion};
use crate::frames::{MAX_FRAMES, PAGE_SIZE};
use crate::regions::{pages_covering, pages_within, Range, RegionError, RegionSet};
use crate::sv39::IDENTITY_LIMIT;
use crate::untyped::{carve, UntypedTable, MAX_UNTYPED_BITS, MIN_UNTYPED_BITS};

/// Used when the firmware gives no usable device tree: QEMU `virt` default RAM.
pub const FALLBACK_REGION: MemRegion = MemRegion {
    base: 0x8000_0000,
    size: 128 << 20,
};

/// The pool is a quarter of usable RAM, but at least this much (1 MiB, 256 frames)...
pub const POOL_MIN: u64 = 1 << 20;
/// ...and at most this much (16 MiB). The kernel needs a few hundred KiB at boot. The rest of
/// RAM is untyped memory, for user space to use.
pub const POOL_MAX: u64 = 16 << 20;
/// The end of the pool is rounded up to this, so the untyped memory after it starts well aligned
/// and its first blocks are big.
const POOL_ALIGN: u64 = 2 << 20;

// The biggest pool (`POOL_MAX` plus the rounding) must fit the frame bitmap.
const _: () = assert!(POOL_MAX + POOL_ALIGN <= MAX_FRAMES as u64 * PAGE_SIZE);
// Untyped blocks are limited to what Sv39 can identity-map.
const _: () = assert!(1u64 << MAX_UNTYPED_BITS == IDENTITY_LIMIT);

/// The user window: kernel page tables must leave it empty, so RAM there is not usable.
const USER_WINDOW: Range = Range {
    start: USER_BASE,
    end: USER_LIMIT,
};

/// Where the RAM description came from.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Source {
    Dtb,
    /// No DTB pointer, or it could not be used. The caller must say so loudly.
    Fallback(FallbackReason),
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum FallbackReason {
    NoDtb,
    BadDtb(DtbError),
}

/// The memory map to plan from: the device tree's, or the one-bank guess if there is none.
///
/// `blob` is what `ffi::dtb_slice` found: no pointer (`Ok(None)`), a blob, or an error in the
/// pointer or the header.
pub fn memory_map(blob: Result<Option<&[u8]>, DtbError>) -> (DtbMemory, Source) {
    let reason = match blob {
        Ok(Some(bytes)) => match crate::dtb::parse_memory_map(bytes) {
            Ok(map) => return (map, Source::Dtb),
            Err(e) => FallbackReason::BadDtb(e),
        },
        Ok(None) => FallbackReason::NoDtb,
        Err(e) => FallbackReason::BadDtb(e),
    };
    let mut map = DtbMemory::empty();
    map.add_ram(FALLBACK_REGION.base, FALLBACK_REGION.size);
    (map, Source::Fallback(reason))
}

/// What had to be ignored while planning. All zero on a machine the plan fits exactly.
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
pub struct Diagnostics {
    /// RAM ranges in the tree beyond the number the device-tree reader keeps.
    pub ram_ranges_ignored: usize,
    /// Reserved ranges in the tree beyond the number the reader keeps.
    pub reserved_ranges_ignored: usize,
    /// RAM entries that run past the end of the address space or hold no whole page.
    pub ram_entries_invalid: usize,
    /// Reserved entries that run past the end of the address space. They are taken to reserve
    /// everything from their start upwards.
    pub reserved_entries_wrapping: usize,
    /// Bytes of RAM at or above `IDENTITY_LIMIT`, which the kernel cannot reach.
    pub above_identity_bytes: u64,
    /// Bytes of RAM inside the user window, which the kernel map has to leave empty.
    pub in_user_window_bytes: u64,
}

impl Diagnostics {
    pub const fn new() -> Self {
        Self {
            ram_ranges_ignored: 0,
            reserved_ranges_ignored: 0,
            ram_entries_invalid: 0,
            reserved_entries_wrapping: 0,
            above_identity_bytes: 0,
            in_user_window_bytes: 0,
        }
    }

    pub fn is_clean(&self) -> bool {
        *self == Self::new()
    }
}

/// The result of planning: what each page of RAM is for.
pub struct MemoryPlan {
    /// RAM the kernel can address: the banks cut to Sv39's reach and without the user window.
    pub banks: RegionSet,
    /// From the start of the bank the kernel is in to the end of the kernel image: firmware,
    /// then the kernel. Never used, never mapped.
    pub firmware_and_kernel: Range,
    /// RAM that is free for use: `banks` without `firmware_and_kernel`, the device tree and
    /// the reserved ranges. The kernel maps all of it, read-write and never executable.
    pub usable: RegionSet,
    /// The kernel's frame pool, inside `usable`.
    pub pool: Range,
    /// `usable` without `pool`: the memory that becomes untyped blocks.
    pub free: RegionSet,
    /// `free` cut into blocks.
    pub untyped: UntypedTable,
    pub diag: Diagnostics,
}

impl MemoryPlan {
    /// An empty plan; all zeros, so a static of this type is placed in `.bss`.
    pub const fn new() -> Self {
        Self {
            banks: RegionSet::new(),
            firmware_and_kernel: Range::EMPTY,
            usable: RegionSet::new(),
            pool: Range::EMPTY,
            free: RegionSet::new(),
            untyped: UntypedTable::new(),
            diag: Diagnostics::new(),
        }
    }
}

impl Default for MemoryPlan {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum PlanError {
    /// The kernel image range is empty or wraps around the address space.
    BadImage,
    /// The kernel image is not inside one RAM bank the kernel can address.
    KernelOutsideRam,
    /// No free range is big enough for the frame pool (`POOL_MIN`).
    NoMemory,
    /// A fixed-size table is full (`Full`), or a range was malformed (`Invalid`, a bug).
    Regions(RegionError),
}

impl From<RegionError> for PlanError {
    fn from(e: RegionError) -> Self {
        PlanError::Regions(e)
    }
}

/// The pages of a reserved range that the plan has to keep clear, or `None` if it holds nothing
/// below `IDENTITY_LIMIT` (the only memory the plan knows about). Rounds outward: a partly
/// reserved page is reserved. An entry that runs past the end of the address space reserves
/// everything above its start, and is counted.
fn reserved_pages(base: u64, size: u64, diag: &mut Diagnostics) -> Option<Range> {
    if size == 0 {
        return None;
    }
    let end = base.checked_add(size).unwrap_or_else(|| {
        diag.reserved_entries_wrapping += 1;
        u64::MAX
    });
    if base >= IDENTITY_LIMIT {
        return None;
    }
    pages_covering(base, end.min(IDENTITY_LIMIT))
}

/// Add the part of the device tree's RAM range `r` that the kernel can use to `banks`.
fn add_bank(banks: &mut RegionSet, r: MemRegion, diag: &mut Diagnostics) -> Result<(), PlanError> {
    let pages = r
        .base
        .checked_add(r.size)
        .and_then(|end| pages_within(r.base, end));
    let Some(pages) = pages else {
        diag.ram_entries_invalid += 1;
        return Ok(());
    };
    // Above what Sv39 can identity-map.
    let reach = pages.end.min(IDENTITY_LIMIT);
    diag.above_identity_bytes += pages.end - pages.end.min(pages.start.max(IDENTITY_LIMIT));
    if pages.start >= reach {
        return Ok(());
    }
    // In the user window.
    let in_window = reach
        .min(USER_WINDOW.end)
        .saturating_sub(pages.start.max(USER_WINDOW.start));
    diag.in_user_window_bytes += in_window;
    let below = Range {
        start: pages.start,
        end: reach.min(USER_WINDOW.start),
    };
    let above = Range {
        start: pages.start.max(USER_WINDOW.end),
        end: reach,
    };
    for part in [below, above] {
        if !part.is_empty() {
            banks.insert(part.start, part.end)?;
        }
    }
    Ok(())
}

/// Pick the pool: from the lowest free range that can hold the wanted size, or from the largest
/// range if none can. It starts at the start of its range and ends on a 2 MiB boundary (or at
/// the end of the range).
fn choose_pool(usable: &RegionSet) -> Result<Range, PlanError> {
    let wanted = (usable.total() / 4).clamp(POOL_MIN, POOL_MAX) & !(PAGE_SIZE - 1);
    let ranges = usable.ranges();
    let mut chosen = ranges.iter().find(|r| r.len() >= wanted);
    if chosen.is_none() {
        for r in ranges {
            if chosen.is_none_or(|c| r.len() > c.len()) {
                chosen = Some(r);
            }
        }
    }
    let host = *chosen.ok_or(PlanError::NoMemory)?;
    if host.len() < POOL_MIN {
        return Err(PlanError::NoMemory);
    }
    let take = wanted.min(host.len());
    let end = (host.start + take)
        .next_multiple_of(POOL_ALIGN)
        .min(host.end);
    Ok(Range {
        start: host.start,
        end,
    })
}

fn build(
    mem: &DtbMemory,
    kernel: Range,
    dtb: Option<Range>,
    out: &mut MemoryPlan,
) -> Result<(), PlanError> {
    let mut diag = Diagnostics::new();
    diag.ram_ranges_ignored = mem.ram_total - mem.ram_count;
    diag.reserved_ranges_ignored = mem.reserved_total - mem.reserved_count;

    let image = pages_covering(kernel.start, kernel.end).ok_or(PlanError::BadImage)?;

    for bank in mem.ram() {
        add_bank(&mut out.banks, *bank, &mut diag)?;
    }
    let bank = *out
        .banks
        .ranges()
        .iter()
        .find(|b| b.start <= image.start && image.end <= b.end)
        .ok_or(PlanError::KernelOutsideRam)?;
    out.firmware_and_kernel = Range {
        start: bank.start,
        end: image.end,
    };

    out.usable = out.banks.clone();
    out.usable
        .remove(out.firmware_and_kernel.start, out.firmware_and_kernel.end)?;
    // Address 0 means "none" in the kernel's own bookkeeping, so no frame lives there.
    out.usable.remove(0, PAGE_SIZE)?;
    if let Some(d) = dtb {
        let size = d.end.saturating_sub(d.start);
        if let Some(p) = reserved_pages(d.start, size, &mut Diagnostics::new()) {
            out.usable.remove(p.start, p.end)?;
        }
    }
    for r in mem.reserved() {
        if let Some(p) = reserved_pages(r.base, r.size, &mut diag) {
            out.usable.remove(p.start, p.end)?;
        }
    }

    out.pool = choose_pool(&out.usable)?;
    out.free = out.usable.clone();
    out.free.remove(out.pool.start, out.pool.end)?;
    carve(&out.free, &mut out.untyped);
    out.diag = diag;
    Ok(())
}

/// Work out the memory plan.
///
/// * `mem`: the RAM banks and reserved ranges from the device tree (or the fallback guess).
/// * `kernel`: the kernel image, `[_kernel_start, _kernel_end)`.
/// * `dtb`: where the device tree blob itself is, if there is one.
///
/// Fails if the kernel is not in RAM it can address, or no range is big enough for the pool. On
/// error `out` is reset to an empty plan.
pub fn plan(
    mem: &DtbMemory,
    kernel: Range,
    dtb: Option<Range>,
    out: &mut MemoryPlan,
) -> Result<(), PlanError> {
    *out = MemoryPlan::new();
    let result = build(mem, kernel, dtb, out);
    if result.is_err() {
        *out = MemoryPlan::new();
    }
    result
}

/// Check a plan against the inputs it was made from, with code that does not share the
/// planner's range arithmetic. The kernel runs this at boot and stops if it fails: a bug in the
/// planner then stops the boot instead of handing out memory that is in use.
///
/// Returns the first property that does not hold.
pub fn verify(
    p: &MemoryPlan,
    mem: &DtbMemory,
    kernel: Range,
    dtb: Option<Range>,
) -> Result<(), &'static str> {
    let image = pages_covering(kernel.start, kernel.end).ok_or("kernel image range is invalid")?;
    if !p.banks.invariant_holds() || !p.usable.invariant_holds() || !p.free.invariant_holds() {
        return Err("a range set is malformed");
    }
    let usable = p.usable.ranges();
    let inside =
        |outer: &[Range], r: &Range| outer.iter().any(|o| o.start <= r.start && r.end <= o.end);

    // The firmware and kernel part is the head of a bank and holds the whole image.
    let fk = p.firmware_and_kernel;
    if !(fk.start <= image.start && image.end <= fk.end) {
        return Err("firmware and kernel range does not hold the kernel image");
    }
    if !p
        .banks
        .ranges()
        .iter()
        .any(|b| b.start == fk.start && fk.end <= b.end)
    {
        return Err("firmware and kernel range is not the head of a RAM bank");
    }

    // Usable memory is RAM, and keeps clear of everything it must not touch.
    if !usable.iter().all(|u| inside(p.banks.ranges(), u)) {
        return Err("usable memory outside RAM");
    }
    let keep_clear = |r: Option<Range>, why: &'static str| -> Result<(), &'static str> {
        match r {
            Some(r) if usable.iter().any(|u| u.overlaps(&r)) => Err(why),
            _ => Ok(()),
        }
    };
    keep_clear(
        Some(fk),
        "usable memory overlaps the firmware or the kernel",
    )?;
    keep_clear(Some(image), "usable memory overlaps the kernel image")?;
    keep_clear(
        Some(Range {
            start: 0,
            end: PAGE_SIZE,
        }),
        "usable memory includes page 0",
    )?;
    keep_clear(Some(USER_WINDOW), "usable memory overlaps the user window")?;
    keep_clear(
        Some(Range {
            start: IDENTITY_LIMIT,
            end: u64::MAX,
        }),
        "usable memory is beyond the identity-map limit",
    )?;
    let mut scratch = Diagnostics::new();
    if let Some(d) = dtb {
        let size = d.end.saturating_sub(d.start);
        keep_clear(
            reserved_pages(d.start, size, &mut scratch),
            "usable memory overlaps the device tree",
        )?;
    }
    for r in mem.reserved() {
        keep_clear(
            reserved_pages(r.base, r.size, &mut scratch),
            "usable memory overlaps a reserved range",
        )?;
    }

    // The pool is whole pages, big enough, and inside one usable range.
    let pool = p.pool;
    if pool.is_empty() || (pool.start | pool.end) & (PAGE_SIZE - 1) != 0 {
        return Err("pool is empty or not page aligned");
    }
    if pool.len() < POOL_MIN || pool.len() > MAX_FRAMES as u64 * PAGE_SIZE {
        return Err("pool size is out of bounds");
    }
    if !inside(usable, &pool) {
        return Err("pool is not inside usable memory");
    }

    // Free memory is usable memory minus the pool.
    if p.free.ranges().iter().any(|f| f.overlaps(&pool)) {
        return Err("free memory overlaps the pool");
    }
    if !p.free.ranges().iter().all(|f| inside(usable, f)) {
        return Err("free memory is outside usable memory");
    }
    if p.free.total() + pool.len() != p.usable.total() {
        return Err("free memory and the pool do not add up to usable memory");
    }

    // Untyped blocks: sorted, aligned to their size, inside free memory, and covering it.
    let mut previous_end = 0u64;
    let mut sum = 0u64;
    for b in p.untyped.blocks() {
        let bits = b.bits as u32;
        if !(MIN_UNTYPED_BITS..=MAX_UNTYPED_BITS).contains(&bits) {
            return Err("untyped block size is out of range");
        }
        let size = 1u64 << bits;
        if b.base & (size - 1) != 0 {
            return Err("untyped block is not aligned to its size");
        }
        let end = b
            .base
            .checked_add(size)
            .ok_or("untyped block wraps around")?;
        if b.base < previous_end {
            return Err("untyped blocks overlap or are out of order");
        }
        previous_end = end;
        if !inside(p.free.ranges(), &Range { start: b.base, end }) {
            return Err("untyped block is outside free memory");
        }
        sum += size;
    }
    if sum + p.untyped.dropped_bytes() != p.free.total() {
        return Err("untyped blocks do not cover free memory");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::FrameAllocator;
    use crate::testutil::XorShift;
    use crate::untyped::MAX_UNTYPEDS;

    const MIB: u64 = 1 << 20;
    const GIB: u64 = 1 << 30;

    const DTB_128M: &[u8] = include_bytes!("../tests/fixtures/virt-128m.dtb");
    const DTB_512M: &[u8] = include_bytes!("../tests/fixtures/virt-512m.dtb");

    /// The kernel image as the linker script lays it out today: 0x21000 bytes at 0x80200000.
    const KERNEL: Range = Range {
        start: 0x8020_0000,
        end: 0x8022_1000,
    };

    fn dtb_len(blob: &[u8]) -> u64 {
        u32::from_be_bytes([blob[4], blob[5], blob[6], blob[7]]) as u64
    }

    fn map_of(ram: &[(u64, u64)], reserved: &[(u64, u64)]) -> DtbMemory {
        let mut m = DtbMemory::empty();
        for &(b, s) in ram {
            m.add_ram(b, s);
        }
        for &(b, s) in reserved {
            m.add_reserved(b, s);
        }
        m
    }

    fn dtb_at(start: u64, len: u64) -> Option<Range> {
        Some(Range {
            start,
            end: start + len,
        })
    }

    fn plan_of(
        mem: &DtbMemory,
        kernel: Range,
        dtb: Option<Range>,
    ) -> Result<Box<MemoryPlan>, PlanError> {
        let mut p = Box::new(MemoryPlan::new());
        plan(mem, kernel, dtb, &mut p)?;
        verify(&p, mem, kernel, dtb).expect("a fresh plan verifies");
        Ok(p)
    }

    fn spans(set: &RegionSet) -> Vec<(u64, u64)> {
        set.ranges().iter().map(|r| (r.start, r.end)).collect()
    }

    fn blocks(p: &MemoryPlan) -> Vec<(u64, u8)> {
        p.untyped
            .blocks()
            .iter()
            .map(|b| (b.base, b.bits))
            .collect()
    }

    // ---- the memory map -----------------------------------------------------------------

    #[test]
    fn a_valid_device_tree_wins() {
        let (m, s) = memory_map(Ok(Some(DTB_512M)));
        assert_eq!(s, Source::Dtb);
        assert_eq!(
            m.ram(),
            [MemRegion {
                base: 0x8000_0000,
                size: 512 * MIB
            }]
        );
    }

    #[test]
    fn no_device_tree_uses_the_fallback_and_says_why() {
        let (m, s) = memory_map(Ok(None));
        assert_eq!(m.ram(), [FALLBACK_REGION]);
        assert_eq!(s, Source::Fallback(FallbackReason::NoDtb));
    }

    #[test]
    fn a_broken_device_tree_uses_the_fallback_and_reports_the_reason() {
        let (m, s) = memory_map(Ok(Some(&[0u8; 100])));
        assert_eq!(m.ram(), [FALLBACK_REGION]);
        assert_eq!(
            s,
            Source::Fallback(FallbackReason::BadDtb(DtbError::BadMagic))
        );

        // Errors found before the blob could be read are not hidden either.
        let (_, s) = memory_map(Err(DtbError::Misaligned));
        assert_eq!(
            s,
            Source::Fallback(FallbackReason::BadDtb(DtbError::Misaligned))
        );
        let (_, s) = memory_map(Err(DtbError::BadSize));
        assert_eq!(
            s,
            Source::Fallback(FallbackReason::BadDtb(DtbError::BadSize))
        );

        // A tree that parses but has no memory node.
        let mut b = crate::testutil::FdtBuilder::new();
        b.begin("");
        b.end();
        let tree = b.finish();
        let (_, s) = memory_map(Ok(Some(&tree)));
        assert_eq!(
            s,
            Source::Fallback(FallbackReason::BadDtb(DtbError::NoMemory))
        );
    }

    // ---- hand-computed plans ------------------------------------------------------------

    #[test]
    fn qemu_default_machine_matches_the_hand_computed_plan() {
        let (mem, source) = memory_map(Ok(Some(DTB_128M)));
        assert_eq!(source, Source::Dtb);
        // QEMU puts the blob at the end of RAM, aligned down to 2 MiB.
        let len = dtb_len(DTB_128M);
        assert!(len > 0x1000 && len <= 0x2000, "fixture size changed: {len}");
        let p = plan_of(&mem, KERNEL, dtb_at(0x87e0_0000, len)).unwrap();

        assert_eq!(spans(&p.banks), [(0x8000_0000, 0x8800_0000)]);
        assert_eq!(
            (p.firmware_and_kernel.start, p.firmware_and_kernel.end),
            (0x8000_0000, 0x8022_1000)
        );
        assert_eq!(
            spans(&p.usable),
            [(0x8022_1000, 0x87e0_0000), (0x87e0_2000, 0x8800_0000)]
        );
        // A quarter of 125 MiB is over the maximum, so 16 MiB, rounded up to a 2 MiB boundary.
        assert_eq!((p.pool.start, p.pool.end), (0x8022_1000, 0x8140_0000));
        assert_eq!(
            spans(&p.free),
            [(0x8140_0000, 0x87e0_0000), (0x87e0_2000, 0x8800_0000)]
        );
        assert_eq!(
            blocks(&p),
            [
                // 106 MiB, growing with the alignment of the start and shrinking to the end.
                (0x8140_0000, 22),
                (0x8180_0000, 23),
                (0x8200_0000, 25),
                (0x8400_0000, 25),
                (0x8600_0000, 24),
                (0x8700_0000, 23),
                (0x8780_0000, 22),
                (0x87c0_0000, 21),
                // The 2040 KiB between the blob and the end of RAM.
                (0x87e0_2000, 13),
                (0x87e0_4000, 14),
                (0x87e0_8000, 15),
                (0x87e1_0000, 16),
                (0x87e2_0000, 17),
                (0x87e4_0000, 18),
                (0x87e8_0000, 19),
                (0x87f0_0000, 20),
            ]
        );
        assert_eq!(p.untyped.dropped_bytes(), 0);
        assert!(p.diag.is_clean());
    }

    #[test]
    fn two_gib_machine_has_the_blob_inside_ram_and_a_handful_of_blocks() {
        // `qemu -m 2G`: the blob is at 0xbfe00000, in the middle of RAM.
        let mem = map_of(&[(0x8000_0000, 2 * GIB)], &[]);
        let p = plan_of(&mem, KERNEL, dtb_at(0xbfe0_0000, 0x1400)).unwrap();
        assert_eq!(spans(&p.banks), [(0x8000_0000, 0x1_0000_0000)]);
        // 0x1400 bytes of blob take two pages.
        assert_eq!(
            spans(&p.usable),
            [(0x8022_1000, 0xbfe0_0000), (0xbfe0_2000, 0x1_0000_0000)]
        );
        assert_eq!((p.pool.start, p.pool.end), (0x8022_1000, 0x8140_0000));
        assert!(
            p.untyped.blocks().len() < 40,
            "{} blocks",
            p.untyped.blocks().len()
        );
        assert_eq!(p.untyped.dropped_bytes(), 0);
        assert_eq!(p.untyped.total() + p.pool.len(), p.usable.total());
        assert!(p.diag.is_clean());
    }

    #[test]
    fn sixty_four_gib_machine_costs_no_more_than_a_small_one() {
        let mem = map_of(&[(0x8000_0000, 64 * GIB)], &[]);
        let p = plan_of(&mem, KERNEL, dtb_at(0xbfe0_0000, 0x1400)).unwrap();
        assert_eq!(p.banks.total(), 64 * GIB);
        assert!(
            p.untyped.blocks().len() < 60,
            "{} blocks",
            p.untyped.blocks().len()
        );
        assert_eq!(p.untyped.dropped_bytes(), 0);
        assert!(
            p.pool.len() <= POOL_MAX + POOL_ALIGN,
            "pool does not grow with RAM"
        );
        assert_eq!(p.untyped.total() + p.pool.len(), p.usable.total());
        assert!(p.diag.is_clean());
        // The pool fits the frame bitmap.
        let mut frames = FrameAllocator::new();
        frames.init(p.pool.start, p.pool.len()).unwrap();
        assert_eq!(frames.total_frames() as u64, p.pool.len() / PAGE_SIZE);
    }

    #[test]
    fn ram_beyond_what_sv39_reaches_is_cut_off_and_counted() {
        let mem = map_of(&[(0x8000_0000, 300 * GIB)], &[]);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(spans(&p.banks), [(0x8000_0000, IDENTITY_LIMIT)]);
        // The bank ends at 0x4b_8000_0000, 0xb_8000_0000 bytes (46 GiB) above the limit.
        assert_eq!(p.diag.above_identity_bytes, 0xb_8000_0000);
        assert_eq!(p.usable.total(), IDENTITY_LIMIT - 0x8022_1000);
        assert!(p.untyped.blocks().iter().all(|b| b.end() <= IDENTITY_LIMIT));
        assert!(p.untyped.blocks().len() < 60);
    }

    #[test]
    fn a_bank_wholly_above_the_limit_is_counted_and_adds_nothing() {
        let mem = map_of(&[(0x8000_0000, 128 * MIB), (IDENTITY_LIMIT, 4 * GIB)], &[]);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(spans(&p.banks), [(0x8000_0000, 0x8800_0000)]);
        assert_eq!(p.diag.above_identity_bytes, 4 * GIB);
    }

    #[test]
    fn ram_that_overlaps_the_user_window_loses_that_part() {
        // RAM from address 0 (some boards): the 1 GiB window cannot be kernel memory.
        let kernel = Range {
            start: 0x20_0000,
            end: 0x22_1000,
        };
        let mem = map_of(&[(0, 3 * GIB)], &[]);
        let p = plan_of(&mem, kernel, None).unwrap();
        assert_eq!(
            spans(&p.banks),
            [(0, 0x4000_0000), (0x8000_0000, 0xc000_0000)]
        );
        assert_eq!(p.diag.in_user_window_bytes, GIB);
        assert_eq!(p.usable.ranges()[0].start, 0x22_1000);
        assert!(!p.usable.contains(USER_BASE));
        assert!(!p.usable.contains(USER_LIMIT - PAGE_SIZE));
        assert!(p.usable.contains(USER_LIMIT));
    }

    #[test]
    fn page_zero_is_never_usable() {
        // A bank that starts at address 0 and is not the kernel's: its first page stays out,
        // so no frame, and no pool, ever sits at the address that means "none".
        let mem = map_of(&[(0, 256 * MIB), (0x8000_0000, 128 * MIB)], &[]);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(p.banks.ranges()[0].start, 0);
        assert_eq!(p.usable.ranges()[0].start, PAGE_SIZE);
        assert_eq!(p.pool.start, PAGE_SIZE);
        assert!(!p.untyped.blocks().iter().any(|b| b.base == 0));
    }

    #[test]
    fn several_banks_all_count_and_the_pool_is_in_the_lowest_range_that_fits() {
        let mem = map_of(&[(0x8000_0000, GIB), (0x2_0000_0000, 2 * GIB)], &[]);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(
            spans(&p.banks),
            [(0x8000_0000, 0xc000_0000), (0x2_0000_0000, 0x2_8000_0000)]
        );
        assert_eq!(p.usable.total(), 3 * GIB - 0x22_1000);
        assert_eq!(p.pool.start, 0x8022_1000);
        // Blocks from both banks.
        assert!(p.untyped.blocks().iter().any(|b| b.base >= 0x2_0000_0000));
        assert!(p.untyped.blocks().iter().any(|b| b.base < 0xc000_0000));
    }

    #[test]
    fn touching_banks_merge_into_one_range() {
        let mem = map_of(&[(0x8000_0000, GIB), (0xc000_0000, GIB)], &[]);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(spans(&p.banks), [(0x8000_0000, 0x1_0000_0000)]);
    }

    #[test]
    fn a_reserved_range_splits_free_memory_and_moves_the_pool_if_needed() {
        // The first free range is 13.9 MiB, less than the 16 MiB wanted, so the pool starts
        // after the reserved page instead.
        let mem = map_of(&[(0x8000_0000, 128 * MIB)], &[(0x8100_0000, 0x1000)]);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(
            spans(&p.usable),
            [(0x8022_1000, 0x8100_0000), (0x8100_1000, 0x8800_0000)]
        );
        assert_eq!((p.pool.start, p.pool.end), (0x8100_1000, 0x8220_0000));
        // The smaller range is not lost: it becomes untyped blocks.
        assert!(spans(&p.free).contains(&(0x8022_1000, 0x8100_0000)));
        assert!(p.untyped.blocks().iter().any(|b| b.base == 0x8022_1000));
    }

    #[test]
    fn the_largest_range_is_used_when_none_is_big_enough() {
        // Five reserved pages cut an 11 MiB bank into six ranges: 0.87 MiB, four of 1.5 MiB and
        // one of 1.99 MiB (the last). A quarter of the 8.85 MiB in all is 2.2 MiB, which none
        // of them holds, so the largest hosts the pool, and the pool is all of it.
        let holes: Vec<(u64, u64)> = (0..5)
            .map(|i| (0x8030_0000 + i * 0x18_0000, 0x1000))
            .collect();
        let mem = map_of(&[(0x8000_0000, 0xb0_0000)], &holes);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!((p.pool.start, p.pool.end), (0x8090_1000, 0x80b0_0000));
        assert!(p.usable.ranges().len() == 6);
        // The smaller ranges are untyped memory, not lost.
        assert_eq!(p.untyped.total() + p.pool.len(), p.usable.total());
    }

    #[test]
    fn the_pool_may_take_a_whole_small_machine() {
        let mem = map_of(&[(0x8000_0000, 4 * MIB)], &[]);
        let p = plan_of(&mem, KERNEL, None).unwrap();
        // 1.87 MiB usable: the pool is 1 MiB rounded up to 2 MiB, i.e. the whole range.
        assert_eq!((p.pool.start, p.pool.end), (0x8022_1000, 0x8040_0000));
        assert!(p.free.is_empty());
        assert!(p.untyped.blocks().is_empty());
    }

    #[test]
    fn odd_alignments_round_in_the_safe_direction() {
        // RAM rounds inward, so a partial page is not used; reserved ranges round outward.
        let mem = map_of(
            &[(0x8000_0800, 128 * MIB)],
            &[(0x8200_0800, 0x1000), (0x8300_0000, 1)],
        );
        let p = plan_of(&mem, KERNEL, dtb_at(0x87e0_0123, 0x1000)).unwrap();
        assert_eq!(spans(&p.banks), [(0x8000_1000, 0x8800_0000)]);
        let usable = spans(&p.usable);
        assert!(usable.contains(&(0x8022_1000, 0x8200_0000)));
        assert!(usable.contains(&(0x8200_2000, 0x8300_0000)));
        assert!(usable.contains(&(0x8300_1000, 0x87e0_0000)));
        assert!(usable.contains(&(0x87e0_2000, 0x8800_0000)));
    }

    #[test]
    fn entries_that_wrap_the_address_space_are_counted_and_not_trusted() {
        // A RAM entry that wraps adds nothing; a reserved entry that wraps reserves everything
        // above its start.
        let mem = map_of(
            &[(0x8000_0000, 128 * MIB), (0xffff_ffff_ffff_f000, 0x2000)],
            &[(0x8700_0000, u64::MAX), (0xffff_ffff_ffff_f000, 0x2000)],
        );
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(p.diag.ram_entries_invalid, 1);
        assert_eq!(p.diag.reserved_entries_wrapping, 2);
        assert_eq!(spans(&p.usable), [(0x8022_1000, 0x8700_0000)]);
    }

    #[test]
    fn ranges_the_reader_could_not_keep_are_reported() {
        let mut mem = DtbMemory::empty();
        for i in 0..(crate::dtb::MAX_RAM_RANGES as u64 + 2) {
            mem.add_ram(0x8000_0000 + i * 4 * GIB, 128 * MIB);
        }
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(p.diag.ram_ranges_ignored, 2);
        assert!(!p.diag.is_clean());
    }

    // ---- refusals -----------------------------------------------------------------------

    #[test]
    fn a_kernel_outside_ram_is_refused() {
        let mem = map_of(&[(0x9000_0000, 128 * MIB)], &[]);
        assert_eq!(
            plan_of(&mem, KERNEL, None).err(),
            Some(PlanError::KernelOutsideRam)
        );
        // Straddling the end of the bank.
        let mem = map_of(&[(0x8000_0000, 0x22_0000)], &[]);
        assert_eq!(
            plan_of(&mem, KERNEL, None).err(),
            Some(PlanError::KernelOutsideRam)
        );
        // Spanning two banks that do not touch.
        let mem = map_of(&[(0x8000_0000, 0x21_0000), (0x8022_0000, 128 * MIB)], &[]);
        assert_eq!(
            plan_of(&mem, KERNEL, None).err(),
            Some(PlanError::KernelOutsideRam)
        );
        // No RAM at all.
        assert_eq!(
            plan_of(&DtbMemory::empty(), KERNEL, None).err(),
            Some(PlanError::KernelOutsideRam)
        );
    }

    #[test]
    fn a_kernel_in_the_user_window_is_refused() {
        let kernel = Range {
            start: 0x4020_0000,
            end: 0x4022_1000,
        };
        let mem = map_of(&[(0x4000_0000, 128 * MIB)], &[]);
        assert_eq!(
            plan_of(&mem, kernel, None).err(),
            Some(PlanError::KernelOutsideRam)
        );
    }

    #[test]
    fn a_bad_image_range_is_refused() {
        let mem = map_of(&[(0x8000_0000, 128 * MIB)], &[]);
        for kernel in [
            Range {
                start: 0x8020_0000,
                end: 0x8020_0000,
            },
            Range {
                start: 0x8020_1000,
                end: 0x8020_0000,
            },
            Range {
                start: 0x8020_0000,
                end: u64::MAX,
            },
        ] {
            assert_eq!(
                plan_of(&mem, kernel, None).err(),
                Some(PlanError::BadImage),
                "{kernel:?}"
            );
        }
    }

    #[test]
    fn too_little_memory_for_the_pool_is_refused() {
        // 0x80221000..0x80280000 is 380 KiB, under the 1 MiB minimum.
        let mem = map_of(&[(0x8000_0000, 0x28_0000)], &[]);
        assert_eq!(plan_of(&mem, KERNEL, None).err(), Some(PlanError::NoMemory));
        // 6.7 MiB in all, but reserved pages cut it into nine pieces of under 1 MiB, and the
        // pool must be contiguous.
        let holes: Vec<(u64, u64)> = (0..8)
            .map(|i| (0x8030_0000 + i * 0xc_0000, 0x1000))
            .collect();
        let mem = map_of(&[(0x8000_0000, 0x90_0000)], &holes);
        assert_eq!(plan_of(&mem, KERNEL, None).err(), Some(PlanError::NoMemory));
    }

    #[test]
    fn a_failed_plan_leaves_an_empty_plan() {
        let mem = map_of(&[(0x9000_0000, 128 * MIB)], &[]);
        let mut p = Box::new(MemoryPlan::new());
        assert!(plan(&mem, KERNEL, None, &mut p).is_err());
        assert!(p.banks.is_empty() && p.usable.is_empty() && p.free.is_empty());
        assert_eq!(p.pool, Range::EMPTY);
        assert!(p.untyped.blocks().is_empty());
    }

    #[test]
    fn the_worst_case_the_device_tree_reader_can_deliver_fits_the_range_tables() {
        // The reader keeps 8 banks and 16 reserved ranges. Make every one of them split a
        // range: 7 separated banks and one that the user window cuts in two, 16 reserved
        // pages inside them, the device tree inside the kernel's bank, and the pool.
        let mut mem = DtbMemory::empty();
        mem.add_ram(0, 0x9000_0000); // touches the kernel's bank below; the window cuts it
        for i in 0..7u64 {
            mem.add_ram(0x8000_0000 + i * 16 * GIB, 4 * GIB);
        }
        for i in 0..7u64 {
            let base = 0x8000_0000 + i * 16 * GIB;
            mem.add_reserved(base + 0x1000_0000, 0x1000);
            mem.add_reserved(base + 0x2000_0000, 0x1000);
        }
        for i in 0..2u64 {
            mem.add_reserved(0x1000_0000 + i * 0x100_0000, 0x1000);
        }
        assert_eq!((mem.ram_total, mem.reserved_total), (8, 16));
        let p = plan_of(&mem, KERNEL, dtb_at(0xbfe0_0000, 0x2000)).unwrap();
        // The only thing ignored is the part of the low bank inside the user window.
        let expected = Diagnostics {
            in_user_window_bytes: GIB,
            ..Diagnostics::new()
        };
        assert_eq!(p.diag, expected);
        let (usable, free) = (p.usable.ranges().len(), p.free.ranges().len());
        let most = crate::regions::MAX_REGIONS;
        assert!((24..=most).contains(&usable), "{usable} ranges");
        assert!((usable..=most).contains(&free), "{free} ranges");
    }

    // ---- the checker has teeth ----------------------------------------------------------

    fn sample() -> (DtbMemory, Box<MemoryPlan>, Option<Range>) {
        let mem = map_of(&[(0x8000_0000, 512 * MIB)], &[(0x8100_0000, 0x4000)]);
        let dtb = dtb_at(0x9fe0_0000, 0x2000);
        let p = plan_of(&mem, KERNEL, dtb).unwrap();
        (mem, p, dtb)
    }

    /// One way of breaking a plan, for the checker's tests.
    type Damage = fn(&mut MemoryPlan);

    #[test]
    fn verify_catches_each_kind_of_damage() {
        let damage: [(&str, Damage); 9] = [
            ("pool moved onto the kernel", |p| {
                p.pool = Range {
                    start: 0x8020_0000,
                    end: 0x8040_0000,
                };
            }),
            ("pool too small", |p| {
                p.pool.end = p.pool.start + PAGE_SIZE;
            }),
            ("pool outside usable memory", |p| {
                p.pool = Range {
                    start: 0x9fe0_0000,
                    end: 0xa000_0000,
                };
            }),
            ("a free range overlapping the pool", |p| {
                p.free
                    .insert(p.pool.start, p.pool.start + PAGE_SIZE)
                    .unwrap();
            }),
            ("usable memory that is reserved", |p| {
                p.usable.insert(0x8100_0000, 0x8100_4000).unwrap();
            }),
            ("usable memory over the device tree", |p| {
                p.usable.insert(0x9fe0_0000, 0x9fe0_2000).unwrap();
            }),
            ("usable memory in the user window", |p| {
                p.usable.insert(USER_BASE, USER_BASE + PAGE_SIZE).unwrap();
            }),
            ("untyped block dropped", |p| {
                // Rebuild the table without its first block.
                let mut t = UntypedTable::new();
                let mut set = RegionSet::new();
                for r in p.free.ranges().iter().skip(1) {
                    set.insert(r.start, r.end).unwrap();
                }
                carve(&set, &mut t);
                p.untyped = t;
            }),
            ("firmware range shrunk below the image", |p| {
                p.firmware_and_kernel.end = 0x8021_0000;
            }),
        ];
        for (name, hurt) in damage {
            let (mem, mut p, dtb) = sample();
            hurt(&mut p);
            assert!(verify(&p, &mem, KERNEL, dtb).is_err(), "not caught: {name}");
        }
    }

    // ---- an independent model, and thousands of machines --------------------------------

    type Iv = (u128, u128);
    const PG: u128 = 4096;
    const LIMIT: u128 = 1 << 38;

    fn normalize(mut v: Vec<Iv>) -> Vec<Iv> {
        v.retain(|&(s, e)| s < e);
        v.sort();
        let mut out: Vec<Iv> = Vec::new();
        for (s, e) in v {
            match out.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => out.push((s, e)),
            }
        }
        out
    }

    fn subtract(v: &[Iv], cut: Iv) -> Vec<Iv> {
        if cut.0 >= cut.1 {
            return v.to_vec();
        }
        let mut out = Vec::new();
        for &(s, e) in v {
            if cut.1 <= s || e <= cut.0 {
                out.push((s, e));
                continue;
            }
            if s < cut.0 {
                out.push((s, cut.0));
            }
            if cut.1 < e {
                out.push((cut.1, e));
            }
        }
        out
    }

    /// The pages a reserved range keeps clear, in 128-bit arithmetic.
    fn model_reserved(base: u64, size: u64) -> Option<Iv> {
        let b = base as u128;
        if size == 0 || b >= LIMIT {
            return None;
        }
        let end = (b + size as u128).min(LIMIT);
        Some((b / PG * PG, end.div_ceil(PG) * PG))
    }

    struct Machine {
        ram: Vec<(u64, u64)>,
        reserved: Vec<(u64, u64)>,
        kernel: (u64, u64),
        dtb: Option<(u64, u64)>,
    }

    struct Expected {
        banks: Vec<Iv>,
        firmware_and_kernel: Iv,
        usable: Vec<Iv>,
        above: u128,
        in_window: u128,
        invalid_ram: usize,
        wrapping_reserved: usize,
    }

    /// What the plan has to be, worked out the plain way: lists of intervals in `u128`.
    fn model(m: &Machine) -> Result<Expected, PlanError> {
        let (win_s, win_e) = (USER_BASE as u128, USER_LIMIT as u128);
        let (mut banks, mut above, mut in_window, mut invalid_ram) =
            (Vec::new(), 0u128, 0u128, 0usize);
        for &(base, size) in &m.ram {
            if size == 0 {
                continue;
            }
            let (b, s) = (base as u128, size as u128);
            let start = b.div_ceil(PG) * PG;
            let end = (b + s) / PG * PG;
            if b + s > u64::MAX as u128 || start >= end {
                invalid_ram += 1;
                continue;
            }
            above += end.saturating_sub(start.max(LIMIT));
            let reach = end.min(LIMIT);
            if start >= reach {
                continue;
            }
            in_window += reach.min(win_e).saturating_sub(start.max(win_s));
            banks.push((start, reach));
        }
        let banks = subtract(&normalize(banks), (win_s, win_e));

        let (ks, ke) = (m.kernel.0 as u128, m.kernel.1 as u128);
        if ks >= ke || ke + PG - 1 > u64::MAX as u128 {
            return Err(PlanError::BadImage);
        }
        let image = (ks / PG * PG, ke.div_ceil(PG) * PG);
        let bank = *banks
            .iter()
            .find(|b| b.0 <= image.0 && image.1 <= b.1)
            .ok_or(PlanError::KernelOutsideRam)?;
        let firmware_and_kernel = (bank.0, image.1);

        let mut usable = subtract(&banks, firmware_and_kernel);
        usable = subtract(&usable, (0, PG));
        if let Some((ds, de)) = m.dtb {
            if let Some(p) = model_reserved(ds, de.saturating_sub(ds)) {
                usable = subtract(&usable, p);
            }
        }
        let mut wrapping_reserved = 0;
        for &(b, s) in &m.reserved {
            if s != 0 && b.checked_add(s).is_none() {
                wrapping_reserved += 1;
            }
            if let Some(p) = model_reserved(b, s) {
                usable = subtract(&usable, p);
            }
        }
        let longest = usable.iter().map(|r| r.1 - r.0).max().unwrap_or(0);
        if longest < POOL_MIN as u128 {
            return Err(PlanError::NoMemory);
        }
        Ok(Expected {
            banks,
            firmware_and_kernel,
            usable,
            above,
            in_window,
            invalid_ram,
            wrapping_reserved,
        })
    }

    fn intervals(set: &RegionSet) -> Vec<Iv> {
        set.ranges()
            .iter()
            .map(|r| (r.start as u128, r.end as u128))
            .collect()
    }

    fn check_against_model(m: &Machine, p: &MemoryPlan, exp: &Expected) {
        assert_eq!(intervals(&p.banks), exp.banks, "banks");
        let fk = (
            p.firmware_and_kernel.start as u128,
            p.firmware_and_kernel.end as u128,
        );
        assert_eq!(fk, exp.firmware_and_kernel, "firmware and kernel");
        assert_eq!(intervals(&p.usable), exp.usable, "usable");
        assert_eq!(
            p.diag.above_identity_bytes as u128, exp.above,
            "above the limit"
        );
        assert_eq!(
            p.diag.in_user_window_bytes as u128, exp.in_window,
            "user window"
        );
        assert_eq!(
            p.diag.ram_entries_invalid, exp.invalid_ram,
            "invalid RAM entries"
        );
        assert_eq!(
            p.diag.reserved_entries_wrapping, exp.wrapping_reserved,
            "wrapping reserved"
        );

        // The pool: the lowest range that holds the wanted size, or else the largest, taken
        // from its start and rounded up to 2 MiB.
        let total: u128 = exp.usable.iter().map(|r| r.1 - r.0).sum();
        let wanted = (total / 4).clamp(POOL_MIN as u128, POOL_MAX as u128) / PG * PG;
        let host = exp
            .usable
            .iter()
            .find(|r| r.1 - r.0 >= wanted)
            .copied()
            .unwrap_or_else(|| {
                let mut best = exp.usable[0];
                for r in &exp.usable {
                    if r.1 - r.0 > best.1 - best.0 {
                        best = *r;
                    }
                }
                best
            });
        let take = wanted.min(host.1 - host.0);
        let pool_end =
            ((host.0 + take).div_ceil(POOL_ALIGN as u128) * POOL_ALIGN as u128).min(host.1);
        assert_eq!(
            (p.pool.start as u128, p.pool.end as u128),
            (host.0, pool_end),
            "pool"
        );

        // Free memory is usable memory minus the pool.
        let free = normalize(subtract(
            &exp.usable,
            (p.pool.start as u128, p.pool.end as u128),
        ));
        assert_eq!(intervals(&p.free), free, "free");

        // The blocks: sorted, aligned, inside free memory, and together exactly all of it.
        let mut previous_end = 0u128;
        let mut sum = 0u128;
        for b in p.untyped.blocks() {
            let (base, size) = (b.base as u128, 1u128 << b.bits);
            assert_eq!(
                base % size,
                0,
                "block {:#x}/{} is misaligned",
                b.base,
                b.bits
            );
            assert!(base >= previous_end, "blocks overlap or are unsorted");
            previous_end = base + size;
            assert!(
                free.iter().any(|f| f.0 <= base && base + size <= f.1),
                "block {:#x}/{} is not inside free memory",
                b.base,
                b.bits
            );
            sum += size;
        }
        let free_total: u128 = free.iter().map(|r| r.1 - r.0).sum();
        assert_eq!(
            sum + p.untyped.dropped_bytes() as u128,
            free_total,
            "blocks cover free memory: {:?}",
            m.ram
        );

        // The pool can be handed to the allocator.
        let mut frames = FrameAllocator::new();
        frames
            .init(p.pool.start, p.pool.len())
            .expect("pool fits the allocator");
        assert_eq!(frames.free_count() as u64, p.pool.len() / PAGE_SIZE);
    }

    fn pick<T: Copy>(rng: &mut XorShift, xs: &[T]) -> T {
        xs[(rng.next() % xs.len() as u64) as usize]
    }

    fn random_machine(rng: &mut XorShift) -> Machine {
        const BASES: [u64; 12] = [
            0,
            0x1000,
            0x20_0000,
            0x3fff_f000,
            0x4000_0000,
            0x7fff_f000,
            0x8000_0000,
            0x8000_1000,
            0x1_0000_0000,
            0x3f_ffff_f000,
            0x40_0000_0000,
            0xffff_ffff_ffff_f000,
        ];
        const SIZES: [u64; 14] = [
            0x1000,
            0xf_f000,
            0x10_0000,
            0x20_0000,
            0x28_0000,
            0x30_1000,
            128 * MIB,
            GIB,
            2 * GIB,
            4 * GIB,
            64 * GIB,
            255 * GIB,
            300 * GIB,
            0xffff_ffff_ffff_f000,
        ];
        let banks = match rng.next() % 10 {
            0..=5 => 1,
            6..=8 => 2,
            _ => 3,
        };
        let mut ram = Vec::new();
        for i in 0..banks {
            let mut base = if i == 0 && rng.below(2) == 0 {
                0x8000_0000
            } else {
                pick(rng, &BASES).wrapping_add(rng.next() % 3 * 0x1000)
            };
            // Mostly machines with real amounts of RAM, sometimes tiny or absurd ones.
            let mut size = if rng.below(4) == 0 {
                pick(rng, &SIZES[..6])
            } else {
                pick(rng, &SIZES[6..])
            };
            if rng.below(10) == 0 {
                base = base.wrapping_add(0x123); // not page aligned
            }
            if rng.below(10) == 0 {
                size = size.wrapping_add(0x321);
            }
            ram.push((base, size));
        }
        let (b0, s0) = ram[0];
        let kernel_len = pick(rng, &[0x1000u64, 0x21000, 0x10_0000, 0x40_0000, 0x21234]);
        let kernel_start = match rng.next() % 8 {
            0 => b0,
            1..=3 => b0.wrapping_add(0x20_0000),
            4 => b0.wrapping_add(s0).wrapping_sub(kernel_len),
            5 => b0.wrapping_add(s0 / 2) & !0xfff,
            6 => b0.wrapping_add(s0).wrapping_sub(kernel_len / 2),
            _ => pick(rng, &BASES),
        };
        let kernel = (kernel_start, kernel_start.wrapping_add(kernel_len));
        let dtb = if rng.below(5) == 0 {
            None
        } else {
            let len = pick(rng, &[0x1000u64, 4806, 0x2000, 0x20_0000, 0xffff]);
            let bank_end = b0.wrapping_add(s0);
            let start = match rng.next() % 7 {
                0 => bank_end.wrapping_sub(len) & !0x1f_ffff,
                1 => b0,
                2 => kernel.0.wrapping_sub(0x800),
                3 => kernel.1.wrapping_sub(1),
                4 => bank_end.wrapping_sub(0x800),
                5 => pick(rng, &BASES),
                // Where QEMU puts it for a bank that ends above 3 GiB.
                _ => (0xc000_0000u64 - len) & !0x1f_ffff,
            };
            Some((start, start.wrapping_add(len)))
        };
        let mut reserved = Vec::new();
        for _ in 0..rng.next() % 4 {
            let base = match rng.next() % 5 {
                0 => b0.wrapping_add(rng.next() % 4096 * 0x1000),
                1 => b0.wrapping_add(s0 / 2),
                2 => kernel.0,
                3 => kernel.1,
                _ => pick(rng, &BASES),
            };
            let size = pick(
                rng,
                &[
                    0u64,
                    0x1000,
                    0x1234,
                    0x8_0000,
                    GIB,
                    u64::MAX,
                    0xffff_ffff_ffff_f000,
                ],
            );
            reserved.push((base, size));
        }
        Machine {
            ram,
            reserved,
            kernel,
            dtb,
        }
    }

    #[test]
    fn plan_matches_an_independent_model_on_thousands_of_machines() {
        let mut rng = XorShift(0xdead_beef_0123_4567);
        let mut plan_box = Box::new(MemoryPlan::new());
        let (mut ok, mut bad_image, mut outside, mut no_memory) = (0, 0, 0, 0);
        let (mut split, mut clipped, mut windowed, mut wrapped, mut big) = (0, 0, 0, 0, 0);
        const CASES: usize = 5000;
        for case in 0..CASES {
            let m = random_machine(&mut rng);
            let mem = map_of(&m.ram, &m.reserved);
            let kernel = Range {
                start: m.kernel.0,
                end: m.kernel.1,
            };
            let dtb = m.dtb.map(|(start, end)| Range { start, end });
            let got = plan(&mem, kernel, dtb, &mut plan_box);
            let want = model(&m);
            match (got, want) {
                (Err(g), Err(w)) => {
                    assert_eq!(
                        g,
                        w,
                        "case {case}: {:?}",
                        (&m.ram, m.kernel, m.dtb, &m.reserved)
                    );
                    match g {
                        PlanError::BadImage => bad_image += 1,
                        PlanError::KernelOutsideRam => outside += 1,
                        PlanError::NoMemory => no_memory += 1,
                        PlanError::Regions(_) => panic!("case {case}: tables overflowed"),
                    }
                }
                (Ok(()), Ok(exp)) => {
                    check_against_model(&m, &plan_box, &exp);
                    verify(&plan_box, &mem, kernel, dtb)
                        .unwrap_or_else(|why| panic!("case {case}: verify failed: {why}"));
                    ok += 1;
                    split += usize::from(plan_box.usable.ranges().len() > 1);
                    clipped += usize::from(plan_box.diag.above_identity_bytes > 0);
                    windowed += usize::from(plan_box.diag.in_user_window_bytes > 0);
                    wrapped += usize::from(plan_box.diag.reserved_entries_wrapping > 0);
                    big += usize::from(plan_box.banks.total() > 3 * GIB);
                }
                (g, w) => panic!(
                    "case {case}: plan says {:?}, model says {:?}; machine {:?}",
                    g,
                    w.map(|_| ()),
                    (&m.ram, m.kernel, m.dtb, &m.reserved)
                ),
            }
        }
        // The generator must reach every kind of outcome, or this test proves nothing.
        let outcomes =
            format!("ok {ok}, bad image {bad_image}, outside RAM {outside}, no memory {no_memory}");
        println!(
            "{CASES} machines: {outcomes}; of the planned: {split} with a split free range, \
             {clipped} clipped above the limit, {windowed} cut by the user window, {wrapped} with \
             a wrapping reserved entry, {big} over 3 GiB"
        );
        assert!(
            ok > 1500,
            "only {ok} of {CASES} machines planned: {outcomes}"
        );
        assert!(
            bad_image > 20 && outside > 100 && no_memory > 20,
            "{outcomes}"
        );
        assert!(split > 300, "only {split} plans have a split free range");
        assert!(
            clipped > 50,
            "only {clipped} plans clip RAM above the limit"
        );
        assert!(
            windowed > 50,
            "only {windowed} plans lose RAM to the user window"
        );
        assert!(
            wrapped > 20,
            "only {wrapped} plans have a wrapping reserved entry"
        );
        assert!(big > 200, "only {big} plans have more than 3 GiB");
    }

    #[test]
    fn eight_banks_of_16_gib_with_real_alignment_fit_the_untyped_table() {
        let mut mem = DtbMemory::empty();
        for i in 0..8u64 {
            mem.add_ram(0x8000_0000 + i * 32 * GIB, 16 * GIB);
        }
        let p = plan_of(&mem, KERNEL, None).unwrap();
        assert_eq!(p.untyped.dropped_bytes(), 0);
        assert!(
            p.untyped.blocks().len() < MAX_UNTYPEDS,
            "{} blocks",
            p.untyped.blocks().len()
        );
        assert_eq!(p.untyped.total() + p.pool.len(), p.usable.total());
    }

    #[test]
    fn a_table_that_overflows_reports_what_it_could_not_hold() {
        // Eight 16 GiB banks that start and end on a 4 KiB boundary only: the worst case for
        // the number of blocks. It does not fit; the plan still passes its own check, and
        // the bytes left out are counted for the boot log.
        let mut mem = DtbMemory::empty();
        for i in 0..8u64 {
            mem.add_ram(0x8000_1000 + i * 32 * GIB, 16 * GIB - 0x3000);
        }
        let kernel = Range {
            start: 0x8000_1000,
            end: 0x8002_2000,
        };
        let p = plan_of(&mem, kernel, None).unwrap();
        assert_eq!(p.untyped.blocks().len(), MAX_UNTYPEDS);
        assert!(p.untyped.dropped_bytes() > 0);
        assert_eq!(
            p.untyped.total() + p.untyped.dropped_bytes(),
            p.free.total(),
            "nothing is unaccounted for"
        );
    }
}
