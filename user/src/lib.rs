// SPDX-License-Identifier: GPL-3.0-or-later
//! The runtime every TriOS user program links against: the system call wrappers, the entry
//! point and a panic handler. The call numbers must match `include/abi/trios_abi.h`;
//! `scripts/check-user-abi.sh` compares them.
#![no_std]

use core::arch::asm;

pub const SYS_PUTC: usize = 1;
pub const SYS_YIELD: usize = 2;
pub const SYS_EXIT: usize = 3;
pub const SYS_GETTID: usize = 4;
pub const SYS_SLEEP: usize = 5;
pub const SYS_CAP_COPY: usize = 6;
pub const SYS_CAP_MINT: usize = 7;
pub const SYS_CAP_DELETE: usize = 8;
pub const SYS_CAP_REVOKE: usize = 9;
pub const SYS_CAP_INFO: usize = 10;
pub const SYS_UNTYPED_RETYPE: usize = 11;
pub const SYS_SEND: usize = 12;
pub const SYS_RECV: usize = 13;
pub const SYS_CALL: usize = 14;
pub const SYS_REPLY: usize = 15;
pub const SYS_REPLY_RECV: usize = 16;
pub const SYS_SIGNAL: usize = 17;
pub const SYS_WAIT: usize = 18;
pub const SYS_POLL: usize = 19;
pub const SYS_IRQ_BIND: usize = 20;
pub const SYS_IRQ_ACK: usize = 21;
pub const SYS_SET_FAULT_HANDLER: usize = 22;
pub const SYS_IRQ_GET: usize = 23;
pub const SYS_CAP_GIVE: usize = 24;
pub const SYS_PT_MAP: usize = 25;
pub const SYS_FRAME_MAP: usize = 26;
pub const SYS_FRAME_UNMAP: usize = 27;
pub const SYS_PT_UNMAP: usize = 28;
pub const SYS_THREAD_CONFIGURE: usize = 29;
pub const SYS_THREAD_RESUME: usize = 30;
/// Label of a fault message; words are `scause`, `sepc`, `stval`, 0.
pub const FAULT_USER_EXCEPTION: usize = 1;
/// Reply label that resumes the faulted thread; any other label ends it.
pub const FAULT_REPLY_RESUME: usize = 0;

pub const ERR_OK: usize = 0;
pub const ERR_INVALID_ARG: usize = 2;
pub const ERR_EMPTY_SLOT: usize = 3;
pub const ERR_SLOT_IN_USE: usize = 4;
pub const ERR_NO_MEMORY: usize = 5;
pub const ERR_NO_RIGHT: usize = 6;
pub const ERR_NO_REPLY: usize = 7;
pub const ERR_IPC_CANCELED: usize = 8;
pub const ERR_NO_TRANSFER: usize = 9;
pub const ERR_MAPPED: usize = 10;
pub const ERR_NOT_MAPPED: usize = 11;
pub const ERR_NO_TABLE: usize = 12;
/// In `a6`: no capability to send, or no slot to receive one in.
pub const NO_SLOT: usize = usize::MAX;

/// One system call: `a7` = number, `a0` = argument; returns `(error, value)` from `a0`, `a1`.
#[inline(always)]
fn syscall(number: usize, arg0: usize) -> (usize, usize) {
    syscall4(number, [arg0, 0, 0, 0])
}

/// A system call with up to four arguments in `a0` to `a3`.
#[inline(always)]
fn syscall4(number: usize, args: [usize; 4]) -> (usize, usize) {
    let (err, value);
    // SAFETY: `ecall` traps into the kernel, which preserves every register except a0 and a1.
    unsafe {
        asm!(
            "ecall",
            in("a7") number,
            inlateout("a0") args[0] => err,
            inlateout("a1") args[1] => value,
            in("a2") args[2],
            in("a3") args[3],
            options(nostack),
        );
    }
    (err, value)
}

/// Rights of a capability, as the mask bits of `cap_copy` and `cap_mint`.
pub const RIGHT_READ: usize = 1;
pub const RIGHT_WRITE: usize = 2;
pub const RIGHT_GRANT: usize = 4;
pub const RIGHT_GRANT_REPLY: usize = 8;

/// Copy the capability in slot `src` of this thread's table into the empty slot `dst`, keeping only
/// the rights in `mask`. Returns the error code (0 on success).
pub fn cap_copy(src: usize, dst: usize, mask: usize) -> usize {
    syscall4(SYS_CAP_COPY, [src, dst, mask, 0]).0
}

