<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Thread table and scheduler

Source: `src/kernel/src/sched.rs`.

## Data

The kernel has a fixed table of `MAX_THREADS` (16) threads (24 in the test build). There is no allocation: a
thread is a slot holding its saved registers (`TrapFrame`) and a `ThreadState`.

```mermaid
stateDiagram-v2
    [*] --> Inactive
    Inactive --> Runnable: init
    Runnable --> Running: scheduled
    Running --> Runnable: timer tick or yield
    Running --> Blocked: waits for an event (Phase 4)
    Blocked --> Runnable: event arrives (Phase 4)
    Running --> Dead: exit or killed
```

A thread enters `Blocked` with a reason (`BlockReason`); today the only reason is `Sleep` (`SYS_SLEEP`). IPC and
interrupt waits arrive in Phase 4. `Dead` slots are not reused yet.

## Policy

Fixed priorities with round-robin inside a priority, inside static time partitions (ADR-0012, accepted).

* **Priority** is 0 (lowest) to 255 (highest), set when the thread is created (`ThreadSpec` in the boot table) and
  fixed afterwards. The scheduler always runs a runnable thread of the highest priority present.
* **Ready queues** are not stored: each runnable thread has a number `queued`, its position in line, taken from a
  counter that grows each time a thread becomes runnable. Among the highest-priority runnable threads, the one with
  the smallest number runs. A thread that ends its slice or yields goes to the back (`enqueue_tail`); a thread
  preempted by a higher priority goes to the front (`enqueue_head`, a number below all others).
* **Time slice**: `slice` timer ticks per thread (default 1). Only timer ticks count; system calls do not. When
  the slice reaches zero the thread goes to the back and the next one runs. A thread that gets the CPU starts a fresh
  slice.
* A lone thread at the top keeps the CPU when it yields. A lower-priority thread runs only while all higher ones are
  blocked, dead or not yet created.
* **Domains** (seL4's classic time partitions): each thread has a `domain` (0 to 3), and a static schedule of up to
  8 windows `(domain, ticks)` repeats forever (`set_domain_schedule`, `set_domain`). Only threads of the open domain
  are considered; priorities and round-robin work inside it. When a window ends, the running thread goes to the front
  of its queue (the back if its slice ended on the same tick) and the next window's domain gets the CPU. By default
  there is one window for domain 0, so nothing is partitioned.
* **Maximum controlled priority** (`mcp`, default 255): `set_priority_as(caller, tid, p)` refuses `p` above the caller's
  MCP, and `set_mcp_as` cannot give out more than the caller has.
* If no thread of the open domain is runnable, the action carries `NO_THREAD` and the HAL halts until the next tick.

The scheduler runs when the current thread yields, when its slice ends, when the current thread is no longer `Running`
(it died or blocked), and when a thread of higher priority than the running one is runnable (checked at every trap).

## Sleeping

`SYS_SLEEP(n)` blocks the caller for `n` timer ticks (`n = 0` acts as a yield). The kernel counts ticks in
`KernelState::ticks`; the sleeper records `wake_at = ticks + n` (saturating, so a huge `n` cannot wrap) and its state
becomes `Blocked` with reason `Sleep`. Each timer tick advances the clock and wakes every sleeper whose time has come,
in index order, at the back of the queue of its priority. If it outranks the running thread it takes the CPU at once,
because the priority check runs at every trap.

The kernel has no idle loop of its own: with every thread sleeping the core returns `NO_THREAD` and the HAL halts. The
production image therefore always contains the `idle` program, a priority-0 thread that never blocks. It is also the
demonstration of priorities: `ping` and `pong` sleep one and two ticks between lines, and `idle` prints while they do.
The smoke test checks that all three markers appear and that PING appears about twice as often as PONG.

There is no system call to change a priority or a domain yet: that takes authority, so it comes with capabilities in Phase 4. The kernel-side rules (MCP, domain checks) already exist and are tested.

## Blocking on IPC

`SYS_SEND`, `SYS_RECV`, `SYS_CALL` and `SYS_REPLY_RECV` can block the caller (`Send`, `Recv`, `Call`, `Reply` reasons). The partner
that completes the exchange wakes it to the back of its priority's queue; the usual priority check at the end of the trap
lets a more important woken thread run at once. Priorities are never changed by IPC (ADR-0016). `SYS_WAIT` blocks the same way (reason `Wait`) until a signal, which can also come from an interrupt (ADR-0018).

## Invariant

`KernelState::invariant_holds()` states what must be true after every trap:

1. At most one thread is `Running`, and if one is, it is `current`.
2. If any thread is `Runnable`, then some thread is `Running` (work conserving).
3. No `Runnable` thread of the open domain has a higher priority than the `Running` one (strict priority).
4. The `Running` thread belongs to the open domain, and work conservation holds inside that domain.
5. The IPC state is consistent (`ipc_invariant_holds`): reply links match, waiters wait at existing endpoints.
6. Notification waiters and interrupt bindings are consistent (`notify_invariant_holds`).

Consequently the scheduler never selects a thread that is `Dead`, `Blocked` or `Inactive`.
It is checked by unit tests, including a randomized walk over ticks, yields, exits, blocking, waking and priority
changes, and after every trap in the test build. In Phase 5 it becomes a Lean theorem about the extracted code.

The scheduling experiments in the tests are small versions of the OSTEP scheduling homework: equal priorities share
the CPU exactly equally over 300 ticks, a priority-5 pair takes all of 200 ticks from priorities 1 and 0, slices of 3
and 1 ticks give a 3:1 split, and a preempted thread resumes before its peers.

## Dead threads and their memory

When a thread exits or is killed its slot stays `Dead` (slots are not reused yet) but its address space is given
back: `take_dead_space` hands out the `satp` of one dead thread whose space is not the one the hardware has
loaded, and `ffi.rs` calls `destroy_user_space` at the start of the next trap. The kernel checks that exactly
the frames the space took come back and prints `[kernel] thread N address space freed: F frames, M free`; any
difference prints `LEAK` and fails the test build.

## Interface with the HAL

`handle_trap(scause, stval)` returns a `HalAction` whose `next_thread_idx` tells the HAL
which saved frame to resume. The HAL never decides who runs.

## Faults and events

A synchronous exception in user mode (anything except `ecall`) terminates the faulting
thread and nothing else: the kernel must not be crashable by a user program. The demo program
`user/src/bin/bad.rs` does this on purpose, and the smoke test requires the kill message.

The core reports what happened as an `Event` value (`PutChar`, `UartInput`, `ThreadExited`, `ThreadKilled`,
and `KtestDone` in the test build) instead of printing; `ffi.rs` turns events into console lines. This keeps the core free of
side effects.

When the last runnable thread dies, `next_thread_idx` is `NO_THREAD` and the HAL prints
`[kernel] no runnable threads, halting` and stops. A trap taken in *kernel* mode is different:
it is a kernel bug and ends in `hal_kernel_fault` (see [debugging](../dev/debugging.md)).
