// SPDX-License-Identifier: GPL-3.0-or-later
//! Capabilities (ADR-0014, `docs/spec/capabilities.md`).
//!
//! A capability is an unforgeable reference to a kernel object together with the rights its holder has
//! over it. Every thread has its own small table of capability slots (a flat, fixed-size "CSpace"); a
//! system call names a capability by the index of a slot in the caller's own table, so a thread can only
//! use what is in its table, and only the kernel writes to it.
//!
//! All tables live in one array, so that the **derivation tree** (which capability was made from which)
//! can link slots of different threads: a capability handed to another thread stays a descendant of
//! the original, and revoking the original removes it. The code is safe Rust over fixed arrays, with
//! no pointers and no allocation, in the style of the rest of the core.

use crate::sched::MAX_THREADS;

/// Capability slots per thread.
pub const CSLOTS: usize = 16;
/// Slots in all tables together.
pub const MAX_CAPS: usize = MAX_THREADS * CSLOTS;

/// The kinds of kernel object a capability can name. `Untyped`, `Frame` and `Irq` are reserved for
/// the tasks that give them meaning (T4.3, T4.6); the table treats every kind alike.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ObjectType {
    Untyped = 1,
    Frame = 2,
    Thread = 3,
    Endpoint = 4,
    Notification = 5,
    Irq = 6,
    /// The right to make `Irq` capabilities (`SYS_IRQ_GET`); one exists, held by the root task.
    IrqControl = 7,
    /// A page table, not yet or already linked into an address space (ADR-0022).
    PageTable = 8,
    /// The root table of an address space (ADR-0022).
    AddressSpace = 9,
}

impl ObjectType {
    /// Whether capabilities of this kind can carry a badge (a word that the receiver of a message
    /// sees, naming which capability was used to send it).
    pub const fn badgeable(self) -> bool {
        matches!(self, ObjectType::Endpoint | ObjectType::Notification)
    }
}

/// The `object` of a `Frame` capability: the physical address of the first byte, which is a multiple
/// of the frame's size and so of 4096, with the size as a power of two in the low 12 bits.
pub const fn frame_object(base: u64, bits: u32) -> u64 {
    base | bits as u64
}

/// The physical address a `Frame` capability's `object` stands for.
pub const fn frame_base(object: u64) -> u64 {
    object & !0xFFF
}

/// The size of a `Frame` capability as a power of two.
pub const fn frame_bits(object: u64) -> u32 {
    (object & 0xFFF) as u32
}

/// A set of rights, as bits.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Rights(pub u8);

impl Rights {
    pub const NONE: Rights = Rights(0);
    pub const READ: Rights = Rights(1);
    pub const WRITE: Rights = Rights(2);
    /// Capabilities may be sent through this endpoint (T4.5).
    pub const GRANT: Rights = Rights(4);
    /// A reply capability may be sent through this endpoint (T4.5).
    pub const GRANT_REPLY: Rights = Rights(8);
    pub const ALL: Rights = Rights(15);

    /// The rights that are in both sets; the only way rights are ever combined.
    pub const fn and(self, other: Rights) -> Rights {
        Rights(self.0 & other.0)
    }

    /// Whether every right in `self` is also in `other`.
    pub const fn is_subset_of(self, other: Rights) -> bool {
        self.0 & !other.0 == 0
    }
}

/// A capability: what it names, what its holder may do with it, and its badge.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Cap {
    pub kind: ObjectType,
    /// Which object: the thread index for `Thread`, the endpoint number for `Endpoint`, and so on.
    pub object: u64,
    pub rights: Rights,
    /// 0 means "not badged". Only endpoint and notification capabilities carry a badge, and a
    /// badge cannot be changed once it is set.
    pub badge: u64,
}

/// Why a capability operation was refused.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum CapError {
    /// The thread index or the slot index is out of range.
    OutOfRange,
    /// The source slot (or the slot to delete or revoke) holds no capability.
    EmptySlot,
    /// The destination slot already holds a capability.
    SlotInUse,
    /// A badge was asked for on a capability that cannot carry one, or that is badged already.
    BadBadge,
}

const NO_PARENT: u16 = u16::MAX;

#[derive(Copy, Clone)]
struct Slot {
    cap: Option<Cap>,
    /// Index of the slot this capability was derived from, or `NO_PARENT` for a root capability
    /// (one the kernel created). Always refers to a used slot while `cap` is `Some`.
    parent: u16,
}

const EMPTY: Slot = Slot {
    cap: None,
    parent: NO_PARENT,
};

pub struct CapSpace {
    slots: [Slot; MAX_CAPS],
}

impl CapSpace {
    pub const fn new() -> Self {
        Self {
            slots: [EMPTY; MAX_CAPS],
        }
    }

