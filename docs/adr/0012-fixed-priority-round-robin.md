<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0012: Fixed priorities with round-robin inside a priority

- **Status:** accepted by the author on 2026-12-19, including the domain schedule and maximum controlled priority added the same day (written 2026-12-18 with task T3.4)
- **Date:** 2026-12-18

## Context

Until now the scheduler was plain round-robin over the thread table: every thread had the same importance and the
same share. Real systems need to tell an interrupt-driven server from a background job. The roadmap (task T3.4) asks
for one of two classic designs, fixed priorities or a multi-level feedback queue (MLFQ), and for the choice to be
written down.

## Decision

1. **Fixed priorities, 0 (lowest) to 255 (highest)**, as in seL4. The kernel always runs a runnable thread of the
   highest priority that has one. A lower-priority thread runs only while every higher one is blocked or dead.
2. **Round-robin within a priority, in arrival order.** A thread that becomes runnable goes to the back of the queue of
   its priority; the one that has waited longest runs first. A thread whose slice ends, or that yields, goes to the
   back.
3. **A thread preempted by a higher-priority thread goes to the front** of its queue, not the back, so it has not lost
   its turn when the important work is done.
4. **Time slices are counted in timer ticks**, per thread, at least 1. A tick uses up one tick of the running thread's
   slice; at zero the thread goes to the back of its queue and gets a fresh slice when it next runs. System calls do not
   use the slice up.
5. **Priorities and slices are set when the thread is created** (from the boot table). There is no system call to
   change them yet. When there is one it goes through `set_priority_as`, which follows seL4: every thread has a
   **maximum controlled priority** (MCP, default 255), and a caller may set the priority of any thread, itself
   included, only up to its own MCP. `set_mcp_as` lets a caller hand out an MCP no higher than its own, so authority
   over priorities can only shrink down a chain of threads. Reaching the target thread will also need a capability
   (Phase 4).
6. **A static domain schedule on top, as in seL4's classic kernel.** Every thread belongs to one of `NUM_DOMAINS` (4)
   domains. The boot code installs a schedule of up to 8 windows, `(domain, ticks)`, that repeats forever. Only
   threads of the domain whose window is open may run; priorities and round-robin apply inside the domain. A thread
   that is runnable in another domain waits for its window, however high its priority. A domain with nothing to run
   idles for its window (the CPU halts). With one window, the default (domain 0), nothing is partitioned and the
   behaviour is exactly that of decisions 1 to 5. A thread cut off by the end of a window goes to the front of its
   queue and resumes first, unless its slice ended on that same tick (then it goes behind its peers). The schedule and
   the domain of a thread are set by the kernel at boot; changing them later will need a capability, as in seL4.
7. **No priority inheritance**, and none is needed while the kernel has no locks, no blocking in the kernel and no IPC.
   It is revisited with IPC in Phase 4 (see the consequences).

## Alternatives considered

* **MLFQ** (OSTEP ch. 8). It needs no configuration from the user: it finds out which threads are interactive. It also
  has several tuning knobs (number of queues, boost period, slice per level), gives no hard guarantee to a thread that
  must always run first (an interrupt-handling driver), and is much harder to state and prove. Interactive latency is
  achieved here the way seL4 does it, by giving servers a high priority.
* **Round-robin only** (what we had). Simplest, but no way to say that one thread matters more.
* **Priority lists indexed by priority (256 queues).** What seL4 does. With 16 threads the table scan is shorter than
  the queue bookkeeping, and the ordering is one number per thread (the position in line). The data structure can be
  changed to 256 index-linked queues when the table grows, without changing the behaviour described here.
* **Dynamic priority aging to avoid starvation.** Fixed priorities can starve a low-priority thread. That is the
  intended behaviour (and it is how real-time systems work); a thread that must make progress gets a higher priority.

## What seL4 does

