// SPDX-License-Identifier: GPL-3.0-or-later
//! Notifications and interrupt capabilities (task T4.6, ADR-0018, spec `docs/spec/notifications.md`).
//!
//! A notification is a word of 64 signal bits. `signal` ORs the badge of the capability used into
//! the word, or hands it straight to a thread that waits; `wait` takes the word and clears it, or
//! blocks while the word is zero. Nothing is queued but the bits, so a signal never blocks and
//! the kernel needs no memory that grows with load.
//!
//! An interrupt capability (`Irq`, made by the kernel) can be bound to a notification. When the
//! device interrupts, the kernel signals the notification and keeps the interrupt masked in the
//! PLIC until the handler acknowledges it with `SYS_IRQ_ACK`.

use crate::caps::{ObjectType, Rights, CSLOTS};
use crate::sched::{
    BlockReason, Event, KernelState, ThreadState, ERR_EMPTY_SLOT, ERR_INVALID_ARG,
    ERR_IPC_CANCELED, ERR_NO_RIGHT, ERR_OK, MAX_THREADS, SYS_IRQ_ACK, SYS_IRQ_BIND, SYS_POLL,
    SYS_SIGNAL, SYS_WAIT, UART_IRQ,
};

/// Notifications that can exist at once.
pub const MAX_NOTIFICATIONS: usize = 16;

/// Bits of a notification's memory in its untyped object (16 bytes).
pub const NOTIFICATION_BITS: u32 = 4;

/// The highest interrupt number that can be bound (the PLIC enable word covers 1 to 31).
pub const MAX_IRQ: u32 = 31;

#[derive(Copy, Clone)]
struct Notification {
    used: bool,
    base: u64,
    /// The signal bits that nobody has taken yet.
    word: u64,
}

/// The notifications, by number. A capability's `object` is the number.
pub struct NotificationTable {
    ns: [Notification; MAX_NOTIFICATIONS],
}

impl NotificationTable {
    pub const fn new() -> Self {
        Self {
            ns: [Notification {
                used: false,
                base: 0,
                word: 0,
            }; MAX_NOTIFICATIONS],
        }
    }

    pub fn has_free(&self) -> bool {
        self.ns.iter().any(|n| !n.used)
    }

    /// Make a notification whose memory starts at `base`, with no bits set.
    pub fn create(&mut self, base: u64) -> Option<usize> {
        let i = self.ns.iter().position(|n| !n.used)?;
        self.ns[i] = Notification {
            used: true,
            base,
            word: 0,
        };
        Some(i)
    }

    pub fn is_used(&self, i: usize) -> bool {
        self.ns.get(i).is_some_and(|n| n.used)
    }

    /// The address set aside for notification `i`.
    pub fn base(&self, i: usize) -> Option<u64> {
        self.ns.get(i).filter(|n| n.used).map(|n| n.base)
    }

    /// The bits waiting in notification `i` (0 if it does not exist).
    pub fn word(&self, i: usize) -> u64 {
        self.ns.get(i).filter(|n| n.used).map_or(0, |n| n.word)
    }

    pub fn count(&self) -> usize {
        self.ns.iter().filter(|n| n.used).count()
    }

    fn free(&mut self, i: usize) {
        self.ns[i].used = false;
        self.ns[i].word = 0;
    }
}

impl Default for NotificationTable {
    fn default() -> Self {
        Self::new()
    }
}

/// What an interrupt is bound to.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct Binding {
    notification: u8,
    /// The bits signalled when it fires.
    badge: u64,
}

/// The interrupts that are bound to notifications, and which of them are masked until the
/// handler acknowledges them.
pub struct IrqTable {
    bound: [Option<Binding>; MAX_IRQ as usize + 1],
    /// Bit `n` set: interrupt `n` fired and has not been acknowledged.
    masked: u32,
}

impl IrqTable {
    pub const fn new() -> Self {
        Self {
            bound: [None; MAX_IRQ as usize + 1],
            masked: 0,
        }
    }

    /// Whether interrupt `irq` is bound to a notification.
    pub fn is_bound(&self, irq: u32) -> bool {
        self.bound.get(irq as usize).is_some_and(|b| b.is_some())
    }

    /// Whether interrupt `irq` fired and waits for its acknowledgement.
    pub fn is_masked(&self, irq: u32) -> bool {
        irq <= MAX_IRQ && self.masked & (1 << irq) != 0
    }
}

