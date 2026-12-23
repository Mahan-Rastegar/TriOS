// SPDX-License-Identifier: GPL-3.0-or-later
//! The boundary with the C HAL: the only place in the kernel crate that uses
//! `unsafe` and global mutable state.

use crate::aspace::{self, USER_BASE, USER_STACK_TOP};
use crate::console;
use crate::dtb::{self, DtbError, DtbMemory, MAX_RAM_RANGES, MAX_RESERVED_RANGES};
use crate::elf;
use crate::frames::{FrameAllocator, PAGE_SIZE};
use crate::layout::{self, ImageLayout, MmioRegion};
use crate::mapping;
use crate::meminit::{self, FallbackReason, MemoryPlan, Source, FALLBACK_REGION};
use crate::regions::Range;
use crate::sched::{
    exception_name, Event, HalAction, KernelState, ThreadInit, TrapFrame, MAX_THREADS, NO_THREAD,
};
use crate::sv39::{self, PhysMem};

static mut KERNEL: KernelState = KernelState::new();
/// The kernel's frame pool (page tables, boot-time address spaces): see `meminit`.
static mut FRAMES: FrameAllocator = FrameAllocator::new();
/// What every page of RAM is for, as worked out by `rust_mem_init`. All zeros until then.
static mut PLAN: MemoryPlan = MemoryPlan::new();
/// Frames each thread's address space took when it was built, indexed by thread (task T3.3).
/// When the space is given back, exactly this many frames must come back.
static mut SPACE_COST: [u32; MAX_THREADS] = [0; MAX_THREADS];
/// Free frames right after all threads were created (before any space was given back).
static mut FREE_AFTER_INIT: usize = 0;
/// How many address spaces have been given back, and how many frames they held in all.
static mut SPACES_FREED: u32 = 0;
static mut FRAMES_FREED: usize = 0;
/// Root page table of the kernel's own address space (0 until `rust_paging_init`).
static mut KERNEL_ROOT: u64 = 0;
/// Kernel image section boundaries, saved by `rust_paging_init`.
static mut IMAGE: ImageLayout = ImageLayout {
    text_start: 0,
    text_end: 0,
    rodata_start: 0,
    rodata_end: 0,
    data_start: 0,
    data_end: 0,
    stack_guard_start: 0,
    stack_guard_end: 0,
    stack_bottom: 0,
    stack_top: 0,
    image_end: 0,
};

/// Physical memory seen through the identity mapping (or with the MMU off).
struct IdentityMem;

impl PhysMem for IdentityMem {
    fn read_u64(&self, pa: u64) -> u64 {
        // SAFETY: `pa` is a page-table address that the page-table code got from the
        // frame allocator, i.e. a frame inside RAM, which is identity-mapped (or the MMU
        // is still off while the first table is built).
        unsafe { core::ptr::read_volatile(pa as *const u64) }
    }
    fn write_u64(&mut self, pa: u64, value: u64) {
        // SAFETY: as in `read_u64`.
        unsafe { core::ptr::write_volatile(pa as *mut u64, value) }
    }
    fn zero_frame(&mut self, pa: u64) {
        for i in 0..512 {
            self.write_u64(pa + i * 8, 0);
        }
    }
}

/// Upper bound on the DTB size we are willing to look at.
const MAX_DTB_SIZE: usize = 2 << 20;

/// Access to the physical frame allocator; same rules as [`kernel`].
///
/// # Safety
///
/// Same as `kernel()`: single hart, supervisor interrupts off, no overlapping references.
#[allow(dead_code)]
unsafe fn frames() -> &'static mut FrameAllocator {
    &mut *core::ptr::addr_of_mut!(FRAMES)
}

