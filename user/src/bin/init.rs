// SPDX-License-Identifier: GPL-3.0-or-later
//! The root task (thread 0) and the "hello" server (task T4.11, the Phase 4 exit check).
//!
//! It starts with the capabilities the kernel gives the root task (ADR-0020, ADR-0021, ADR-0024):
//! untyped memory in slot 1, a capability for the client thread in slot 10, and its own boot
//! address space in slot 14. It first deletes the boot capabilities it does not need so that it
//! has room to load a program, then uses slot 14 to map and write a frame at `0x4020_0000`,
//! unmaps that writable view, executes `fence.i`, maps the same frame read-execute in a new
//! `AddressSpace`, and starts a thread in it. Finally it makes an endpoint out of the untyped
//! memory, makes a send-only copy with a badge that identifies the client, hands that to the
//! client thread with `cap_give`, and answers calls on the endpoint for ever.
#![no_std]
#![no_main]

use trios::{
    cap_delete, cap_give, cap_info, cap_mint, fence_i, frame_map, frame_unmap, pt_map, pt_unmap,
    puts, recv, reply_recv, thread_configure, thread_resume, untyped_retype, wait, Message,
    BOOT_FIRST_FREE_SLOT, BOOT_IRQ_CONTROL, BOOT_SPACE_SLOT, BOOT_THREAD_FIRST, BOOT_UNTYPED_FIRST,
    BOOT_UNTYPED_MAX, KIND_ADDRESS_SPACE, KIND_ENDPOINT, KIND_FRAME, KIND_NOTIFICATION,
    KIND_PAGE_TABLE, KIND_THREAD, KIND_UNTYPED, MAP_R, MAP_W, MAP_X, RIGHT_WRITE, SYS_EXIT,
    SYS_PUTC, SYS_SIGNAL, USER_BASE,
};

/// The root task's slot for the endpoint it makes: the one empty boot slot left with four
/// `Thread` capabilities (slot 15, `a3`; slot 14 is the boot `AddressSpace`, ADR-0024).
const ENDPOINT: usize = BOOT_FIRST_FREE_SLOT;
/// The client is thread 1, so its capability is the first one after the fixed boot capabilities.
const CLIENT_THREAD: usize = BOOT_THREAD_FIRST;
/// Where the client finds its endpoint capability.
const CLIENT_SLOT: usize = 1;
/// What the server tells a client apart by.
const CLIENT_BADGE: usize = 7;

/// The loader needs at least enough untyped memory for a frame, two page tables, an address
/// space, a thread, an endpoint and a notification (about 18 KiB); 32 KiB leaves room for
/// alignment.
const MIN_UNTYPED_BITS: usize = 15;
/// First address above root's reserved boot ELF/stack range (ADR-0024).
const LOAD_VA: usize = 0x4020_0000;
/// Where the loaded stub finds the notification it signals when it has finished its marker.
const LOADED_NOTIFY_SLOT: usize = 1;
/// The bit an unbadged notification capability sets, and what root waits for as success.
const LOADED_DONE: usize = 1;

/// Pick the smallest boot untyped block big enough for the loader and the endpoint. The
/// kernel supplies the eight largest blocks, largest first; the smallest of them is the least
/// far from the boot RAM on machines with widely separated banks.
fn pick_untyped() -> Option<usize> {
    let mut chosen: Option<(usize, usize)> = None;
    for slot in BOOT_UNTYPED_FIRST..BOOT_UNTYPED_FIRST + BOOT_UNTYPED_MAX {
        let Ok(info) = cap_info(slot) else {
            continue;
        };
        if info & 0xff != KIND_UNTYPED {
            continue;
        }
        let bits = info >> 16;
        if bits < MIN_UNTYPED_BITS {
            continue;
        }
        if chosen.is_none_or(|(_, best)| bits < best) {
            chosen = Some((slot, bits));
        }
    }
    chosen.map(|(slot, _)| slot)
}

