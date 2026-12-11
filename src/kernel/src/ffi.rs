//! The boundary with the C HAL: the only place in the kernel crate that uses
//! `unsafe` and global mutable state.

use crate::console;
use crate::sched::{Event, HalAction, KernelState, TrapFrame, MAX_THREADS};

static mut KERNEL: KernelState = KernelState::new();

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

    ktrace!("  -> run thread {}", action.next_thread_idx);

    action
}

/// Turn an event from the core into console output.
fn report(event: Event) {
    match event {
        Event::None => {}
        Event::PutChar(byte) => console::putc(byte),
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
