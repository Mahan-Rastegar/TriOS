<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0012: Fixed priorities with round-robin inside a priority

- **Status:** proposed (written with task T3.4; not accepted until the author says so)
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
   change them: changing a priority will need authority, which means a capability (Phase 4).
6. **No priority inheritance**, and none is needed while the kernel has no locks, no blocking in the kernel and no IPC.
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

## Consequences

* A high-priority thread that never blocks starves everyone below it. The boot table has to be written with that in
  mind, and a server must block when it has nothing to do (task T3.5 adds sleeping; IPC in Phase 4 adds waiting).
* **Priority inversion** (a low-priority thread holding something a high-priority thread waits for) cannot happen yet.
  With synchronous IPC in Phase 4 it can; seL4's answers (the MCS kernel's scheduling contexts, or a fixed priority
  ceiling) will be weighed in the IPC ADR.
* The scheduler decision is a pure function of the thread table, which keeps it easy to translate to Lean.
* **The rule is checked by an invariant:** after every trap no runnable thread has a higher priority than the running
  one (`KernelState::invariant_holds`, also asserted after every trap in the test build).

## Verification impact

The policy is "highest priority first, then the longest-waiting one", over a fixed array, with integer keys only. That
is easy to extract (no recursion, no pointers) and the invariant above is a natural first theorem about the scheduler.
