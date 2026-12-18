// SPDX-License-Identifier: GPL-3.0-or-later
//! Background thread at the lowest priority: it runs only while every other thread sleeps, so it
//! doubles as the system's idle thread and shows that priorities work (tasks T3.4, T3.5).
#![no_std]
#![no_main]

fn run() -> usize {
    loop {
        trios::puts("[IDLE] ");
        trios::busy_wait(2_000_000);
    }
}

trios::main!(run);