impl Default for IrqTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether the kernel may hand out a capability to interrupt `irq`: 1 to 31, and not the UART,
/// which the kernel itself serves.
pub fn irq_is_grantable(irq: u32) -> bool {
    (1..=MAX_IRQ).contains(&irq) && irq != UART_IRQ
}

impl KernelState {
    /// Give thread `tid` a capability, in the empty slot `slot`, to interrupt `irq`. Only the
    /// kernel does this (the root task gets its interrupts at boot, T4.8).
    pub fn grant_irq(&mut self, tid: usize, slot: usize, irq: u32) -> bool {
        irq_is_grantable(irq)
            && self
                .caps
                .insert_root(
                    tid,
                    slot,
                    crate::caps::Cap {
                        kind: ObjectType::Irq,
                        object: u64::from(irq),
                        rights: Rights::ALL,
                        badge: 0,
                    },
                )
                .is_ok()
    }

    /// `SYS_SIGNAL`, `SYS_WAIT`, `SYS_POLL`, `SYS_IRQ_BIND`, `SYS_IRQ_ACK`.
    pub(crate) fn notify_syscall(&mut self, number: u64) -> (Event, bool) {
        let me = self.current;
        let a0 = self.threads[me].frame.x[10];
        let a1 = self.threads[me].frame.x[11];
        let mut blocked = false;
        let result = match number {
            SYS_SIGNAL => self
                .notification_of(me, a0, Rights::WRITE)
                .map(|(n, badge)| {
                    self.signal(n, badge);
                    0
                }),
            SYS_WAIT => {
                self.notification_of(me, a0, Rights::READ)
                    .map(|(n, _)| match self.take_word(n) {
                        0 => {
                            self.block(me, BlockReason::Wait(n as u8));
                            blocked = true;
                            0
                        }
                        word => word,
                    })
            }
            SYS_POLL => self
                .notification_of(me, a0, Rights::READ)
                .map(|(n, _)| self.take_word(n)),
            SYS_IRQ_BIND => self.irq_bind(me, a0, a1),
            SYS_IRQ_ACK => self.irq_ack(me, a0),
            _ => Err(ERR_INVALID_ARG),
        };
        // A thread that blocks gets its result when it is woken.
        if !blocked {
            let t = &mut self.threads[me];
            match result {
                Ok(v) => {
                    t.frame.x[10] = ERR_OK;
                    t.frame.x[11] = v;
                }
                Err(e) => {
                    t.frame.x[10] = e;
                    t.frame.x[11] = 0;
                }
            }
        }
        (Event::None, false)
    }

    /// The notification and the bits to signal for the capability in `slot` of thread `me`.
    /// An unbadged capability signals bit 0.
    fn notification_of(&self, me: usize, slot: u64, need: Rights) -> Result<(usize, u64), u64> {
        let slot = usize::try_from(slot)
            .ok()
            .filter(|&s| s < CSLOTS)
            .ok_or(ERR_INVALID_ARG)?;
        let cap = self.caps.lookup(me, slot).map_err(|_| ERR_EMPTY_SLOT)?;
        if cap.kind != ObjectType::Notification {
            return Err(ERR_INVALID_ARG);
        }
        if need.and(cap.rights) != need {
            return Err(ERR_NO_RIGHT);
        }
        let n = usize::try_from(cap.object)
            .ok()
            .filter(|&n| self.notifications.is_used(n))
            .ok_or(ERR_INVALID_ARG)?;
        Ok((n, if cap.badge == 0 { 1 } else { cap.badge }))
    }

    /// Set `badge` in notification `n`, or hand it to the thread that has waited longest.
    pub(crate) fn signal(&mut self, n: usize, badge: u64) {
        let want = BlockReason::Wait(n as u8);
        match self.longest_waiting(|b| b == want) {
            Some(w) => {
                let t = &mut self.threads[w];
                t.frame.x[10] = ERR_OK;
                t.frame.x[11] = badge;
                self.wake(w);
            }
            None => self.notifications.ns[n].word |= badge,
        }
    }

    /// Take (and clear) the bits of notification `n`.
    fn take_word(&mut self, n: usize) -> u64 {
        core::mem::take(&mut self.notifications.ns[n].word)
    }