Sources: the seL4 release notes for the real-time (MCS) line
(<https://docs.sel4.systems/releases/sel4/1.0.0-rt-dev.html>), the seL4 MCS tutorial
(<https://docs.sel4.systems/Tutorials/mcs.html>) and a seL4 developer-list reply by Gerwin Klein
(<https://mail-archive.com/devel@sel4.systems/msg03511.html>). The paper *It's Time: OS Mechanisms for Enforcing
Asymmetric Temporal Integrity* (<https://arxiv.org/abs/1606.00111>) could not be fetched during this review, so
anything that rests only on it is marked *unverified*.

**Classic (default) kernel.**

* Confirmed: the default configuration uses a **static domain scheduler** with **priority-based round-robin scheduling
  inside each domain**. A domain is a fixed time partition; the kernel cycles through domains on a static schedule,
  which gives strong isolation between partitions (this is what the verified configuration relies on).
* Unverified here (widely documented, not re-checked): 256 priorities (0 to 255), a per-thread time slice with a
  kernel-wide default, a thread yielding with `seL4_Yield`, and no priority inheritance. TriOS ADR-0012 copies the 256
  priorities and the round-robin rule from this design.
* Confirmed: each thread has a **maximum controlled priority** (MCP). A thread may set priorities of threads (including
  itself) only up to its MCP, so authority over priorities is a property of the thread, held through its TCB
  capability.
* Scheduling happens in the kernel, not in a user-level scheduler (Klein: this includes the root task).

**MCS kernel (mixed-criticality systems, optional, the real-time line).**

* Confirmed: CPU time becomes a kernel object, the **scheduling context** (SC), with a **budget and a period**. A
  thread runs only if it has an SC with budget left. If budget equals period, the SC behaves like a plain time slice
  (round-robin). Otherwise it is a **sporadic server**: budget is replenished in refills, so a thread cannot use more
  than its share (temporal isolation).
* Confirmed: SCs can be passed over IPC. A **passive server** has no SC of its own and runs on the caller's SC during
  `seL4_Call`, returning it on reply. This is seL4's answer to priority inversion across IPC: the server runs on the
  client's budget instead of inheriting a priority.
* Confirmed: a thread may register a **timeout (temporal exception) handler** that is told when its budget runs out.
* Confirmed: the selection rule is still "highest priority among threads that have budget".
* Klein's reply says the MCS kernel was not yet fully proven when written, so the classic kernel remained the default
  and the verified one. Check the seL4 status page for the current state before relying on this.

## Other options for TriOS

| Option | Idea | What it gives | Cost for TriOS |
|---|---|---|---|
| **Fixed priorities + round-robin** (chosen) | Highest priority first; FIFO and slices inside a priority | Simple, predictable, easy to prove; drivers always preempt | Starvation by design; priority inversion once IPC exists; no CPU budgets |
| **MLFQ** (OSTEP ch. 8) | Priorities adapt to observed behaviour; periodic boost | No tuning by the programmer; good interactive feel | Many knobs, no hard guarantee, harder to specify and prove |
| **Round-robin only** | One queue | Simplest | No way to rank threads |
| **Lottery / stride** (OSTEP ch. 9) | Share of CPU proportional to tickets | Fair proportional shares; stride is deterministic | Randomness or per-thread pass counters; weak latency guarantee for a driver |
| **CFS-style fair share** | Run the thread with the least virtual runtime | Good throughput fairness on a general-purpose desktop | Tree of runtimes, heuristics, hard to state; wrong goal for a small kernel |
| **EDF / rate-monotonic** | Priority from deadline or period | Provable deadline guarantees for periodic tasks | Needs declared periods and worst-case times; admission control; overkill before real-time use |
| **Static time partitions** (seL4 domains; adopted, item 6) | Fixed time windows per partition | Strong isolation, simple proof, no covert timing from other partitions | Idle time is wasted inside a window; coarse; best added on top of priorities later |
| **Scheduling contexts** (seL4 MCS) | CPU time is a capability with budget and period | Temporal isolation; passive servers fix priority inversion for IPC | A new kernel object, refill logic, timeout faults; a larger proof |
| **Priority inheritance / ceiling** | Raise the holder's priority while it blocks a higher thread | Classic fix for inversion with locks | Needs chains and per-object bookkeeping; no locks in the kernel yet, so nothing to inherit through |
| **User-level scheduler** | Kernel provides mechanism, a server decides | Policy lives outside the trusted code | Extra context switches and a trusted scheduler thread; seL4 keeps scheduling in the kernel |

### How the options fit TriOS

* The decision keeps the kernel's scheduling a pure function of the thread table. That is the cheapest thing to verify
  and is enough for Phases 3 to 5.
* The real design question comes with IPC in Phase 4. For priority inversion across a synchronous call there are two
  paths: **donate the caller's slice and priority to the server** (the seL4 MCS idea, without full budgets at first),
  or **give servers a fixed high priority** (a ceiling, the simplest). Neither is chosen here. This ADR only requires
  that the thread table keeps priority, slice and queue position as separate fields, so either can be added.
* Domains are now part of the decision (item 6) because the author asked for seL4's classic design. Budgets (the MCS
  scheduling contexts) are not; they would add a check to the "can this thread run" test, and can still be added
  without changing the rule "highest priority first, then longest waiting".

## Consequences

* A high-priority thread that never blocks starves everyone below it. The boot table has to be written with that in
  mind, and a server must block when it has nothing to do (task T3.5 adds sleeping; IPC in Phase 4 adds waiting).
* **Priority inversion** (a low-priority thread holding something a high-priority thread waits for) cannot happen yet.
  With synchronous IPC in Phase 4 it can; seL4's answers (the MCS kernel's scheduling contexts, or a fixed priority
  ceiling) will be weighed in the IPC ADR.
* The scheduler decision is a pure function of the thread table, which keeps it easy to translate to Lean.
* **The rule is checked by an invariant:** after every trap no runnable thread of the open domain has a higher priority
  than the running one, the running thread belongs to the open domain, and the CPU idles only if that domain has
  nothing runnable (`KernelState::invariant_holds`, also asserted after every trap in the test build).
* Domains give seL4-style isolation of *time*: a misbehaving domain cannot take more than its windows. The price is
  that unused window time is wasted, and that window lengths are fixed at boot. Neither the boot table nor the
  production image uses more than domain 0 yet; the domain API is covered by unit tests only.

## Verification impact

The policy is "highest priority first, then the longest-waiting one", over a fixed array, with integer keys only. That
is easy to extract (no recursion, no pointers) and the invariant above is a natural first theorem about the scheduler.