/// Turn the firmware's DTB pointer into a byte slice: `Ok(None)` if it is null, an error if it
/// is misaligned or its header is not a device tree header. The size comes from the header and
/// is capped.
///
/// # Safety
///
/// If non-null, `dtb` must point to readable memory holding at least the 8-byte DTB header,
/// and as many bytes as the header's `totalsize` says (capped at `MAX_DTB_SIZE`).
unsafe fn dtb_slice(dtb: u64) -> Result<Option<&'static [u8]>, DtbError> {
    if dtb == 0 {
        return Ok(None);
    }
    if dtb & 3 != 0 {
        return Err(DtbError::Misaligned);
    }
    let head = &*(dtb as *const [u8; 8]);
    let size = dtb::header_size(head, MAX_DTB_SIZE)?;
    Ok(Some(core::slice::from_raw_parts(dtb as *const u8, size)))
}

/// Say what had to be guessed or ignored. Silence here would hide a wrong memory map.
fn report_source(source: Source) {
    let fallback = || {
        kprintln!(
            "assuming {} MiB of RAM at {:#x}",
            FALLBACK_REGION.size >> 20,
            FALLBACK_REGION.base
        );
    };
    match source {
        Source::Dtb => {}
        Source::Fallback(FallbackReason::NoDtb) => {
            kprint!("[kernel] warning: no device tree, ");
            fallback();
        }
        Source::Fallback(FallbackReason::BadDtb(e)) => {
            kprint!("[kernel] warning: bad device tree ({:?}), ", e);
            fallback();
        }
    }
}

/// Print the plan: each RAM bank, the usable total, the pool, the untyped blocks, and a warning
/// for everything that was ignored.
fn report_plan(map: &DtbMemory, plan: &MemoryPlan, kernel: Range) {
    for bank in plan.banks.ranges() {
        if bank.start <= kernel.start && kernel.end <= bank.end {
            kprintln!(
                "[kernel] memory: RAM {:#x}..{:#x} ({} MiB), kernel {:#x}..{:#x}",
                bank.start,
                bank.end,
                bank.len() >> 20,
                kernel.start,
                kernel.end
            );
        } else {
            kprintln!(
                "[kernel] memory: RAM {:#x}..{:#x} ({} MiB)",
                bank.start,
                bank.end,
                bank.len() >> 20
            );
        }
    }
    for r in map.reserved() {
        kprintln!(
            "[kernel] memory: reserved by the device tree {:#x}..{:#x}",
            r.base,
            r.base.saturating_add(r.size)
        );
    }
    kprintln!(
        "[kernel] memory: {} MiB usable in {} range(s), pool {:#x}..{:#x} ({} KiB)",
        plan.usable.total() >> 20,
        plan.usable.ranges().len(),
        plan.pool.start,
        plan.pool.end,
        plan.pool.len() >> 10
    );
    let blocks = plan.untyped.blocks();
    kprintln!(
        "[kernel] untyped: {} blocks, {} MiB (largest 2^{} bytes)",
        blocks.len(),
        plan.untyped.total() >> 20,
        blocks.iter().map(|b| b.bits).max().unwrap_or(0)
    );

    let d = &plan.diag;
    if d.ram_ranges_ignored > 0 {
        kprintln!(
            "[kernel] warning: {} RAM range(s) in the device tree beyond the first {} are ignored",
            d.ram_ranges_ignored,
            MAX_RAM_RANGES
        );
    }
    if d.reserved_ranges_ignored > 0 {
        kprintln!(
            "[kernel] warning: {} reserved range(s) in the device tree beyond the first {} are \
             ignored; memory they cover may be in use",
            d.reserved_ranges_ignored,
            MAX_RESERVED_RANGES
        );
    }
    if d.ram_entries_invalid > 0 {
        kprintln!(
            "[kernel] warning: {} RAM entr(ies) in the device tree are unusable",
            d.ram_entries_invalid
        );
    }
    if d.reserved_entries_wrapping > 0 {
        kprintln!(
            "[kernel] warning: {} reserved entr(ies) run past the end of the address space; \
             everything above them is treated as reserved",
            d.reserved_entries_wrapping
        );
    }
    if d.above_identity_bytes > 0 {
        kprintln!(
            "[kernel] warning: {} MiB of RAM at or above {:#x} cannot be identity-mapped and is not used",
            d.above_identity_bytes >> 20,
            sv39::IDENTITY_LIMIT
        );
    }
    if d.in_user_window_bytes > 0 {
        kprintln!(
            "[kernel] warning: {} MiB of RAM inside the user window {:#x}..{:#x} is not used",
            d.in_user_window_bytes >> 20,
            aspace::USER_BASE,
            aspace::USER_LIMIT
        );
    }
    if plan.untyped.dropped_bytes() > 0 {
        kprintln!(
            "[kernel] warning: {} KiB of free memory did not fit the untyped table and is not used",
            plan.untyped.dropped_bytes() >> 10
        );
    }
}

