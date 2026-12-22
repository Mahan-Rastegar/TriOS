// SPDX-License-Identifier: GPL-3.0-or-later
//! Synchronous endpoint IPC (ADR-0016, `docs/spec/ipc.md`).
//!
//! An endpoint is a rendezvous point. A thread that sends and a thread that receives meet at it: the
//! first to arrive blocks until the other comes, then the message is copied from the sender's
//! registers to the receiver's, and both go on. There is no buffer in the kernel: a message is a
//! label and four words, and lives in the registers of the blocked thread until it is taken.
//! `call` sends and then waits for the reply of whoever received; `reply` answers the thread
//! that is waiting for this one.
//!
//! The kernel does not look at the label or the words. The sender's capability may carry a
//! *badge*, which the receiver gets with the message, so that a server can tell its clients apart.
//!
//! This is the classic seL4 design: no priority is passed from client to server (ADR-0016). Who is
//! waiting at an endpoint is found by scanning the thread table (16 threads), ordered by an
//! arrival number, so there is no queue to keep consistent and nothing to allocate.

use crate::caps::{ObjectType, Rights, CSLOTS};
use crate::sched::{
    BlockReason, Event, KernelState, ThreadState, ERR_EMPTY_SLOT, ERR_INVALID_ARG,
    ERR_IPC_CANCELED, ERR_NO_REPLY, ERR_NO_RIGHT, ERR_NO_TRANSFER, ERR_OK, FAULT_USER_EXCEPTION,
    MAX_THREADS, SYS_CALL, SYS_RECV, SYS_REPLY, SYS_REPLY_RECV, SYS_SEND,
};

/// Endpoints that can exist at once.
pub const MAX_ENDPOINTS: usize = 16;

/// Bits of an endpoint's memory in its untyped object (16 bytes, as in seL4).
pub const ENDPOINT_BITS: u32 = 4;

#[derive(Copy, Clone)]
struct Endpoint {
    used: bool,
    /// Address of the 16 bytes of untyped memory that were set aside for it.
    base: u64,
}

/// The endpoints, by number. A capability's `object` is the number.
pub struct EndpointTable {
    eps: [Endpoint; MAX_ENDPOINTS],
}

impl EndpointTable {
    pub const fn new() -> Self {
        Self {
            eps: [Endpoint {
                used: false,
                base: 0,
            }; MAX_ENDPOINTS],
        }
    }

    pub fn has_free(&self) -> bool {
        self.eps.iter().any(|e| !e.used)
    }

    /// Make an endpoint whose memory starts at `base`.
    pub fn create(&mut self, base: u64) -> Option<usize> {
        let i = self.eps.iter().position(|e| !e.used)?;
        self.eps[i] = Endpoint { used: true, base };
        Some(i)
    }

    pub fn is_used(&self, i: usize) -> bool {
        self.eps.get(i).is_some_and(|e| e.used)
    }

    /// The address set aside for endpoint `i`.
    pub fn base(&self, i: usize) -> Option<u64> {
        self.eps.get(i).filter(|e| e.used).map(|e| e.base)
    }

    pub fn count(&self) -> usize {
        self.eps.iter().filter(|e| e.used).count()
    }

    fn free(&mut self, i: usize) {
        self.eps[i].used = false;
    }
}

impl Default for EndpointTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Registers of a message: label `a1`, words `a2` to `a5`, and on receipt the badge in `a6`.
const LABEL: usize = 11;
const WORDS: core::ops::Range<usize> = 12..16;
const BADGE: usize = 16;

/// In `a6`, "no capability" (sending) or "no slot to put one in" (receiving).
pub const NO_SLOT: u64 = u64::MAX;

impl KernelState {
    /// Run one of the IPC system calls for the current thread. Returns the event (always none)
    /// and whether the thread gave up the CPU by blocking.
    pub(crate) fn ipc_syscall(&mut self, number: u64) -> (Event, bool) {
        let me = self.current;
        let slot = self.threads[me].frame.x[10];
        let (mut error, mut blocked) = (ERR_OK, false);
        match number {
            SYS_SEND | SYS_CALL => match self.endpoint_of(me, slot, Rights::WRITE) {
                Ok((ep, badge, rights)) => match self.check_grant(me, rights) {
                    Ok(()) => blocked = self.send(me, ep, badge, number == SYS_CALL),
                    Err(e) => error = e,
                },
                Err(e) => error = e,
            },
            SYS_RECV => match self.endpoint_of(me, slot, Rights::READ) {
                Ok((ep, _, _)) => blocked = self.receive(me, ep),
                Err(e) => error = e,
            },
            SYS_REPLY => {
                if self.threads[me].reply_to.is_none() {
                    error = ERR_NO_REPLY;
                } else {
                    self.reply(me);
                }
            }
            SYS_REPLY_RECV => match self.endpoint_of(me, slot, Rights::READ) {
                // Both checks come first, so that a refusal changes nothing.
                Ok(_) if self.threads[me].reply_to.is_none() => error = ERR_NO_REPLY,
                Ok((ep, _, _)) => {
                    self.reply(me);
                    blocked = self.receive(me, ep);
                }
                Err(e) => error = e,
            },
            _ => error = ERR_INVALID_ARG,
        }
        if error != ERR_OK {
            // A refused call changes nothing but the result.
            let t = &mut self.threads[me];
            t.frame.x[10] = error;
            t.frame.x[11] = 0;
        } else if !blocked && number != SYS_RECV && number != SYS_REPLY_RECV {
            // Send and reply return at once with nothing but "ok".
            let t = &mut self.threads[me];
            t.frame.x[10] = ERR_OK;
            t.frame.x[11] = 0;
        }
        // A blocked thread gets its result when it is woken; a receive that found a sender has
        // had it written by the transfer.
        (Event::None, false)
    }

    /// The endpoint and badge that the capability in `slot` of thread `me` stands for, if it is
    /// an endpoint capability with the right `need`.
    fn endpoint_of(&self, me: usize, slot: u64, need: Rights) -> Result<(usize, u64, Rights), u64> {
        let slot = usize::try_from(slot)
            .ok()
            .filter(|&s| s < CSLOTS)
            .ok_or(ERR_INVALID_ARG)?;
        let cap = self.caps.lookup(me, slot).map_err(|_| ERR_EMPTY_SLOT)?;
        if cap.kind != ObjectType::Endpoint {
            return Err(ERR_INVALID_ARG);
        }
        if need.and(cap.rights) != need {
            return Err(ERR_NO_RIGHT);
        }
        let ep = usize::try_from(cap.object)
            .ok()
            .filter(|&e| self.endpoints.is_used(e))
            .ok_or(ERR_INVALID_ARG)?;
        Ok((ep, cap.badge, cap.rights))
    }

