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
use crate::sched::ERR_SLOT_IN_USE;
use crate::sched::{
    BlockReason, Event, KernelState, ThreadState, ERR_EMPTY_SLOT, ERR_INVALID_ARG,
    ERR_IPC_CANCELED, ERR_NO_RIGHT, ERR_OK, MAX_THREADS, SYS_IRQ_ACK, SYS_IRQ_BIND, SYS_POLL,
    SYS_SIGNAL, SYS_WAIT, UART_IRQ,
};

/// Notifications that can exist at once.
pub const MAX_NOTIFICATIONS: usize = 16;

/// Bits of a notification's memory in its untyped object (16 bytes).
pub const NOTIFICATION_BITS: u32 = 4;

/// Where the root task finds its boot capabilities (ADR-0020).
pub const BOOT_UNTYPED_FIRST: usize = 1;
pub const BOOT_UNTYPED_MAX: usize = 8;
pub const BOOT_IRQ_CONTROL: usize = 9;
/// Capabilities to the other boot threads come next (ADR-0021): at most `BOOT_THREAD_MAX`, in thread
/// order, starting here.
pub const BOOT_THREAD_FIRST: usize = 10;
pub const BOOT_THREAD_MAX: usize = 4;
/// Root's own boot `AddressSpace` capability (ADR-0024), always in this fixed slot.
pub const BOOT_SPACE_SLOT: usize = 14;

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

    /// Give the root task (thread `root`) its boot capabilities, and tell it where they are in
    /// registers `a0` to `a3` (ADR-0020, amended by ADR-0024):
    ///
    /// * slots `BOOT_UNTYPED_FIRST` to `BOOT_UNTYPED_FIRST + BOOT_UNTYPED_MAX - 1`: untyped
    ///   capabilities for the largest blocks of free memory, the largest first;
    /// * slot `BOOT_IRQ_CONTROL`: the interrupt control capability;
    /// * from slot `BOOT_THREAD_FIRST`: `Thread` capabilities (all rights) for the other threads
    ///   that exist, at most `BOOT_THREAD_MAX`, in thread order (ADR-0021);
    /// * slot `BOOT_SPACE_SLOT` (14): the `AddressSpace` capability for root's own boot space
    ///   with `READ | WRITE` rights (ADR-0024);
    /// * `a0` = how many untyped capabilities, `a1` = the first untyped slot, `a2` = the
    ///   interrupt control slot, `a3` = the lowest-numbered slot that is still empty on entry,
    ///   after all these boot capabilities (including slot 14) are installed, `a4` = how many
    ///   thread capabilities.
    ///
    /// `a3` is only an entry-time value: it is never reserved and never slot 14, which is
    /// occupied on entry. A root task with fewer than eight untyped capabilities or fewer than
    /// four thread capabilities gets the earlier hole in slots 1 to 8 or 10 to 13; slot 15 is
    /// always left empty under the current boot limits.
    ///
    /// Meant to be called once, at boot, when every block is still in the table as the boot plan
    /// made it: later, objects made by retyping would be given out as well.
    pub fn give_boot_caps(&mut self, root: usize) {
        let mut blocks: [(u64, usize); crate::untyped::MAX_UT_OBJECTS] =
            [(0, 0); crate::untyped::MAX_UT_OBJECTS];
        let mut n = 0;
        // Only the blocks of the boot table, in order, and only those nobody has taken from yet.
        for i in 0..crate::untyped::MAX_UT_OBJECTS {
            if let Some((_, bits)) = self.untyped.get(i) {
                if self.untyped.watermark(i) == Some(0) {
                    blocks[n] = (u64::from(bits), i);
                    n += 1;
                }
            }
        }
        // The largest first; of two of the same size, the one that comes first in the table.
        blocks[..n].sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let given = n.min(BOOT_UNTYPED_MAX);
        for (k, &(_, idx)) in blocks[..given].iter().enumerate() {
            let cap = crate::caps::Cap {
                kind: ObjectType::Untyped,
                object: idx as u64,
                rights: Rights::ALL,
                badge: 0,
            };
            let _ = self.caps.insert_root(root, BOOT_UNTYPED_FIRST + k, cap);
        }
        let control = crate::caps::Cap {
            kind: ObjectType::IrqControl,
            object: 0,
            rights: Rights::ALL,
            badge: 0,
        };
        let _ = self.caps.insert_root(root, BOOT_IRQ_CONTROL, control);
        let mut threads = 0;
        for t in 0..MAX_THREADS {
            if t == root || !self.threads[t].is_live() || threads == BOOT_THREAD_MAX {
                continue;
            }
            let cap = crate::caps::Cap {
                kind: ObjectType::Thread,
                object: t as u64,
                rights: Rights::ALL,
                badge: 0,
            };
            let _ = self
                .caps
                .insert_root(root, BOOT_THREAD_FIRST + threads, cap);
            threads += 1;
        }
        let boot_space = crate::caps::Cap {
            kind: ObjectType::AddressSpace,
            object: crate::threads::satp_root(self.threads[root].satp),
            rights: Rights(Rights::READ.0 | Rights::WRITE.0),
            badge: 0,
        };
        assert!(
            self.caps
                .insert_root(root, BOOT_SPACE_SLOT, boot_space)
                .is_ok(),
            "root's boot AddressSpace capability must fit slot {BOOT_SPACE_SLOT}"
        );
        // `a3` is the lowest-numbered slot still empty after all boot capabilities, including
        // slot 14, are installed. With at most 15 boot capabilities slot 15 is always empty, so
        // `None` is unreachable under the current fixed limits; fail boot loudly rather than
        // report an occupied slot if that ever changes.
        let Some(first_empty) = self.caps.first_empty(root) else {
            panic!("root's boot capability table has no empty slot for a3");
        };
        let x = &mut self.threads[root].frame.x;
        x[10] = given as u64;
        x[11] = BOOT_UNTYPED_FIRST as u64;
        x[12] = BOOT_IRQ_CONTROL as u64;
        x[13] = first_empty as u64;
        x[14] = threads as u64;
    }

    /// `SYS_CAP_GIVE`: `a0` = slot of a `Thread` capability with `GRANT`, `a1` = slot of the
    /// capability to give, `a2` = an empty slot in the other thread's table, `a3` = a mask of
    /// rights to keep. The other thread gets a copy (a child of the given capability) with the
    /// rights `a3` allows. The first thing the root task does with it is to give every boot
    /// thread the capabilities it needs (ADR-0021).
    pub(crate) fn give_syscall(&mut self) -> (Event, bool) {
        let me = self.current;
        let x = self.threads[me].frame.x;
        let result = self.give(me, [x[10], x[11], x[12], x[13]]);
        let t = &mut self.threads[me];
        t.frame.x[10] = result.err().unwrap_or(ERR_OK);
        t.frame.x[11] = 0;
        (Event::None, false)
    }

    fn give(&mut self, me: usize, a: [u64; 4]) -> Result<(), u64> {
        let slot = |v: u64| usize::try_from(v).ok().filter(|&s| s < CSLOTS);
        let thread_slot = slot(a[0]).ok_or(ERR_INVALID_ARG)?;
        let src = slot(a[1]).ok_or(ERR_INVALID_ARG)?;
        let dst = slot(a[2]).ok_or(ERR_INVALID_ARG)?;
        let tcap = self
            .caps
            .lookup(me, thread_slot)
            .map_err(|_| ERR_EMPTY_SLOT)?;
        if tcap.kind != ObjectType::Thread {
            return Err(ERR_INVALID_ARG);
        }
        if Rights::GRANT.and(tcap.rights) != Rights::GRANT {
            return Err(ERR_NO_RIGHT);
        }
        let target = usize::try_from(tcap.object)
            .ok()
            .filter(|&t| t < MAX_THREADS && self.threads[t].is_live())
            .ok_or(ERR_INVALID_ARG)?;
        let mask = Rights((a[3] & u64::from(Rights::ALL.0)) as u8);
        self.caps
            .copy((me, src), (target, dst), mask)
            .map_err(crate::sched::cap_code)
    }

    /// `SYS_IRQ_GET`: `a0` = slot of the interrupt control capability, `a1` = interrupt number,
    /// `a2` = empty slot for the new `Irq` capability. At most one capability exists for each
    /// interrupt at a time; it is a child of the control capability, so revoking that takes
    /// them all back.
    pub(crate) fn irq_get_syscall(&mut self) -> (Event, bool) {
        let me = self.current;
        let x = self.threads[me].frame.x;
        let result = self.irq_get(me, x[10], x[11], x[12]);
        let t = &mut self.threads[me];
        t.frame.x[10] = result.err().unwrap_or(ERR_OK);
        t.frame.x[11] = 0;
        (Event::None, false)
    }

    fn irq_get(&mut self, me: usize, control: u64, irq: u64, dst: u64) -> Result<(), u64> {
        let slot = |v: u64| usize::try_from(v).ok().filter(|&s| s < CSLOTS);
        let control = slot(control).ok_or(ERR_INVALID_ARG)?;
        let dst = slot(dst).ok_or(ERR_INVALID_ARG)?;
        let cap = self.caps.lookup(me, control).map_err(|_| ERR_EMPTY_SLOT)?;
        if cap.kind != ObjectType::IrqControl {
            return Err(ERR_INVALID_ARG);
        }
        if Rights::WRITE.and(cap.rights) != Rights::WRITE {
            return Err(ERR_NO_RIGHT);
        }
        let irq = u32::try_from(irq)
            .ok()
            .filter(|&i| irq_is_grantable(i))
            .ok_or(ERR_INVALID_ARG)?;
        if self
            .caps
            .any(|c| c.kind == ObjectType::Irq && c.object == u64::from(irq))
        {
            return Err(ERR_INVALID_ARG);
        }
        let new = crate::caps::Cap {
            kind: ObjectType::Irq,
            object: u64::from(irq),
            rights: Rights::ALL,
            badge: 0,
        };
        self.caps
            .insert_child((me, control), (me, dst), new)
            .map_err(|e| match e {
                crate::caps::CapError::SlotInUse => ERR_SLOT_IN_USE,
                _ => ERR_INVALID_ARG,
            })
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
        SYS_CAP_DELETE, SYS_CAP_GIVE, SYS_CAP_INFO, SYS_CAP_REVOKE, SYS_IRQ_GET,
        SYS_UNTYPED_RETYPE,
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

    // ---- the root task's boot capabilities (task T4.8, ADR-0020) ----

    /// A free slot in the root task's table in the kernels below (thread 1 has a capability in
    /// slot `BOOT_THREAD_FIRST`, so slot 11 is empty).
    const FREE_SLOT: usize = BOOT_THREAD_FIRST + 1;

    /// A kernel with `other + 1` boot threads and one block for each size in `bits`, in this
    /// order. Thread 0 is the root task.
    fn kernel_with_boot_layout(bits: &[u32], other: usize) -> KernelState {
        let entries: Vec<u64> = (0..=other).map(|i| 0x1000 * (i as u64 + 1)).collect();
        let mut k = KernelState::new();
        k.init(&entries);
        if bits.is_empty() {
            return k;
        }
        let mut r = crate::regions::RegionSet::new();
        for (i, &b) in bits.iter().enumerate() {
            // Each region is one block, aligned to its size, and far from its neighbours.
            let base = 0x8000_0000u64 + (i as u64) * 0x0100_0000;
            r.insert(base, base + (1u64 << b)).unwrap();
        }
        let mut t = UntypedTable::new();
        crate::untyped::carve(&r, &mut t);
        assert_eq!(t.blocks().len(), bits.len(), "one block per region");
        k.load_untyped(&t);
        k
    }

    /// A kernel whose boot table holds one block for each size in `bits`, in this order.
    fn kernel_with_blocks(bits: &[u32]) -> KernelState {
        kernel_with_boot_layout(bits, 1)
    }

    /// Size in bits of the untyped capability in `slot` of thread 0.
    fn untyped_bits(k: &KernelState, slot: usize) -> Option<u8> {
        let c = k.caps.lookup(0, slot).ok()?;
        assert_eq!(c.kind, ObjectType::Untyped);
        k.untyped.get(c.object as usize).map(|(_, b)| b)
    }

    #[test]
    fn the_root_task_gets_the_eight_largest_blocks_largest_first() {
        let mut k = kernel_with_blocks(&[14, 20, 12, 18, 16, 21, 13, 15, 17, 19]);
        k.give_boot_caps(0);
        let sizes: Vec<u8> = (BOOT_UNTYPED_FIRST..BOOT_UNTYPED_FIRST + BOOT_UNTYPED_MAX)
            .map(|s| untyped_bits(&k, s).unwrap())
            .collect();
        assert_eq!(sizes, [21, 20, 19, 18, 17, 16, 15, 14]);
        let c = k.caps.lookup(0, BOOT_IRQ_CONTROL).unwrap();
        assert_eq!(c.kind, ObjectType::IrqControl);
        assert_eq!(c.rights, Rights::ALL);
        // The one other thread (thread 1): a capability to it comes next; the slot after is free.
        let tc = k.caps.lookup(0, BOOT_THREAD_FIRST).unwrap();
        assert_eq!(
            (tc.kind, tc.object, tc.rights),
            (ObjectType::Thread, 1, Rights::ALL)
        );
        assert!(
            k.caps.lookup(0, FREE_SLOT).is_err(),
            "the first free slot is free"
        );
        let boot = k.caps.lookup(0, BOOT_SPACE_SLOT).unwrap();
        assert_eq!(
            (boot.kind, boot.rights),
            (
                ObjectType::AddressSpace,
                Rights(Rights::READ.0 | Rights::WRITE.0)
            )
        );
        let x = k.threads[0].frame.x;
        assert_eq!(
            (x[10], x[11], x[12], x[13], x[14]),
            (
                BOOT_UNTYPED_MAX as u64,
                BOOT_UNTYPED_FIRST as u64,
                BOOT_IRQ_CONTROL as u64,
                FREE_SLOT as u64,
                1
            )
        );
        assert!(k.invariant_holds());
    }

    #[test]
    fn with_fewer_blocks_the_count_says_how_many_slots_are_filled() {
        let mut k = kernel_with_blocks(&[13, 20, 15]);
        k.give_boot_caps(0);
        assert_eq!(k.threads[0].frame.x[10], 3);
        let sizes: Vec<_> = (1..=3).map(|s| untyped_bits(&k, s).unwrap()).collect();
        assert_eq!(sizes, [20, 15, 13]);
        for s in 4..=BOOT_UNTYPED_MAX {
            assert!(k.caps.lookup(0, s).is_err(), "slot {s} must be empty");
        }
        // The interrupt control is always in its own slot.
        assert!(k.caps.lookup(0, BOOT_IRQ_CONTROL).is_ok());
        assert_eq!(
            k.threads[0].frame.x[13], 4,
            "with three untyped blocks, slot 4 is the lowest empty slot"
        );
        assert!(k.caps.lookup(0, 4).is_err());
        assert!(k.invariant_holds());
    }

    #[test]
    fn blocks_of_the_same_size_keep_their_table_order() {
        let mut k = kernel_with_blocks(&[16, 16, 16, 18]);
        k.give_boot_caps(0);
        let objects: Vec<u64> = (1..=4)
            .map(|s| k.caps.lookup(0, s).unwrap().object)
            .collect();
        assert_eq!(objects, [3, 0, 1, 2]);
    }

    #[test]
    fn a_block_somebody_already_took_memory_from_is_not_given_away() {
        let mut k = kernel_with_blocks(&[20, 18]);
        k.untyped.alloc(0, 12).unwrap();
        k.give_boot_caps(0);
        assert_eq!(k.threads[0].frame.x[10], 1);
        assert_eq!(untyped_bits(&k, 1), Some(18));
    }

    #[test]
    fn without_any_memory_the_root_task_still_gets_the_interrupt_control() {
        let mut k = kernel_with_blocks(&[]);
        k.give_boot_caps(0);
        assert_eq!(k.threads[0].frame.x[10], 0);
        assert_eq!(
            k.caps.lookup(0, BOOT_IRQ_CONTROL).unwrap().kind,
            ObjectType::IrqControl
        );
        assert!(k.invariant_holds());
    }

    #[test]
    fn cap_info_tells_the_size_of_untyped_memory() {
        let mut k = kernel_with_blocks(&[20, 14]);
        k.give_boot_caps(0);
        call(&mut k, SYS_CAP_INFO, 1, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 1 | (15 << 8) | (20 << 16)));
        call(&mut k, SYS_CAP_INFO, 2, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 1 | (15 << 8) | (14 << 16)));
        call(&mut k, SYS_CAP_INFO, BOOT_IRQ_CONTROL as u64, 0);
        assert_eq!(result(&k, 0), (ERR_OK, 7 | (15 << 8)), "no size bits");
    }

    #[test]
    fn the_root_task_makes_an_endpoint_from_its_first_untyped_capability() {
        let mut k = kernel_with_blocks(&[20]);
        k.give_boot_caps(0);
        let cur = k.current;
        let f = &mut k.threads[cur].frame;
        f.x[17] = SYS_UNTYPED_RETYPE;
        f.x[10] = BOOT_UNTYPED_FIRST as u64;
        f.x[11] = 4; // endpoint
        f.x[12] = 4; // 2^4 bytes
        f.x[13] = FREE_SLOT as u64;
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert_eq!(result(&k, 0).0, ERR_OK);
        assert_eq!(
            k.caps.lookup(0, FREE_SLOT).unwrap().kind,
            ObjectType::Endpoint
        );
        assert!(k.invariant_holds());
    }

    #[test]
    fn interrupt_capabilities_and_the_control_cannot_be_retyped_or_badged() {
        let mut k = root_kernel();
        for kind in [0u64, 3, 6, 7, 8, 255] {
            let cur = k.current;
            let f = &mut k.threads[cur].frame;
            f.x[17] = SYS_UNTYPED_RETYPE;
            f.x[10] = BOOT_UNTYPED_FIRST as u64;
            f.x[11] = kind;
            f.x[12] = 4;
            f.x[13] = FREE_SLOT as u64;
            k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
            assert_eq!(result(&k, 0).0, ERR_INVALID_ARG, "kind {kind}");
            assert!(k.caps.lookup(0, FREE_SLOT).is_err());
        }
        // The control is not badgeable.
        let cur = k.current;
        let f = &mut k.threads[cur].frame;
        f.x[17] = crate::sched::SYS_CAP_MINT;
        f.x[10] = BOOT_IRQ_CONTROL as u64;
        f.x[11] = 11;
        f.x[12] = Rights::ALL.0 as u64;
        f.x[13] = 5;
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert_ne!(result(&k, 0).0, ERR_OK);
        assert!(k.caps.lookup(0, 11).is_err());
        assert!(k.invariant_holds());
    }

    /// Root task with boot capabilities; `SYS_IRQ_GET` with control slot, irq, destination.
    fn irq_get_call(k: &mut KernelState, control: u64, irq: u64, dst: u64) -> u64 {
        let cur = k.current;
        let f = &mut k.threads[cur].frame;
        f.x[17] = SYS_IRQ_GET;
        f.x[10] = control;
        f.x[11] = irq;
        f.x[12] = dst;
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert!(k.invariant_holds(), "invariant broken by irq_get");
        assert_eq!(result(k, cur).1, 0, "a1 is 0");
        result(k, cur).0
    }

    fn root_kernel() -> KernelState {
        let mut k = kernel_with_blocks(&[20]);
        k.give_boot_caps(0);
        k
    }

    #[test]
    fn irq_get_makes_an_interrupt_capability_below_the_control() {
        let mut k = root_kernel();
        let c = BOOT_IRQ_CONTROL as u64;
        assert_eq!(irq_get_call(&mut k, c, 5, 11), ERR_OK);
        let irq = k.caps.lookup(0, 11).unwrap();
        assert_eq!(
            (irq.kind, irq.object, irq.rights, irq.badge),
            (ObjectType::Irq, 5, Rights::ALL, 0)
        );
    }

    #[test]
    fn irq_get_refuses_what_it_should() {
        let mut k = root_kernel();
        let c = BOOT_IRQ_CONTROL as u64;
        // Not an interrupt control (an untyped capability, the thread capability).
        assert_eq!(irq_get_call(&mut k, 1, 5, 11), ERR_INVALID_ARG);
        assert_eq!(irq_get_call(&mut k, 0, 5, 11), ERR_INVALID_ARG);
        // Empty or out-of-range slots.
        assert_eq!(irq_get_call(&mut k, 12, 5, 11), ERR_EMPTY_SLOT);
        assert_eq!(irq_get_call(&mut k, CSLOTS as u64, 5, 11), ERR_INVALID_ARG);
        assert_eq!(irq_get_call(&mut k, c, 5, CSLOTS as u64), ERR_INVALID_ARG);
        // Interrupts that cannot be handed out: 0, the console's 10, and those above 31.
        for irq in [0, 10, 32, 1 << 32, u64::MAX] {
            assert_eq!(
                irq_get_call(&mut k, c, irq, 11),
                ERR_INVALID_ARG,
                "irq {irq}"
            );
        }
        // The destination is taken.
        assert_eq!(irq_get_call(&mut k, c, 5, 1), ERR_SLOT_IN_USE);
        // Nothing above changed anything.
        assert_eq!(
            k.caps.count(),
            2 + 1 + 1 + 1 + 1,
            "two threads, one untyped, the control, the capability for thread 1, the boot space"
        );
    }

    #[test]
    fn irq_get_needs_the_write_right_on_the_control() {
        let mut k = root_kernel();
        k.caps
            .copy((0, BOOT_IRQ_CONTROL), (0, 11), Rights::READ)
            .unwrap();
        assert_eq!(irq_get_call(&mut k, 11, 5, 12), ERR_NO_RIGHT);
        assert!(k.caps.lookup(0, 12).is_err());
    }

    #[test]
    fn there_is_one_capability_per_interrupt_until_the_control_is_revoked() {
        let mut k = root_kernel();
        let c = BOOT_IRQ_CONTROL as u64;
        assert_eq!(irq_get_call(&mut k, c, 5, 11), ERR_OK);
        assert_eq!(
            irq_get_call(&mut k, c, 5, 12),
            ERR_INVALID_ARG,
            "second one"
        );
        assert_eq!(irq_get_call(&mut k, c, 6, 12), ERR_OK, "another interrupt");
        // Copies do not count as new capabilities, and deleting the original frees nothing
        // while a copy lives.
        k.caps.copy((0, 11), (0, 13), Rights::ALL).unwrap();
        call(&mut k, SYS_CAP_DELETE, 11, 0);
        assert_eq!(irq_get_call(&mut k, c, 5, 11), ERR_INVALID_ARG);
        // Revoking the control removes every capability made from it.
        call(&mut k, SYS_CAP_REVOKE, c, 0);
        for s in [11, 12, 13] {
            assert!(k.caps.lookup(0, s).is_err(), "slot {s}");
        }
        assert!(k.caps.lookup(0, BOOT_IRQ_CONTROL).is_ok());
        assert_eq!(irq_get_call(&mut k, c, 5, 11), ERR_OK, "free again");
    }

    #[test]
    fn an_interrupt_capability_from_irq_get_can_be_bound_and_fires() {
        let mut k = root_kernel();
        let id = k.notifications.create(0x8100_0000).unwrap();
        k.caps
            .insert_root(0, 15, notification_cap(id, Rights::ALL, 0b100))
            .unwrap();
        let c = BOOT_IRQ_CONTROL as u64;
        assert_eq!(irq_get_call(&mut k, c, 7, 11), ERR_OK);
        call(&mut k, SYS_IRQ_BIND, 11, 15);
        assert_eq!(result(&k, 0).0, ERR_OK);
        fire(&mut k, 7);
        assert_eq!(k.notifications.word(id), 0b100);
        assert!(k.irqs.is_masked(7), "masked until acknowledged");
    }

    #[test]
    fn irq_get_leaves_every_other_register_alone() {
        let mut k = root_kernel();
        for (i, r) in k.threads[0].frame.x.iter_mut().enumerate() {
            *r = 0x2222_0000 + i as u64;
        }
        let before = k.threads[0].frame;
        irq_get_call(&mut k, 99, 5, 11);
        let after = k.threads[0].frame;
        for i in 0..32 {
            if ![10, 11, 17].contains(&i) && i != 12 {
                assert_eq!(after.x[i], before.x[i], "x{i}");
            }
        }
        assert_eq!(after.sepc, before.sepc + 4);
    }

    // ---- handing capabilities to other threads (ADR-0021) ----

    fn give_call(k: &mut KernelState, thread: u64, src: u64, dst: u64, mask: u64) -> u64 {
        let cur = k.current;
        let f = &mut k.threads[cur].frame;
        f.x[17] = SYS_CAP_GIVE;
        f.x[10] = thread;
        f.x[11] = src;
        f.x[12] = dst;
        f.x[13] = mask;
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert!(k.invariant_holds(), "invariant broken by cap_give");
        assert_eq!(result(k, cur).1, 0, "a1 is 0");
        result(k, cur).0
    }

    #[test]
    fn the_root_task_gets_a_capability_for_each_other_thread_up_to_four() {
        let mut k = KernelState::new();
        k.init(&[0x1000; 7]);
        k.threads[2].state = ThreadState::Dead;
        k.give_boot_caps(0);
        // Threads 1, 3, 4, 5 (2 is dead, and only four are given).
        let objects: Vec<u64> = (0..BOOT_THREAD_MAX)
            .map(|i| k.caps.lookup(0, BOOT_THREAD_FIRST + i).unwrap().object)
            .collect();
        assert_eq!(objects, [1, 3, 4, 5]);
        let x = k.threads[0].frame.x;
        assert_eq!(
            (x[13], x[14]),
            (1, 4),
            "no untyped blocks are loaded, so slot 1 is the lowest empty slot"
        );
        assert!(k.caps.lookup(0, 1).is_err());
        let boot = k.caps.lookup(0, BOOT_SPACE_SLOT).unwrap();
        assert_eq!(
            (boot.kind, boot.object, boot.rights),
            (
                ObjectType::AddressSpace,
                0,
                Rights(Rights::READ.0 | Rights::WRITE.0)
            )
        );
        assert!(k.invariant_holds());
    }

    #[test]
    fn boot_slot_14_and_a3_follow_option_a_for_zero_to_four_thread_caps() {
        // Thread 0 is the root task; `other` is the number of other boot threads, 0 to 4.
        for other in 0..=BOOT_THREAD_MAX {
            let entries = vec![0x1000; other + 1];
            let mut k = KernelState::new();
            k.init(&entries);
            k.threads[0].satp = crate::sv39::satp_value(0x9000_0000, 1);
            k.give_boot_caps(0);
            let x = k.threads[0].frame.x;
            assert_eq!(x[14], other as u64, "a4 counts the Thread capabilities");
            assert_eq!(
                x[13], 1,
                "no untyped blocks are loaded, so slot 1 is the lowest empty slot (other = {other})"
            );
            assert_ne!(x[13], BOOT_SPACE_SLOT as u64, "a3 never names slot 14");
            // Slots 0 to 13 keep their boot meanings: self, interrupt control and other threads.
            assert_eq!(k.caps.lookup(0, 0).unwrap().kind, ObjectType::Thread);
            assert!(
                (0..other).all(|i| k.caps.lookup(0, BOOT_THREAD_FIRST + i).is_ok()),
                "other = {other}"
            );
            assert_eq!(
                k.caps.lookup(0, BOOT_IRQ_CONTROL).unwrap().kind,
                ObjectType::IrqControl
            );
            assert!(
                k.caps.lookup(0, 1).is_err(),
                "a3 is the first empty slot (other = {other})"
            );
            let boot = k.caps.lookup(0, BOOT_SPACE_SLOT).unwrap();
            assert_eq!(
                (boot.kind, boot.object, boot.rights),
                (
                    ObjectType::AddressSpace,
                    crate::threads::satp_root(k.threads[0].satp),
                    Rights(Rights::READ.0 | Rights::WRITE.0)
                ),
                "slot 14 is root's boot AddressSpace with READ|WRITE"
            );
            assert_eq!(boot.object, 0x9000_0000);
            assert!(k.caps.invariant_holds());
            assert!(k.invariant_holds());
        }
    }

    #[test]
    fn boot_a3_is_the_lowest_empty_slot_for_zero_to_eight_blocks_and_zero_to_four_threads() {
        for a0 in 0..=BOOT_UNTYPED_MAX {
            let bits: Vec<u32> = (0..a0).map(|i| 12 + i as u32).collect();
            for a4 in 0..=BOOT_THREAD_MAX {
                let mut k = kernel_with_boot_layout(&bits, a4);
                k.threads[0].satp = crate::sv39::satp_value(0x9000_0000, 1);
                k.give_boot_caps(0);
                let x = k.threads[0].frame.x;
                assert_eq!((x[10], x[14]), (a0 as u64, a4 as u64), "a0={a0}, a4={a4}");
                let expected = if a0 < BOOT_UNTYPED_MAX {
                    BOOT_UNTYPED_FIRST + a0
                } else if a4 < BOOT_THREAD_MAX {
                    BOOT_THREAD_FIRST + a4
                } else {
                    BOOT_SPACE_SLOT + 1
                };
                assert_eq!(x[13], expected as u64, "a0={a0}, a4={a4}");
                assert_ne!(x[13], BOOT_SPACE_SLOT as u64, "a3 never names slot 14");
                for slot in 0..expected {
                    assert!(
                        k.caps.lookup(0, slot).is_ok(),
                        "a0={a0}, a4={a4}: slot {slot} must be occupied"
                    );
                }
                assert!(
                    k.caps.lookup(0, expected).is_err(),
                    "a0={a0}, a4={a4}: a3 slot {expected} must be empty"
                );
                // Slots 0 to 13 keep their meanings.
                assert_eq!(k.caps.lookup(0, 0).unwrap().kind, ObjectType::Thread);
                for slot in BOOT_UNTYPED_FIRST..BOOT_UNTYPED_FIRST + a0 {
                    assert_eq!(
                        k.caps.lookup(0, slot).unwrap().kind,
                        ObjectType::Untyped,
                        "a0={a0}, a4={a4}: untyped slot {slot}"
                    );
                }
                assert_eq!(
                    k.caps.lookup(0, BOOT_IRQ_CONTROL).unwrap().kind,
                    ObjectType::IrqControl
                );
                for i in 0..a4 {
                    let c = k.caps.lookup(0, BOOT_THREAD_FIRST + i).unwrap();
                    assert_eq!(
                        (c.kind, c.object),
                        (ObjectType::Thread, (i + 1) as u64),
                        "a0={a0}, a4={a4}: thread capability {i}"
                    );
                }
                let boot = k.caps.lookup(0, BOOT_SPACE_SLOT).unwrap();
                assert_eq!(
                    (boot.kind, boot.object, boot.rights),
                    (
                        ObjectType::AddressSpace,
                        crate::threads::satp_root(k.threads[0].satp),
                        Rights(Rights::READ.0 | Rights::WRITE.0)
                    ),
                    "a0={a0}, a4={a4}: slot 14 is root's boot AddressSpace"
                );
                assert!(k.caps.invariant_holds());
                assert!(k.invariant_holds());
            }
        }
    }

    #[test]
    fn boot_a3_skips_sparse_untyped_and_thread_holes() {
        for a4 in 0..=BOOT_THREAD_MAX {
            for &a0 in &[0usize, 3, 7] {
                let bits: Vec<u32> = (0..a0).map(|i| 12 + i as u32).collect();
                let mut k = kernel_with_boot_layout(&bits, a4);
                k.give_boot_caps(0);
                let x = k.threads[0].frame.x;
                assert_eq!(x[13], (1 + a0) as u64, "a0={a0}, a4={a4}");
                assert!(k.caps.lookup(0, 1 + a0).is_err());
                for slot in (1 + a0)..=BOOT_UNTYPED_MAX {
                    assert!(
                        k.caps.lookup(0, slot).is_err(),
                        "a0={a0}, a4={a4}: untyped hole {slot} must stay empty"
                    );
                }
                for slot in BOOT_THREAD_FIRST..BOOT_THREAD_FIRST + a4 {
                    assert!(
                        k.caps.lookup(0, slot).is_ok(),
                        "a0={a0}, a4={a4}: thread slot {slot} must be occupied"
                    );
                }
                for slot in (BOOT_THREAD_FIRST + a4)..BOOT_SPACE_SLOT {
                    assert!(
                        k.caps.lookup(0, slot).is_err(),
                        "a0={a0}, a4={a4}: thread hole {slot} must stay empty"
                    );
                }
            }
        }
    }

    #[test]
    fn a3_can_be_used_deleted_and_reused_and_slot_14_becomes_ordinary_when_deleted() {
        // Three untyped blocks fill slots 1..=3 and two thread caps fill 10..=11; a3 is slot 4.
        let mut k = kernel_with_boot_layout(&[13, 20, 15], 2);
        k.give_boot_caps(0);
        assert_eq!(k.threads[0].frame.x[13], 4);
        assert_eq!(k.caps.first_empty(0), Some(4));
        let cur = k.current;
        let f = &mut k.threads[cur].frame;
        f.x[17] = SYS_UNTYPED_RETYPE;
        f.x[10] = BOOT_UNTYPED_FIRST as u64;
        f.x[11] = 4; // endpoint
        f.x[12] = 4; // 2^4 bytes
        f.x[13] = 4; // a3
        k.handle_trap(SCAUSE_ECALL_FROM_U, 0);
        assert_eq!(result(&k, 0).0, ERR_OK);
        assert_eq!(k.caps.lookup(0, 4).unwrap().kind, ObjectType::Endpoint);
        assert_eq!(k.caps.first_empty(0), Some(5));
        call(&mut k, SYS_CAP_DELETE, 4, 0);
        assert_eq!(result(&k, 0).0, ERR_OK);
        assert_eq!(
            k.caps.first_empty(0),
            Some(4),
            "the freed a3 slot is the first empty slot again"
        );
        assert_eq!(irq_get_call(&mut k, BOOT_IRQ_CONTROL as u64, 5, 4), ERR_OK);
        assert_eq!(k.caps.lookup(0, 4).unwrap().kind, ObjectType::Irq);
        // With all lower slots occupied, deleting slot 14 makes it an ordinary empty slot.
        let full_bits: [u32; BOOT_UNTYPED_MAX] = [12, 13, 14, 15, 16, 17, 18, 19];
        let mut k = kernel_with_boot_layout(&full_bits, BOOT_THREAD_MAX);
        k.give_boot_caps(0);
        assert_eq!(k.threads[0].frame.x[13], 15);
        assert!(k.caps.delete(0, BOOT_SPACE_SLOT).is_ok());
        assert_eq!(
            k.caps.first_empty(0),
            Some(BOOT_SPACE_SLOT),
            "deleted slot 14 is reusable"
        );
        assert_eq!(
            irq_get_call(&mut k, BOOT_IRQ_CONTROL as u64, 5, BOOT_SPACE_SLOT as u64),
            ERR_OK
        );
        assert_eq!(
            k.caps.lookup(0, BOOT_SPACE_SLOT).unwrap().kind,
            ObjectType::Irq
        );
    }

    #[test]
    fn first_empty_finds_holes_in_untyped_and_thread_slot_ranges() {
        let full_bits: [u32; BOOT_UNTYPED_MAX] = [12, 13, 14, 15, 16, 17, 18, 19];
        let mut k = kernel_with_boot_layout(&full_bits, BOOT_THREAD_MAX);
        k.give_boot_caps(0);
        assert_eq!(k.caps.first_empty(0), Some(15));
        assert!(k.caps.delete(0, 5).is_ok());
        assert_eq!(k.caps.first_empty(0), Some(5));
        assert!(k.caps.delete(0, 12).is_ok());
        assert_eq!(
            k.caps.first_empty(0),
            Some(5),
            "the hole in 1..=8 is lower than the hole in 10..=13"
        );
        assert_eq!(irq_get_call(&mut k, BOOT_IRQ_CONTROL as u64, 5, 5), ERR_OK);
        assert_eq!(k.caps.first_empty(0), Some(12));
    }

    #[test]
    fn cap_give_puts_a_weaker_child_into_the_other_threads_table() {
        let mut k = root_kernel();
        let t = BOOT_THREAD_FIRST as u64;
        assert_eq!(give_call(&mut k, t, 1, 3, Rights::READ.0 as u64), ERR_OK);
        let c = k.caps.lookup(1, 3).unwrap();
        let src = k.caps.lookup(0, 1).unwrap();
        assert_eq!(
            (c.kind, c.object, c.badge),
            (ObjectType::Untyped, src.object, 0)
        );
        assert_eq!(c.rights, Rights::READ, "only what the mask keeps");
        // A mask can never add rights: asking for everything gives what the source has.
        assert_eq!(
            give_call(&mut k, t, BOOT_IRQ_CONTROL as u64, 4, 255),
            ERR_OK
        );
        assert_eq!(k.caps.lookup(1, 4).unwrap().rights, Rights::ALL);
        // Giving does not take anything away from the giver.
        assert_eq!(k.caps.lookup(0, 1).unwrap().rights, Rights::ALL);
        // The copy is a child: revoking the original takes it back.
        call(&mut k, SYS_CAP_REVOKE, 1, 0);
        assert!(k.caps.lookup(1, 3).is_err());
        assert!(
            k.caps.lookup(1, 4).is_ok(),
            "a copy of another capability stays"
        );
        assert!(k.invariant_holds());
    }

    #[test]
    fn cap_give_refuses_what_it_should_and_changes_nothing() {
        let mut k = root_kernel();
        let t = BOOT_THREAD_FIRST as u64;
        let before = k.caps.count();
        // Slots out of range, empty, or of the wrong kind.
        assert_eq!(give_call(&mut k, CSLOTS as u64, 1, 3, 15), ERR_INVALID_ARG);
        assert_eq!(give_call(&mut k, t, CSLOTS as u64, 3, 15), ERR_INVALID_ARG);
        assert_eq!(give_call(&mut k, t, 1, CSLOTS as u64, 15), ERR_INVALID_ARG);
        assert_eq!(give_call(&mut k, 12, 1, 3, 15), ERR_EMPTY_SLOT);
        assert_eq!(
            give_call(&mut k, 1, 1, 3, 15),
            ERR_INVALID_ARG,
            "not a Thread capability"
        );
        assert_eq!(
            give_call(&mut k, t, 12, 3, 15),
            ERR_EMPTY_SLOT,
            "nothing to give"
        );
        // The destination is taken.
        assert_eq!(give_call(&mut k, t, 1, 0, 15), ERR_SLOT_IN_USE);
        // No GRANT right on the thread capability.
        k.caps
            .copy(
                (0, BOOT_THREAD_FIRST),
                (0, 12),
                Rights(Rights::READ.0 | Rights::WRITE.0),
            )
            .unwrap();
        let before = before + 1;
        assert_eq!(give_call(&mut k, 12, 1, 3, 15), ERR_NO_RIGHT);
        // The other thread is dead.
        k.threads[1].state = ThreadState::Dead;
        assert_eq!(give_call(&mut k, t, 1, 3, 15), ERR_INVALID_ARG);
        assert_eq!(k.caps.count(), before, "nothing was created");
    }

    #[test]
    fn cap_give_to_oneself_works_like_a_copy_and_changes_only_a0_and_a1() {
        let mut k = root_kernel();
        for (i, r) in k.threads[0].frame.x.iter_mut().enumerate() {
            *r = 0x3333_0000 + i as u64;
        }
        let before = k.threads[0].frame;
        // Slot 0 is the root's own Thread capability.
        assert_eq!(give_call(&mut k, 0, 1, 12, 15), ERR_OK);
        assert!(k.caps.lookup(0, 12).is_ok());
        let after = k.threads[0].frame;
        for i in 0..32 {
            if ![10, 11, 12, 13, 17].contains(&i) {
                assert_eq!(after.x[i], before.x[i], "x{i}");
            }
        }
    }
}
