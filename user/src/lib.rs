// SPDX-License-Identifier: GPL-3.0-or-later
//! The runtime every TriOS user program links against: the system call wrappers, the entry
//! point and a panic handler. The call numbers must match `include/abi/trios_abi.h`;
//! `scripts/check-user-abi.sh` compares them.
#![no_std]

use core::arch::asm;

pub const SYS_PUTC: usize = 1;
pub const SYS_YIELD: usize = 2;
pub const SYS_EXIT: usize = 3;
pub const SYS_GETTID: usize = 4;
pub const SYS_SLEEP: usize = 5;

pub const ERR_OK: usize = 0;

/// One system call: `a7` = number, `a0` = argument; returns `(error, value)` from `a0`, `a1`.
#[inline(always)]
fn syscall(number: usize, arg0: usize) -> (usize, usize) {
    let (err, value);
    // SAFETY: `ecall` traps into the kernel, which preserves every register except a0 and a1.
    unsafe {
        asm!(
            "ecall",
            in("a7") number,
            inlateout("a0") arg0 => err,
            lateout("a1") value,
            options(nostack),
        );
    }
    (err, value)
}

/// Print one byte on the console.
pub fn putc(byte: u8) {
    syscall(SYS_PUTC, usize::from(byte));
}

/// Print a string on the console.
pub fn puts(text: &str) {
    for &b in text.as_bytes() {
        putc(b);
    }
}

/// Give up the CPU until the scheduler runs this thread again.
pub fn yield_now() {
    syscall(SYS_YIELD, 0);
}

/// Block for `ticks` timer ticks (a tick is about 100 ms on QEMU `virt`); 0 acts like `yield_now`.
/// Other threads, including lower-priority ones, run meanwhile.
pub fn sleep(ticks: usize) {
    syscall(SYS_SLEEP, ticks);
}

/// The calling thread's id.
pub fn gettid() -> usize {
    syscall(SYS_GETTID, 0).1
}

/// End this thread with `status`.
pub fn exit(status: usize) -> ! {
    syscall(SYS_EXIT, status);
    // The kernel never resumes a thread that exited.
    loop {
        core::hint::spin_loop();
    }
}

/// Waste some time without being optimised away.
pub fn busy_wait(rounds: u32) {
    for i in 0..rounds {
        core::hint::black_box(i);
    }
}

/// Entry point named in `user.ld`: the kernel starts the thread here with a valid stack.
///
/// # Safety
///
/// Only the kernel's loader may start it; it calls the program's `trios_main`.
#[no_mangle]
#[link_section = ".text._start"]
pub unsafe extern "C" fn _start() -> ! {
    extern "C" {
        fn trios_main() -> usize;
    }
    exit(trios_main())
}

/// Declare the program's main function: `trios::main!(fn_name)` where
/// `fn fn_name() -> usize` returns the exit status.
#[macro_export]
macro_rules! main {
    ($f:path) => {
        #[no_mangle]
        pub extern "C" fn trios_main() -> usize {
            let f: fn() -> usize = $f;
            f()
        }
    };
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    puts("[user panic]\r\n");
    exit(101)
}
