//! The boundary with the C HAL: the only place in the kernel crate that uses
//! `unsafe` and global mutable state.

use crate::sched::{HalAction, KernelState, TrapFrame, MAX_THREADS};

extern "C" {
    fn plat_uart_putc(c: u8);
}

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
) -> HalAction {
    // SAFETY: called only from the trap path, with supervisor interrupts off.
    let (action, out_char) = unsafe { kernel().handle_trap(scause, stval) };

    if let Some(ch) = out_char {
        // SAFETY: plat_uart_putc is a plain polling UART write in the HAL.
        unsafe {
            plat_uart_putc(ch);
        }
    }

    action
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
