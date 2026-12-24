// SPDX-License-Identifier: GPL-3.0-or-later
//! Threads made from untyped memory (ADR-0023): retype, configure, resume, and the end of a
//! thread when its last capability or its address space goes.
//!
//! The thread's state lives in the kernel's fixed thread table (ADR-0009); the untyped memory it
//! is made from only pays for it.

use crate::aspace::{USER_BASE, USER_LIMIT};
use crate::caps::{Cap, ObjectType, Rights, CSLOTS};
use crate::sched::{
    cap_code, Event, KernelState, Thread, ThreadState, ERR_INVALID_ARG, ERR_NO_MEMORY,
    ERR_NO_RIGHT, ERR_OK, ERR_SLOT_IN_USE, MAX_THREADS, UMODE_INITIAL_SSTATUS,
};
use crate::sv39;

/// A thread is paid for with 2^10 bytes of untyped memory.
pub const THREAD_BITS: u32 = 10;
/// In `a1` of `SYS_THREAD_CONFIGURE`: run in the caller's own address space.
pub const OWN_SPACE: u64 = u64::MAX;

/// The root page table a `satp` value points at.
pub(crate) fn satp_root(satp: u64) -> u64 {
    (satp & ((1 << 44) - 1)) << 12
}

impl KernelState {
    /// `SYS_UNTYPED_RETYPE` with kind 3: `a0` = `Untyped` slot (`WRITE`), `a2` = `THREAD_BITS`,
    /// `a3` = empty slot. The thread is `Stopped`, with no capabilities and no address space.
    pub(crate) fn retype_thread_syscall(&mut self) -> (Event, bool) {
        let me = self.current;
        let x = self.threads[me].frame.x;
        let code = match self.retype_thread(me, x[10], x[12], x[13]) {
            Ok(()) => ERR_OK,
            Err(e) => e,
        };
        self.answer(me, code);
        (Event::None, false)
    }

    fn retype_thread(&mut self, me: usize, src: u64, bits: u64, dst: u64) -> Result<(), u64> {
        let slot = |v: u64| usize::try_from(v).ok().filter(|&s| s < CSLOTS);
        let (Some(src), Some(dst)) = (slot(src), slot(dst)) else {
            return Err(ERR_INVALID_ARG);
        };
        if bits != u64::from(THREAD_BITS) {
            return Err(ERR_INVALID_ARG);
        }
        let ut = self.caps.lookup(me, src).map_err(cap_code)?;
        if ut.kind != ObjectType::Untyped {
            return Err(ERR_INVALID_ARG);
        }
        if ut.rights.and(Rights::WRITE) != Rights::WRITE {
            return Err(ERR_NO_RIGHT);
        }
        if self.caps.lookup(me, dst).is_ok() {
            return Err(ERR_SLOT_IN_USE);
        }
        let idx = usize::try_from(ut.object).map_err(|_| ERR_INVALID_ARG)?;
        let tid = (0..MAX_THREADS)
            .find(|&t| self.threads[t].state == ThreadState::Inactive)
            .ok_or(ERR_NO_MEMORY)?;
        let base = self
            .untyped
            .alloc_object(idx, THREAD_BITS)
            .map_err(|_| ERR_NO_MEMORY)?;
        let cap = Cap {
            kind: ObjectType::Thread,
            object: tid as u64,
            rights: Rights::ALL,
            badge: 0,
        };
        self.caps
            .insert_child((me, src), (me, dst), cap)
            .map_err(cap_code)?;
        // Scheduling settings are inherited, so a thread cannot make a stronger one.
        let creator = self.threads[me];
        let mut t = Thread::new();
        t.state = ThreadState::Stopped;
        t.base = Some(base);
        t.priority = creator.priority;
        t.mcp = creator.mcp;
        t.domain = creator.domain;
        t.slice = creator.slice;
        t.slice_left = creator.slice;
        t.frame.sstatus = UMODE_INITIAL_SSTATUS;
        self.threads[tid] = t;
        Ok(())
    }