/// Like `cap_copy`, and gives the copy a non-zero `badge` (once only).
pub fn cap_mint(src: usize, dst: usize, mask: usize, badge: usize) -> usize {
    syscall4(SYS_CAP_MINT, [src, dst, mask, badge]).0
}

/// Remove the capability in `slot`.
pub fn cap_delete(slot: usize) -> usize {
    syscall(SYS_CAP_DELETE, slot).0
}

/// Remove every capability derived from the one in `slot`.
pub fn cap_revoke(slot: usize) -> usize {
    syscall(SYS_CAP_REVOKE, slot).0
}

/// Kinds of object `untyped_retype` can make.
pub const KIND_UNTYPED: usize = 1;
pub const KIND_FRAME: usize = 2;
/// An endpoint (16 bytes).
pub const KIND_ENDPOINT: usize = 4;
/// A notification (kind 5), at least 16 bytes.
pub const KIND_NOTIFICATION: usize = 5;
/// A page table (2^12 bytes).
pub const KIND_PAGE_TABLE: usize = 8;
/// An address space: its root page table (2^12 bytes).
pub const KIND_ADDRESS_SPACE: usize = 9;
/// Object type of the capability that allows `irq_get`.
pub const KIND_IRQ_CONTROL: usize = 7;

/// The root task's boot capabilities (ADR-0020, ADR-0021, ADR-0024): untyped memory in slots 1 to 8
/// (as many as there are; the count is in register a0 at start, the first slot in a1), the interrupt
/// control in slot 9 (a2), `Thread` capabilities for the other boot threads from slot 10 (their number
/// is in a4), and its own boot `AddressSpace` in slot 14. The first free slot is in a3; with four
/// thread capabilities it is slot 15 (never 14).
pub const BOOT_UNTYPED_FIRST: usize = 1;
pub const BOOT_UNTYPED_MAX: usize = 8;
pub const BOOT_IRQ_CONTROL: usize = 9;
pub const BOOT_THREAD_FIRST: usize = 10;
pub const BOOT_THREAD_MAX: usize = 4;
/// Root's capability for its own boot address space, with `READ | WRITE` (ADR-0024).
pub const BOOT_SPACE_SLOT: usize = 14;
/// The first empty slot when all four boot-thread capabilities exist (value of `a3`).
pub const BOOT_FIRST_FREE_SLOT: usize = BOOT_SPACE_SLOT + 1;

/// Cut a new object out of the untyped memory in `ut` (a slot with the `WRITE` right): `kind` is
/// `KIND_UNTYPED` (smaller untyped memory) or `KIND_FRAME` (2^12 or 2^21 bytes, zeroed), `bits` its size as
/// a power of two, `dst` an empty slot. Returns the error code (0 on success).
pub fn untyped_retype(ut: usize, kind: usize, bits: usize, dst: usize) -> usize {
    syscall4(SYS_UNTYPED_RETYPE, [ut, kind, bits, dst]).0
}

/// Access rights of a mapping, for `frame_map`. `MAP_R` is required; `MAP_W` and `MAP_X` never together.
pub const MAP_R: usize = 1;
pub const MAP_W: usize = 2;
pub const MAP_X: usize = 4;
/// The part of an address space that user programs can map (1 GiB).
pub const USER_BASE: usize = 0x4000_0000;

/// Link the page table in slot `table` into the address space in slot `space` at `va`. Level 1 is
/// the table for the whole user part (`va` = `USER_BASE`); level 0 covers 2 MiB.
pub fn pt_map(table: usize, space: usize, va: usize, level: usize) -> usize {
    syscall4(SYS_PT_MAP, [table, space, va, level]).0
}

/// Map the frame in slot `frame` at `va` in the address space in slot `space`.
pub fn frame_map(frame: usize, space: usize, va: usize, perm: usize) -> usize {
    syscall4(SYS_FRAME_MAP, [frame, space, va, perm]).0
}

/// Remove the page that starts at `va`.
pub fn frame_unmap(space: usize, va: usize) -> usize {
    syscall4(SYS_FRAME_UNMAP, [space, va, 0, 0]).0
}

/// Remove the empty page table of `level` that covers `va`.
pub fn pt_unmap(space: usize, va: usize, level: usize) -> usize {
    syscall4(SYS_PT_UNMAP, [space, va, level, 0]).0
}

/// A thread (`untyped_retype` with size bits 10), stopped until configured and resumed.
pub const KIND_THREAD: usize = 3;
/// In `thread_configure`: run in the caller's own address space.
pub const OWN_SPACE: usize = usize::MAX;