    fn index(space: usize, slot: usize) -> Result<usize, CapError> {
        if space < MAX_THREADS && slot < CSLOTS {
            Ok(space * CSLOTS + slot)
        } else {
            Err(CapError::OutOfRange)
        }
    }

    /// A number for a slot that stays valid as a reference to the slot (not to what is in it).
    pub fn index_of(space: usize, slot: usize) -> Option<u16> {
        Self::index(space, slot).ok().map(|i| i as u16)
    }

    /// The capability in the slot numbered `index` by `index_of`.
    pub fn at(&self, index: u16) -> Option<Cap> {
        self.slots.get(usize::from(index)).and_then(|s| s.cap)
    }

    /// The capability in a slot.
    pub fn lookup(&self, space: usize, slot: usize) -> Result<Cap, CapError> {
        let i = Self::index(space, slot)?;
        self.slots[i].cap.ok_or(CapError::EmptySlot)
    }

    /// The lowest-numbered empty slot in a thread's table, or `None` when all `CSLOTS` slots
    /// hold capabilities.
    pub fn first_empty(&self, space: usize) -> Option<usize> {
        if space >= MAX_THREADS {
            return None;
        }
        let base = space * CSLOTS;
        (0..CSLOTS).find(|&slot| self.slots[base + slot].cap.is_none())
    }

    /// Put a new root capability into an empty slot. Only the kernel does this (boot, object
    /// creation); user code can only derive from what it holds.
    pub fn insert_root(&mut self, space: usize, slot: usize, cap: Cap) -> Result<(), CapError> {
        let i = Self::index(space, slot)?;
        if self.slots[i].cap.is_some() {
            return Err(CapError::SlotInUse);
        }
        self.slots[i] = Slot {
            cap: Some(cap),
            parent: NO_PARENT,
        };
        Ok(())
    }

    /// Make a copy of a capability in another (empty) slot. The copy has the rights of the source
    /// that are also in `mask` (so rights can only shrink) and becomes a child of the source.
    pub fn copy(
        &mut self,
        src: (usize, usize),
        dst: (usize, usize),
        mask: Rights,
    ) -> Result<(), CapError> {
        self.derive(src, dst, mask, 0)
    }

    /// Like `copy`, and sets the badge of the new capability. Allowed only for an endpoint or
    /// notification capability that has no badge yet, and `badge` must not be 0 (use `copy`).
    pub fn mint(
        &mut self,
        src: (usize, usize),
        dst: (usize, usize),
        mask: Rights,
        badge: u64,
    ) -> Result<(), CapError> {
        if badge == 0 {
            return Err(CapError::BadBadge);
        }
        self.derive(src, dst, mask, badge)
    }

    fn derive(
        &mut self,
        src: (usize, usize),
        dst: (usize, usize),
        mask: Rights,
        badge: u64,
    ) -> Result<(), CapError> {
        let s = Self::index(src.0, src.1)?;
        let d = Self::index(dst.0, dst.1)?;
        let cap = self.slots[s].cap.ok_or(CapError::EmptySlot)?;
        if self.slots[d].cap.is_some() {
            return Err(CapError::SlotInUse);
        }
        let new_badge = if badge == 0 {
            cap.badge
        } else if cap.kind.badgeable() && cap.badge == 0 {
            badge
        } else {
            return Err(CapError::BadBadge);
        };
        self.slots[d] = Slot {
            cap: Some(Cap {
                rights: cap.rights.and(mask),
                badge: new_badge,
                ..cap
            }),
            // `s != d` because `d` is empty and `s` is not.
            parent: s as u16,
        };
        Ok(())
    }

    /// Put a capability for something carved out of an untyped object into an empty slot, as a
    /// child of the untyped capability in `src`. Only the kernel does this (`retype`). The new
    /// capability names another object, so it cannot come from `copy`; it gets the rights of the
    /// untyped capability that are also in `cap.rights`.
    pub fn insert_child(
        &mut self,
        src: (usize, usize),
        dst: (usize, usize),
        cap: Cap,
    ) -> Result<(), CapError> {
        let s = Self::index(src.0, src.1)?;
        let d = Self::index(dst.0, dst.1)?;
        let parent = self.slots[s].cap.ok_or(CapError::EmptySlot)?;
        if self.slots[d].cap.is_some() {
            return Err(CapError::SlotInUse);
        }
        if !matches!(parent.kind, ObjectType::Untyped | ObjectType::IrqControl) {
            return Err(CapError::OutOfRange);
        }
        self.slots[d] = Slot {
            cap: Some(Cap {
                rights: cap.rights.and(parent.rights),
                badge: 0,
                ..cap
            }),
            parent: s as u16,
        };
        Ok(())
    }

    /// Whether any capability in any table satisfies `f`.
    pub fn any(&self, f: impl Fn(&Cap) -> bool) -> bool {
        self.slots.iter().filter_map(|s| s.cap.as_ref()).any(f)
    }