    /// A sender that names a capability in `a6` needs the `GRANT` right on the endpoint capability,
    /// and must hold something in that slot. Checked before anything happens, so that a refusal
    /// changes nothing.
    fn check_grant(&self, me: usize, rights: Rights) -> Result<(), u64> {
        let slot = self.threads[me].frame.x[BADGE];
        if slot == NO_SLOT {
            return Ok(());
        }
        let slot = usize::try_from(slot)
            .ok()
            .filter(|&s| s < CSLOTS)
            .ok_or(ERR_INVALID_ARG)?;
        self.caps.lookup(me, slot).map_err(|_| ERR_EMPTY_SLOT)?;
        if Rights::GRANT.and(rights) != Rights::GRANT {
            return Err(ERR_NO_RIGHT);
        }
        Ok(())
    }

    fn next_arrival(&mut self) -> u64 {
        self.ipc_clock += 1;
        self.ipc_clock
    }

    /// The thread that has waited longest for something at `ep`, among those whose block reason
    /// satisfies `wanted`.
    pub(crate) fn longest_waiting(&self, wanted: impl Fn(BlockReason) -> bool) -> Option<usize> {
        (0..MAX_THREADS)
            .filter(|&i| {
                self.threads[i].state == ThreadState::Blocked && wanted(self.threads[i].block)
            })
            .min_by_key(|&i| self.threads[i].ipc_seq)
    }

    /// Copy the message in `from`'s registers to `to`'s, with `badge`, and mark `to` as having
    /// succeeded. Does not wake it. With `with_cap`, the capability that `from` names in `a6`
    /// is copied into the empty slot that `to` names in `a6`; if that cannot be done the message
    /// still arrives, with `ERR_NO_TRANSFER`.
    fn transfer(&mut self, from: usize, to: usize, badge: u64, with_cap: bool) {
        let mut regs = [0u64; 5];
        let faulted = self.threads[from].faulted;
        if faulted {
            // A fault message: the thread's registers are left as they were.
            regs = self.threads[from].fault_msg;
        } else {
            regs[0] = self.threads[from].frame.x[LABEL];
            regs[1..].copy_from_slice(&self.threads[from].frame.x[WORDS]);
        }
        let mut result = ERR_OK;
        if with_cap && !faulted {
            let (src, dst) = (
                self.threads[from].frame.x[BADGE],
                self.threads[to].frame.x[BADGE],
            );
            if src != NO_SLOT {
                let copied = match (usize::try_from(src), usize::try_from(dst)) {
                    (Ok(s), Ok(d)) if s < CSLOTS && d < CSLOTS => {
                        self.caps.copy((from, s), (to, d), Rights::ALL).is_ok()
                    }
                    _ => false,
                };
                if !copied {
                    result = ERR_NO_TRANSFER;
                }
            }
        }
        let t = &mut self.threads[to];
        t.frame.x[10] = result;
        t.frame.x[LABEL] = regs[0];
        t.frame.x[WORDS].copy_from_slice(&regs[1..]);
        t.frame.x[BADGE] = badge;
    }

    /// Make a blocked thread runnable.
    pub(crate) fn wake(&mut self, i: usize) {
        self.threads[i].state = ThreadState::Runnable;
        self.threads[i].block = BlockReason::None;
        self.enqueue_tail(i);
    }

    /// Wake a blocked thread with an error and an empty message.
    pub(crate) fn wake_with_error(&mut self, i: usize, error: u64) {
        if self.threads[i].faulted {
            // Its handler is gone: a faulted thread cannot carry on without one.
            self.kill_thread(i);
            return;
        }
        let t = &mut self.threads[i];
        t.frame.x[10] = error;
        for r in &mut t.frame.x[LABEL..=BADGE] {
            *r = 0;
        }
        self.wake(i);
    }

    pub(crate) fn block(&mut self, me: usize, reason: BlockReason) {
        let seq = self.next_arrival();
        let t = &mut self.threads[me];
        t.state = ThreadState::Blocked;
        t.block = reason;
        t.ipc_seq = seq;
    }

    /// `send` and `call`. Returns whether the caller blocked.
    fn send(&mut self, me: usize, ep: usize, badge: u64, call: bool) -> bool {
        let e = ep as u8;
        match self.longest_waiting(|b| b == BlockReason::Recv(e)) {
            Some(r) => {
                self.transfer(me, r, badge, true);
                self.abandon_reply(r);
                self.wake(r);
                if call {
                    self.threads[r].reply_to = Some(me as u8);
                    self.block(me, BlockReason::Reply(r as u8));
                    return true;
                }
                false
            }
            None => {
                self.threads[me].ipc_badge = badge;
                self.block(
                    me,
                    if call {
                        BlockReason::Call(e)
                    } else {
                        BlockReason::Send(e)
                    },
                );
                true
            }
        }
    }

    /// `recv`. Returns whether the caller blocked.
    fn receive(&mut self, me: usize, ep: usize) -> bool {
        let e = ep as u8;
        // A server that asks for the next message without having answered the last one has
        // dropped its client: the client is released with an error instead of waiting for ever.
        self.abandon_reply(me);
        let sender =
            self.longest_waiting(|b| b == BlockReason::Send(e) || b == BlockReason::Call(e));
        match sender {
            Some(s) => {
                let badge = self.threads[s].ipc_badge;
                self.transfer(s, me, badge, true);
                if self.threads[s].block == BlockReason::Call(e) {
                    self.threads[s].block = BlockReason::Reply(me as u8);
                    self.threads[me].reply_to = Some(s as u8);
                } else {
                    // A plain send: the sender's call returns "ok".
                    self.threads[s].frame.x[10] = ERR_OK;
                    self.threads[s].frame.x[11] = 0;
                    self.wake(s);
                }
                false
            }
            None => {
                self.block(me, BlockReason::Recv(e));
                true
            }
        }
    }

    /// `reply`: answer the thread that waits for `me`.
    fn reply(&mut self, me: usize) {
        let Some(c) = self.threads[me].reply_to.take() else {
            return;
        };
        let c = usize::from(c);
        if self.threads[c].state == ThreadState::Blocked
            && self.threads[c].block == BlockReason::Reply(me as u8)
        {
            if self.threads[c].faulted {
                // The answer to a fault: label 0 resumes the thread where it faulted (the same
                // instruction runs again, registers untouched); any other label ends it.
                self.threads[c].faulted = false;
                if self.threads[me].frame.x[LABEL] == 0 {
                    self.wake(c);
                } else {
                    self.kill_thread(c);
                }
            } else {
                self.transfer(me, c, 0, false);
                self.wake(c);
            }
        }
    }

    /// End a thread that is not running (a faulted thread whose handler is gone or said so).
    fn kill_thread(&mut self, i: usize) {
        let t = &mut self.threads[i];
        t.state = ThreadState::Dead;
        t.block = BlockReason::None;
        t.faulted = false;
        t.fault = None;
        self.release_thread(i);
    }

    /// The current thread caused an exception in user mode. If it has a fault handler, make it
    /// call the handler's endpoint with a fault message and return true; the thread then waits
    /// (as in `SYS_CALL`) until the handler replies. Otherwise return false and nothing changes.
    pub(crate) fn deliver_fault(&mut self, scause: u64, sepc: u64, stval: u64) -> bool {
        let me = self.current;
        let Some((ep, badge)) = self.threads[me].fault else {
            return false;
        };
        if !self.endpoints.is_used(usize::from(ep)) {
            return false;
        }
        let t = &mut self.threads[me];
        t.faulted = true;
        t.fault_msg = [FAULT_USER_EXCEPTION, scause, sepc, stval, 0];
        self.send(me, usize::from(ep), badge, true);
        true
    }

