<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0016: IPC and priorities: no donation, no inheritance, fixed server priorities

- **Status:** proposed (written 2026-12-19 with task T4.4; waiting for the author's decision)
- **Date:** 2026-12-19

## Context

Endpoint IPC (task T4.4) lets a client thread call a server thread and wait for the answer. Once threads have priorities
(ADR-0012) this raises the classic question: what priority does the server run at while it works for the client? If a
high-priority client waits for a low-priority server, and a medium-priority thread keeps the CPU away from that server,
the client is delayed by a thread that is less important than itself. This is **priority inversion**. The kernel has to
say what it does about it, because the answer decides how servers must be configured.

## Decision

1. **The kernel does not change priorities because of IPC.** A server runs at the priority it was given, whoever its
   client is. A client that blocks in `SYS_CALL` is not runnable, so it does not compete for the CPU.
2. **Servers get a priority at least as high as their clients.** This is the rule the system designer follows, as in
   classic seL4 systems: the file server, the console server and the other services of ADR-0013 run above the programs
   that use them. With that rule the inversion cannot happen, because nothing below a server can delay it.
3. **A message is handed over directly.** When a receiver is already waiting, `send` and `call` copy the message into the
   receiver's registers and make it runnable at once; no queue and no buffer exist in the kernel. If the receiver is
   more important than the sender it runs immediately (the priority check at every trap does this); otherwise the sender
   continues first.
4. **Blocked senders and receivers are served in order of arrival**, the same rule as round-robin inside a priority.
5. **The reply right is one implicit slot per thread** (`reply_to`), not a capability. It lives only until the server
   replies, receives again, or dies. A server that receives again without answering releases its client with
   `ERR_IPC_CANCELED`.

## Alternatives considered

* **Priority inheritance** (the server temporarily runs at the highest priority among the clients waiting for it). It
  fixes the inversion above, but it needs a chain walk on every call and every priority change, it is hard to bound when
  a server itself calls another server, and it is hard to state in a proof. seL4's classic kernel does not do it.
* **Priority ceiling** (a server runs at a fixed ceiling while it serves any call). Simple, but the ceiling has to be
  configured for every endpoint and it lets a low-priority client raise the server's priority above other threads.
* **Scheduling-context donation** (seL4 MCS). The client lends its time budget and priority to the server for the
  duration of the call. It is the principled answer for real-time systems and also accounts the CPU time to the right
  client, but it adds a new kernel object, a budget and replenishment logic and a second timer path. TriOS has no
  real-time requirement yet; this can be added later without changing the IPC calls (ADR-0012 already leaves room for it).
* **A buffer or queue inside the kernel** (asynchronous send). Needs kernel memory that grows with load, which ADR-0009
  forbids. Asynchronous signalling is the job of notifications (T4.6).

## Consequences

* A system that violates rule 2 (a low-priority server for a high-priority client) can show priority inversion. This is
  documented in `docs/spec/ipc.md`; the boot configuration of the root task (T4.8) will follow the rule.
* The IPC fast path is a few table operations. There is no chain to walk, so the cost is bounded and the code is small
  enough to state as an invariant (clause 5 of the scheduler invariant).
* If real-time guarantees are needed later, a new ADR can add donation as an option without breaking the system calls.