    /// Move a capability to an empty slot, keeping everything about it: rights, badge, its
    /// place in the derivation tree (its children now point at the new slot).
    pub fn move_cap(&mut self, src: (usize, usize), dst: (usize, usize)) -> Result<(), CapError> {
        let s = Self::index(src.0, src.1)?;
        let d = Self::index(dst.0, dst.1)?;
        if self.slots[s].cap.is_none() {
            return Err(CapError::EmptySlot);
        }
        if self.slots[d].cap.is_some() {
            return Err(CapError::SlotInUse);
        }
        self.slots[d] = self.slots[s];
        self.slots[s] = EMPTY;
        for slot in self.slots.iter_mut() {
            if slot.cap.is_some() && usize::from(slot.parent) == s {
                slot.parent = d as u16;
            }
        }
        Ok(())
    }

    /// Remove every capability in every table that names `(kind, object)` (a boot-space cleanup:
    /// no capability may name a boot address space once it is being freed). Children of a removed
    /// capability become children of its parent, as with `delete`. Returns how many were removed.
    pub fn purge(&mut self, kind: ObjectType, object: u64) -> usize {
        let mut removed = 0;
        for i in 0..MAX_CAPS {
            if self.slots[i]
                .cap
                .is_some_and(|c| c.kind == kind && c.object == object)
                && self.delete(i / CSLOTS, i % CSLOTS).is_ok()
            {
                removed += 1;
            }
        }
        removed
    }

    /// Remove the capability in a slot. Capabilities derived from it stay, and become children of
    /// its parent, so nothing is left pointing at an empty slot.
    pub fn delete(&mut self, space: usize, slot: usize) -> Result<(), CapError> {
        let i = Self::index(space, slot)?;
        if self.slots[i].cap.is_none() {
            return Err(CapError::EmptySlot);
        }
        let parent = self.slots[i].parent;
        for s in self.slots.iter_mut() {
            if s.cap.is_some() && usize::from(s.parent) == i {
                s.parent = parent;
            }
        }
        self.slots[i] = EMPTY;
        Ok(())
    }

    /// Whether slot `j` is derived, directly or not, from slot `anc` (a slot is not its own
    /// descendant). The walk is bounded, so even a corrupt table cannot loop.
    fn is_descendant(&self, j: usize, anc: usize) -> bool {
        let mut cur = j;
        for _ in 0..MAX_CAPS {
            if self.slots[cur].cap.is_none() {
                return false;
            }
            let p = self.slots[cur].parent;
            if p == NO_PARENT {
                return false;
            }
            if usize::from(p) == anc {
                return true;
            }
            cur = usize::from(p);
        }
        false
    }

    /// Remove every capability derived from the one in this slot, which itself stays. This is how
    /// a holder takes back what it handed out.
    pub fn revoke(&mut self, space: usize, slot: usize) -> Result<(), CapError> {
        let i = Self::index(space, slot)?;
        if self.slots[i].cap.is_none() {
            return Err(CapError::EmptySlot);
        }
        let mut doomed = [false; MAX_CAPS];
        for (j, d) in doomed.iter_mut().enumerate() {
            *d = self.is_descendant(j, i);
        }
        for (j, d) in doomed.iter().enumerate() {
            if *d {
                self.slots[j] = EMPTY;
            }
        }
        Ok(())
    }

    /// Remove every capability in one thread's table (the thread died). Capabilities derived from
    /// them are kept, as with `delete`.
    pub fn clear_space(&mut self, space: usize) {
        for slot in 0..CSLOTS {
            let _ = self.delete(space, slot);
        }
    }

    /// Number of capabilities in all tables.
    pub fn count(&self) -> usize {
        self.slots.iter().filter(|s| s.cap.is_some()).count()
    }

