<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0014: Capabilities: a flat table per thread and a global derivation tree

- **Status:** accepted by the author on 2026-12-19 as written (flat table per thread, global derivation tree; written 2026-12-19 with task T4.1)
- **Date:** 2026-12-19

## Context

ADR-0001 says that access in TriOS is granted by capabilities. Phase 4 has to make that concrete: what a capability
is, where it is stored, how it is named in a system call, how rights shrink, and how a holder takes back what it gave
away. The roadmap (task T4.1) recommends a flat, fixed-size table per thread to start with, and a derivation tree for
revocation. The kernel has no heap (ADR-0009), so every table must be a fixed array, and the core must stay in safe
Rust that Aeneas can translate (ADR-0003). ADR-0013 builds the user-space model (namespaces, 9P servers) on top of
this: a name gives no authority, a capability does.

## Decision

1. **A capability** is `(kind, object, rights, badge)`. Kinds: `Untyped`, `Frame`, `Thread`, `Endpoint`,
   `Notification`, `Irq`. Rights: `READ`, `WRITE`, `GRANT`, `GRANT_REPLY` (four bits).
2. **Each thread has a table of 16 slots** (`CSLOTS`). A system call names a capability by the index of a slot in the
   **caller's own table**. There is no way to name a slot of another thread, so a thread can use only what the
   kernel or a grant put in its table.
3. **Only the kernel creates root capabilities** (`insert_root`). User code can only derive from what it holds:
   `copy` and `mint` make a child in an empty slot, with the rights of the source **intersected with a mask**, so
   rights can only shrink. `mint` also sets a badge, once, and only on endpoint and notification capabilities.
4. **All tables live in one array** and every capability records its **parent slot**. The result is one
   derivation tree across all threads: a capability sent to another thread stays below the one it came from.
5. **`delete`** empties one slot; its children move up to its parent, so no capability ever points at an empty
   slot. **`revoke`** removes every descendant of a slot and leaves the slot itself. **`move`** (kernel only, for
   transfer over IPC, T4.5) moves a capability and keeps its place in the tree.
6. **Every thread starts with one capability: to itself, in slot 0** (full rights), as seL4 does with its TCB
   capability. The root task's other capabilities (untyped memory, interrupt control) arrive with T4.8.
7. **When a thread dies, its table is emptied** the same way as by `delete`: what it handed out stays valid.
8. **System calls** (all on the caller's own table): `SYS_CAP_COPY`, `SYS_CAP_MINT`, `SYS_CAP_DELETE`,
   `SYS_CAP_REVOKE`, `SYS_CAP_INFO` (numbers 6 to 10). Error codes added: `ERR_EMPTY_SLOT` (3), `ERR_SLOT_IN_USE` (4);
   out-of-range slots, unknown right bits and bad badges return `ERR_INVALID_ARG`.
9. **Deleting the last capability to an object does not destroy the object yet.** Objects are still plain kernel
   tables (threads, endpoints to come); destruction and reuse come with retyping from untyped memory (T4.3).

## Alternatives considered

* **CNodes as in seL4** (a tree of capability tables, addressed by `(cptr, depth)`): flexible and what seL4 proves
  properties about, but it needs a second kind of object, guarded addressing and typed memory for the nodes. The flat
  table gives the same security properties for 16 slots per thread. The system call interface (a slot index) is
  compatible with moving to CNodes later; the slot index becomes a path.
* **One global capability table with unforgeable handles**: simple, but then "which thread owns what" has to be
  stored and checked on every call; the per-thread table makes ownership structural.
* **A per-table derivation tree** (children only in the same table): cannot revoke what was sent to another thread.
  A tree across tables is what revocation after IPC grant needs.
* **Reference counting objects instead of a derivation tree**: it frees objects, but it cannot revoke. Revocation
  by the holder is the property the Plan 9 services (ADR-0013) need to withdraw a client's access.
* **A badge on every kind of capability**: needless; a badge is for telling senders apart at an endpoint.
* **Rights that can be added by a trusted holder**: rejected; the whole point is that rights are monotone.

## Consequences

* 16 slots per thread is small. A server with many clients keeps client identity in badges, not in slots, as in seL4.
* `revoke` and `delete` scan the whole array (256 slots, 384 in the test image). That is bounded and simple; if the
  table grows, children can be threaded as linked lists inside the array.
* Rights are only four bits wide and are all defined; any other bit in a mask is an error, so the remaining bits
  can mean something later without breaking old programs.
* The capability table is state in `KernelState`; its size (about 8 KiB) is part of the kernel image.
* IPC (T4.4/T4.5) uses `move`, `copy` and `insert_root`; no new rule is needed for transfer.

## Verification impact

The table is safe Rust over arrays with bounded loops; the operations are total functions returning `Result`. The
invariant (`CapSpace::invariant_holds`) is: parent links point to used slots and end at a root, a child names the same
object as its parent, has a subset of its rights and an allowed badge. It is the statement that T5.6 will prove
preserved by every operation: rights never increase through `copy`/`mint`, `delete` leaves nothing dangling, and
`revoke` removes all descendants. The tests already check the invariant after every step of a random walk, and each
clause of the invariant is checked to fail on a corrupted table.
