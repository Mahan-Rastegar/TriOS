<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0023: Threads from untyped memory: retype, configure, resume, and when they end

- **Status:** accepted by the author on 2026-12-22
- **Date:** 2026-12-22

## Context

The only threads are those of the boot image. A user program cannot start another one, which is the last part of task T4.3.
ADR-0009 keeps the thread state in a fixed kernel table, ADR-0015 makes objects out of untyped memory, and ADR-0022 lets
user programs build address spaces. A thread has to fit these three, and the rule of ADR-0022 (nothing outlives its
capability) has to mean something for a thread, including one that is running.

## Decision

1. **Retype.** `SYS_UNTYPED_RETYPE` with kind 3 and size bits 10 takes a free entry of the thread table and 1 KiB of
   untyped memory. The state stays in the kernel table; the memory pays for it, as for endpoints.
2. **A new thread is stopped and has nothing.** Its capability table is empty, also slot 0: it gets no authority its creator
   did not give it with `SYS_CAP_GIVE`. It inherits the creator's priority, maximum controlled priority, domain and time
   slice, so a thread cannot make a stronger one.
3. **Configure and resume.** `SYS_THREAD_CONFIGURE` sets the address space, the first instruction and the stack pointer of a
   stopped thread. The space is an `AddressSpace` capability, or the caller's own space (all ones). `SYS_THREAD_RESUME`
   starts it. There is no call to stop or change a running thread.
4. **End.** A thread made this way ends when the last `Thread` capability naming it goes, or when the `AddressSpace` object
   it runs in is forgotten. Ending a thread empties its capability table, which can end further objects and threads. Its
   table entry is reused once no capability names it. Threads of the boot image are not affected.
5. **The boot image's address spaces** are still owned by the kernel. The space of a boot thread that has died is given back
   only when no other thread runs in it.

The specification is [Threads](../spec/threads.md).

## Alternatives considered

* **Give every new thread a capability to itself**, as boot threads have. Then deleting the creator's capability would leave
  a stopped thread that nobody can start or name, holding a table entry. A creator that wants this gives the capability.
* **Keep an address space alive while a thread runs in it.** The memory would stay taken after its owner revoked it, which
  is the behaviour ADR-0022 rejected for frames.
* **Stop such a thread instead of ending it.** A thread can be blocked inside an exchange with others; ending it has one set
  of rules, which already exists for thread death.
* **seL4's form: the thread control block is in the untyped memory.** It removes the fixed limit, and needs the core to
  follow pointers into memory it manages, against ADR-0003 and ADR-0009.

## Consequences

* A program can start threads in its own address space, and run a thread in a space it built. Code cannot yet be put into
  such a space: the root task has no capability to its own address space, so it cannot map a frame into itself and write it.
  Giving it one changes the boot capability layout of ADR-0021 and needs its own decision.
* At most 16 threads exist at a time (24 in the test build), the boot threads among them.
* Deleting or revoking one capability can now end a chain of threads, including the caller.
* A thread that only holds capabilities to itself lives until someone revokes the untyped memory it came from.

## Verification impact

The end rule is a loop over the thread table that runs until nothing changes; each round ends one thread or frees one entry,
so it terminates. The invariant gains one statement: every thread made by retyping is named by a capability. Host tests check
it together with the existing invariants over a random walk.
