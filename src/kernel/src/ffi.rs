//! The boundary with the C HAL: the only place in the kernel crate that uses
//! `unsafe` and global mutable state.

use crate::console;
use crate::frames::FrameAllocator;
use crate::meminit::{self, FallbackReason, Source};
use crate::sched::{Event, HalAction, KernelState, TrapFrame, MAX_THREADS};

static mut KERNEL: KernelState = KernelState::new();
static mut FRAMES: FrameAllocator = FrameAllocator::new();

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

/// Turn the firmware's DTB pointer into a byte slice, or `None` if it is null or has no
/// valid header. The size comes from the header and is capped.
///
/// # Safety
///
/// If non-null, `dtb` must point to readable memory holding at least the 8-byte DTB header,
/// and as many bytes as the header's `totalsize` says (capped at `MAX_DTB_SIZE`).
unsafe fn dtb_slice(dtb: u64) -> Option<&'static [u8]> {
    if dtb == 0 || dtb & 3 != 0 {
        return None;
    }
    let head = core::slice::from_raw_parts(dtb as *const u8, 8);
    let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let size = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if magic != 0xd00d_feed || !(40..=MAX_DTB_SIZE).contains(&size) {
        return None;
    }
    Some(core::slice::from_raw_parts(dtb as *const u8, size))
}

/// Read the memory map from the device tree, initialise the frame allocator and report.
///
/// # Safety
///
/// `dtb` is the pointer OpenSBI passed (or 0); see `dtb_slice`. Must be called once, before
/// `rust_kernel_init`, with the real kernel image bounds from the linker script.
#[no_mangle]
pub unsafe extern "C" fn rust_mem_init(dtb: u64, kernel_start: u64, kernel_end: u64) {
    let blob = dtb_slice(dtb);
    let (region, source) = meminit::choose_region(blob);
    match source {
        Source::Dtb => {}
        Source::Fallback(FallbackReason::NoDtb) => {
            kprintln!("[kernel] warning: no device tree, assuming default RAM");
        }
        Source::Fallback(FallbackReason::BadDtb(e)) => {
            kprintln!(
                "[kernel] warning: bad device tree ({:?}), assuming default RAM",
                e
            );
        }
    }
    let dtb_range = blob.map(|b| (dtb, dtb + b.len() as u64));
    if meminit::setup_frames(frames(), region, kernel_end, dtb_range).is_err() {
        panic!("frame allocator setup failed");
    }
    kprintln!(
        "[kernel] memory: RAM {:#x}..{:#x} ({} MiB), kernel {:#x}..{:#x}",
        region.base,
        region.base + region.size,
        region.size >> 20,
        kernel_start,
        kernel_end
    );
    kprintln!(
        "[kernel] frames: {} free of {} (4 KiB each)",
        frames().free_count(),
        frames().total_frames()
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

/// Build the thread table from `count` user entry points and return the index
/// of the thread to start (or `NO_THREAD`).
///
/// # Safety
///
/// `entries` must point to `count` readable `u64` values (it may be null if
/// `count` is 0). Must be called once, before the first trap.
#[no_mangle]
pub unsafe extern "C" fn rust_kernel_init(entries: *const u64, count: u32) -> u32 {
    let entries: &[u64] = if entries.is_null() || count == 0 {
        &[]
    } else {
        core::slice::from_raw_parts(entries, count as usize)
    };
    kernel().init(entries)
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
    let (action, event) = unsafe { kernel().handle_trap_with_irq(scause, stval, irq, irq_data) };

    report(event);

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

/// Turn an event from the core into console output.
fn report(event: Event) {
    match event {
        Event::None => {}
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
                "\n[kernel] thread {} killed: scause={:#x} sepc={:#x} stval={:#x}",
                tid,
                scause,
                sepc,
                stval
            );
        }
    }
}

/// Threads that the in-kernel test expects to be dead at the end: 1 (illegal
/// instruction) and 3 (called `SYS_EXIT`), see `user/ktest.S`.
#[cfg(feature = "ktest")]
const KTEST_EXPECTED_DEAD_MASK: u32 = 0b1010;

/// The test program has finished: print the verdict and power QEMU off with it.
#[cfg(feature = "ktest")]
fn ktest_done(code: u64, dead_mask: u32) {
    if code == 0 && dead_mask == KTEST_EXPECTED_DEAD_MASK {
        kprintln!("\nKTEST PASS");
        console::poweroff(0);
    }
    kprintln!(
        "\nKTEST FAIL: check {} failed, dead threads {:#b} (expected {:#b})",
        code,
        dead_mask,
        KTEST_EXPECTED_DEAD_MASK
    );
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
