// SPDX-License-Identifier: GPL-3.0-or-later
//! Demo thread: prints "[PING] " forever, sleeping one tick after each line (tasks T3.1, T3.5).
#![no_std]
#![no_main]

fn run() -> usize {
    loop {
        trios::puts("[PING] ");
        trios::busy_wait(2_000_000);
        trios::sleep(1);
    }
}

trios::main!(run);