    /// The Irq capability in `irq_slot` and the Notification capability in `n_slot` (both need
    /// `WRITE`): from now on the interrupt signals the notification with the badge of that
    /// capability. Binding again replaces the old binding. The interrupt is enabled.
    fn irq_bind(&mut self, me: usize, irq_slot: u64, n_slot: u64) -> Result<u64, u64> {
        let irq = self.irq_of(me, irq_slot)?;
        let (n, badge) = self.notification_of(me, n_slot, Rights::WRITE)?;
        self.irqs.bound[irq as usize] = Some(Binding {
            notification: n as u8,
            badge,
        });
        self.irqs.masked &= !(1 << irq);
        self.irq_enable_mask |= 1 << irq;
        Ok(0)
    }

    /// The handler has dealt with the device: let the interrupt through again.
    fn irq_ack(&mut self, me: usize, irq_slot: u64) -> Result<u64, u64> {
        let irq = self.irq_of(me, irq_slot)?;
        if !self.irqs.is_bound(irq) {
            return Err(ERR_INVALID_ARG);
        }
        self.irqs.masked &= !(1 << irq);
        self.irq_enable_mask |= 1 << irq;
        Ok(0)
    }

    /// The interrupt number of the `Irq` capability in `slot`, which needs `WRITE`.
    fn irq_of(&self, me: usize, slot: u64) -> Result<u32, u64> {
        let slot = usize::try_from(slot)
            .ok()
            .filter(|&s| s < CSLOTS)
            .ok_or(ERR_INVALID_ARG)?;
        let cap = self.caps.lookup(me, slot).map_err(|_| ERR_EMPTY_SLOT)?;
        if cap.kind != ObjectType::Irq {
            return Err(ERR_INVALID_ARG);
        }
        if Rights::WRITE.and(cap.rights) != Rights::WRITE {
            return Err(ERR_NO_RIGHT);
        }
        u32::try_from(cap.object)
            .ok()
            .filter(|&i| irq_is_grantable(i))
            .ok_or(ERR_INVALID_ARG)
    }

    /// The PLIC delivered interrupt `irq`. If it is bound, signal its notification and keep it
    /// masked until it is acknowledged. Returns whether it was bound.
    pub(crate) fn irq_fired(&mut self, irq: u32) -> bool {
        if irq > MAX_IRQ {
            return false;
        }
        let Some(b) = self.irqs.bound[irq as usize] else {
            return false;
        };
        self.irqs.masked |= 1 << irq;
        self.irq_disable_mask |= 1 << irq;
        self.signal(usize::from(b.notification), b.badge);
        true
    }

    /// Rules that tie waiting threads and bindings to notifications (part of the scheduler
    /// invariant, clause 6).
    pub(crate) fn notify_invariant_holds(&self) -> bool {
        let waiters_ok = self.threads.iter().all(|t| match (t.state, t.block) {
            (ThreadState::Blocked, BlockReason::Wait(n)) => {
                self.notifications.is_used(usize::from(n))
                    // A thread only waits while there is nothing to take.
                    && self.notifications.word(usize::from(n)) == 0
            }
            _ => true,
        });
        let bindings_ok = self.irqs.bound.iter().enumerate().all(|(irq, b)| match b {
            Some(b) => {
                irq_is_grantable(irq as u32)
                    && self.notifications.is_used(usize::from(b.notification))
            }
            None => self.irqs.masked & (1 << irq) == 0,
        });
        waiters_ok && bindings_ok
    }