    /// `SYS_SET_FAULT_HANDLER`: `a0` is a `Thread` capability with `WRITE`, `a1` an endpoint
    /// capability with `WRITE` (or `NO_SLOT` to remove the handler). The badge of the endpoint
    /// capability is delivered with every fault of the thread.
    pub(crate) fn fault_syscall(&mut self) -> (Event, bool) {
        let me = self.current;
        let (a0, a1) = (self.threads[me].frame.x[10], self.threads[me].frame.x[11]);
        let result = self.set_fault_handler(me, a0, a1);
        let t = &mut self.threads[me];
        t.frame.x[10] = result.err().unwrap_or(ERR_OK);
        t.frame.x[11] = 0;
        (Event::None, false)
    }

    fn set_fault_handler(&mut self, me: usize, thread_slot: u64, ep_slot: u64) -> Result<(), u64> {
        let slot = usize::try_from(thread_slot)
            .ok()
            .filter(|&s| s < CSLOTS)
            .ok_or(ERR_INVALID_ARG)?;
        let cap = self.caps.lookup(me, slot).map_err(|_| ERR_EMPTY_SLOT)?;
        if cap.kind != ObjectType::Thread {
            return Err(ERR_INVALID_ARG);
        }
        if Rights::WRITE.and(cap.rights) != Rights::WRITE {
            return Err(ERR_NO_RIGHT);
        }
        let target = usize::try_from(cap.object)
            .ok()
            .filter(|&t| t < MAX_THREADS && self.threads[t].state != ThreadState::Dead)
            .ok_or(ERR_INVALID_ARG)?;
        let handler = if ep_slot == NO_SLOT {
            None
        } else {
            let (ep, badge, _) = self.endpoint_of(me, ep_slot, Rights::WRITE)?;
            Some((ep as u8, badge))
        };
        self.threads[target].fault = handler;
        Ok(())
    }

    /// Release the client that `server` has not answered, with an error.
    fn abandon_reply(&mut self, server: usize) {
        if let Some(c) = self.threads[server].reply_to.take() {
            let c = usize::from(c);
            if self.threads[c].state == ThreadState::Blocked
                && self.threads[c].block == BlockReason::Reply(server as u8)
            {
                self.wake_with_error(c, ERR_IPC_CANCELED);
            }
        }
    }

    /// The rules that tie blocked threads to endpoints and replies (part of the scheduler
    /// invariant): a thread blocked in a call that a server received is the one that server will
    /// answer, and the other way round; and nobody waits at an endpoint that does not exist.
    pub(crate) fn ipc_invariant_holds(&self) -> bool {
        (0..MAX_THREADS).all(|i| {
            let t = &self.threads[i];
            let waiting_ok = match (t.state, t.block) {
                (ThreadState::Blocked, BlockReason::Reply(s)) => self
                    .threads
                    .get(usize::from(s))
                    .is_some_and(|srv| srv.reply_to == Some(i as u8)),
                (
                    ThreadState::Blocked,
                    BlockReason::Send(e) | BlockReason::Call(e) | BlockReason::Recv(e),
                ) => self.endpoints.is_used(usize::from(e)),
                _ => true,
            };
            let owes_ok = match t.reply_to {
                None => true,
                Some(c) => self.threads.get(usize::from(c)).is_some_and(|cl| {
                    cl.state == ThreadState::Blocked && cl.block == BlockReason::Reply(i as u8)
                }),
            };
            // A faulted thread waits for its handler in a call; a fault handler exists.
            let fault_ok = (!t.faulted
                || (t.state == ThreadState::Blocked
                    && matches!(t.block, BlockReason::Call(_) | BlockReason::Reply(_))))
                && t.fault
                    .is_none_or(|(e, _)| self.endpoints.is_used(usize::from(e)));
            waiting_ok && owes_ok && fault_ok
        })
    }

    /// A thread has died or been killed: it holds no capabilities, nobody waits for its reply, and
    /// endpoints that nothing refers to any more are gone.
    pub(crate) fn release_thread(&mut self, tid: usize) {
        self.empty_thread(tid);
        self.collect_endpoints();
    }

    /// The part of `release_thread` that concerns the thread itself: its capabilities and the
    /// threads that wait for it.
    pub(crate) fn empty_thread(&mut self, tid: usize) {
        self.caps.clear_space(tid);
        self.abandon_reply(tid);
        // Nobody is to answer a dead thread: a server's reply to it would go nowhere.
        for t in self.threads.iter_mut() {
            if t.reply_to == Some(tid as u8) {
                t.reply_to = None;
            }
        }
        for i in 0..MAX_THREADS {
            if self.threads[i].state == ThreadState::Blocked
                && self.threads[i].block == BlockReason::Reply(tid as u8)
            {
                self.wake_with_error(i, ERR_IPC_CANCELED);
            }
        }
    }