    /// What must hold after every operation (checked in tests):
    ///
    /// 1. A parent link of a used slot points to a used slot other than itself, or is `NO_PARENT`;
    ///    an empty slot has no parent.
    /// 2. The chain of parents ends (no cycles).
    /// 3. A child names the same object as its parent, has no rights its parent lacks, and has the
    ///    parent's badge, or a badge if the parent had none and the kind can carry one.
    pub fn invariant_holds(&self) -> bool {
        for (j, slot) in self.slots.iter().enumerate() {
            let Some(cap) = slot.cap else {
                if slot.parent != NO_PARENT {
                    return false;
                }
                continue;
            };
            if slot.parent == NO_PARENT {
                continue;
            }
            let p = usize::from(slot.parent);
            if p >= MAX_CAPS || p == j {
                return false;
            }
            let Some(parent) = self.slots[p].cap else {
                return false;
            };
            let badge_ok = cap.badge == parent.badge || (parent.badge == 0 && cap.kind.badgeable());
            // A child of an untyped capability may be a frame or another untyped object (made by
            // retyping); every other child names the object its parent names.
            let carved = parent.kind == ObjectType::Untyped
                && matches!(
                    cap.kind,
                    ObjectType::Frame
                        | ObjectType::Untyped
                        | ObjectType::Endpoint
                        | ObjectType::Notification
                        | ObjectType::Thread
                        | ObjectType::PageTable
                        | ObjectType::AddressSpace
                )
                && cap.badge == 0;
            // An interrupt capability is made from the interrupt control capability.
            let issued = parent.kind == ObjectType::IrqControl
                && cap.kind == ObjectType::Irq
                && cap.badge == 0;
            if !(carved
                || issued
                || (cap.kind == parent.kind && cap.object == parent.object && badge_ok))
                || !cap.rights.is_subset_of(parent.rights)
            {
                return false;
            }
            // Walk up: the chain must end within MAX_CAPS steps.
            let mut cur = p;
            let mut steps = 0;
            while self.slots[cur].parent != NO_PARENT {
                cur = usize::from(self.slots[cur].parent);
                steps += 1;
                if steps > MAX_CAPS || cur >= MAX_CAPS {
                    return false;
                }
            }
        }
        true
    }
}

impl Default for CapSpace {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(object: u64) -> Cap {
        Cap {
            kind: ObjectType::Endpoint,
            object,
            rights: Rights::ALL,
            badge: 0,
        }
    }

    fn space_with_endpoint() -> CapSpace {
        let mut c = CapSpace::new();
        c.insert_root(0, 0, ep(7)).unwrap();
        c
    }

    #[test]
    fn lookup_finds_what_was_inserted_and_refuses_the_rest() {
        let c = space_with_endpoint();
        assert_eq!(c.lookup(0, 0), Ok(ep(7)));
        assert_eq!(c.lookup(0, 1), Err(CapError::EmptySlot));
        assert_eq!(
            c.lookup(1, 0),
            Err(CapError::EmptySlot),
            "tables are separate"
        );
        assert_eq!(c.lookup(0, CSLOTS), Err(CapError::OutOfRange));
        assert_eq!(c.lookup(MAX_THREADS, 0), Err(CapError::OutOfRange));
    }

    #[test]
    fn insert_root_refuses_a_used_slot_and_bad_indexes() {
        let mut c = space_with_endpoint();
        assert_eq!(c.insert_root(0, 0, ep(8)), Err(CapError::SlotInUse));
        assert_eq!(c.lookup(0, 0), Ok(ep(7)), "the original is untouched");
        assert_eq!(c.insert_root(0, CSLOTS, ep(8)), Err(CapError::OutOfRange));
        assert_eq!(
            c.insert_root(MAX_THREADS, 0, ep(8)),
            Err(CapError::OutOfRange)
        );
    }

    #[test]
    fn first_empty_finds_the_lowest_empty_slot_and_none_when_full() {
        let mut c = CapSpace::new();
        for slot in 0..CSLOTS {
            assert_eq!(c.first_empty(0), Some(slot));
            c.insert_root(0, slot, ep(slot as u64)).unwrap();
        }
        assert_eq!(c.first_empty(0), None, "a full table has no empty slot");
        assert_eq!(c.first_empty(1), Some(0), "tables are separate");
        assert_eq!(c.first_empty(MAX_THREADS), None, "no such table");
        c.delete(0, 11).unwrap();
        assert_eq!(c.first_empty(0), Some(11));
        c.delete(0, 4).unwrap();
        assert_eq!(c.first_empty(0), Some(4), "the lowest empty slot wins");
        c.insert_root(0, 4, ep(4)).unwrap();
        assert_eq!(c.first_empty(0), Some(11));
        c.insert_root(0, 11, ep(11)).unwrap();
        assert_eq!(c.first_empty(0), None);
        assert!(c.invariant_holds());
    }

    #[test]
    fn copy_can_only_remove_rights() {
        let mut c = space_with_endpoint();
        c.copy((0, 0), (0, 1), Rights::READ.and(Rights::ALL))
            .unwrap();
        assert_eq!(c.lookup(0, 1).unwrap().rights, Rights::READ);
        // A copy of the copy cannot get the rights back, whatever the mask says.
        c.copy((0, 1), (0, 2), Rights::ALL).unwrap();
        assert_eq!(c.lookup(0, 2).unwrap().rights, Rights::READ);
        assert!(c.invariant_holds());
    }

    #[test]
    fn copy_refuses_empty_source_used_destination_and_bad_slots() {
        let mut c = space_with_endpoint();
        assert_eq!(
            c.copy((0, 1), (0, 2), Rights::ALL),
            Err(CapError::EmptySlot)
        );
        c.copy((0, 0), (0, 1), Rights::ALL).unwrap();
        assert_eq!(
            c.copy((0, 0), (0, 1), Rights::ALL),
            Err(CapError::SlotInUse)
        );
        assert_eq!(
            c.copy((0, 0), (0, CSLOTS), Rights::ALL),
            Err(CapError::OutOfRange)
        );
        assert_eq!(
            c.copy((MAX_THREADS, 0), (0, 2), Rights::ALL),
            Err(CapError::OutOfRange)
        );
        assert_eq!(c.count(), 2);
    }