/// Read the memory map from the device tree, work out what each page of RAM is for, set up the
/// frame pool and report. See `meminit` and ADR-0011.
///
/// Stops the boot (panics) if the kernel is not inside RAM it can address, if there is no room
/// for the pool, or if the plan fails its own check.
///
/// # Safety
///
/// `dtb` is the pointer OpenSBI passed (or 0); see `dtb_slice`. Must be called once, before
/// `rust_paging_init` and `rust_kernel_init`, with the real kernel image bounds from the
/// linker script.
#[no_mangle]
pub unsafe extern "C" fn rust_mem_init(dtb: u64, kernel_start: u64, kernel_end: u64) {
    let blob = dtb_slice(dtb);
    let (map, source) = meminit::memory_map(blob);
    report_source(source);
    let dtb_range = match blob {
        Ok(Some(b)) => Some(Range {
            start: dtb,
            end: dtb.saturating_add(b.len() as u64),
        }),
        _ => None,
    };
    let kernel = Range {
        start: kernel_start,
        end: kernel_end,
    };
    let plan = &mut *core::ptr::addr_of_mut!(PLAN);
    if let Err(e) = meminit::plan(&map, kernel, dtb_range, plan) {
        panic!("memory plan failed: {:?}", e);
    }
    if let Err(why) = meminit::verify(plan, &map, kernel, dtb_range) {
        panic!("memory plan check failed: {}", why);
    }
    if let Err(e) = frames().init(plan.pool.start, plan.pool.len()) {
        panic!("frame pool setup failed: {:?}", e);
    }
    report_plan(&map, plan, kernel);
    kprintln!(
        "[kernel] frames: {} free of {} ({} KiB each)",
        frames().free_count(),
        frames().total_frames(),
        PAGE_SIZE >> 10
    );
}

/// The one and only access path to the kernel state.
///
/// # Safety
///
/// The caller must be the only code touching `KERNEL` right now. This holds
/// because the kernel runs on one hart with supervisor interrupts disabled
/// while in S-mode, so no trap can interrupt kernel code and no second
/// reference can exist (see ADR-0005). Do not keep the returned reference
/// across a call that returns to user mode.
unsafe fn kernel() -> &'static mut KernelState {
    &mut *core::ptr::addr_of_mut!(KERNEL)
}

/// A user program embedded in the kernel image (C: `UserImage`).
#[repr(C)]
#[derive(Copy, Clone)]
pub struct UserImage {
    /// First byte.
    pub start: u64,
    /// One past the last byte.
    pub end: u64,
}

/// One thread to create (C: `ThreadSpec`): which image to load, and where it starts.
#[repr(C)]
#[derive(Copy, Clone)]
pub struct ThreadSpec {
    pub image: u32,
    /// Scheduling priority, 0 (lowest) to 255 (highest).
    pub priority: u8,
    /// Time slice in timer ticks (0 is taken as 1).
    pub slice_ticks: u8,
    pub reserved: u16,
    /// Start address inside the program, or 0 for the entry point named in its ELF header.
    /// A program with several threads' code in one image (the test flavour) uses this.
    pub entry: u64,
}