    /// Remove every endpoint to which no capability is left, and release the threads that were
    /// waiting at it with an error. Called whenever capabilities can have disappeared.
    pub(crate) fn collect_endpoints(&mut self) {
        self.collect_objects();
        for ep in 0..MAX_ENDPOINTS {
            if !self.endpoints.is_used(ep)
                || self
                    .caps
                    .any(|c| c.kind == ObjectType::Endpoint && c.object == ep as u64)
            {
                continue;
            }
            self.endpoints.free(ep);
            let e = ep as u8;
            for t in self.threads.iter_mut() {
                if t.fault.is_some_and(|f| f.0 == e) {
                    t.fault = None;
                }
            }
            for i in 0..MAX_THREADS {
                let b = self.threads[i].block;
                if self.threads[i].state == ThreadState::Blocked
                    && (b == BlockReason::Send(e)
                        || b == BlockReason::Call(e)
                        || b == BlockReason::Recv(e))
                {
                    self.wake_with_error(i, ERR_IPC_CANCELED);
                }
            }
        }
        self.collect_notifications();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Cap;
    use crate::sched::{
        HalAction, FAULT_USER_EXCEPTION, SCAUSE_ECALL_FROM_U, SCAUSE_SUPERVISOR_TIMER,
        SYS_CAP_DELETE, SYS_CAP_REVOKE, SYS_EXIT, SYS_GETTID, SYS_UNTYPED_RETYPE, SYS_YIELD,
    };
    use crate::untyped::UntypedTable;

    /// `n` threads with endpoint 0 (full rights) in slot 1 of each. Thread 0 runs.
    fn kernel_with_endpoint(n: usize) -> KernelState {
        let entries: Vec<u64> = (0..n as u64).map(|i| 0x1000 * (i + 1)).collect();
        let mut k = KernelState::new();
        k.init(&entries);
        let ep = k.endpoints.create(0x8100_0000).unwrap();
        for t in 0..n {
            k.caps
                .insert_root(t, 1, endpoint_cap(ep, Rights::ALL, 0))
                .unwrap();
        }
        k
    }

    fn endpoint_cap(ep: usize, rights: Rights, badge: u64) -> Cap {
        Cap {
            kind: ObjectType::Endpoint,
            object: ep as u64,
            rights,
            badge,
        }
    }

    /// The running thread makes system call `n` with a0 = slot, a1 = label, a2..a5 = words.
    fn call(
        k: &mut KernelState,
        n: u64,
        slot: u64,
        label: u64,
        words: [u64; 4],
    ) -> (HalAction, Event) {
        call_cap(k, n, slot, label, words, NO_SLOT)
    }

    /// Like `call`, with `a6` set (a capability to send, or a slot to receive one in).
    fn call_cap(
        k: &mut KernelState,
        n: u64,
        slot: u64,
        label: u64,
        words: [u64; 4],
        a6: u64,
    ) -> (HalAction, Event) {
        let cur = k.current;
        let f = &mut k.threads[cur].frame;
        f.x[16] = a6;
        f.x[17] = n;
        f.x[10] = slot;
        f.x[11] = label;
        f.x[12..16].copy_from_slice(&words);
        let r = k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert!(k.invariant_holds(), "invariant broken by call {n}");
        r
    }

    fn regs(k: &KernelState, t: usize) -> [u64; 7] {
        let mut r = [0; 7];
        r.copy_from_slice(&k.threads[t].frame.x[10..17]);
        r
    }

    fn running(k: &KernelState) -> Option<usize> {
        (0..MAX_THREADS).find(|&i| k.threads[i].state == ThreadState::Running)
    }

    #[test]
    fn a_receiver_that_arrives_first_gets_the_message_when_the_sender_comes() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 9);
        k.begin();
        assert_eq!(k.current, 0);
        // Thread 0 has the higher priority and runs first: make it the receiver.
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        assert_eq!(k.threads[0].block, BlockReason::Recv(0));
        assert_eq!(running(&k), Some(1), "the receiver waits, thread 1 runs");
        call(&mut k, SYS_SEND, 1, 0x1abe1, [11, 22, 33, 44]);
        // The sender went on (a0 = ok, a1 = 0); the receiver has the message and badge 0.
        assert_eq!(regs(&k, 1)[..2], [ERR_OK, 0]);
        assert_eq!(regs(&k, 0), [ERR_OK, 0x1abe1, 11, 22, 33, 44, 0]);
        // The receiver outranks the sender and runs again at once.
        assert_eq!(running(&k), Some(0));
    }

    #[test]
    fn a_sender_that_arrives_first_waits_for_the_receiver() {
        let mut k = kernel_with_endpoint(2);
        call(&mut k, SYS_SEND, 1, 7, [1, 2, 3, 4]);
        assert_eq!(k.threads[0].block, BlockReason::Send(0));
        assert_eq!(running(&k), Some(1));
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        assert_eq!(regs(&k, 1), [ERR_OK, 7, 1, 2, 3, 4, 0]);
        assert_eq!(
            regs(&k, 0)[..2],
            [ERR_OK, 0],
            "the sender's call returned ok"
        );
        assert_eq!(k.threads[0].state, ThreadState::Runnable);
    }

    #[test]
    fn call_and_reply_make_a_round_trip() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(1, 0);
        k.begin();
        // Thread 0 is the server: waits for a message.
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        // Thread 1 is the client: calls.
        call(&mut k, SYS_CALL, 1, 5, [10, 20, 30, 40]);
        assert_eq!(k.threads[1].block, BlockReason::Reply(0));
        assert_eq!(k.threads[0].reply_to, Some(1));
        assert_eq!(
            regs(&k, 0),
            [ERR_OK, 5, 10, 20, 30, 40, 0],
            "the server has the request"
        );
        assert_eq!(running(&k), Some(0));
        // The server answers.
        call(&mut k, SYS_REPLY, 0, 6, [1, 2, 3, 4]);
        assert_eq!(
            regs(&k, 1),
            [ERR_OK, 6, 1, 2, 3, 4, 0],
            "the client has the reply"
        );
        assert_eq!(k.threads[0].reply_to, None);
        assert_eq!(regs(&k, 0)[..2], [ERR_OK, 0]);
    }

    #[test]
    fn reply_recv_answers_and_waits_in_one_call() {
        let mut k = kernel_with_endpoint(3);
        k.set_priority(0, 9);
        k.begin();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]); // server (thread 0) waits
                                              // Client 1 calls and is served; client 2 calls while the server is busy.
        call(&mut k, SYS_CALL, 1, 1, [0; 4]); // thread 1 is now running? the server preempts it
        assert_eq!(running(&k), Some(0));
        // The server handles the call, then answers and waits again in one go.
        call(&mut k, SYS_REPLY_RECV, 1, 100, [7, 0, 0, 0]);
        assert_eq!(regs(&k, 1), [ERR_OK, 100, 7, 0, 0, 0, 0]);
        assert_eq!(
            k.threads[0].block,
            BlockReason::Recv(0),
            "waiting for the next client"
        );
        // A second client gets served the same way.
        let c = running(&k).unwrap();
        assert_ne!(c, 0);
        call(&mut k, SYS_CALL, 1, 2, [0; 4]);
        assert_eq!(regs(&k, 0)[1], 2);
        assert_eq!(k.threads[0].reply_to, Some(c as u8));
    }

    #[test]
    fn the_receiver_sees_the_badge_of_the_capability_that_was_used() {
        let mut k = kernel_with_endpoint(3);
        k.set_priority(0, 9);
        k.begin();
        // Threads 1 and 2 get their own badged copies of the endpoint in slot 2.
        k.caps.mint((1, 1), (1, 2), Rights::ALL, 0xaa).unwrap();
        k.caps.mint((2, 1), (2, 2), Rights::ALL, 0xbb).unwrap();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        call(&mut k, SYS_SEND, 2, 1, [0; 4]); // thread 1 sends
        assert_eq!(regs(&k, 0)[6], 0xaa);
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        call(&mut k, SYS_YIELD, 0, 0, [0; 4]); // thread 1 gives way to thread 2
        assert_eq!(running(&k), Some(2));
        call(&mut k, SYS_SEND, 2, 1, [0; 4]); // thread 2 sends
        assert_eq!(regs(&k, 0)[6], 0xbb);
    }

    #[test]
    fn blocked_senders_are_served_in_order_of_arrival() {
        let mut k = kernel_with_endpoint(4);
        for t in 1..4 {
            k.set_priority(t, 5);
        }
        k.begin();
        let first = k.current;
        // Thread order 1,2,3 each send and block; then thread 0 receives three times.
        let mut order = Vec::new();
        for _ in 0..3 {
            let me = k.current;
            order.push(me);
            call(&mut k, SYS_SEND, 1, me as u64, [0; 4]);
        }
        assert_eq!(first, 1);
        assert_eq!(running(&k), Some(0));
        k.set_priority(0, 9); // the woken senders must not preempt the receiver
        for want in order {
            call(&mut k, SYS_RECV, 1, 0, [0; 4]);
            assert_eq!(regs(&k, 0)[1], want as u64, "arrival order");
        }
    }

    #[test]
    fn each_call_needs_the_right_right_and_a_valid_endpoint_slot() {
        let mut k = kernel_with_endpoint(2);
        k.caps.copy((0, 1), (0, 2), Rights::READ).unwrap();
        k.caps.copy((0, 1), (0, 3), Rights::WRITE).unwrap();
        call(&mut k, SYS_SEND, 2, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_RIGHT, 0]);
        call(&mut k, SYS_CALL, 2, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_RIGHT, 0]);
        call(&mut k, SYS_RECV, 3, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_RIGHT, 0]);
        call(&mut k, SYS_REPLY_RECV, 3, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_RIGHT, 0]);
        call(&mut k, SYS_SEND, 9, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_EMPTY_SLOT, 0]);
        call(&mut k, SYS_SEND, 0, 0, [0; 4]); // slot 0 is the thread capability
        assert_eq!(regs(&k, 0)[..2], [ERR_INVALID_ARG, 0]);
        call(&mut k, SYS_SEND, CSLOTS as u64, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_INVALID_ARG, 0]);
        call(&mut k, SYS_SEND, u64::MAX, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_INVALID_ARG, 0]);
        // None of the refusals blocked or woke anyone.
        assert_eq!(k.threads[0].block, BlockReason::None);
        assert_eq!(k.threads[1].state, ThreadState::Runnable);
    }

    #[test]
    fn reply_without_a_caller_is_an_error_and_changes_nothing() {
        let mut k = kernel_with_endpoint(2);
        call(&mut k, SYS_REPLY, 0, 9, [9; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_REPLY, 0]);
        call(&mut k, SYS_REPLY_RECV, 1, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_REPLY, 0]);
        assert_eq!(
            k.threads[0].state,
            ThreadState::Running,
            "a refused reply_recv does not wait"
        );
    }

    #[test]
    fn a_server_that_receives_again_releases_the_client_it_did_not_answer() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 9);
        k.begin();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        call(&mut k, SYS_CALL, 1, 1, [0; 4]); // thread 1 calls; the server runs
        call(&mut k, SYS_RECV, 1, 0, [0; 4]); // ... and asks for the next one without replying
        assert_eq!(regs(&k, 1)[..2], [ERR_IPC_CANCELED, 0]);
        assert_ne!(k.threads[1].state, ThreadState::Blocked);
        assert_eq!(k.threads[0].block, BlockReason::Recv(0));
    }

    #[test]
    fn a_server_that_dies_releases_the_client_it_was_serving() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 9);
        k.begin();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        call(&mut k, SYS_CALL, 1, 1, [0; 4]);
        call(&mut k, SYS_EXIT, 0, 0, [0; 4]); // the server exits holding the call
        assert_eq!(regs(&k, 1)[..2], [ERR_IPC_CANCELED, 0]);
        assert_eq!(running(&k), Some(1));
    }

    #[test]
    fn a_client_that_dies_while_waiting_for_its_reply_is_forgotten() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 9);
        k.begin();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        call(&mut k, SYS_CALL, 1, 1, [0; 4]);
        // Kill the blocked client from outside (a fault elsewhere would do this).
        k.threads[1].state = ThreadState::Dead;
        k.release_thread(1);
        assert_eq!(k.threads[0].reply_to, None);
        call(&mut k, SYS_REPLY, 0, 0, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_REPLY, 0]);
    }

    #[test]
    fn deleting_the_last_capability_to_an_endpoint_releases_its_waiters() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 9);
        k.begin();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]); // thread 0 waits at the endpoint
                                              // Thread 1 deletes its capability and then thread 0's capability (via the kernel).
        call(&mut k, SYS_CAP_DELETE, 1, 0, [0; 4]);
        assert_eq!(k.endpoints.count(), 1, "thread 0 still holds one");
        k.caps.delete(0, 1).unwrap();
        k.collect_endpoints();
        assert_eq!(k.endpoints.count(), 0);
        assert_eq!(regs(&k, 0)[..2], [ERR_IPC_CANCELED, 0]);
        // The next trap lets the (higher priority) thread 0 run again.
        call(&mut k, SYS_GETTID, 0, 0, [0; 4]);
        assert_eq!(running(&k), Some(0));
    }

    #[test]
    fn an_endpoint_is_made_from_untyped_memory_and_freed_with_it() {
        let mut k = KernelState::new();
        k.init(&[0x1000, 0x2000]);
        let mut t = UntypedTable::new();
        let mut r = crate::regions::RegionSet::new();
        r.insert(0x8100_0000, 0x8110_0000).unwrap();
        crate::untyped::carve(&r, &mut t);
        k.load_untyped(&t);
        k.caps
            .insert_root(
                0,
                1,
                Cap {
                    kind: ObjectType::Untyped,
                    object: 0,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        call(&mut k, SYS_UNTYPED_RETYPE, 1, 4, [4, 2, 0, 0]);
        // a1 = kind 4 (endpoint), a2 = 4 bits, a3 = slot 2.
        assert_eq!(regs(&k, 0)[0], ERR_OK);
        let c = k.caps.lookup(0, 2).unwrap();
        assert_eq!((c.kind, c.rights), (ObjectType::Endpoint, Rights::ALL));
        assert_eq!(k.endpoints.count(), 1);
        assert_eq!(k.endpoints.base(c.object as usize), Some(0x8100_0000));
        // Only 16 bytes were set aside.
        assert_eq!(k.untyped.watermark(0), Some(16));
        // The endpoint capability keeps the memory: revoking does remove it, and then frees both.
        call(&mut k, SYS_CAP_REVOKE, 1, 0, [0; 4]);
        assert_eq!(k.endpoints.count(), 0);
        assert_eq!(k.untyped.watermark(0), Some(0));
    }

    #[test]
    fn retyping_an_endpoint_checks_its_arguments() {
        let mut k = KernelState::new();
        k.init(&[0x1000]);
        let mut t = UntypedTable::new();
        let mut r = crate::regions::RegionSet::new();
        r.insert(0x8100_0000, 0x8110_0000).unwrap();
        crate::untyped::carve(&r, &mut t);
        k.load_untyped(&t);
        k.caps
            .insert_root(
                0,
                1,
                Cap {
                    kind: ObjectType::Untyped,
                    object: 0,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        call(&mut k, SYS_UNTYPED_RETYPE, 1, 4, [5, 2, 0, 0]);
        assert_eq!(regs(&k, 0)[0], ERR_INVALID_ARG, "an endpoint is 2^4 bytes");
        call(&mut k, SYS_UNTYPED_RETYPE, 1, 4, [12, 2, 0, 0]);
        assert_eq!(regs(&k, 0)[0], ERR_INVALID_ARG);
        assert_eq!(k.untyped.watermark(0), Some(0));
        // Fill the endpoint table: the next one is refused without taking memory.
        for i in 0..MAX_ENDPOINTS {
            k.caps.delete(0, 2).ok();
            call(&mut k, SYS_UNTYPED_RETYPE, 1, 4, [4, 2, 0, 0]);
            assert_eq!(regs(&k, 0)[0], ERR_OK, "endpoint {i}");
            // Move it away so that the slot can be reused.
            k.caps.move_cap((0, 2), (1, i % CSLOTS)).unwrap();
        }
        let mark = k.untyped.watermark(0);
        call(&mut k, SYS_UNTYPED_RETYPE, 1, 4, [4, 2, 0, 0]);
        assert_eq!(regs(&k, 0)[0], crate::sched::ERR_NO_MEMORY);
        assert_eq!(k.untyped.watermark(0), mark);
    }

    #[test]
    fn ipc_calls_change_only_the_registers_they_should() {
        // Send and reply: a0 and a1 only. Receive and call: a0 to a6.
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 0);
        k.begin();
        let me = k.current;
        for (i, r) in k.threads[me].frame.x.iter_mut().enumerate() {
            *r = 0x4444_0000 + i as u64;
        }
        let mut before = k.threads[me].frame;
        before.x[16] = NO_SLOT; // the test helper sets a6 to "no capability"
        call(&mut k, SYS_SEND, 1, 0, [0; 4]); // blocks (no receiver)
        let after = k.threads[me].frame;
        for i in 1..32 {
            if ![10, 11, 12, 13, 14, 15, 17].contains(&i) {
                assert_eq!(after.x[i], before.x[i], "x{i} changed by a blocking send");
            }
        }
    }

    #[test]
    fn random_ipc_keeps_the_invariants() {
        let mut k = kernel_with_endpoint(5);
        // Two endpoints, both in every table (slots 1 and 2).
        let ep2 = k.endpoints.create(0x8100_0010).unwrap();
        for t in 0..5 {
            k.caps
                .insert_root(t, 2, endpoint_cap(ep2, Rights::ALL, t as u64 + 1))
                .unwrap();
        }
        for (t, p) in [3u8, 3, 2, 2, 1].iter().enumerate() {
            k.set_priority(t, *p);
        }
        k.begin();
        let mut x = 0x7f4a_7c15_9e37_79b9u64;
        let mut sent = 0u64;
        let mut got = 0u64;
        let mut counter = 1u64;
        for _ in 0..40_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            match running(&k) {
                None => {
                    // Everybody waits: cancel one waiter, as if its endpoint had gone away.
                    let w = (0..5)
                        .find(|&i| {
                            matches!(
                                k.threads[i].block,
                                BlockReason::Send(_) | BlockReason::Call(_) | BlockReason::Recv(_)
                            )
                        })
                        .expect("a deadlock of replies alone cannot happen");
                    k.wake_with_error(w, ERR_IPC_CANCELED);
                    k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
                }
                Some(me) => {
                    let slot = 1 + (x >> 40) % 2;
                    let label = counter;
                    match x % 8 {
                        0 | 1 => {
                            counter += 1;
                            call(&mut k, SYS_SEND, slot, label, [label; 4]);
                            sent += 1;
                        }
                        2 | 3 => {
                            call(&mut k, SYS_RECV, slot, 0, [0; 4]);
                        }
                        4 => {
                            counter += 1;
                            call(&mut k, SYS_CALL, slot, label, [label; 4]);
                            sent += 1;
                        }
                        5 => {
                            call(&mut k, SYS_REPLY, 0, 77, [0; 4]);
                        }
                        6 => {
                            call(&mut k, SYS_REPLY_RECV, slot, 78, [0; 4]);
                        }
                        _ => {
                            k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
                        }
                    }
                    let r = regs(&k, me);
                    if matches!(x % 8, 2 | 3 | 6) && r[0] == ERR_OK && r[1] != 0 {
                        got += 1;
                    }
                }
            }
            assert!(k.invariant_holds());
        }
        assert!(sent > 1000 && got > 100, "sent {sent}, got {got}");
    }

    #[test]
    fn the_invariant_notices_broken_ipc_state() {
        // A client waiting for a reply from a server that does not hold its call.
        let served = || {
            let mut k = kernel_with_endpoint(2);
            k.set_priority(0, 9);
            k.begin();
            call(&mut k, SYS_RECV, 1, 0, [0; 4]);
            call(&mut k, SYS_CALL, 1, 1, [0; 4]);
            k
        };
        assert!(served().invariant_holds());
        let mut bad = served();
        bad.threads[0].reply_to = None;
        assert!(
            !bad.invariant_holds(),
            "client waits for a server that has no call"
        );
        let mut bad = served();
        bad.threads[1].state = ThreadState::Runnable;
        bad.threads[1].block = BlockReason::None;
        assert!(
            !bad.invariant_holds(),
            "server holds a call from a client that is not waiting"
        );
        // A thread waiting at an endpoint that does not exist.
        let mut bad = served();
        bad.threads[1].block = BlockReason::Recv(3);
        bad.threads[0].reply_to = None;
        assert!(!bad.invariant_holds());
        let mut bad = kernel_with_endpoint(2);
        bad.threads[1].state = ThreadState::Blocked;
        bad.threads[1].block = BlockReason::Send(9);
        assert!(!bad.invariant_holds());
    }

    /// Thread 0 (priority 9) waits at the endpoint; thread 1 holds the endpoint with `rights`
    /// in slot 2 and the frame-less Thread capability of slot 0, and sends from there.
    fn with_receiver() -> KernelState {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 9);
        k.begin();
        k
    }

    #[test]
    fn a_capability_travels_with_a_message_and_lands_in_the_named_slot() {
        let mut k = with_receiver();
        call_cap(&mut k, SYS_RECV, 1, 0, [0; 4], 5); // receiver: put a capability in slot 5
                                                     // Thread 1 sends its own thread capability (slot 0).
        call_cap(&mut k, SYS_SEND, 1, 3, [0; 4], 0);
        assert_eq!(regs(&k, 0)[0], ERR_OK);
        let got = k.caps.lookup(0, 5).unwrap();
        assert_eq!((got.kind, got.object), (ObjectType::Thread, 1));
        // The copy is a child of the sender's capability: revoking it takes it back.
        call(&mut k, SYS_RECV, 1, 0, [0; 4]); // the receiver waits again, thread 1 runs
        assert_eq!(running(&k), Some(1));
        call(&mut k, SYS_CAP_REVOKE, 0, 0, [0; 4]);
        assert_eq!(k.caps.lookup(0, 5), Err(crate::caps::CapError::EmptySlot));
    }

    #[test]
    fn a_blocked_sender_hands_over_its_capability_when_the_receiver_comes() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(1, 5);
        k.begin();
        assert_eq!(running(&k), Some(1));
        call_cap(&mut k, SYS_SEND, 1, 4, [0; 4], 0); // blocks: nobody receives yet
        assert_eq!(k.threads[1].block, BlockReason::Send(0));
        call_cap(&mut k, SYS_RECV, 1, 0, [0; 4], 6);
        assert_eq!(regs(&k, 0)[..2], [ERR_OK, 4]);
        assert_eq!(k.caps.lookup(0, 6).unwrap().object, 1);
    }

    #[test]
    fn a_receiver_without_a_slot_gets_the_message_but_not_the_capability() {
        let mut k = with_receiver();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        call_cap(&mut k, SYS_SEND, 1, 9, [0; 4], 0);
        assert_eq!(
            regs(&k, 0)[..2],
            [ERR_NO_TRANSFER, 9],
            "the message arrived"
        );
        // Nor into a slot that is taken or out of range.
        call_cap(&mut k, SYS_RECV, 1, 0, [0; 4], 1);
        call_cap(&mut k, SYS_SEND, 1, 9, [0; 4], 0);
        assert_eq!(regs(&k, 0)[0], ERR_NO_TRANSFER);
        call_cap(&mut k, SYS_RECV, 1, 0, [0; 4], 99);
        call_cap(&mut k, SYS_SEND, 1, 9, [0; 4], 0);
        assert_eq!(regs(&k, 0)[0], ERR_NO_TRANSFER);
        assert_eq!(
            k.caps.lookup(0, 1).unwrap().kind,
            ObjectType::Endpoint,
            "slot 1 untouched"
        );
    }

    #[test]
    fn sending_a_capability_needs_grant_and_a_capability_to_send() {
        let mut k = with_receiver();
        call(&mut k, SYS_YIELD, 0, 0, [0; 4]);
        let sender = running(&k).unwrap();
        k.caps
            .copy((sender, 1), (sender, 2), Rights::WRITE)
            .unwrap(); // no GRANT
        call_cap(&mut k, SYS_SEND, 2, 0, [0; 4], 0);
        assert_eq!(regs(&k, sender)[..2], [ERR_NO_RIGHT, 0]);
        // With GRANT: an empty slot, an out-of-range slot.
        call_cap(&mut k, SYS_SEND, 1, 0, [0; 4], 9);
        assert_eq!(regs(&k, sender)[..2], [ERR_EMPTY_SLOT, 0]);
        call_cap(&mut k, SYS_SEND, 1, 0, [0; 4], CSLOTS as u64);
        assert_eq!(regs(&k, sender)[..2], [ERR_INVALID_ARG, 0]);
        // Nobody blocked, nothing was queued.
        assert_eq!(k.threads[sender].block, BlockReason::None);
    }

    #[test]
    fn a_reply_carries_no_capability() {
        let mut k = with_receiver();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        call_cap(&mut k, SYS_CALL, 1, 1, [0; 4], 0); // thread 1 calls and sends a capability
                                                     // The server had no slot: ERR_NO_TRANSFER. It replies with a6 naming a capability.
        assert_eq!(regs(&k, 0)[0], ERR_NO_TRANSFER);
        call_cap(&mut k, SYS_REPLY, 0, 2, [0; 4], 0);
        assert_eq!(regs(&k, 1)[..2], [ERR_OK, 2]);
        assert_eq!(k.caps.lookup(1, 3), Err(crate::caps::CapError::EmptySlot));
    }

    #[test]
    fn a_transferred_endpoint_capability_keeps_the_endpoint_alive() {
        let mut k = with_receiver();
        call_cap(&mut k, SYS_RECV, 1, 0, [0; 4], 7);
        call_cap(&mut k, SYS_SEND, 1, 0, [0; 4], 1); // thread 1 sends its endpoint capability
        assert_eq!(regs(&k, 0)[0], ERR_OK);
        let got = k.caps.lookup(0, 7).unwrap();
        assert_eq!((got.kind, got.rights), (ObjectType::Endpoint, Rights::ALL));
        // Thread 1 drops its own capability: the endpoint stays, the receiver holds one.
        call(&mut k, SYS_CAP_DELETE, 1, 0, [0; 4]);
        assert_eq!(k.endpoints.count(), 1);
    }

    const LOAD_PAGE_FAULT: u64 = 13;

    /// Thread 0 (priority 9) is the fault handler and waits at endpoint 0; thread 1 has that
    /// endpoint as its fault handler, with badge 0x77, and is the one that runs.
    fn with_fault_handler() -> KernelState {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(0, 9);
        k.begin();
        k.caps.mint((1, 1), (1, 2), Rights::ALL, 0x77).unwrap();
        call(&mut k, SYS_RECV, 1, 0, [0; 4]); // the handler waits; thread 1 runs
        assert_eq!(running(&k), Some(1));
        call(&mut k, crate::sched::SYS_SET_FAULT_HANDLER, 0, 2, [0; 4]);
        assert_eq!(regs(&k, 1)[..2], [ERR_OK, 0]);
        k
    }

    fn fault(k: &mut KernelState) -> (HalAction, Event) {
        let r = k.handle_trap(LOAD_PAGE_FAULT, 0xbad);
        assert!(k.invariant_holds(), "invariant broken by the fault");
        r
    }

    #[test]
    fn a_fault_is_sent_to_the_handler_and_the_thread_waits_with_its_registers_intact() {
        let mut k = with_fault_handler();
        for (i, r) in k.threads[1].frame.x.iter_mut().enumerate().skip(1) {
            if i != 10 && i != 11 {
                *r = 0x7000 + i as u64;
            }
        }
        let before = k.threads[1].frame;
        let (a, ev) = fault(&mut k);
        assert_eq!(ev, Event::None, "the thread was not killed");
        assert_eq!(k.threads[1].state, ThreadState::Blocked);
        assert_eq!(k.threads[1].block, BlockReason::Reply(0));
        assert_eq!(a.next_thread_idx, 0, "the handler runs");
        // Label, words and badge: what the handler sees.
        assert_eq!(
            regs(&k, 0),
            [
                ERR_OK,
                FAULT_USER_EXCEPTION,
                LOAD_PAGE_FAULT,
                before.sepc,
                0xbad,
                0,
                0x77
            ]
        );
        // Resume: label 0. The thread runs again with every register as it was.
        call(&mut k, SYS_REPLY, 0, 0, [9; 4]);
        assert_eq!(k.threads[1].state, ThreadState::Runnable);
        assert!(!k.threads[1].faulted);
        assert_eq!(k.threads[1].frame.x, before.x);
        assert_eq!(k.threads[1].frame.sepc, before.sepc);
    }

    #[test]
    fn a_fault_waits_for_a_handler_that_is_not_listening_yet() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(1, 5);
        k.begin();
        assert_eq!(running(&k), Some(1));
        call(&mut k, crate::sched::SYS_SET_FAULT_HANDLER, 0, 1, [0; 4]);
        let sepc = k.threads[1].frame.sepc;
        fault(&mut k);
        assert_eq!(k.threads[1].block, BlockReason::Call(0));
        assert_eq!(running(&k), Some(0));
        k.set_priority(0, 9);
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        assert_eq!(
            regs(&k, 0)[..4],
            [ERR_OK, FAULT_USER_EXCEPTION, LOAD_PAGE_FAULT, sepc]
        );
        assert_eq!(k.threads[1].block, BlockReason::Reply(0));
    }

    #[test]
    fn a_reply_with_another_label_ends_the_faulted_thread() {
        let mut k = with_fault_handler();
        fault(&mut k);
        call(&mut k, SYS_REPLY, 0, 1, [0; 4]);
        assert_eq!(k.threads[1].state, ThreadState::Dead);
        assert_eq!(
            k.caps.lookup(1, 1),
            Err(crate::caps::CapError::EmptySlot),
            "its capabilities are gone"
        );
    }

    #[test]
    fn a_faulted_thread_dies_with_its_handler() {
        let mut k = with_fault_handler();
        fault(&mut k);
        call(&mut k, SYS_EXIT, 0, 0, [0; 4]); // the handler exits holding the fault
        assert_eq!(k.threads[1].state, ThreadState::Dead);
        // A handler that receives again without replying has the same effect.
        let mut k = with_fault_handler();
        fault(&mut k);
        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
        assert_eq!(k.threads[1].state, ThreadState::Dead);
    }

    #[test]
    fn without_a_handler_a_fault_kills_as_before() {
        let mut k = with_fault_handler();
        call(
            &mut k,
            crate::sched::SYS_SET_FAULT_HANDLER,
            0,
            NO_SLOT,
            [0; 4],
        );
        assert_eq!(regs(&k, 1)[..2], [ERR_OK, 0]);
        let (_, ev) = fault(&mut k);
        assert!(matches!(ev, Event::ThreadKilled { tid: 1, .. }));
        assert_eq!(k.threads[1].state, ThreadState::Dead);
    }

    #[test]
    fn destroying_the_handler_endpoint_removes_the_handler() {
        let mut k = kernel_with_endpoint(2);
        k.set_priority(1, 5);
        k.begin();
        call(&mut k, crate::sched::SYS_SET_FAULT_HANDLER, 0, 1, [0; 4]);
        assert!(k.threads[1].fault.is_some());
        // Thread 1 drops its own endpoint capability and so does thread 0 (via the kernel).
        call(&mut k, SYS_CAP_DELETE, 1, 0, [0; 4]);
        k.caps.delete(0, 1).unwrap();
        k.collect_endpoints();
        assert_eq!(k.endpoints.count(), 0);
        assert!(k.threads[1].fault.is_none());
        let (_, ev) = fault(&mut k);
        assert!(matches!(ev, Event::ThreadKilled { tid: 1, .. }));
    }

    #[test]
    fn setting_a_fault_handler_checks_the_capabilities() {
        use crate::sched::SYS_SET_FAULT_HANDLER as SET;
        let mut k = kernel_with_endpoint(3);
        k.caps.copy((0, 0), (0, 4), Rights::READ).unwrap(); // a thread capability without WRITE
        k.caps.copy((0, 1), (0, 5), Rights::READ).unwrap(); // an endpoint capability without WRITE
        call(&mut k, SET, 4, 1, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_RIGHT, 0]);
        call(&mut k, SET, 0, 5, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_NO_RIGHT, 0]);
        call(&mut k, SET, 1, 1, [0; 4]); // slot 1 is not a thread capability
        assert_eq!(regs(&k, 0)[..2], [ERR_INVALID_ARG, 0]);
        call(&mut k, SET, 0, 0, [0; 4]); // slot 0 is not an endpoint capability
        assert_eq!(regs(&k, 0)[..2], [ERR_INVALID_ARG, 0]);
        call(&mut k, SET, 9, 1, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_EMPTY_SLOT, 0]);
        call(&mut k, SET, 0, 9, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_EMPTY_SLOT, 0]);
        call(&mut k, SET, CSLOTS as u64, 1, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_INVALID_ARG, 0]);
        assert!(k.threads[0].fault.is_none(), "no refusal set anything");
        // With a capability to another thread, the handler of that thread can be set.
        k.caps
            .insert_root(
                0,
                6,
                Cap {
                    kind: ObjectType::Thread,
                    object: 2,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .unwrap();
        call(&mut k, SET, 6, 1, [0; 4]);
        assert_eq!(regs(&k, 0)[..2], [ERR_OK, 0]);
        assert!(k.threads[2].fault.is_some() && k.threads[0].fault.is_none());
    }

    #[test]
    fn the_invariant_notices_a_faulted_thread_that_is_not_waiting() {
        let mut k = with_fault_handler();
        fault(&mut k);
        assert!(k.invariant_holds());
        k.threads[1].block = BlockReason::Sleep;
        assert!(!k.invariant_holds());
        let mut k = with_fault_handler();
        k.threads[1].fault = Some((9, 0)); // an endpoint that does not exist
        assert!(!k.invariant_holds());
    }

    #[test]
    fn random_faults_and_handler_replies_keep_the_invariants() {
        let mut k = kernel_with_endpoint(4);
        for (t, p) in [9u8, 5, 5, 3].iter().enumerate() {
            k.set_priority(t, *p);
        }
        k.begin();
        // Thread 0 is the handler; 1 to 3 have it as their fault handler.
        for t in 1..4 {
            k.caps.mint((t, 1), (t, 2), Rights::ALL, t as u64).unwrap();
            k.threads[t].fault = Some((0, t as u64));
        }
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let (mut faults, mut resumed, mut ended) = (0u64, 0u64, 0u64);
        for _ in 0..30_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let Some(me) = running(&k) else {
                // Everybody waits for something that cannot come: free a waiter.
                if let Some(w) =
                    (0..4).find(|&i| matches!(k.threads[i].block, BlockReason::Recv(_)))
                {
                    k.wake_with_error(w, ERR_IPC_CANCELED);
                }
                continue;
            };
            if me == 0 {
                match x % 3 {
                    0 => {
                        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
                    }
                    1 => {
                        let before: Vec<_> = (1..4).map(|t| k.threads[t].state).collect();
                        call(&mut k, SYS_REPLY, 0, 0, [0; 4]);
                        resumed += (1..4)
                            .filter(|&t| {
                                before[t - 1] == ThreadState::Blocked
                                    && k.threads[t].state == ThreadState::Runnable
                            })
                            .count() as u64;
                    }
                    _ if x.is_multiple_of(5) => {
                        let before: Vec<_> = (1..4).map(|t| k.threads[t].state).collect();
                        call(&mut k, SYS_REPLY, 0, 1, [0; 4]); // end it
                        ended += (1..4)
                            .filter(|&t| {
                                before[t - 1] != ThreadState::Dead
                                    && k.threads[t].state == ThreadState::Dead
                            })
                            .count() as u64;
                    }
                    _ => {
                        call(&mut k, SYS_RECV, 1, 0, [0; 4]);
                    }
                }
            } else if x.is_multiple_of(4) {
                fault(&mut k);
                faults += 1;
            } else {
                k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
            }
            assert!(k.invariant_holds());
            // A dead thread starts again, so that the walk goes on.
            for t in 1..4 {
                if k.threads[t].state == ThreadState::Dead {
                    k.threads[t].state = ThreadState::Runnable;
                    k.threads[t].fault = Some((0, t as u64));
                    k.enqueue_tail(t);
                }
            }
        }
        assert!(
            faults > 100 && resumed > 10,
            "faults {faults}, resumed {resumed}, ended {ended}"
        );
    }
}