/// Keep only the boot capabilities the root task needs (the chosen untyped block, the client
/// thread, its boot space) and free the rest for the loader (ADR-0024 point 7).
///
/// Deleting an unused boot `Untyped` capability frees its slot and leaves that memory unreachable:
/// no other capability names the block, so nothing can retype it again. Keeping it would only
/// occupy a slot the loader needs for its objects.
fn free_unused_boot_caps(untyped: usize) {
    for slot in BOOT_UNTYPED_FIRST..BOOT_UNTYPED_FIRST + BOOT_UNTYPED_MAX {
        if slot != untyped {
            let _ = cap_delete(slot);
        }
    }
    for slot in [
        BOOT_IRQ_CONTROL,
        BOOT_THREAD_FIRST + 1,
        BOOT_THREAD_FIRST + 2,
        BOOT_THREAD_FIRST + 3,
    ] {
        let _ = cap_delete(slot);
    }
}

/// Take six now-empty slots for the frame, level-0 table, level-1 table, new address space,
/// new thread and the notification the loaded stub signals.
fn loader_slots(untyped: usize) -> Option<[usize; 6]> {
    let mut slots = [0usize; 6];
    let mut n = 0;
    for slot in BOOT_UNTYPED_FIRST..BOOT_SPACE_SLOT {
        if slot == untyped || slot == BOOT_THREAD_FIRST {
            continue;
        }
        if n == slots.len() {
            break;
        }
        slots[n] = slot;
        n += 1;
    }
    (n == slots.len()).then_some(slots)
}

/// The lowest empty slot in root's table.
fn empty_slot() -> Option<usize> {
    (0..BOOT_FIRST_FREE_SLOT + 1).find(|&slot| cap_info(slot).is_err())
}

/// `addi rd, x0, imm` (a small non-negative constant loaded into a register).
const fn addi(rd: u32, imm: i32) -> u32 {
    (((imm as u32) & 0xfff) << 20) | (rd << 7) | 0x13
}
const ECALL: u32 = 0x0000_0073;
/// `jal x0, 0`: stay here if `SYS_EXIT` ever returned.
const J_LOOP: u32 = 0x0000_006f;

/// Write one instruction word at `at` and return the next word address.
///
/// # Safety
///
/// `at` must be 4-byte aligned and point to four bytes of a mapping the caller made writable and
/// exclusively owns; no other thread may access those bytes at the same time.
unsafe fn emit(at: usize, word: u32) -> usize {
    // SAFETY: the caller guarantees `at` is aligned and names four writable, unshared bytes.
    unsafe { core::ptr::write_volatile(at as *mut u32, word) };
    at + 4
}

/// Write a position-independent stub into the mapped frame. It uses only `a0`/`a7` and no stack:
/// it prints a marker with `SYS_PUTC`, signals the notification in slot 1 with `SYS_SIGNAL`, then
/// exits with status 0 through `SYS_EXIT`.
///
/// # Safety
///
/// `va` must be 4-byte aligned and start a page mapped writable and owned exclusively by the
/// caller; the stub is shorter than one page and no other thread may access it meanwhile.
unsafe fn write_stub(va: usize) {
    // SAFETY: the caller guarantees the page at `va` is writable and exclusively owned, and the
    // caller's page is large enough for the fixed stub.
    unsafe {
        let mut at = emit(va, addi(17, SYS_PUTC as i32));
        for &byte in b"[LOADER] code in a new address space ran\r\n" {
            at = emit(at, addi(10, i32::from(byte)));
            at = emit(at, ECALL);
        }
        at = emit(at, addi(10, LOADED_NOTIFY_SLOT as i32));
        at = emit(at, addi(17, SYS_SIGNAL as i32));
        at = emit(at, ECALL);
        at = emit(at, addi(10, 0));
        at = emit(at, addi(17, SYS_EXIT as i32));
        at = emit(at, ECALL);
        let _ = emit(at, J_LOOP);
    }
}