/// Say where the stopped thread in slot `thread` starts: its address space (a slot, or
/// `OWN_SPACE`), first instruction and stack pointer.
pub fn thread_configure(thread: usize, space: usize, pc: usize, sp: usize) -> usize {
    syscall4(SYS_THREAD_CONFIGURE, [thread, space, pc, sp]).0
}

/// Start a configured thread.
pub fn thread_resume(thread: usize) -> usize {
    syscall(SYS_THREAD_RESUME, thread).0
}

/// A message: a label and four words. The receiver also learns the badge of the capability the
/// sender used.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Message {
    pub label: usize,
    pub words: [usize; 4],
}

/// What a receive returns: the error code, the message and the sender's badge.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Received {
    pub error: usize,
    pub msg: Message,
    pub badge: usize,
}

/// The IPC calls are the one place where the kernel changes more than a0 and a1: a receive
/// returns the whole message in a0 to a6.
fn ipc(number: usize, slot: usize, m: Message, a6: usize) -> Received {
    let (err, label, w0, w1, w2, w3, badge);
    // SAFETY: `ecall` traps into the kernel, which preserves every register except a0 to a6.
    unsafe {
        asm!(
            "ecall",
            in("a7") number,
            inlateout("a0") slot => err,
            inlateout("a1") m.label => label,
            inlateout("a2") m.words[0] => w0,
            inlateout("a3") m.words[1] => w1,
            inlateout("a4") m.words[2] => w2,
            inlateout("a5") m.words[3] => w3,
            inlateout("a6") a6 => badge,
            options(nostack),
        );
    }
    Received {
        error: err,
        msg: Message {
            label,
            words: [w0, w1, w2, w3],
        },
        badge,
    }
}

/// Send `m` through the endpoint capability in `ep` and wait until a receiver has taken it.
pub fn send(ep: usize, m: Message) -> usize {
    ipc(SYS_SEND, ep, m, NO_SLOT).error
}

/// Wait for a message at the endpoint capability in `ep`.
pub fn recv(ep: usize) -> Received {
    ipc(SYS_RECV, ep, Message::default(), NO_SLOT)
}

/// Send `m` and wait for the answer.
pub fn call(ep: usize, m: Message) -> Received {
    ipc(SYS_CALL, ep, m, NO_SLOT)
}

/// Answer the caller this thread is serving.
pub fn reply(m: Message) -> usize {
    ipc(SYS_REPLY, 0, m, NO_SLOT).error
}

/// Answer the caller, then wait for the next message at `ep`.
pub fn reply_recv(ep: usize, m: Message) -> Received {
    ipc(SYS_REPLY_RECV, ep, m, NO_SLOT)
}

/// `send`, and hand over a copy of the capability in `cap` (needs the `GRANT` right on `ep`).
pub fn send_cap(ep: usize, m: Message, cap: usize) -> usize {
    ipc(SYS_SEND, ep, m, cap).error
}

/// `call`, and hand over a copy of the capability in `cap` (needs the `GRANT` right on `ep`).
pub fn call_cap(ep: usize, m: Message, cap: usize) -> Received {
    ipc(SYS_CALL, ep, m, cap)
}

/// `recv`; a capability that comes with the message is put in the empty slot `dst`.
/// `error` is `ERR_NO_TRANSFER` if the message came but the capability did not.
pub fn recv_cap(ep: usize, dst: usize) -> Received {
    ipc(SYS_RECV, ep, Message::default(), dst)
}

/// `reply_recv`; a capability that comes with the next message is put in the empty slot `dst`.
pub fn reply_recv_cap(ep: usize, m: Message, dst: usize) -> Received {
    ipc(SYS_REPLY_RECV, ep, m, dst)
}

/// Set the badge bits of the notification capability in `slot` (bit 0 if it has no badge).
pub fn signal(slot: usize) -> usize {
    syscall(SYS_SIGNAL, slot).0
}

/// Wait until a bit is set in the notification in `slot`; returns the bits (and clears them).
pub fn wait(slot: usize) -> Result<usize, usize> {
    match syscall(SYS_WAIT, slot) {
        (0, v) => Ok(v),
        (e, _) => Err(e),
    }
}

/// Take the bits of the notification in `slot` without waiting (0 if none).
pub fn poll(slot: usize) -> Result<usize, usize> {
    match syscall(SYS_POLL, slot) {
        (0, v) => Ok(v),
        (e, _) => Err(e),
    }
}

