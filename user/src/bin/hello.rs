// SPDX-License-Identifier: GPL-3.0-or-later
//! The "hello" client (task T4.11): waits until the root task has given it an endpoint capability, then calls
//! the server over IPC again and again and prints what it gets back.
#![no_std]
#![no_main]

use trios::{call, cap_info, print_number, putc, puts, sleep, Message, HELLO_LABEL};

/// Where the root task puts the endpoint capability.
const SERVER: usize = 1;

fn run() -> usize {
    // The capability appears when the root task has set everything up.
    while cap_info(SERVER).is_err() {
        sleep(1);
    }
    let mut n = 0usize;
    loop {
        let r = call(
            SERVER,
            Message {
                label: HELLO_LABEL,
                words: [n, 0, 0, 0],
            },
        );
        puts("[HELLO] #");
        print_number(n);
        if r.error == 0 && r.msg.words[1] == n + 1000 && r.msg.words[0] == 7 {
            puts(": the server says \"");
            for b in r.msg.words[2].to_le_bytes().iter().take_while(|&&b| b != 0) {
                putc(*b);
            }
            puts("\" (badge ");
            print_number(r.msg.words[0]);
            puts(")\r\n");
        } else {
            puts(": FAILED\r\n");
        }
        n += 1;
        sleep(3);
    }
}

trios::main!(run);