    /// `SYS_THREAD_CONFIGURE` (29): `a0` = `Thread` slot (`WRITE`), `a1` = `AddressSpace` slot
    /// (`WRITE`) or `OWN_SPACE`, `a2` = first instruction, `a3` = stack pointer.
    ///
    /// `SYS_THREAD_RESUME` (30): `a0` = `Thread` slot (`WRITE`).
    pub(crate) fn thread_syscall(&mut self, configure: bool) -> (Event, bool) {
        let me = self.current;
        let x = self.threads[me].frame.x;
        let result = if configure {
            self.configure(me, x[10], x[11], x[12], x[13])
        } else {
            self.resume(me, x[10])
        };
        let code = match result {
            Ok(()) => ERR_OK,
            Err(e) => e,
        };
        self.answer(me, code);
        (Event::None, false)
    }

    fn answer(&mut self, me: usize, code: u64) {
        self.threads[me].frame.x[10] = code;
        self.threads[me].frame.x[11] = 0;
    }

    /// The `Stopped` thread named by the `Thread` capability in slot `s`.
    fn stopped_thread(&self, me: usize, s: u64) -> Result<usize, u64> {
        let tid = self.object_in(me, s, ObjectType::Thread, Rights::WRITE)?;
        usize::try_from(tid)
            .ok()
            .filter(|&t| t < MAX_THREADS && self.threads[t].state == ThreadState::Stopped)
            .ok_or(ERR_INVALID_ARG)
    }

    fn configure(&mut self, me: usize, t: u64, space: u64, pc: u64, sp: u64) -> Result<(), u64> {
        let tid = self.stopped_thread(me, t)?;
        let (satp, space_root) = if space == OWN_SPACE {
            (self.threads[me].satp, self.threads[me].space_root)
        } else {
            let root = self.object_in(me, space, ObjectType::AddressSpace, Rights::WRITE)?;
            let asid = tid as u16 + 1;
            (sv39::satp_value(root, asid), Some(root))
        };
        if !(USER_BASE..USER_LIMIT).contains(&pc) || pc & 1 != 0 || sp > USER_LIMIT {
            return Err(ERR_INVALID_ARG);
        }
        let thread = &mut self.threads[tid];
        thread.satp = satp;
        thread.space_root = space_root;
        thread.frame.sepc = pc;
        thread.frame.x[2] = sp;
        Ok(())
    }

    fn resume(&mut self, me: usize, t: u64) -> Result<(), u64> {
        let tid = self.stopped_thread(me, t)?;
        // Not configured yet: there is nowhere to start.
        if self.threads[tid].frame.sepc == 0 {
            return Err(ERR_INVALID_ARG);
        }
        self.threads[tid].state = ThreadState::Runnable;
        self.enqueue_tail(tid);
        Ok(())
    }

    fn thread_is_named(&self, tid: usize) -> bool {
        self.caps
            .any(|c| c.kind == ObjectType::Thread && c.object == tid as u64)
    }

    /// Whether a thread made by retyping has lost what it needs to exist.
    fn is_doomed(&self, tid: usize) -> bool {
        let t = &self.threads[tid];
        if t.base.is_none() || t.state == ThreadState::Inactive {
            return false;
        }
        !self.thread_is_named(tid)
            || (t.is_live() && t.space_root.is_some_and(|r| !self.maps.is_space(r)))
    }