    #[test]
    fn a_copy_may_live_in_another_threads_table() {
        let mut c = space_with_endpoint();
        c.copy((0, 0), (3, 5), Rights::READ).unwrap();
        assert_eq!(c.lookup(3, 5).unwrap().object, 7);
        assert!(c.invariant_holds());
    }

    #[test]
    fn mint_sets_a_badge_once() {
        let mut c = space_with_endpoint();
        c.mint((0, 0), (0, 1), Rights::ALL, 0x42).unwrap();
        assert_eq!(c.lookup(0, 1).unwrap().badge, 0x42);
        // A badged capability cannot be given another badge, and plain copies keep it.
        assert_eq!(
            c.mint((0, 1), (0, 2), Rights::ALL, 0x43),
            Err(CapError::BadBadge)
        );
        c.copy((0, 1), (0, 2), Rights::ALL).unwrap();
        assert_eq!(c.lookup(0, 2).unwrap().badge, 0x42);
        // Badge 0 is "no badge": asking for it with mint is an error, copy is the way.
        assert_eq!(
            c.mint((0, 0), (0, 3), Rights::ALL, 0),
            Err(CapError::BadBadge)
        );
        assert!(c.invariant_holds());
    }

    #[test]
    fn only_endpoints_and_notifications_take_badges() {
        let mut c = CapSpace::new();
        let thread = Cap {
            kind: ObjectType::Thread,
            object: 1,
            rights: Rights::ALL,
            badge: 0,
        };
        c.insert_root(0, 0, thread).unwrap();
        assert_eq!(
            c.mint((0, 0), (0, 1), Rights::ALL, 5),
            Err(CapError::BadBadge)
        );
        let notif = Cap {
            kind: ObjectType::Notification,
            ..ep(2)
        };
        c.insert_root(0, 2, notif).unwrap();
        assert_eq!(c.mint((0, 2), (0, 3), Rights::ALL, 5), Ok(()));
        assert_eq!(
            c.lookup(0, 1),
            Err(CapError::EmptySlot),
            "failed mint left no copy"
        );
    }

    #[test]
    fn delete_keeps_children_and_hands_them_to_the_grandparent() {
        let mut c = space_with_endpoint();
        c.copy((0, 0), (0, 1), Rights::ALL).unwrap(); // child of 0
        c.copy((0, 1), (0, 2), Rights::READ).unwrap(); // grandchild
        c.delete(0, 1).unwrap();
        assert_eq!(c.lookup(0, 1), Err(CapError::EmptySlot));
        assert_eq!(c.lookup(0, 2).unwrap().object, 7, "grandchild survives");
        assert!(c.invariant_holds());
        // It is now a child of slot 0, so revoking slot 0 removes it.
        c.revoke(0, 0).unwrap();
        assert_eq!(c.lookup(0, 2), Err(CapError::EmptySlot));
        assert_eq!(c.delete(0, 1), Err(CapError::EmptySlot));
        assert_eq!(c.delete(0, CSLOTS), Err(CapError::OutOfRange));
    }

    #[test]
    fn revoke_removes_every_descendant_in_every_table_and_nothing_else() {
        let mut c = space_with_endpoint();
        c.insert_root(0, 9, ep(8)).unwrap(); // unrelated
        c.copy((0, 0), (1, 0), Rights::ALL).unwrap(); // child, other thread
        c.copy((1, 0), (2, 0), Rights::READ).unwrap(); // grandchild, third thread
        c.copy((0, 0), (0, 1), Rights::WRITE).unwrap(); // child, same table
        c.copy((0, 9), (1, 1), Rights::ALL).unwrap(); // child of the unrelated one
        assert_eq!(c.count(), 6);
        c.revoke(0, 0).unwrap();
        assert_eq!(
            c.count(),
            3,
            "the root, the unrelated one and its child remain"
        );
        assert!(c.lookup(0, 0).is_ok() && c.lookup(0, 9).is_ok() && c.lookup(1, 1).is_ok());
        assert!(c.invariant_holds());
        assert_eq!(c.revoke(0, 5), Err(CapError::EmptySlot));
        assert_eq!(c.revoke(0, CSLOTS), Err(CapError::OutOfRange));
    }

    #[test]
    fn revoke_of_a_leaf_changes_nothing() {
        let mut c = space_with_endpoint();
        c.copy((0, 0), (0, 1), Rights::ALL).unwrap();
        c.revoke(0, 1).unwrap();
        assert_eq!(c.count(), 2);
    }

