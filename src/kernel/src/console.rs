// SPDX-License-Identifier: GPL-3.0-or-later
//! Kernel console on the UART, for diagnostics.
//!
//! This is *not* part of the verified core: it formats text and talks to the
//! hardware through the C HAL. The core returns events as data and `ffi.rs`
//! prints them.

use core::fmt::{self, Write};

extern "C" {
    fn plat_uart_putc(c: u8);
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    fn plat_poweroff(status: u32) -> !;
}

/// Stop QEMU with an exit status (0 = success). Used by the in-kernel tests.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
pub fn poweroff(status: u32) -> ! {
    // SAFETY: writes the QEMU test-finisher register in the HAL and never returns.
    unsafe { plat_poweroff(status) }
}

/// Write one raw byte to the UART.
pub fn putc(byte: u8) {
    // SAFETY: plat_uart_putc is a polling write to the UART in the HAL.
    unsafe { plat_uart_putc(byte) }
}

struct Console;

impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                putc(b'\r'); // serial terminals want CR LF
            }
            putc(byte);
        }
        Ok(())
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let _ = Console.write_fmt(args);
}

/// Print to the kernel console.
#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => { $crate::console::_print(format_args!($($arg)*)) };
}

/// Print a line (`\n` is sent as CR LF) to the kernel console.
#[macro_export]
macro_rules! kprintln {
    () => { $crate::kprint!("\n") };
    ($($arg:tt)*) => { $crate::kprint!("{}\n", format_args!($($arg)*)) };
}

/// Like `kprintln!`, but compiled in only with the `trace` cargo feature
/// (`make TRACE=1`). The arguments are still type-checked when it is off.
#[macro_export]
macro_rules! ktrace {
    ($($arg:tt)*) => {
        if cfg!(feature = "trace") {
            $crate::kprintln!("[trace] {}", format_args!($($arg)*));
        }
    };
}