/// Build the thread table and return the index of the thread to start (or `NO_THREAD`).
///
/// Each thread gets its own address space, built from the ELF program `images[spec.image]` by
/// `aspace::build_user_space_elf`. The images are read-only data in the kernel image; each is
/// checked to lie inside it before a byte is read.
///
/// # Safety
///
/// `images` must point to `nimages` readable `UserImage`s and `specs` to `nspecs` readable
/// `ThreadSpec`s (either may be null if its count is 0). Must be called once, after
/// `rust_paging_init` and before the first trap.
#[no_mangle]
pub unsafe extern "C" fn rust_kernel_init(
    images: *const UserImage,
    nimages: u32,
    specs: *const ThreadSpec,
    nspecs: u32,
) -> u32 {
    let images: &[UserImage] = if images.is_null() || nimages == 0 {
        &[]
    } else {
        core::slice::from_raw_parts(images, nimages as usize)
    };
    let specs: &[ThreadSpec] = if specs.is_null() || nspecs == 0 {
        &[]
    } else {
        core::slice::from_raw_parts(specs, nspecs as usize)
    };
    let image = *core::ptr::addr_of!(IMAGE);
    let kernel_root = *core::ptr::addr_of!(KERNEL_ROOT);
    if kernel_root == 0 || specs.len() > MAX_THREADS {
        kprintln!("[kernel] cannot create threads: paging not ready or too many threads");
        return NO_THREAD;
    }

    let mut inits = [ThreadInit {
        entry: 0,
        sp: 0,
        satp: 0,
    }; MAX_THREADS];
    for (i, spec) in specs.iter().enumerate() {
        let Some(img) = images.get(spec.image as usize) else {
            kprintln!("[kernel] thread {}: no program image {}", i, spec.image);
            return NO_THREAD;
        };
        if img.start < image.rodata_start || img.end < img.start || img.end > image.rodata_end {
            kprintln!(
                "[kernel] thread {}: program image is outside the kernel's rodata",
                i
            );
            return NO_THREAD;
        }
        // SAFETY: the range lies inside the kernel's read-only data, which is mapped.
        let bytes =
            core::slice::from_raw_parts(img.start as *const u8, (img.end - img.start) as usize);
        let free_before = frames().free_count();
        let (space, entry) = match aspace::build_user_space_elf(
            &mut IdentityMem,
            frames(),
            kernel_root,
            bytes,
            (i + 1) as u16,
        ) {
            Ok(built) => built,
            Err(e) => {
                kprintln!("[kernel] thread {}: cannot load program: {:?}", i, e);
                return NO_THREAD;
            }
        };
        let entry = if spec.entry == 0 {
            entry
        } else {
            // The image parsed once already, so it parses again; the entry must be code.
            let ok = elf::parse(bytes, USER_BASE, aspace::PROGRAM_LIMIT)
                .is_ok_and(|p| p.is_code(spec.entry));
            if !ok {
                kprintln!(
                    "[kernel] thread {}: start address {:#x} is not code",
                    i,
                    spec.entry
                );
                return NO_THREAD;
            }
            spec.entry
        };
        (*core::ptr::addr_of_mut!(SPACE_COST))[i] = (free_before - frames().free_count()) as u32;
        inits[i] = ThreadInit {
            entry,
            sp: USER_STACK_TOP,
            satp: space.satp,
        };
    }
    *core::ptr::addr_of_mut!(FREE_AFTER_INIT) = frames().free_count();
    kprintln!(
        "[kernel] threads: {} address spaces built, {} frames free",
        specs.len(),
        frames().free_count()
    );
    let k = kernel();
    k.init_threads(&inits[..specs.len()]);
    // The untyped blocks are known to the core as objects; no thread holds a capability to them yet.
    k.load_untyped(&(*core::ptr::addr_of!(PLAN)).untyped);
    // Thread 0 is the root task: record its kernel-owned boot space and its kernel-created
    // level-1 link, then give it the capabilities (slots 0 to 14, ADR-0020, ADR-0024).
    if !specs.is_empty() {
        let root = aspace::UserSpace::from_satp(inits[0].satp).root;
        let l1_pte = IdentityMem.read_u64(root + (USER_BASE >> 30) * 8);
        if l1_pte & sv39::PTE_V == 0 || sv39::is_leaf(l1_pte) {
            kprintln!("[kernel] thread 0: boot address space has no level-1 table");
            return NO_THREAD;
        }
        let l1 = sv39::pte_pa(l1_pte);
        if !k.maps.add_boot_space(root, l1) {
            kprintln!("[kernel] thread 0: cannot record boot address space");
            return NO_THREAD;
        }
        k.give_boot_caps(0);
    }
    for (i, spec) in specs.iter().enumerate() {
        k.set_priority(i, spec.priority);
        k.set_slice(i, spec.slice_ticks);
    }
    // The first thread to run is the best one, not necessarily thread 0.
    k.begin()
}