    #[test]
    fn move_keeps_rights_badge_and_the_place_in_the_tree() {
        let mut c = space_with_endpoint();
        c.mint((0, 0), (0, 1), Rights::READ, 9).unwrap();
        c.copy((0, 1), (0, 2), Rights::READ).unwrap();
        c.move_cap((0, 1), (4, 3)).unwrap();
        let moved = c.lookup(4, 3).unwrap();
        assert_eq!((moved.rights, moved.badge), (Rights::READ, 9));
        assert_eq!(c.lookup(0, 1), Err(CapError::EmptySlot));
        assert!(c.invariant_holds());
        // Its child still hangs below it, and it still hangs below the root.
        c.revoke(4, 3).unwrap();
        assert_eq!(c.lookup(0, 2), Err(CapError::EmptySlot));
        c.revoke(0, 0).unwrap();
        assert_eq!(c.lookup(4, 3), Err(CapError::EmptySlot));
        // Errors.
        assert_eq!(c.move_cap((0, 0), (0, 0)), Err(CapError::SlotInUse));
        assert_eq!(c.move_cap((0, 5), (0, 6)), Err(CapError::EmptySlot));
        assert_eq!(c.move_cap((0, 0), (0, CSLOTS)), Err(CapError::OutOfRange));
    }

    #[test]
    fn clearing_a_table_leaves_no_dangling_parent() {
        let mut c = space_with_endpoint();
        c.copy((0, 0), (1, 0), Rights::ALL).unwrap();
        c.copy((1, 0), (2, 0), Rights::READ).unwrap();
        c.clear_space(1);
        assert!(c.invariant_holds());
        assert_eq!(
            c.lookup(2, 0).unwrap().rights,
            Rights::READ,
            "the grandchild lives on"
        );
        c.revoke(0, 0).unwrap();
        assert_eq!(c.count(), 1, "and is still below the root");
    }

    #[test]
    fn the_invariant_notices_every_kind_of_corruption() {
        let mut base = space_with_endpoint();
        base.mint((0, 0), (0, 1), Rights::READ, 5).unwrap();
        assert!(base.invariant_holds());
        let (root, kid) = (0, 1);
        let corrupt = |n: u32, f: &dyn Fn(&mut CapSpace)| {
            let mut c = CapSpace::new();
            c.insert_root(0, 0, ep(7)).unwrap();
            c.mint((0, 0), (0, 1), Rights::READ, 5).unwrap();
            f(&mut c);
            assert!(!c.invariant_holds(), "corruption {n} not noticed");
        };
        // The child has a right its parent lacks.
        corrupt(1, &|c| {
            c.slots[root].cap.as_mut().unwrap().rights = Rights::WRITE
        });
        // The child names another object, or another kind.
        corrupt(2, &|c| c.slots[kid].cap.as_mut().unwrap().object = 8);
        corrupt(3, &|c| {
            c.slots[kid].cap.as_mut().unwrap().kind = ObjectType::Notification
        });
        // The child's badge differs from the parent's (a parent with a badge cannot be re-badged).
        corrupt(4, &|c| {
            c.slots[root].cap.as_mut().unwrap().badge = 3;
        });
        // The parent link is dangling, points at itself, or is out of range.
        corrupt(5, &|c| c.slots[root] = EMPTY);
        corrupt(6, &|c| c.slots[kid].parent = kid as u16);
        corrupt(7, &|c| c.slots[kid].parent = MAX_CAPS as u16);
        // A cycle: the root becomes a child of its own child.
        corrupt(8, &|c| c.slots[root].parent = kid as u16);
        // An empty slot with a parent.
        corrupt(9, &|c| c.slots[5].parent = 0);
    }

    fn irq_control() -> Cap {
        Cap {
            kind: ObjectType::IrqControl,
            object: 0,
            rights: Rights::ALL,
            badge: 0,
        }
    }

    fn irq(n: u64) -> Cap {
        Cap {
            kind: ObjectType::Irq,
            object: n,
            rights: Rights::ALL,
            badge: 0,
        }
    }

    #[test]
    fn an_interrupt_control_makes_interrupt_capabilities_and_nothing_else() {
        let mut c = CapSpace::new();
        c.insert_root(0, 0, irq_control()).unwrap();
        c.insert_child((0, 0), (0, 1), irq(5)).unwrap();
        assert!(c.invariant_holds());
        assert!(c.is_descendant(1, 0));
        // Only untyped memory and the control can have such children.
        c.insert_root(0, 2, ep(1)).unwrap();
        assert_eq!(
            c.insert_child((0, 2), (0, 3), irq(6)),
            Err(CapError::OutOfRange)
        );
    }