    /// Remove every notification to which no capability is left. Threads waiting at it are
    /// released with an error and interrupts bound to it are unbound (and masked).
    pub(crate) fn collect_notifications(&mut self) {
        for n in 0..MAX_NOTIFICATIONS {
            if !self.notifications.is_used(n)
                || self
                    .caps
                    .any(|c| c.kind == ObjectType::Notification && c.object == n as u64)
            {
                continue;
            }
            self.notifications.free(n);
            let want = BlockReason::Wait(n as u8);
            for i in 0..MAX_THREADS {
                if self.threads[i].state == ThreadState::Blocked && self.threads[i].block == want {
                    self.wake_with_error(i, ERR_IPC_CANCELED);
                }
            }
            for irq in 0..=MAX_IRQ {
                if self.irqs.bound[irq as usize].is_some_and(|b| usize::from(b.notification) == n) {
                    self.irqs.bound[irq as usize] = None;
                    self.irqs.masked &= !(1 << irq);
                    self.irq_enable_mask &= !(1 << irq);
                    self.irq_disable_mask |= 1 << irq;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Cap;
    use crate::sched::{
        HalAction, SCAUSE_ECALL_FROM_U, SCAUSE_SUPERVISOR_EXTERNAL, SCAUSE_SUPERVISOR_TIMER,
        SYS_CAP_DELETE, SYS_CAP_REVOKE, SYS_UNTYPED_RETYPE,
    };
    use crate::untyped::UntypedTable;

    /// `n` threads; every thread holds notification 0 (all rights, unbadged) in slot 1.
    fn kernel_with_notification(n: usize) -> KernelState {
        let entries: Vec<u64> = (0..n as u64).map(|i| 0x1000 * (i + 1)).collect();
        let mut k = KernelState::new();
        k.init(&entries);
        let id = k.notifications.create(0x8100_0000).unwrap();
        for t in 0..n {
            k.caps
                .insert_root(t, 1, notification_cap(id, Rights::ALL, 0))
                .unwrap();
        }
        k
    }

    fn notification_cap(n: usize, rights: Rights, badge: u64) -> Cap {
        Cap {
            kind: ObjectType::Notification,
            object: n as u64,
            rights,
            badge,
        }
    }

    fn call(k: &mut KernelState, number: u64, a0: u64, a1: u64) -> (HalAction, Event) {
        let cur = k.current;
        let f = &mut k.threads[cur].frame;
        f.x[17] = number;
        f.x[10] = a0;
        f.x[11] = a1;
        let r = k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert!(k.invariant_holds(), "invariant broken by call {number}");
        r
    }

    fn result(k: &KernelState, t: usize) -> (u64, u64) {
        (k.threads[t].frame.x[10], k.threads[t].frame.x[11])
    }

    fn fire(k: &mut KernelState, irq: u32) -> HalAction {
        let (a, _) = k.handle_trap_with_irq(SCAUSE_SUPERVISOR_EXTERNAL, 0, irq, 0);
        assert!(k.invariant_holds(), "invariant broken by interrupt {irq}");
        a
    }

    fn running(k: &KernelState) -> Option<usize> {
        (0..MAX_THREADS).find(|&i| k.threads[i].state == ThreadState::Running)
    }

    #[test]
    fn bits_signalled_before_the_wait_are_taken_by_it() {
        let mut k = kernel_with_notification(1);
        call(&mut k, SYS_SIGNAL, 1, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 0));
        assert_eq!(
            k.notifications.word(0),
            1,
            "an unbadged capability signals bit 0"
        );
        call(&mut k, SYS_WAIT, 1, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 1));
        assert_eq!(k.notifications.word(0), 0, "taking clears the word");
        call(&mut k, SYS_POLL, 1, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 0), "poll does not block");
        assert_eq!(k.threads[0].state, ThreadState::Running);
    }

    #[test]
    fn badges_are_ored_together() {
        let mut k = kernel_with_notification(1);
        k.caps.mint((0, 1), (0, 2), Rights::ALL, 0b0100).unwrap();
        k.caps.mint((0, 1), (0, 3), Rights::ALL, 0b1000).unwrap();
        call(&mut k, SYS_SIGNAL, 2, 0);
        call(&mut k, SYS_SIGNAL, 3, 0);
        call(&mut k, SYS_SIGNAL, 2, 0);
        call(&mut k, SYS_POLL, 1, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 0b1100));
    }

    #[test]
    fn a_waiting_thread_is_woken_by_a_signal_and_preempts_a_less_important_one() {
        let mut k = kernel_with_notification(2);
        k.set_priority(0, 9);
        k.begin();
        call(&mut k, SYS_WAIT, 1, 0); // thread 0 waits, thread 1 runs
        assert_eq!(k.threads[0].block, BlockReason::Wait(0));
        assert_eq!(running(&k), Some(1));
        k.caps.mint((1, 1), (1, 2), Rights::ALL, 0x30).unwrap();
        call(&mut k, SYS_SIGNAL, 2, 0);
        assert_eq!(
            result(&k, 0),
            (ERR_OK, 0x30),
            "the waiter got the bits at once"
        );
        assert_eq!(
            k.notifications.word(0),
            0,
            "and they were not left in the word"
        );
        assert_eq!(running(&k), Some(0), "it outranks the signaller");
    }

