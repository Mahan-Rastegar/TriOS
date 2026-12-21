// SPDX-License-Identifier: GPL-3.0-or-later
//! The root task (thread 0) and the "hello" server (task T4.11, the Phase 4 exit check).
//!
//! It starts with the capabilities the kernel gives the root task (ADR-0020, ADR-0021): untyped memory in
//! slot 1, a capability for each other boot thread from slot 10. It makes an endpoint out of the untyped
//! memory, makes a send-only copy with a badge that identifies the client, hands that to the client thread
//! with `cap_give`, and then answers calls on the endpoint for ever.
#![no_std]
#![no_main]

use trios::{
    cap_give, cap_mint, puts, recv, reply_recv, untyped_retype, Message, BOOT_THREAD_FIRST,
    BOOT_THREAD_MAX, BOOT_UNTYPED_FIRST, KIND_ENDPOINT, RIGHT_WRITE,
};

/// The root task's slot for the endpoint it makes (the first slot after the thread capabilities).
const ENDPOINT: usize = BOOT_THREAD_FIRST + BOOT_THREAD_MAX;
/// Its slot for the client's badged copy.
const CLIENT_COPY: usize = ENDPOINT + 1;
/// The client is thread 1, so its capability is the first one after the fixed boot capabilities.
const CLIENT_THREAD: usize = BOOT_THREAD_FIRST;
/// Where the client finds its endpoint capability.
const CLIENT_SLOT: usize = 1;
/// What the server tells a client apart by.
const CLIENT_BADGE: usize = 7;

fn run() -> usize {
    if untyped_retype(BOOT_UNTYPED_FIRST, KIND_ENDPOINT, 4, ENDPOINT) != 0
        || cap_mint(ENDPOINT, CLIENT_COPY, RIGHT_WRITE, CLIENT_BADGE) != 0
        || cap_give(CLIENT_THREAD, CLIENT_COPY, CLIENT_SLOT, RIGHT_WRITE) != 0
    {
        puts("[INIT] setup failed\r\n");
        return 1;
    }
    puts("[INIT] hello server ready\r\n");
    // The server: answer each call with the badge of the caller, the number it sent plus 1000, and a greeting.
    let greeting = usize::from_le_bytes(*b"hello\0\0\0");
    let mut got = recv(ENDPOINT);
    loop {
        if got.error != 0 {
            got = recv(ENDPOINT);
            continue;
        }
        let answer = Message {
            label: 0,
            words: [got.badge, got.msg.words[0].wrapping_add(1000), greeting, 0],
        };
        got = reply_recv(ENDPOINT, answer);
    }
}

trios::main!(run);