    #[test]
    fn the_invariant_rejects_wrong_children_of_an_interrupt_control() {
        let build = |child: Cap| {
            let mut c = CapSpace::new();
            c.insert_root(0, 0, irq_control()).unwrap();
            c.slots[1] = Slot {
                cap: Some(child),
                parent: 0,
            };
            c
        };
        assert!(build(irq(5)).invariant_holds());
        let mut badged = irq(5);
        badged.badge = 1;
        assert!(
            !build(badged).invariant_holds(),
            "an Irq child has no badge"
        );
        assert!(!build(ep(1)).invariant_holds(), "an endpoint child");
        // A copy of the control is fine; a control for another object is not.
        assert!(build(irq_control()).invariant_holds());
        let mut other = irq_control();
        other.object = 1;
        assert!(!build(other).invariant_holds(), "another control");
        // An Irq capability is not a child of untyped memory.
        let mut c = CapSpace::new();
        c.insert_root(0, 0, untyped_cap(0)).unwrap();
        c.slots[1] = Slot {
            cap: Some(irq(5)),
            parent: 0,
        };
        assert!(!c.invariant_holds());
    }

    #[test]
    fn the_invariant_notices_a_cycle_of_equal_capabilities() {
        // Every link on its own looks fine (same object, same rights); only the loop is wrong.
        let mut c = space_with_endpoint();
        c.copy((0, 0), (0, 1), Rights::ALL).unwrap();
        c.slots[0].parent = 1;
        assert!(!c.invariant_holds());
        // `is_descendant` must also stop on such a table instead of looping.
        assert!(!c.is_descendant(5, 0));
    }

    #[test]
    fn clearing_a_table_empties_every_slot_including_the_last() {
        let mut c = CapSpace::new();
        for slot in 0..CSLOTS {
            c.insert_root(2, slot, ep(slot as u64)).unwrap();
        }
        c.insert_root(3, 0, ep(99)).unwrap();
        c.clear_space(2);
        assert_eq!(c.count(), 1, "only the other thread's capability remains");
        assert!(c.lookup(3, 0).is_ok());
    }

    fn untyped_cap(object: u64) -> Cap {
        Cap {
            kind: ObjectType::Untyped,
            object,
            rights: Rights::ALL,
            badge: 0,
        }
    }

    fn frame_cap(base: u64, bits: u32, rights: Rights) -> Cap {
        Cap {
            kind: ObjectType::Frame,
            object: frame_object(base, bits),
            rights,
            badge: 0,
        }
    }

    #[test]
    fn frame_objects_carry_address_and_size() {
        let o = frame_object(0x8123_4000, 12);
        assert_eq!((frame_base(o), frame_bits(o)), (0x8123_4000, 12));
        let o = frame_object(0x8020_0000, 21);
        assert_eq!((frame_base(o), frame_bits(o)), (0x8020_0000, 21));
    }

    #[test]
    fn insert_child_makes_a_child_that_revoke_removes() {
        let mut c = CapSpace::new();
        c.insert_root(0, 1, untyped_cap(0)).unwrap();
        c.insert_child((0, 1), (0, 2), frame_cap(0x8000_0000, 12, Rights(3)))
            .unwrap();
        assert!(c.invariant_holds());
        assert_eq!(c.lookup(0, 2).unwrap().kind, ObjectType::Frame);
        c.insert_child((0, 1), (3, 0), untyped_cap(5)).unwrap();
        assert!(c.invariant_holds());
        c.revoke(0, 1).unwrap();
        assert_eq!(c.count(), 1, "only the untyped capability remains");
    }

    #[test]
    fn insert_child_cannot_raise_rights_and_only_works_below_an_untyped_capability() {
        let mut c = CapSpace::new();
        let mut ut = untyped_cap(0);
        ut.rights = Rights::WRITE;
        c.insert_root(0, 1, ut).unwrap();
        c.insert_child((0, 1), (0, 2), frame_cap(0x8000_0000, 12, Rights::ALL))
            .unwrap();
        assert_eq!(c.lookup(0, 2).unwrap().rights, Rights::WRITE);
        // Not below an endpoint, an empty slot or into a used slot.
        c.insert_root(0, 3, ep(1)).unwrap();
        assert_eq!(
            c.insert_child((0, 3), (0, 4), frame_cap(0x8000_0000, 12, Rights::ALL)),
            Err(CapError::OutOfRange)
        );
        assert_eq!(
            c.insert_child((0, 7), (0, 4), frame_cap(0x8000_0000, 12, Rights::ALL)),
            Err(CapError::EmptySlot)
        );
        assert_eq!(
            c.insert_child((0, 1), (0, 2), frame_cap(0x8000_0000, 12, Rights::ALL)),
            Err(CapError::SlotInUse)
        );
        assert_eq!(
            c.insert_child((0, 1), (0, CSLOTS), frame_cap(0x8000_0000, 12, Rights::ALL)),
            Err(CapError::OutOfRange)
        );
        assert!(c.invariant_holds());
    }

