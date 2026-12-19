<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Capabilities

Normative (ADR-0014). Implementation: `src/kernel/src/caps.rs`; system call glue: `cap_call` in `sched.rs`.

## What a capability is

A capability is a kernel-held record `(kind, object, rights, badge)`:

| Field | Meaning |
|---|---|
| `kind` | what sort of object: `Untyped` 1, `Frame` 2, `Thread` 3, `Endpoint` 4, `Notification` 5, `Irq` 6 |
| `object` | which one (a thread index, an endpoint number, ...) |
| `rights` | a set of `READ` (1), `WRITE` (2), `GRANT` (4), `GRANT_REPLY` (8) |
| `badge` | 0 or a word that identifies the capability to the receiver of a message; endpoint and notification capabilities only |

User code never sees the record. It sees a **slot number** into its own table. A capability cannot be forged, because the
only way to put one into a table is the kernel (at thread creation) or a derivation from a capability already held.

## The table

Each thread has `CSLOTS` = 16 slots, numbered 0 to 15, in a table of its own. A slot is empty or holds a capability.
Slot 0 of every thread holds a `Thread` capability to the thread itself with all rights. A system call can name only
slots of the **caller's own** table.

## Derivation tree

Every capability that was made by `copy` or `mint` is a child of its source; a capability the kernel made is a root.
The tree spans all tables, so a child may live in another thread's table (after a transfer over IPC, T4.5).

| Operation | Effect |
|---|---|
| `copy(src, dst, mask)` | `dst` must be empty. New capability: same kind, object and badge as `src`; rights = `src.rights & mask`; a child of `src`. |
| `mint(src, dst, mask, badge)` | as `copy`, and the new capability gets `badge`. `badge` must not be 0; `src` must be an endpoint or notification capability with no badge. |
| `delete(slot)` | empties the slot. Its children become children of its parent (or roots). Nothing is destroyed. |
| `revoke(slot)` | empties every descendant of the slot, in every table. The slot itself stays. |
| `info(slot)` | returns `kind | rights << 8`. Does not reveal the object number or the badge. |
| `move(src, dst)` | kernel only: moves a capability to an empty slot, keeping rights, badge and place in the tree. |

When a thread exits or is killed, every slot of its table is deleted in the sense above.

## Rules that always hold (checked by `CapSpace::invariant_holds`)

1. A used slot's parent is a used slot, other than itself, or there is no parent.
2. Following parents always ends (no cycles).
3. A child has the same kind and object as its parent, a subset of its rights, and either the parent's badge or (if
   the parent had none and the kind is badgeable) a new one.
4. An empty slot has no parent.

From these: **rights never increase** along any path of the tree, a badge never changes once set, and no operation leaves
a capability pointing at an empty slot.

## System calls

| # | Name | Arguments | Result in `a1` |
|---|---|---|---|
| 6 | `SYS_CAP_COPY` | `a0` source slot, `a1` empty destination slot, `a2` rights mask | 0 |
| 7 | `SYS_CAP_MINT` | as copy, `a3` badge (not 0) | 0 |
| 8 | `SYS_CAP_DELETE` | `a0` slot | 0 |
| 9 | `SYS_CAP_REVOKE` | `a0` slot | 0 |
| 10 | `SYS_CAP_INFO` | `a0` slot | kind in bits 0 to 7, rights in bits 8 to 15 |

Errors: `ERR_INVALID_ARG` (2) for a slot number of 16 or more, a mask with bits above `GRANT_REPLY`, or a badge that is not
allowed (0 for mint, a kind that has no badge, a capability that already has one); `ERR_EMPTY_SLOT` (3) when the
source (or the slot to delete, revoke or inspect) is empty; `ERR_SLOT_IN_USE` (4) when the destination is taken.
A failed call changes nothing.

## Not specified yet

* What a capability to an `Endpoint` lets one do (T4.4), and how capabilities travel in messages (T4.5).
* `Untyped` capabilities and creating objects from them (T4.3). Until then the only objects are threads.
* Destroying an object when its last capability goes.