    /// Apply the rules of ADR-0022 and ADR-0023 until nothing changes: ending a thread empties
    /// its capability table, which can take away the last capability to something else.
    pub(crate) fn collect_objects(&mut self) {
        loop {
            self.maps.collect(&self.caps);
            let Some(tid) = (0..MAX_THREADS).find(|&t| self.is_doomed(t)) else {
                return;
            };
            if self.threads[tid].is_live() {
                let t = &mut self.threads[tid];
                t.state = ThreadState::Dead;
                t.block = crate::sched::BlockReason::None;
                t.faulted = false;
                t.fault = None;
                self.empty_thread(tid);
            }
            // The current thread's `satp` stays: it names the table the hart still has loaded,
            // which `take_dead_space` must not give back.
            let satp = if tid == self.current {
                self.threads[tid].satp
            } else {
                0
            };
            if self.thread_is_named(tid) {
                self.threads[tid].satp = satp;
                self.threads[tid].space_root = None;
            } else {
                self.threads[tid] = Thread::new();
                self.threads[tid].satp = satp;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regions::RegionSet;
    use crate::sched::{
        BlockReason, ThreadInit, ERR_EMPTY_SLOT, ERR_IPC_CANCELED, SYS_CALL, SYS_CAP_COPY,
        SYS_CAP_DELETE, SYS_CAP_GIVE, SYS_CAP_REVOKE, SYS_EXIT, SYS_RECV, SYS_THREAD_CONFIGURE,
        SYS_THREAD_RESUME, SYS_UNTYPED_RETYPE, SYS_YIELD,
    };
    use crate::testutil::XorShift;
    use crate::untyped::UntypedTable;

    const ECALL: u64 = 8;
    const BOOT_SATP: u64 = (8 << 60) | (1 << 44) | 0x80300;
    const UT: u64 = 1;
    const T: u64 = 11;
    const T2: u64 = 12;
    const SPACE: u64 = 13;
    const EP: u64 = 10;
    const PC: u64 = USER_BASE + 0x1000;
    const SP: u64 = USER_BASE + 0x2000;

    /// A root task alone (thread 0, running) with 16 MiB of untyped memory in slot 1.
    fn kernel() -> KernelState {
        let mut k = KernelState::new();
        k.init_threads(&[ThreadInit {
            entry: USER_BASE,
            sp: SP,
            satp: BOOT_SATP,
        }]);
        let mut r = RegionSet::new();
        r.insert(0x8100_0000, 0x8200_0000).unwrap();
        let mut t = UntypedTable::new();
        crate::untyped::carve(&r, &mut t);
        k.load_untyped(&t);
        k.give_boot_caps(0);
        k
    }

    /// A system call by whichever thread is running; returns its `a0`.
    fn call(k: &mut KernelState, number: u64, a: [u64; 4]) -> u64 {
        let me = k.current;
        assert_eq!(k.threads[me].state, ThreadState::Running);
        let f = &mut k.threads[me].frame;
        f.x[17] = number;
        f.x[10..14].copy_from_slice(&a);
        k.handle_trap(ECALL, 0);
        while k.maps.take_removal().is_some() {}
        assert!(
            k.invariant_holds(),
            "invariant broken by call {number} {a:?}"
        );
        assert!(k.caps.invariant_holds(), "capability tree broken");
        k.threads[me].frame.x[10]
    }

    fn make(k: &mut KernelState, dst: u64) -> usize {
        assert_eq!(call(k, SYS_UNTYPED_RETYPE, [UT, 3, 10, dst]), ERR_OK);
        k.caps.lookup(k.current, dst as usize).unwrap().object as usize
    }

    fn start(k: &mut KernelState, dst: u64) -> usize {
        let t = make(k, dst);
        assert_eq!(
            call(k, SYS_THREAD_CONFIGURE, [dst, OWN_SPACE, PC, SP]),
            ERR_OK
        );
        assert_eq!(call(k, SYS_THREAD_RESUME, [dst, 0, 0, 0]), ERR_OK);
        t
    }

    /// Give up the CPU until thread `tid` has it.
    fn switch_to(k: &mut KernelState, tid: usize) {
        for _ in 0..MAX_THREADS {
            if k.current == tid {
                return;
            }
            call(k, SYS_YIELD, [0; 4]);
        }
        panic!("thread {tid} never ran");
    }

    fn untyped_used(k: &KernelState) -> u64 {
        let o = k.caps.lookup(0, UT as usize).unwrap().object;
        k.untyped.watermark(o as usize).unwrap()
    }

    #[test]
    fn a_new_thread_is_stopped_empty_and_no_stronger_than_its_creator() {
        let mut k = kernel();
        k.threads[0].priority = 90;
        k.threads[0].mcp = 100;
        let t = make(&mut k, T);
        let new = &k.threads[t];
        assert_eq!(new.state, ThreadState::Stopped);
        assert_eq!((new.priority, new.mcp), (90, 100));
        assert_eq!(new.satp, 0);
        assert_eq!(k.caps.lookup(t, 0).map(|_| ()).ok(), None, "no self cap");
        assert_eq!(untyped_used(&k), 1 << THREAD_BITS);
    }

    #[test]
    fn retype_refusals_change_nothing() {
        let mut k = kernel();
        for (a, e) in [
            ([UT, 3, 9, T], ERR_INVALID_ARG),
            ([UT, 3, 11, T], ERR_INVALID_ARG),
            ([9, 3, 10, T], ERR_INVALID_ARG),
            ([T, 3, 10, T2], ERR_EMPTY_SLOT),
            ([99, 3, 10, T], ERR_INVALID_ARG),
            ([UT, 3, 10, 99], ERR_INVALID_ARG),
            ([UT, 3, 10, 0], ERR_SLOT_IN_USE),
        ] {
            assert_eq!(call(&mut k, SYS_UNTYPED_RETYPE, a), e, "{a:?}");
        }
        let ut = k.caps.lookup(0, UT as usize).unwrap();
        k.caps.delete(0, 15).ok();
        k.caps
            .copy((0, UT as usize), (0, 15), Rights::READ)
            .unwrap();
        assert_eq!(
            call(&mut k, SYS_UNTYPED_RETYPE, [15, 3, 10, T]),
            ERR_NO_RIGHT
        );
        assert_eq!(k.caps.lookup(0, UT as usize).unwrap(), ut);
        assert_eq!(untyped_used(&k), 0);
        assert!(k.threads[1..]
            .iter()
            .all(|t| t.state == ThreadState::Inactive));
    }

    #[test]
    fn the_thread_table_is_finite_and_slots_come_back() {
        let mut k = kernel();
        for _ in 1..MAX_THREADS {
            assert_eq!(call(&mut k, SYS_UNTYPED_RETYPE, [UT, 3, 10, T]), ERR_OK);
            assert_eq!(call(&mut k, SYS_CAP_COPY, [T, T2, 15, 0]), ERR_OK);
            assert_eq!(call(&mut k, SYS_CAP_DELETE, [T, 0, 0, 0]), ERR_OK);
            assert_eq!(call(&mut k, SYS_CAP_DELETE, [T2, 0, 0, 0]), ERR_OK);
        }
        // Every one of them was freed again, so there is still room.
        assert_eq!(make(&mut k, T), 1);
    }

    #[test]
    fn a_full_thread_table_refuses_and_takes_no_memory() {
        let mut k = kernel();
        for t in k.threads.iter_mut().skip(1) {
            t.state = ThreadState::Dead;
        }
        assert_eq!(
            call(&mut k, SYS_UNTYPED_RETYPE, [UT, 3, 10, T]),
            ERR_NO_MEMORY
        );
        assert_eq!(untyped_used(&k), 0);
    }

    #[test]
    fn configure_and_resume_start_the_thread_where_it_was_told() {
        let mut k = kernel();
        let t = make(&mut k, T);
        assert_eq!(
            call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]),
            ERR_INVALID_ARG,
            "not configured"
        );
        for (pc, sp) in [
            (0, SP),
            (USER_LIMIT, SP),
            (PC + 1, SP),
            (PC, USER_LIMIT + 16),
        ] {
            assert_eq!(
                call(&mut k, SYS_THREAD_CONFIGURE, [T, OWN_SPACE, pc, sp]),
                ERR_INVALID_ARG,
                "{pc:#x} {sp:#x}"
            );
        }
        assert_eq!(k.threads[t].frame.sepc, 0);
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, OWN_SPACE, PC, SP]),
            ERR_OK
        );
        assert_eq!(k.threads[t].state, ThreadState::Stopped);
        assert_eq!(call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[t].state, ThreadState::Runnable);
        assert_eq!(
            call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]),
            ERR_INVALID_ARG,
            "already started"
        );
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, OWN_SPACE, PC, SP]),
            ERR_INVALID_ARG,
            "a started thread is not reconfigured"
        );
        switch_to(&mut k, t);
        let th = &k.threads[t];
        assert_eq!((th.frame.sepc, th.frame.x[2], th.satp), (PC, SP, BOOT_SATP));
    }

    #[test]
    fn a_thread_can_be_put_in_an_address_space_and_ends_with_it() {
        let mut k = kernel();
        assert_eq!(call(&mut k, SYS_UNTYPED_RETYPE, [UT, 9, 12, SPACE]), ERR_OK);
        let t = make(&mut k, T);
        let root = k.caps.lookup(0, SPACE as usize).unwrap().object;
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, EP, PC, SP]),
            ERR_EMPTY_SLOT
        );
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, SPACE, PC, SP]),
            ERR_OK
        );
        assert_eq!(satp_root(k.threads[t].satp), root);
        assert_eq!(k.threads[t].space_root, Some(root));
        assert_eq!(call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [SPACE, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[t].state, ThreadState::Dead);
        assert_eq!(k.threads[t].satp, 0);
        // The slot stays while the capability names it.
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[t].state, ThreadState::Inactive);
    }

    #[test]
    fn a_thread_lasts_while_any_capability_names_it() {
        let mut k = kernel();
        let t = start(&mut k, T);
        assert_eq!(call(&mut k, SYS_CAP_COPY, [T, T2, 15, 0]), ERR_OK);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[t].state, ThreadState::Runnable);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T2, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[t].state, ThreadState::Inactive);
    }

    #[test]
    fn revoking_the_untyped_memory_ends_its_threads_and_frees_the_memory() {
        let mut k = kernel();
        let a = start(&mut k, T);
        let b = make(&mut k, T2);
        assert_eq!(call(&mut k, SYS_CAP_REVOKE, [UT, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[a].state, ThreadState::Inactive);
        assert_eq!(k.threads[b].state, ThreadState::Inactive);
        assert_eq!(untyped_used(&k), 0);
    }

    #[test]
    fn a_thread_that_holds_the_only_capability_to_another_takes_it_along() {
        let mut k = kernel();
        let a = make(&mut k, T);
        let b = make(&mut k, T2);
        assert_eq!(call(&mut k, SYS_CAP_GIVE, [T, T2, 1, 15]), ERR_OK);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T2, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[b].state, ThreadState::Stopped);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[a].state, ThreadState::Inactive);
        assert_eq!(k.threads[b].state, ThreadState::Inactive);
    }

    #[test]
    fn the_running_thread_can_end_itself_and_another_takes_over() {
        let mut k = kernel();
        let t = make(&mut k, T);
        // It gets the only capability that will be left to it: one to itself.
        assert_eq!(call(&mut k, SYS_CAP_GIVE, [T, T, 1, 15]), ERR_OK);
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, OWN_SPACE, PC, SP]),
            ERR_OK
        );
        assert_eq!(call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[t].state, ThreadState::Runnable);
        switch_to(&mut k, t);
        call(&mut k, SYS_CAP_DELETE, [1, 0, 0, 0]);
        assert_eq!(k.threads[t].state, ThreadState::Inactive);
        assert_eq!(k.current, 0);
        // Its table is still the one the hart had loaded.
        assert_eq!(k.threads[t].satp, BOOT_SATP);
    }

    #[test]
    fn an_exited_thread_keeps_its_slot_until_its_capability_goes() {
        let mut k = kernel();
        let t = start(&mut k, T);
        switch_to(&mut k, t);
        call(&mut k, SYS_EXIT, [3, 0, 0, 0]);
        assert_eq!(k.threads[t].state, ThreadState::Dead);
        assert_eq!(
            call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]),
            ERR_INVALID_ARG
        );
        assert_eq!(make(&mut k, T2), t + 1);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[t].state, ThreadState::Inactive);
    }

    #[test]
    fn a_client_of_a_destroyed_server_is_told() {
        let mut k = kernel();
        assert_eq!(call(&mut k, SYS_UNTYPED_RETYPE, [UT, 4, 4, EP]), ERR_OK);
        let t = make(&mut k, T);
        assert_eq!(call(&mut k, SYS_CAP_GIVE, [T, EP, 1, 15]), ERR_OK);
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, OWN_SPACE, PC, SP]),
            ERR_OK
        );
        assert_eq!(call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]), ERR_OK);
        switch_to(&mut k, t);
        call(&mut k, SYS_RECV, [1, 0, 0, 0]);
        assert_eq!(k.current, 0);
        call(&mut k, SYS_CALL, [EP, 0, 0, 0]);
        assert_eq!(k.threads[0].block, BlockReason::Reply(t as u8));
        assert_eq!(k.current, t);
        // The server ends itself while it owes the reply.
        assert_eq!(k.caps.lookup(t, 2).ok(), None);
        k.caps.delete(0, T as usize).unwrap();
        k.collect_endpoints();
        assert_eq!(k.threads[t].state, ThreadState::Inactive);
        assert_eq!(k.threads[0].frame.x[10], ERR_IPC_CANCELED);
        assert_eq!(k.threads[0].state, ThreadState::Runnable);
    }

    #[test]
    fn a_thread_configured_with_slot_14_uses_the_boot_root_and_blocks_its_return() {
        let mut k = kernel();
        let root = satp_root(k.threads[0].satp);
        const BOOT_L1: u64 = 0x9000_1000;
        assert!(k.maps.add_boot_space(root, BOOT_L1));
        let t = make(&mut k, T);
        assert_eq!(
            call(
                &mut k,
                SYS_THREAD_CONFIGURE,
                [T, crate::notify::BOOT_SPACE_SLOT as u64, PC, SP]
            ),
            ERR_OK
        );
        let expected = sv39::satp_value(root, t as u16 + 1);
        assert_eq!(k.threads[t].satp, expected);
        assert_eq!((k.threads[t].satp >> 44) & 0xffff, t as u64 + 1);
        assert_eq!(satp_root(k.threads[t].satp), root);
        assert_eq!(k.threads[t].space_root, Some(root));
        assert_eq!(k.threads[t].state, ThreadState::Stopped);

        // `take_dead_space` must recognize the configured thread's own ASID as the same boot
        // root and keep the boot space while that thread is live.
        let root_satp = k.threads[0].satp;
        let other = make(&mut k, T2);
        k.threads[0].state = ThreadState::Dead;
        k.threads[other].state = ThreadState::Running;
        k.threads[other].satp = root_satp + 0x1000;
        k.current = other;
        assert_eq!(
            k.take_dead_space(),
            None,
            "a configured thread still uses the boot root"
        );
        // Once the configured thread is gone, the dead root thread's space is returned once.
        k.caps.delete(0, T as usize).unwrap();
        k.collect_objects();
        assert_eq!(k.threads[t].state, ThreadState::Inactive);
        assert_eq!(k.take_dead_space(), Some((0, root_satp)));
        assert_eq!(k.take_dead_space(), None);
    }

    #[test]
    fn deleting_or_revoking_slot_14_keeps_a_thread_configured_in_the_boot_space_alive() {
        for revoke in [false, true] {
            let mut k = kernel();
            let root = satp_root(k.threads[0].satp);
            const BOOT_L1: u64 = 0x9000_1000;
            assert!(k.maps.add_boot_space(root, BOOT_L1));
            let t = make(&mut k, T);
            assert_eq!(
                call(
                    &mut k,
                    SYS_THREAD_CONFIGURE,
                    [T, crate::notify::BOOT_SPACE_SLOT as u64, PC, SP]
                ),
                ERR_OK
            );
            let satp = k.threads[t].satp;
            if revoke {
                k.caps
                    .copy((0, crate::notify::BOOT_SPACE_SLOT), (0, 15), Rights::READ)
                    .unwrap();
                assert_eq!(
                    call(
                        &mut k,
                        SYS_CAP_REVOKE,
                        [crate::notify::BOOT_SPACE_SLOT as u64, 0, 0, 0]
                    ),
                    ERR_OK
                );
                assert!(k.caps.lookup(0, 15).is_err());
                assert!(k.caps.lookup(0, crate::notify::BOOT_SPACE_SLOT).is_ok());
            } else {
                assert_eq!(
                    call(
                        &mut k,
                        SYS_CAP_DELETE,
                        [crate::notify::BOOT_SPACE_SLOT as u64, 0, 0, 0]
                    ),
                    ERR_OK
                );
                assert!(k.caps.lookup(0, crate::notify::BOOT_SPACE_SLOT).is_err());
            }
            // The configured thread, root thread and root boot records survive.
            assert_eq!(k.threads[t].state, ThreadState::Stopped);
            assert_eq!(k.threads[t].satp, satp);
            assert_eq!(k.threads[t].space_root, Some(root));
            assert!(k.caps.lookup(0, T as usize).is_ok());
            assert_eq!(k.threads[0].state, ThreadState::Running);
            assert_eq!(k.threads[0].satp, BOOT_SATP);
            assert!(k.maps.is_space(root));
            assert!(k.maps.is_boot_space(root));
            assert_eq!(
                k.maps.link_of(BOOT_L1),
                Some(crate::mapping::Link {
                    space: root,
                    va: USER_BASE,
                    level: 1,
                })
            );
            assert!(k.maps.backed_by(&k.caps));
            assert!(k.maps.invariant_holds());
            assert!(k.invariant_holds());
        }
    }

    #[test]
    fn a_space_is_not_given_back_while_a_later_thread_runs_in_it() {
        let mut k = kernel();
        // Two boot threads; thread 1 has its own space and makes a thread in it.
        let other = BOOT_SATP + 1;
        k.threads[1] = k.threads[0];
        k.threads[1].satp = other;
        k.threads[1].state = ThreadState::Dead;
        let t = make(&mut k, T);
        assert_eq!(t, 2);
        k.threads[t].satp = other;
        assert_eq!(k.take_dead_space(), None, "a stopped thread still uses it");
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [T, 0, 0, 0]), ERR_OK);
        assert_eq!(k.take_dead_space(), Some((1, other)));
        assert_eq!(k.take_dead_space(), None);
    }

    #[test]
    fn a_boot_space_is_not_given_back_while_a_live_thread_runs_in_it() {
        let mut k = kernel();
        let root_satp = k.threads[0].satp;
        k.threads[0].state = ThreadState::Dead;
        // Another boot thread is current in a different space.
        let other_satp = root_satp + 0x1000;
        k.threads[1] = Thread::new();
        k.threads[1].state = ThreadState::Running;
        k.threads[1].satp = other_satp;
        k.current = 1;
        // A thread made from untyped memory still runs in the root boot space.
        k.threads[2] = Thread::new();
        k.threads[2].state = ThreadState::Stopped;
        k.threads[2].base = Some(0x8100_0000);
        k.threads[2].satp = root_satp;
        assert_eq!(k.take_dead_space(), None);
        // Once it is no longer live, the boot space can be given back exactly once.
        k.threads[2].state = ThreadState::Dead;
        assert_eq!(k.take_dead_space(), Some((0, root_satp)));
        assert_eq!(k.take_dead_space(), None);
        assert_eq!(k.threads[0].satp, 0);
    }

    #[test]
    fn a_thread_made_inside_a_space_shares_it_and_ends_with_it() {
        let mut k = kernel();
        assert_eq!(call(&mut k, SYS_UNTYPED_RETYPE, [UT, 9, 12, SPACE]), ERR_OK);
        let parent = make(&mut k, T);
        assert_eq!(call(&mut k, SYS_CAP_GIVE, [T, UT, 1, 15]), ERR_OK);
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, SPACE, PC, SP]),
            ERR_OK
        );
        assert_eq!(call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]), ERR_OK);
        switch_to(&mut k, parent);
        let child = start(&mut k, 2);
        assert_eq!(k.threads[child].space_root, k.threads[parent].space_root);
        assert_eq!(k.threads[child].satp, k.threads[parent].satp);
        switch_to(&mut k, 0);
        assert_eq!(call(&mut k, SYS_CAP_DELETE, [SPACE, 0, 0, 0]), ERR_OK);
        assert_eq!(k.threads[parent].state, ThreadState::Dead);
        // The child's only capability was in the parent's table.
        assert_eq!(k.threads[child].state, ThreadState::Inactive);
    }

    #[test]
    fn the_table_of_a_thread_in_a_space_object_is_never_given_to_the_frame_pool() {
        let mut k = kernel();
        assert_eq!(call(&mut k, SYS_UNTYPED_RETYPE, [UT, 9, 12, SPACE]), ERR_OK);
        let t = make(&mut k, T);
        assert_eq!(
            call(&mut k, SYS_THREAD_CONFIGURE, [T, SPACE, PC, SP]),
            ERR_OK
        );
        assert_eq!(call(&mut k, SYS_THREAD_RESUME, [T, 0, 0, 0]), ERR_OK);
        switch_to(&mut k, t);
        call(&mut k, SYS_EXIT, [0; 4]);
        assert_eq!(k.threads[t].state, ThreadState::Dead);
        assert_ne!(k.threads[t].satp, 0);
        assert_eq!(k.take_dead_space(), None);
    }

    #[test]
    fn a_thread_made_from_a_block_keeps_that_block_from_being_reused() {
        let mut k = kernel();
        // Slot 15 is a second name for the same untyped memory; the thread is not below it.
        assert_eq!(call(&mut k, SYS_CAP_COPY, [UT, 15, 15, 0]), ERR_OK);
        make(&mut k, T);
        assert_eq!(call(&mut k, SYS_CAP_REVOKE, [15, 0, 0, 0]), ERR_OK);
        assert_eq!(untyped_used(&k), 1 << THREAD_BITS);
    }

    #[test]
    fn random_calls_keep_the_invariants() {
        let mut most = 0;
        for seed in 1..=60u64 {
            let mut rng = XorShift(seed * 0x9e37_79b9);
            let mut k = kernel();
            let slots = [T, T2, SPACE, EP, 15];
            for _ in 0..500 {
                if k.threads[k.current].state != ThreadState::Running {
                    break;
                }
                let a = slots[rng.below(5) as usize];
                let b = slots[rng.below(5) as usize];
                match rng.below(14) {
                    0 | 1 => {
                        call(&mut k, SYS_UNTYPED_RETYPE, [UT, 3, 10, a]);
                    }
                    2 => {
                        let (kind, bits) = [(9, 12), (4, 4)][rng.below(2) as usize];
                        call(&mut k, SYS_UNTYPED_RETYPE, [UT, kind, bits, a]);
                    }
                    3 => {
                        let space = if rng.below(2) == 0 { OWN_SPACE } else { b };
                        call(&mut k, SYS_THREAD_CONFIGURE, [a, space, PC, SP]);
                    }
                    4 => {
                        call(&mut k, SYS_THREAD_RESUME, [a, 0, 0, 0]);
                    }
                    5 => {
                        call(&mut k, SYS_CAP_GIVE, [a, b, rng.below(4), 15]);
                    }
                    6 => {
                        call(&mut k, SYS_CAP_COPY, [a, b, 15, 0]);
                    }
                    7 => {
                        call(&mut k, SYS_CAP_DELETE, [a, 0, 0, 0]);
                    }
                    8 => {
                        if rng.below(4) == 0 {
                            call(&mut k, SYS_CAP_REVOKE, [UT, 0, 0, 0]);
                        }
                    }
                    9 => {
                        call(&mut k, SYS_RECV, [rng.below(4), 0, 0, 0]);
                    }
                    10 => {
                        if k.current != 0 {
                            call(&mut k, SYS_EXIT, [0; 4]);
                        }
                    }
                    _ => {
                        call(&mut k, SYS_YIELD, [0; 4]);
                    }
                }
                let live = k.threads.iter().filter(|t| t.is_live()).count();
                most = most.max(live);
            }
        }
        assert!(most >= 3, "the walk never had several threads: {most}");
    }
}
