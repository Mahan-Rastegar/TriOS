<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0019: Fault forwarding: a faulting thread calls its handler; resume or end

- **Status:** proposed (written 2026-12-20 with task T4.7; waiting for the author's decision)
- **Date:** 2026-12-20

## Context

Until now a thread that causes an exception in user mode (illegal instruction, bad address) is killed. In a system built
from user-space servers (ADR-0013) someone other than the kernel should decide what a fault means: a pager that maps a
missing page, a debugger, a supervisor that restarts a crashed service. The kernel only has to deliver the news and
carry out the answer.

## Decision

1. **Every thread has an optional fault handler: an endpoint and a badge.** It is set with `SYS_SET_FAULT_HANDLER` by
   whoever holds a `Thread` capability with `WRITE` for the thread and an endpoint capability with `WRITE`. The badge of
   that endpoint capability tells the handler which thread faulted. A thread without a handler is killed, as before.
2. **A fault is a call.** The faulting thread behaves as if it had called the handler's endpoint: it blocks until a
   handler receives the message, and then until the handler replies. The message is the label `FAULT_USER_EXCEPTION` (1)
   and the words `scause`, `sepc`, `stval` and 0.
3. **The thread's own registers are not touched.** The message comes from a separate record, and the answer is not
   copied into the thread, so a thread that is resumed continues exactly where it stopped.
4. **The reply decides.** Label 0 resumes the thread and the faulting instruction runs again. Any other label ends it.
5. **A faulted thread cannot outlive its handler.** If the handler dies, receives again without replying, or the
   endpoint is destroyed, the thread is ended rather than left waiting for ever.
6. **No change to registers or `pc` from the handler yet.** Doing that needs write access to the thread's state, which
   comes with thread objects (a later task). Resuming is useful as soon as the handler can fix the cause some other way
   (map a page, T5.x); until then a handler can only watch, log, or end the thread.

## Alternatives considered

* **An asynchronous notification instead of a call.** The thread would continue past the fault, which makes no sense for
  an instruction that did not complete.
* **A fault message that overwrites the thread's registers, as an ordinary call does.** Simple, but the thread could not
  resume at all, because its argument registers would be gone.
* **One global fault handler.** Leaves no way to supervise one service differently from another.
* **A fault handler stored as a capability in the thread (seL4).** Needs a capability slot per thread that is neither
  copied nor revoked like the others. The endpoint number is enough here, and the kernel clears it when the endpoint
  disappears.

## Consequences

* A handler that is itself the faulting thread, or that waits for a thread it supervises, can deadlock: the kernel does
  not detect this. The root task will give handlers a priority at least as high as the threads they watch (ADR-0016).
* A killed thread's address space is returned later, as for any dead thread.
* The fault message is small (four words). Faults other than user exceptions (for example a failed system call) can be
  added with new labels.
