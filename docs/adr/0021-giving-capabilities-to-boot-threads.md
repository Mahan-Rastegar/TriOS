<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0021: Handing capabilities to other threads: boot thread capabilities and `SYS_CAP_GIVE`

- **Status:** accepted by the author on 2026-12-21 (written the same day with tasks T4.9 to T4.11)
- **Date:** 2026-12-21
- **Amended by:** ADR-0024 (accepted): slot 14 is fixed for the root task's boot `AddressSpace` capability, and `a3`
  (the first free slot) is defined so it never points at slot 14; the `Thread` capability slots 10 to 13 are
  unchanged.

## Context

ADR-0020 made thread 0 the root task and gave it memory and the interrupt control. A capability can only move in two ways so far:
by `SYS_CAP_COPY` and `SYS_CAP_MINT` inside one thread's own table, and over an endpoint with `SYS_SEND` and `SYS_CALL`
(ADR-0017). The second way needs the receiver to hold an endpoint capability already. So the root task has no way to hand a
first capability to another thread: nothing the other threads hold can reach it. The roadmap's Phase 4 exit check, a
user-space server that clients call over IPC, cannot be built.

seL4 solves this with the root task's authority over the other threads' capability spaces (it configures each thread with a
capability to its CNode). We have no CNode objects yet (a thread's table is a fixed array in the kernel), and creating
threads from untyped memory, together with address-space and page-table objects, is a larger piece of work that needs its
own ADR.

## Decision

1. **The root task gets a `Thread` capability for each other thread that exists at boot**, all rights, in slots
   `BOOT_THREAD_FIRST` (10) onward, in thread order, at most `BOOT_THREAD_MAX` (4). The registers on entry gain `a4` = how
   many thread capabilities there are, and `a3` (the first free slot) moves to the slot after the last one. The fixed layout of
   ADR-0020 is otherwise unchanged. Only live threads count (not unused or dead ones).
2. **`SYS_CAP_GIVE` (24)** copies a capability into another thread's table. `a0` = slot of a `Thread` capability that has the
   `GRANT` right, `a1` = slot of the capability to give (in the caller's table), `a2` = an empty slot in the other thread's
   table, `a3` = a mask of the rights to keep. The new capability is a child of the given one, with the rights of the original
   limited by the mask (a mask can only take rights away, as with `SYS_CAP_COPY`), and keeps its badge. The giver keeps its own
   capability. If the other thread is not alive the call is refused. A refused call changes nothing and returns in `a0`:
   `ERR_INVALID_ARG` (a slot is out of range, the capability is not a `Thread` capability, the other thread is not alive),
   `ERR_EMPTY_SLOT` (the thread slot or the source slot is empty), `ERR_NO_RIGHT` (no `GRANT` on the thread capability),
   `ERR_SLOT_IN_USE` (the destination is taken). It changes only `a0` and `a1`.
3. **The demonstration.** The root task (`user/src/bin/init.rs`) makes an endpoint from its first untyped capability, mints a
   send-only copy with a badge for the client, gives it to thread 1 (`user/src/bin/hello.rs`) with `SYS_CAP_GIVE`, and serves
   the endpoint. The client calls it over IPC. `make smoke` checks that the answers arrive. This is the Phase 4 exit check
   of the roadmap.

## Alternatives considered

* **Give every thread an endpoint capability at boot.** Needs the kernel to invent an endpoint and decide who talks to
  whom, which is policy that belongs to the root task.
* **Let `SYS_CAP_COPY` take a destination thread.** One call fewer, but it would blur the rule that a copy stays inside a
  table and the authority to write into another thread's table would be unstated. A `Thread` capability with `GRANT` states
  it. This is also what seL4 does in spirit (authority over the CNode).
* **CNode objects now.** The correct long-term shape, and it also needs retyping and a new addressing scheme. It is too
  large for this step, and `SYS_CAP_GIVE` stays useful once CNodes exist (the thread capability would still name whom to
  give to).
* **A bigger table so all 15 other boot threads fit.** A thread has 16 slots in total (ADR-0014). Four thread capabilities
  are enough for the boot image of today; the root task can hand its thread capabilities on, or the limit can be raised with
  CNodes.

## Consequences

* The root task can set up a whole system: endpoints, notifications, interrupt capabilities and the first clients. Plan 9's
  `init` (P9.5) can start from here.
* A `Thread` capability with `GRANT` is now a strong capability: its holder can put anything it owns into that thread's
  table. The kernel hands such capabilities only to the root task. Thread caps can be weakened (no `GRANT`) like any other.
* Slots 10 to 13 of the root task are taken at boot when there are four other threads, so the 16-slot table is tight: ten
  fixed slots, up to four thread capabilities, and two left for the root task's own use. This limit is a reason for CNodes.
* The thread numbers of the boot image changed: `init` is thread 0, `hello` thread 1, `ping` 2, `pong` 3, `bad` 4, `idle` 5.
* Still open for Phase 4: creating threads and address spaces from untyped memory, and mapping frames (the rest of T4.3).
  They get their own ADR.
