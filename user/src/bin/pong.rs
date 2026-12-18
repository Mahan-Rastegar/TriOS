// SPDX-License-Identifier: GPL-3.0-or-later
//! Demo thread: prints "[PONG]" and a newline forever, sleeping two ticks after each line (tasks T3.1, T3.5).
#![no_std]
#![no_main]

fn run() -> usize {
    loop {
        trios::puts("[PONG]\r\n");
        trios::busy_wait(2_000_000);
        trios::sleep(2);
    }
}

trios::main!(run);