    #[test]
    fn a_signal_wakes_one_waiter_the_one_that_waited_longest() {
        let mut k = kernel_with_notification(3);
        k.set_priority(2, 0);
        for t in 0..2 {
            k.set_priority(t, 5);
        }
        k.begin();
        call(&mut k, SYS_WAIT, 1, 0); // thread 0
        call(&mut k, SYS_WAIT, 1, 0); // thread 1
        assert_eq!(running(&k), Some(2));
        call(&mut k, SYS_SIGNAL, 1, 0);
        assert_eq!(
            k.threads[0].state,
            ThreadState::Running,
            "thread 0 waited longest"
        );
        assert_eq!(k.threads[1].block, BlockReason::Wait(0));
    }

    #[test]
    fn rights_and_arguments_are_checked() {
        let mut k = kernel_with_notification(1);
        k.caps.copy((0, 1), (0, 2), Rights::READ).unwrap();
        k.caps.copy((0, 1), (0, 3), Rights::WRITE).unwrap();
        call(&mut k, SYS_SIGNAL, 2, 0);
        assert_eq!(result(&k, 0), (ERR_NO_RIGHT, 0));
        call(&mut k, SYS_WAIT, 3, 0);
        assert_eq!(result(&k, 0), (ERR_NO_RIGHT, 0));
        call(&mut k, SYS_POLL, 3, 0);
        assert_eq!(result(&k, 0), (ERR_NO_RIGHT, 0));
        call(&mut k, SYS_SIGNAL, 9, 0);
        assert_eq!(result(&k, 0), (ERR_EMPTY_SLOT, 0));
        call(&mut k, SYS_SIGNAL, 0, 0); // slot 0 is the thread capability
        assert_eq!(result(&k, 0), (ERR_INVALID_ARG, 0));
        call(&mut k, SYS_WAIT, CSLOTS as u64, 0);
        assert_eq!(result(&k, 0), (ERR_INVALID_ARG, 0));
        assert_eq!(k.notifications.word(0), 0);
        assert_eq!(
            k.threads[0].state,
            ThreadState::Running,
            "no refusal blocks"
        );
    }

    #[test]
    fn only_a0_and_a1_change() {
        let mut k = kernel_with_notification(1);
        for number in [SYS_SIGNAL, SYS_POLL, SYS_WAIT] {
            for (i, r) in k.threads[0].frame.x.iter_mut().enumerate() {
                *r = 0x5555_0000 + i as u64;
            }
            let before = k.threads[0].frame;
            call(&mut k, number, 1, 0);
            let after = k.threads[0].frame;
            for i in 1..32 {
                if ![10, 11, 17].contains(&i) {
                    assert_eq!(after.x[i], before.x[i], "x{i} changed by syscall {number}");
                }
            }
            assert_eq!(after.x[17], number);
            k.threads[0].frame.x[10] = 1;
        }
    }

    #[test]
    fn a_notification_is_made_from_untyped_memory_and_freed_with_its_last_capability() {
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
        let retype = |k: &mut KernelState, kind: u64, bits: u64, dst: u64| {
            let cur = k.current;
            let f = &mut k.threads[cur].frame;
            f.x[17] = SYS_UNTYPED_RETYPE;
            f.x[10] = 1;
            f.x[11] = kind;
            f.x[12] = bits;
            f.x[13] = dst;
            k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
            assert!(k.invariant_holds());
            k.threads[cur].frame.x[10]
        };
        assert_eq!(
            retype(&mut k, 5, 5, 2),
            ERR_INVALID_ARG,
            "a notification is 2^4 bytes"
        );
        assert_eq!(retype(&mut k, 5, 4, 2), ERR_OK);
        assert_eq!(k.notifications.count(), 1);
        assert_eq!(k.untyped.watermark(0), Some(16));
        let c = k.caps.lookup(0, 2).unwrap();
        assert_eq!((c.kind, c.rights), (ObjectType::Notification, Rights::ALL));
        // Signal through it, then revoke the untyped capability: the notification goes, and
        // the memory can be used again.
        call(&mut k, SYS_SIGNAL, 2, 0);
        assert_eq!(k.notifications.word(0), 1);
        call(&mut k, SYS_CAP_REVOKE, 1, 0);
        assert_eq!(k.notifications.count(), 0);
        assert_eq!(k.untyped.watermark(0), Some(0));
    }