/// Map a frame writable in root's boot space, write the stub, unmap the writable view and run
/// `fence.i`, then map the frame read-execute in a new address space and start a thread there.
fn setup_loader(untyped: usize, slots: [usize; 6]) -> bool {
    let [code_frame, l0_table, l1_table, new_space, new_thread, notify] = slots;
    if untyped_retype(untyped, KIND_FRAME, 12, code_frame) != 0
        || untyped_retype(untyped, KIND_PAGE_TABLE, 12, l0_table) != 0
        || untyped_retype(untyped, KIND_PAGE_TABLE, 12, l1_table) != 0
        || untyped_retype(untyped, KIND_ADDRESS_SPACE, 12, new_space) != 0
        || untyped_retype(untyped, KIND_THREAD, 10, new_thread) != 0
        || untyped_retype(untyped, KIND_NOTIFICATION, 4, notify) != 0
    {
        return false;
    }
    // Give the loaded thread a write-only notification capability in its slot 1. Its stub
    // signals that notification, so root can observe a defined successful completion.
    if cap_give(new_thread, notify, LOADED_NOTIFY_SLOT, RIGHT_WRITE) != 0 {
        return false;
    }
    // Root's boot level-1 table is already recorded; link a fresh level-0 table under it at the
    // first address above the reserved boot range, then map the frame read-write there.
    if pt_map(l0_table, BOOT_SPACE_SLOT, LOAD_VA, 0) != 0
        || frame_map(code_frame, BOOT_SPACE_SLOT, LOAD_VA, MAP_R | MAP_W) != 0
    {
        return false;
    }
    // SAFETY: `LOAD_VA` is the page just mapped writable in root's own space, and no other thread
    // maps `code_frame` yet.
    unsafe { write_stub(LOAD_VA) };
    // Remove the writable view completely (page, then its now-empty table) before making it
    // executable elsewhere, and order instruction fetch after the stores (ADR-0024 point 6).
    if frame_unmap(BOOT_SPACE_SLOT, LOAD_VA) != 0 || pt_unmap(BOOT_SPACE_SLOT, LOAD_VA, 0) != 0 {
        return false;
    }
    fence_i();
    // Build the new space: one level-1 table for the user window, the unlinked level-0 table,
    // and the same frame mapped read-execute (never write and execute together).
    if pt_map(l1_table, new_space, USER_BASE, 1) != 0
        || pt_map(l0_table, new_space, LOAD_VA, 0) != 0
        || frame_map(code_frame, new_space, LOAD_VA, MAP_R | MAP_X) != 0
    {
        return false;
    }
    // The stub uses no stack, so the configured stack pointer is 0.
    if thread_configure(new_thread, new_space, LOAD_VA, 0) != 0 || thread_resume(new_thread) != 0 {
        return false;
    }
    // Wait for the loaded thread to print its marker and signal success. If it faults or skips
    // the signal, root never reaches the hello server and `make smoke` fails.
    if wait(notify) != Ok(LOADED_DONE) {
        puts("[INIT] loaded thread did not signal success\r\n");
        return false;
    }
    true
}

fn run() -> usize {
    let Some(untyped) = pick_untyped() else {
        puts("[INIT] no untyped memory\r\n");
        return 1;
    };
    free_unused_boot_caps(untyped);
    let Some(slots) = loader_slots(untyped) else {
        puts("[INIT] no slots for loader\r\n");
        return 1;
    };
    if !setup_loader(untyped, slots) {
        puts("[INIT] loader setup failed\r\n");
        return 1;
    }
    if untyped_retype(untyped, KIND_ENDPOINT, 4, ENDPOINT) != 0 {
        puts("[INIT] setup failed\r\n");
        return 1;
    }
    let Some(client_copy) = empty_slot() else {
        puts("[INIT] setup failed\r\n");
        return 1;
    };
    if cap_mint(ENDPOINT, client_copy, RIGHT_WRITE, CLIENT_BADGE) != 0
        || cap_give(CLIENT_THREAD, client_copy, CLIENT_SLOT, RIGHT_WRITE) != 0
    {
        puts("[INIT] setup failed\r\n");
        return 1;
    }
    let _ = cap_delete(client_copy);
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