/// The `satp` value of a thread's address space (0 if it has none or the index is bad).
#[no_mangle]
pub extern "C" fn rust_get_thread_satp(thread_idx: u32) -> u64 {
    let idx = thread_idx as usize;
    if idx >= MAX_THREADS {
        return 0;
    }
    // SAFETY: see `kernel()`.
    unsafe { kernel().threads[idx].satp }
}

#[no_mangle]
pub extern "C" fn rust_kernel_handle_trap(
    _current_frame: *mut TrapFrame,
    scause: u64,
    stval: u64,
    irq: u32,
    irq_data: u64,
) -> HalAction {
    ktrace!("trap scause={:#x} stval={:#x} irq={}", scause, stval, irq);

    // SAFETY: called only from the trap path, with supervisor interrupts off.
    unsafe { reap_dead_spaces() };

    // SAFETY: as above.
    let (action, event) = unsafe { kernel().handle_trap_with_irq(scause, stval, irq, irq_data) };

    report(event);
    // Capabilities may have gone in this trap; take what they held out of the page tables before
    // user code runs again.
    // SAFETY: as above.
    while let Some(removal) = unsafe { kernel().maps.take_removal() } {
        report(removal);
    }

    // In the test build, a broken scheduler invariant is a failed test.
    #[cfg(feature = "ktest")]
    {
        // SAFETY: as above.
        assert!(
            unsafe { kernel().invariant_holds() },
            "scheduler invariant broken"
        );
    }

    ktrace!("  -> run thread {}", action.next_thread_idx);

    action
}

/// Give back the address spaces of threads that have died (task T3.3).
///
/// Runs at the start of every trap, when the hardware is using the `satp` of the thread that
/// trapped. The core never hands out that space (`take_dead_space`), so nothing is freed that the
/// hardware could still walk. Each space must return exactly the frames it took when it was
/// built; anything else is a leak or a double free and is reported loudly (the test build fails).
///
/// # Safety
///
/// Called from the trap path only, with supervisor interrupts off (see `kernel()`).
unsafe fn reap_dead_spaces() {
    while let Some((tid, satp)) = kernel().take_dead_space() {
        let space = aspace::UserSpace::from_satp(satp);
        // Remove every capability and record naming the boot space before its page tables are
        // freed (ADR-0024). Untyped frames and page tables stay with their capabilities; only
        // the kernel-taken boot frames are returned by `destroy_user_space`.
        kernel().purge_boot_space(space.root);
        let free_before = frames().free_count();
        let freed = aspace::destroy_user_space(&mut IdentityMem, frames(), space);
        let returned = frames().free_count() - free_before;
        let expected = (*core::ptr::addr_of!(SPACE_COST))[tid] as usize;
        *core::ptr::addr_of_mut!(SPACES_FREED) += 1;
        *core::ptr::addr_of_mut!(FRAMES_FREED) += freed;
        if freed != expected || returned != freed {
            kprintln!(
                "\n[kernel] LEAK: thread {} space took {} frames, gave back {} ({} reached the pool)",
                tid,
                expected,
                freed,
                returned
            );
            #[cfg(feature = "ktest")]
            {
                kprintln!("KTEST FAIL: address space frames not returned exactly");
                console::poweroff(1);
            }
        } else {
            kprintln!(
                "\n[kernel] thread {} address space freed: {} frames, {} free",
                tid,
                freed,
                frames().free_count()
            );
        }
    }
}