/// Bind the interrupt capability in `irq` to the notification capability in `notification`.
pub fn irq_bind(irq: usize, notification: usize) -> usize {
    syscall4(SYS_IRQ_BIND, [irq, notification, 0, 0]).0
}

/// Acknowledge the interrupt capability in `irq`: it may fire again.
pub fn irq_ack(irq: usize) -> usize {
    syscall(SYS_IRQ_ACK, irq).0
}

/// Send the faults of the thread whose capability is in `thread` to the endpoint in `endpoint`
/// (`usize::MAX` removes the handler).
pub fn set_fault_handler(thread: usize, endpoint: usize) -> usize {
    syscall4(SYS_SET_FAULT_HANDLER, [thread, endpoint, 0, 0]).0
}

/// Make an interrupt capability for `irq` in the empty slot `dst`, using the interrupt control in
/// `control` (a slot with the `WRITE` right). Returns the error code (0 on success).
pub fn irq_get(control: usize, irq: usize, dst: usize) -> usize {
    syscall4(SYS_IRQ_GET, [control, irq, dst, 0]).0
}

/// Give the thread behind the `Thread` capability in `thread` (which needs the `GRANT` right) a copy of the
/// capability in `src`, placed in its empty slot `dst`, with the rights in `mask` (a subset of the original's).
/// Returns the error code (0 on success).
pub fn cap_give(thread: usize, src: usize, dst: usize, mask: usize) -> usize {
    syscall4(SYS_CAP_GIVE, [thread, src, dst, mask]).0
}

/// Object type (low 8 bits) and rights (next 8 bits) of the capability in `slot`, or the error code.
pub fn cap_info(slot: usize) -> Result<usize, usize> {
    match syscall(SYS_CAP_INFO, slot) {
        (0, v) => Ok(v),
        (e, _) => Err(e),
    }
}

/// Print one byte on the console.
pub fn putc(byte: u8) {
    syscall(SYS_PUTC, usize::from(byte));
}

/// Print a string on the console.
pub fn puts(text: &str) {
    for &b in text.as_bytes() {
        putc(b);
    }
}

/// Give up the CPU until the scheduler runs this thread again.
pub fn yield_now() {
    syscall(SYS_YIELD, 0);
}

/// Order later instruction fetches after earlier stores (the trusted loader's obligation, ADR-0024).
#[inline(always)]
pub fn fence_i() {
    // SAFETY: `fence.i` only orders instruction fetch; it changes no register or memory.
    unsafe {
        core::arch::asm!("fence.i", options(nostack));
    }
}

/// Block for `ticks` timer ticks (a tick is about 100 ms on QEMU `virt`); 0 acts like `yield_now`.
/// Other threads, including lower-priority ones, run meanwhile.
pub fn sleep(ticks: usize) {
    syscall(SYS_SLEEP, ticks);
}

/// The calling thread's id.
pub fn gettid() -> usize {
    syscall(SYS_GETTID, 0).1
}

/// End this thread with `status`.
pub fn exit(status: usize) -> ! {
    syscall(SYS_EXIT, status);
    // The kernel never resumes a thread that exited.
    loop {
        core::hint::spin_loop();
    }
}

/// The label of the "hello" call of the demo server and its client (`user/src/bin/init.rs`, `hello.rs`).
pub const HELLO_LABEL: usize = 1;

/// Print `n` in decimal.
pub fn print_number(n: usize) {
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    let mut rest = n;
    loop {
        i -= 1;
        digits[i] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for &d in &digits[i..] {
        putc(d);
    }
}

/// Waste some time without being optimised away.
pub fn busy_wait(rounds: u32) {
    for i in 0..rounds {
        core::hint::black_box(i);
    }
}

/// Entry point named in `user.ld`: the kernel starts the thread here with a valid stack.
///
/// # Safety
///
/// Only the kernel's loader may start it; it calls the program's `trios_main`.
#[no_mangle]
#[link_section = ".text._start"]
pub unsafe extern "C" fn _start() -> ! {
    extern "C" {
        fn trios_main() -> usize;
    }
    exit(trios_main())
}

/// Declare the program's main function: `trios::main!(fn_name)` where
/// `fn fn_name() -> usize` returns the exit status.
#[macro_export]
macro_rules! main {
    ($f:path) => {
        #[no_mangle]
        pub extern "C" fn trios_main() -> usize {
            let f: fn() -> usize = $f;
            f()
        }
    };
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    puts("[user panic]\r\n");
    exit(101)
}