    #[test]
    fn deleting_the_last_capability_releases_the_waiters() {
        let mut k = kernel_with_notification(2);
        k.set_priority(0, 9);
        k.begin();
        call(&mut k, SYS_WAIT, 1, 0); // thread 0 waits
        call(&mut k, SYS_CAP_DELETE, 1, 0); // thread 1 drops its capability
        assert_eq!(k.notifications.count(), 1);
        k.caps.delete(0, 1).unwrap();
        k.collect_endpoints();
        assert_eq!(k.notifications.count(), 0);
        assert_eq!(result(&k, 0), (ERR_IPC_CANCELED, 0));
        call(&mut k, SYS_POLL, 1, 0); // let the scheduler run the woken thread
        assert!(k.invariant_holds());
    }

    #[test]
    fn a_bound_interrupt_signals_its_notification_and_stays_masked_until_acknowledged() {
        let mut k = kernel_with_notification(2);
        k.set_priority(0, 9);
        k.begin();
        k.caps.mint((0, 1), (0, 2), Rights::ALL, 0b10).unwrap(); // badge 2
        assert!(k.grant_irq(0, 3, 5));
        call(&mut k, SYS_IRQ_BIND, 3, 2);
        assert_eq!(result(&k, 0), (ERR_OK, 0));
        assert!(k.irqs.is_bound(5));
        // Thread 0 is the handler: it waits, so thread 1 runs, and the device interrupts.
        call(&mut k, SYS_WAIT, 1, 0);
        assert_eq!(running(&k), Some(1));
        let a = fire(&mut k, 5);
        assert_eq!(a.ack_external_irq, 5);
        assert_eq!(
            a.irq_disable_mask,
            1 << 5,
            "masked until the handler is done"
        );
        assert!(k.irqs.is_masked(5));
        assert_eq!(
            result(&k, 0),
            (ERR_OK, 0b10),
            "the handler got the badge it bound with"
        );
        assert_eq!(
            a.next_thread_idx, 0,
            "the handler outranks the interrupted thread"
        );
        // The handler works, then acknowledges: the HAL is told to enable it again.
        let (a, _) = call(&mut k, SYS_IRQ_ACK, 3, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 0));
        assert_eq!(a.irq_enable_mask, 1 << 5);
        assert!(!k.irqs.is_masked(5));
    }

    #[test]
    fn an_acknowledgement_enables_the_interrupt_again() {
        let mut k = kernel_with_notification(1);
        assert!(k.grant_irq(0, 3, 7));
        let (a, _) = call(&mut k, SYS_IRQ_BIND, 3, 1);
        assert_eq!(a.irq_enable_mask, 1 << 7, "binding enables the interrupt");
        let a = fire(&mut k, 7);
        assert_eq!((a.irq_disable_mask, a.irq_enable_mask), (1 << 7, 0));
        assert_eq!(k.notifications.word(0), 1);
        let (a, _) = call(&mut k, SYS_IRQ_ACK, 3, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 0));
        assert_eq!(a.irq_enable_mask, 1 << 7);
        assert!(!k.irqs.is_masked(7));
        // An interrupt nobody bound only gets completed.
        let a = fire(&mut k, 9);
        assert_eq!(
            (a.ack_external_irq, a.irq_disable_mask, a.irq_enable_mask),
            (9, 0, 0)
        );
        assert_eq!(k.notifications.word(0), 1, "nothing was signalled");
    }

    #[test]
    fn interrupt_calls_check_their_capabilities() {
        let mut k = kernel_with_notification(1);
        assert!(k.grant_irq(0, 3, 7));
        assert!(!k.grant_irq(0, 4, 0), "interrupt 0 does not exist");
        assert!(
            !k.grant_irq(0, 4, 32),
            "the PLIC enable word covers 1 to 31"
        );
        assert!(
            !k.grant_irq(0, 4, UART_IRQ),
            "the UART belongs to the kernel"
        );
        assert!(!k.grant_irq(0, 3, 8), "slot taken");
        k.caps.copy((0, 3), (0, 4), Rights::READ).unwrap(); // read-only interrupt capability
        call(&mut k, SYS_IRQ_BIND, 4, 1);
        assert_eq!(result(&k, 0), (ERR_NO_RIGHT, 0));
        call(&mut k, SYS_IRQ_BIND, 1, 1); // a notification capability instead of an irq
        assert_eq!(result(&k, 0), (ERR_INVALID_ARG, 0));
        call(&mut k, SYS_IRQ_BIND, 3, 9); // empty slot
        assert_eq!(result(&k, 0), (ERR_EMPTY_SLOT, 0));
        k.caps.copy((0, 1), (0, 5), Rights::READ).unwrap(); // cannot signal
        call(&mut k, SYS_IRQ_BIND, 3, 5);
        assert_eq!(result(&k, 0), (ERR_NO_RIGHT, 0));
        assert!(!k.irqs.is_bound(7), "no refusal bound anything");
        call(&mut k, SYS_IRQ_ACK, 3, 0); // not bound
        assert_eq!(result(&k, 0), (ERR_INVALID_ARG, 0));
        call(&mut k, SYS_IRQ_ACK, 4, 0); // read-only
        assert_eq!(result(&k, 0), (ERR_NO_RIGHT, 0));
    }

    #[test]
    fn destroying_the_notification_unbinds_its_interrupts() {
        let mut k = kernel_with_notification(1);
        assert!(k.grant_irq(0, 3, 6));
        call(&mut k, SYS_IRQ_BIND, 3, 1);
        assert!(k.irqs.is_bound(6));
        call(&mut k, SYS_CAP_DELETE, 1, 0); // the only capability to the notification
        assert_eq!(k.notifications.count(), 0);
        assert!(!k.irqs.is_bound(6));
        // An interrupt that still arrives is completed and left alone; the HAL is told to
        // keep it disabled.
        let a = fire(&mut k, 6);
        assert_eq!(a.ack_external_irq, 6);
        assert_eq!(k.notifications.count(), 0);
    }

    #[test]
    fn the_invariant_notices_broken_notification_state() {
        let build = || {
            let mut k = kernel_with_notification(2);
            k.set_priority(0, 9);
            k.begin();
            call(&mut k, SYS_WAIT, 1, 0);
            assert!(k.grant_irq(1, 3, 6));
            call(&mut k, SYS_IRQ_BIND, 3, 1);
            k
        };
        assert!(build().invariant_holds());
        // A waiter although bits are set.
        let mut k = build();
        k.notifications.ns[0].word = 4;
        assert!(!k.invariant_holds());
        // A waiter at a notification that does not exist.
        let mut k = build();
        k.threads[0].block = BlockReason::Wait(7);
        assert!(!k.invariant_holds());
        // A binding to a notification that does not exist.
        let mut k = build();
        k.notifications.free(0);
        assert!(!k.invariant_holds());
        // A mask without a binding.
        let mut k = build();
        k.irqs.masked |= 1 << 9;
        assert!(!k.invariant_holds());
    }

    #[test]
    fn random_signals_waits_and_interrupts_keep_the_invariants() {
        let mut k = kernel_with_notification(4);
        for (t, p) in [3u8, 3, 2, 1].iter().enumerate() {
            k.set_priority(t, *p);
        }
        for t in 0..4 {
            k.caps
                .mint((t, 1), (t, 2), Rights::ALL, 1 << (t * 3))
                .unwrap();
        }
        assert!(k.grant_irq(0, 3, 4));
        assert!(k.grant_irq(1, 3, 5));
        k.begin();
        call(&mut k, SYS_IRQ_BIND, 3, 2);
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let (mut signals, mut taken) = (0u64, 0u64);
        for _ in 0..30_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let Some(me) = running(&k) else {
                // Everybody waits: an interrupt (or the tick) wakes somebody.
                if k.irqs.is_masked(4) {
                    k.irqs.masked &= !(1 << 4);
                }
                fire(&mut k, 4);
                continue;
            };
            let slot = 1 + (x >> 40) % 2;
            match x % 7 {
                0 | 1 => {
                    call(&mut k, SYS_SIGNAL, slot, 0);
                    signals += 1;
                }
                2 | 3 => {
                    call(&mut k, SYS_WAIT, slot, 0);
                    if result(&k, me).0 == ERR_OK && result(&k, me).1 != 0 {
                        taken += 1;
                    }
                }
                4 => {
                    call(&mut k, SYS_POLL, slot, 0);
                }
                5 => {
                    if k.threads[me].state == ThreadState::Running {
                        fire(&mut k, 4);
                    }
                }
                _ => {
                    k.handle_trap(SCAUSE_SUPERVISOR_TIMER, 0);
                }
            }
            assert!(k.invariant_holds());
        }
        assert!(
            signals > 1000 && taken > 100,
            "signals {signals}, taken {taken}"
        );
    }
}