/// Turn an event from the core into console output.
fn report(event: Event) {
    match event {
        Event::None => {}
        Event::ZeroMemory { base, len } => {
            // SAFETY: the core only asks for ranges it took from an untyped block, and untyped blocks
            // lie in usable RAM, which the kernel maps read-write at its own address (ADR-0010, ADR-0011).
            // No kernel object lives there: the plan removed the image, the pool and the device tree.
            unsafe { core::ptr::write_bytes(base as *mut u8, 0, len as usize) };
        }
        Event::InitSpace { .. }
        | Event::LinkTable { .. }
        | Event::UnlinkTable { .. }
        | Event::MapPage { .. }
        | Event::UnmapPage { .. } => {
            // SAFETY: the core takes every table and page from untyped memory, which lies in RAM
            // that the kernel maps at its own address; KERNEL_ROOT was written once at boot.
            let done = mapping::apply(&mut IdentityMem, unsafe { KERNEL_ROOT }, event);
            assert!(done, "page tables disagree with the kernel's record");
        }
        Event::PutChar(byte) => console::putc(byte),
        Event::KtestDone { code, dead_mask } => ktest_done(code, dead_mask),
        Event::UartInput(byte) => {
            let shown = if (0x20..0x7f).contains(&byte) {
                byte as char
            } else {
                '.'
            };
            kprintln!("\n[uart] rx '{}' ({:#04x})", shown, byte);
        }
        Event::ThreadExited { tid, status } => {
            kprintln!("\n[kernel] thread {} exited with status {}", tid, status);
        }
        Event::ThreadKilled {
            tid,
            scause,
            sepc,
            stval,
        } => {
            kprintln!(
                "\n[kernel] thread {} killed: scause={:#x} sepc={:#x} stval={:#x} ({})",
                tid,
                scause,
                sepc,
                stval,
                exception_name(scause)
            );
        }
    }
}

/// Threads that the in-kernel test expects to be dead at the end: 1 (illegal
/// instruction), 3 (called `SYS_EXIT`), the isolation threads 4 and 5 and the thirteen
/// threads 6 to 18 that misbehave in some way and must be killed, see `user/ktest.S`.
/// Thread 0 (the checker) and 2 (the spinner) are still alive.
#[cfg(feature = "ktest")]
const KTEST_EXPECTED_DEAD_MASK: u32 = 0b111_1111_1111_1111_1010;

/// The test program has finished: print the verdict and power QEMU off with it.
#[cfg(feature = "ktest")]
fn ktest_done(code: u64, dead_mask: u32) {
    // SAFETY: called from the trap path (see `kernel()`).
    let (freed_spaces, free_now, free_at_init, freed_frames) = unsafe {
        (
            *core::ptr::addr_of!(SPACES_FREED),
            frames().free_count(),
            *core::ptr::addr_of!(FREE_AFTER_INIT),
            *core::ptr::addr_of!(FRAMES_FREED),
        )
    };
    // Every dead thread's space must have been given back, and the pool must hold exactly
    // what it held after boot plus what came back. The checker is alive, so at this trap every
    // dead thread has been reaped.
    if code == 0 && dead_mask == KTEST_EXPECTED_DEAD_MASK {
        if freed_spaces != dead_mask.count_ones() || free_now != free_at_init + freed_frames {
            kprintln!(
                "\nKTEST FAIL: {} spaces freed for {} dead threads; {} frames free, expected {}",
                freed_spaces,
                dead_mask.count_ones(),
                free_now,
                free_at_init + freed_frames
            );
            console::poweroff(1);
        }
        kprintln!("\nKTEST PASS");
        console::poweroff(0);
    }
    kprint!("\nKTEST FAIL: check {} failed", code);
    let list = |label: &str, mask: u32| {
        if mask != 0 {
            kprint!("; {}:", label);
            for tid in (0..u32::BITS).filter(|t| mask & (1 << t) != 0) {
                kprint!(" {}", tid);
            }
        }
    };
    list(
        "alive, should be dead",
        KTEST_EXPECTED_DEAD_MASK & !dead_mask,
    );
    list(
        "dead, should be alive",
        dead_mask & !KTEST_EXPECTED_DEAD_MASK,
    );
    kprintln!();
    console::poweroff(1);
}

