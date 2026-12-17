// SPDX-License-Identifier: GPL-3.0-or-later
//! Demo thread: prints "[PING] " forever, yielding after each line (task T3.1).
#![no_std]
#![no_main]

fn run() -> usize {
    loop {
        trios::puts("[PING] ");
        trios::busy_wait(2_000_000);
        trios::yield_now();
    }
}

trios::main!(run);