    #[test]
    fn the_invariant_allows_carved_children_only_below_an_untyped_capability() {
        let mut c = CapSpace::new();
        c.insert_root(0, 1, untyped_cap(0)).unwrap();
        c.insert_child((0, 1), (0, 2), frame_cap(0x8000_0000, 12, Rights(3)))
            .unwrap();
        assert!(c.invariant_holds());
        // A frame below an endpoint (or below a frame) names another object: not allowed.
        c.insert_root(0, 3, ep(1)).unwrap();
        c.slots[2].parent = 3;
        assert!(!c.invariant_holds());
        // Nor may a carved child carry a badge.
        c.slots[2].parent = 1;
        c.slots[2].cap.as_mut().unwrap().badge = 9;
        assert!(!c.invariant_holds());
        // Nor have more rights than the untyped capability.
        c.slots[2].cap.as_mut().unwrap().badge = 0;
        c.slots[1].cap.as_mut().unwrap().rights = Rights::READ;
        assert!(!c.invariant_holds());
    }

    #[test]
    fn any_finds_a_capability_by_what_it_names() {
        let mut c = space_with_endpoint();
        assert!(c.any(|x| x.kind == ObjectType::Endpoint));
        assert!(!c.any(|x| x.kind == ObjectType::Frame));
        c.insert_root(2, 2, frame_cap(0x8000_0000, 12, Rights(3)))
            .unwrap();
        assert!(c.any(|x| x.kind == ObjectType::Frame));
    }

    #[test]
    fn purge_removes_every_matching_capability_in_every_table_and_nothing_else() {
        let mut c = CapSpace::new();
        let space = |object| Cap {
            kind: ObjectType::AddressSpace,
            object,
            rights: Rights(Rights::READ.0 | Rights::WRITE.0),
            badge: 0,
        };
        c.insert_root(0, 1, space(0x9000)).unwrap();
        c.copy((0, 1), (0, 2), Rights::READ).unwrap();
        c.copy((0, 2), (3, 4), Rights::READ).unwrap();
        c.insert_root(2, 0, space(0xa000)).unwrap();
        c.insert_root(1, 0, frame_cap(0x8000_0000, 12, Rights::ALL))
            .unwrap();
        assert!(c.invariant_holds());

        assert_eq!(c.purge(ObjectType::AddressSpace, 0x9000), 3);
        assert!(c.lookup(0, 1).is_err());
        assert!(c.lookup(0, 2).is_err());
        assert!(c.lookup(3, 4).is_err());
        assert_eq!(c.lookup(2, 0).unwrap().object, 0xa000);
        assert_eq!(c.lookup(1, 0).unwrap().kind, ObjectType::Frame);
        assert!(c.invariant_holds());
        assert_eq!(c.purge(ObjectType::AddressSpace, 0x9000), 0);
        assert_eq!(c.count(), 2);
    }

    #[test]
    fn random_operations_keep_the_invariant_and_never_add_rights() {
        // A deterministic pseudo-random walk over copy, mint, move, delete, revoke and clear on
        // a few tables. After every step the invariant holds (which includes "a capability never
        // has a right that its parent lacks") and only the two roots' objects exist.
        let mut c = CapSpace::new();
        c.insert_root(0, 0, ep(1)).unwrap();
        c.insert_root(1, 0, ep(2)).unwrap();
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut ok = [0u32; 6];
        for _ in 0..50_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let sp = |v: u64| (v % 4) as usize;
            let sl = |v: u64| (v % 5) as usize;
            let a = (sp(x >> 8), sl(x >> 12));
            let b = (sp(x >> 16), sl(x >> 20));
            let mask = Rights(((x >> 24) & 15) as u8);
            let r = match x % 7 {
                0 | 1 => c.copy(a, b, mask).map(|_| 0),
                2 => c.mint(a, b, mask, 1 + (x >> 30) % 3).map(|_| 1),
                3 => c.move_cap(a, b).map(|_| 2),
                4 => c.delete(a.0, a.1).map(|_| 3),
                5 => c.revoke(a.0, a.1).map(|_| 4),
                _ => {
                    if (x >> 40).is_multiple_of(9) {
                        c.clear_space(a.0);
                        Ok(5)
                    } else {
                        // Keep the walk alive: re-seed the roots when they are gone.
                        let _ = c.insert_root(0, 0, ep(1));
                        let _ = c.insert_root(1, 0, ep(2));
                        Err(CapError::OutOfRange)
                    }
                }
            };
            if let Ok(k) = r {
                ok[k] += 1;
            }
            assert!(c.invariant_holds());
            for s in 0..4 {
                for t in 0..5 {
                    if let Ok(cap) = c.lookup(s, t) {
                        assert!(cap.object == 1 || cap.object == 2);
                    }
                }
            }
        }
        assert!(
            ok.iter().all(|&n| n > 100),
            "every operation was exercised: {ok:?}"
        );
    }
}