#[cfg(not(feature = "ktest"))]
fn ktest_done(_code: u64, _dead_mask: u32) {}

/// Pointer to the saved register frame of a thread, or null for a bad index.
#[no_mangle]
pub extern "C" fn rust_get_thread_frame(thread_idx: u32) -> *mut TrapFrame {
    let idx = thread_idx as usize;
    if idx >= MAX_THREADS {
        return core::ptr::null_mut();
    }
    // SAFETY: see `kernel()`; `idx` is in range. The frame has a fixed address
    // because the table is a static array.
    unsafe { core::ptr::addr_of_mut!(kernel().threads[idx].frame) }
}

/// Which kernel-mode fault the test build should provoke on this boot: the number after
/// `kfault=` in the kernel command line (`-append "kfault=3"` under QEMU), or 0 if there is none
/// or it cannot be read. Test builds only; see `scripts/kfault-test.sh`.
///
/// The device-tree blob is not part of the kernel's address space once paging is on, so the HAL
/// must call this before it enables paging.
///
/// # Safety
///
/// Same as `rust_mem_init`: `dtb` is the pointer OpenSBI passed (or 0).
#[cfg(feature = "ktest")]
#[no_mangle]
pub unsafe extern "C" fn rust_ktest_fault_case(dtb: u64) -> u64 {
    let Ok(Some(blob)) = dtb_slice(dtb) else {
        return 0;
    };
    match dtb::bootargs(blob) {
        Ok(Some(args)) => dtb::bootarg_u64(args, b"kfault").unwrap_or(0),
        _ => 0,
    }
}

/// Build the kernel's address space and return the `satp` value that activates it,
/// or 0 on failure. The caller (HAL) writes `satp` and flushes the TLB.
///
/// # Safety
///
/// `image` must point to one `ImageLayout`, and `mmio` to `mmio_count` `MmioRegion`s (it
/// may be null if the count is 0). Must be called once, after `rust_mem_init`.
#[no_mangle]
pub unsafe extern "C" fn rust_paging_init(
    image: *const ImageLayout,
    mmio: *const MmioRegion,
    mmio_count: u32,
) -> u64 {
    if image.is_null() {
        return 0;
    }
    let mmio: &[MmioRegion] = if mmio.is_null() || mmio_count == 0 {
        &[]
    } else {
        core::slice::from_raw_parts(mmio, mmio_count as usize)
    };
    let plan = &*core::ptr::addr_of!(PLAN);
    if plan.usable.is_empty() {
        kprintln!("[kernel] paging: no memory plan (rust_mem_init has not run)");
        return 0;
    }
    match layout::build_kernel_map(
        &mut IdentityMem,
        frames(),
        &*image,
        plan.usable.ranges(),
        mmio,
    ) {
        Ok(root) => {
            KERNEL_ROOT = root;
            IMAGE = *image;
            kprintln!(
                "[kernel] paging: Sv39 kernel map built, root {:#x}, {} frames free",
                root,
                frames().free_count()
            );
            sv39::satp_value(root, 0)
        }
        Err(e) => {
            kprintln!("[kernel] paging: cannot build kernel map: {:?}", e);
            0
        }
    }
}
