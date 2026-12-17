// SPDX-License-Identifier: GPL-3.0-or-later
//! Demo thread that misbehaves on purpose: it prints "[BAD] " and then executes an illegal
//! instruction. The kernel must terminate this thread and nothing else (task T1.2): ping and
//! pong keep running.
#![no_std]
#![no_main]

use core::arch::asm;

fn run() -> usize {
    trios::puts("[BAD] ");
    // SAFETY: none; this is the point. The all-zero encoding is defined to be illegal.
    unsafe { asm!(".word 0x00000000") };
    0
}

trios::main!(run);
