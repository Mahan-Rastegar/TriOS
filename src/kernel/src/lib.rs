// `no_std` for the kernel build; under `cargo test` the host standard library is
// available so the scheduler logic can be unit-tested on the development machine.
#![cfg_attr(not(test), no_std)]

// The FFI layer and the panic handler only make sense on the target: they need
// the C HAL symbols and would clash with the host test harness.
#[cfg(not(test))]
pub mod ffi;
pub mod sched;

#[cfg(not(test))]
use core::panic::PanicInfo;

#[cfg(not(test))]
extern "C" {
    fn plat_uart_putc(c: u8);
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    for &b in b"\r\n!KERNEL PANIC!\r\n" {
        unsafe {
            plat_uart_putc(b);
        }
    }
    loop {
        core::hint::spin_loop();
    }
}
