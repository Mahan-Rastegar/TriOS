// SPDX-License-Identifier: GPL-3.0-or-later
//! Demo thread: prints "[PONG]" and a newline forever, yielding after each line (task T3.1).
#![no_std]
#![no_main]

fn run() -> usize {
    loop {
        trios::puts("[PONG]\r\n");
        trios::busy_wait(2_000_000);
        trios::yield_now();
    }
}

trios::main!(run);
