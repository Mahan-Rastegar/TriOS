<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Capabilities

Normative. Decision records: ADR-0014 (accepted), ADR-0015 (accepted), and ADR-0020 and ADR-0021 (accepted, amended by
ADR-0024). Implementation: `src/kernel/src/caps.rs`; system call glue: `cap_call` in `sched.rs`.

## What a capability is

A capability is a kernel-held record `(kind, object, rights, badge)`:

| Field | Meaning |
|---|---|
| `kind` | what sort of object: `Untyped` 1, `Frame` 2, `Thread` 3, `Endpoint` 4, `Notification` 5, `Irq` 6, `IrqControl` 7, `PageTable` 8, `AddressSpace` 9 |
| `object` | which one (a thread index, an endpoint number, ...) |
| `rights` | a set of `READ` (1), `WRITE` (2), `GRANT` (4), `GRANT_REPLY` (8) |
| `badge` | 0 or a word that identifies the capability to the receiver of a message; endpoint and notification capabilities only |

User code never sees the record. It sees a **slot number** into its own table. A capability cannot be forged, because the
only way to put one into a table is the kernel (at thread creation) or a derivation from a capability already held.

## The table

Each thread has `CSLOTS` = 16 slots, numbered 0 to 15, in a table of its own. A slot is empty or holds a capability.
A boot thread starts with a `Thread` capability to itself with all rights in slot 0; a thread made from untyped memory
starts with an empty table, including slot 0 (ADR-0023; see [Threads](threads.md)). A system call can name only slots
of the **caller's own** table.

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

## Untyped memory and frames (ADR-0015)

An `Untyped` capability's `object` is an index into the kernel's table of untyped objects (base address, size as a power
of two, and how much has been handed out, the *watermark*). A `Frame` capability's `object` is the physical address of the
frame with its size in the low 12 bits (`base | bits`).

`SYS_UNTYPED_RETYPE` (11): `a0` = slot of an untyped capability that has the `WRITE` right; `a1` = kind (1 untyped, 2 frame, 3 thread, 4 endpoint, 5 notification, 8 page table, 9 address space);
`a2` = size as a power of two (frames: 12 or 21; untyped: 12 up to one less than the parent's); `a3` = an empty slot.

* An endpoint (kind 4) or a notification (kind 5) has size 2^4 bytes (`a2` = 4) and all rights; see [Endpoint IPC](ipc.md) and
  [Notifications and interrupts](notifications.md). `Irq` capabilities cannot be retyped: the root task makes them with `SYS_IRQ_GET` (below).
  Their memory counts as in use while any capability to the object exists.
* A thread (3) has size 2^10; see [Threads](threads.md).
* A page table (8) or an address space (9) has size 2^12; see [Address spaces and mapping](address-spaces.md).
* The new capability is a child of the untyped one and has its rights (frames: at most read and write).
* The memory comes from the watermark, aligned to its size. If it does not fit, `ERR_NO_MEMORY`, and nothing changes.
* A frame is zeroed before the thread runs again.
* `ERR_NO_RIGHT` if the untyped capability has no `WRITE` right; `ERR_INVALID_ARG` for a slot out of range, a capability
  that is not untyped, an unknown kind or a size that is not allowed; `ERR_EMPTY_SLOT`, `ERR_SLOT_IN_USE` as before.
* `SYS_CAP_REVOKE` on an untyped capability, when nothing made from the object is left afterwards, resets the watermark
  to 0: the memory can be handed out again. Until then no byte is handed out twice.

## Rules that always hold (checked by `CapSpace::invariant_holds`)

1. A used slot's parent is a used slot, other than itself, or there is no parent.
2. Following parents always ends (no cycles).
3. A child has a subset of its parent's rights and either the same kind, object and badge as its parent (or a new badge if
   the parent had none and the kind is badgeable), or it is a frame or untyped capability made by retyping below an
   untyped capability, with no badge.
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

## Specified elsewhere

* What an `Endpoint` capability allows, and how a capability travels in a message (one copy, needs `GRANT`; ADR-0017), is in [Endpoint IPC](ipc.md).
* Mapping frames is in [Address spaces and mapping](address-spaces.md).

