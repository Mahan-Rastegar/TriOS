// SPDX-License-Identifier: GPL-3.0-or-later
// `no_std` for the kernel build; under `cargo test` the host standard library is
// available so the scheduler logic can be unit-tested on the development machine.
#![cfg_attr(not(test), no_std)]

// The console, the FFI layer and the panic handler only make sense on the
// target: they need the C HAL symbols and would clash with the host test harness.
#[cfg(not(test))]
#[macro_use]
pub mod console;
pub mod aspace;
pub mod caps;
pub mod dtb;
pub mod elf;
#[cfg(not(test))]
pub mod ffi;
pub mod frames;
pub mod ipc;
pub mod layout;
pub mod mapping;
pub mod meminit;
pub mod notify;
pub mod regions;
pub mod sched;
pub mod sv39;
#[cfg(test)]
mod testutil;
pub mod threads;
pub mod untyped;

#[cfg(not(test))]
use core::panic::PanicInfo;

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // `info` prints the source location and the message.
    kprintln!("\n!KERNEL PANIC! {}", info);
    #[cfg(feature = "ktest")]
    {
        kprintln!("KTEST FAIL: kernel panic");
        console::poweroff(1);
    }
    #[cfg(not(feature = "ktest"))]
    loop {
        core::hint::spin_loop();
    }
}