## The root task and its boot capabilities (T4.8, ADR-0020, amended by ADR-0024)

Thread 0 is the root task. Before its first instruction the kernel gives it:

| Slot | Capability |
|---|---|
| 0 | its own `Thread` capability, as every boot thread has |
| 1 to 8 | `Untyped`, all rights: the eight largest untouched blocks of free memory, largest first (equal sizes in table order); fewer if there are fewer blocks |
| 9 | `IrqControl`, all rights |
| 10 to 13 | `Thread`, all rights: one for each other live boot thread, in thread order, at most four (ADR-0021) |
| 14 | `AddressSpace`, `READ \| WRITE`: root's own boot address space (ADR-0024) |

and in registers `a0` = number of untyped capabilities, `a1` = first untyped slot (1), `a2` = interrupt control slot (9),
`a3` = first empty slot, and `a4` = number of thread capabilities. On entry `a3` is `10 + a4` when `a4 < 4`, or `15`
when `a4 = 4`; the initial `a3` never names slot 14. A block the kernel or anyone else has already taken memory from is
never given away.

At boot entry slot 14 holds root's kernel-created `AddressSpace` capability for its own boot space and is not a free
slot. The capability has `READ | WRITE` and no `GRANT`; copies can only have the same rights or fewer. It is authority
to map into that space, not ownership: the space stays kernel-owned and deleting or revoking the capability does not free
it or end a thread running in it (ADR-0024; see [Address spaces and mapping](address-spaces.md)). Root may delete or
revoke slot 14, or copy or give the capability, like any other capability; once deleted or revoked, slot 14 is an
ordinary empty slot that root can reuse (ADR-0024 point 5). With all four other boot-thread capabilities present on
entry, slot 15 is root's only free slot, so root deletes unused boot capabilities to make room to load a program
(ADR-0024 point 7).

`SYS_CAP_INFO` (10) returns `kind | rights << 8` and, for an `Untyped` capability, the size of the block as a power of two in
bits 16 and up, so the root task can tell how large each block is.

`SYS_IRQ_GET` (23): `a0` = slot of an `IrqControl` capability with `WRITE`, `a1` = interrupt number, `a2` = an empty slot.
It makes an `Irq` capability (all rights, no badge) as a child of the control capability.

| Error | When |
|---|---|
| `ERR_EMPTY_SLOT` | the control slot is empty |
| `ERR_INVALID_ARG` | a slot is out of range; the capability is not an `IrqControl`; the interrupt is 0, 10, above 31 or too large; a capability for that interrupt already exists (copies count); a kernel table refuses |
| `ERR_NO_RIGHT` | the control capability lacks `WRITE` |
| `ERR_SLOT_IN_USE` | the destination slot is not empty |

A refused call changes nothing. It changes only `a0` and `a1` (`a1` is 0). Revoking the control capability removes every
`Irq` capability made from it, and the interrupts can then be handed out again. The control capability can be copied
with fewer rights, like any other, to give a trusted server the right to make some interrupts.

## Handing a capability to another thread (T4.9, ADR-0021)

`SYS_CAP_GIVE` (24): `a0` = slot of a `Thread` capability with the `GRANT` right, `a1` = slot of the capability to give, `a2` = an
empty slot in the other thread's table, `a3` = rights to keep. The other thread gets a copy, a child of the given capability, with
its rights limited by `a3` (rights can only be taken away) and its badge. The giver keeps its own capability.

| Error | When |
|---|---|
| `ERR_INVALID_ARG` | a slot is out of range; the capability is not a `Thread` capability; the other thread is not alive |
| `ERR_EMPTY_SLOT` | the thread slot or the source slot is empty |
| `ERR_NO_RIGHT` | the thread capability lacks `GRANT` |
| `ERR_SLOT_IN_USE` | the destination slot is not empty |

A refused call changes nothing. The call changes only `a0` and `a1` (`a1` is 0). Revoking the given capability removes the copy.

