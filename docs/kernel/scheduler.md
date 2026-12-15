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

`Blocked` exists but nothing enters it yet. `Dead` slots are not reused yet (Phase 3).

## Policy

Round-robin. `pick_next` scans the table starting just after `current`, wrapping around,
and returns the first `Runnable` thread. `current` is examined last, so a single runnable
thread keeps the CPU. If no thread is runnable, the action carries `NO_THREAD` and the
HAL halts.

The scheduler runs when the current thread yields, when the timer fires, and when the
current thread is no longer `Running` (it died or blocked).

## Invariant

`KernelState::invariant_holds()` states what must be true after every trap:

1. At most one thread is `Running`, and if one is, it is `current`.
2. If any thread is `Runnable`, then some thread is `Running` (work conserving).

Consequently the scheduler never selects a thread that is `Dead`, `Blocked` or `Inactive`.
It is checked by unit tests, including a randomized one over 200 seeds. In Phase 5 it
becomes a Lean theorem about the extracted code.

## Interface with the HAL

`handle_trap(scause, stval)` returns a `HalAction` whose `next_thread_idx` tells the HAL
which saved frame to resume. The HAL never decides who runs.

## Faults and events

A synchronous exception in user mode (anything except `ecall`) terminates the faulting
thread and nothing else: the kernel must not be crashable by a user program. The demo thread
`user/fault.S` does this on purpose, and the smoke test requires the kill message.

The core reports what happened as an `Event` value (`PutChar`, `UartInput`, `ThreadExited`, `ThreadKilled`,
and `KtestDone` in the test build) instead of printing; `ffi.rs` turns events into console lines. This keeps the core free of
side effects.

When the last runnable thread dies, `next_thread_idx` is `NO_THREAD` and the HAL prints
`[kernel] no runnable threads, halting` and stops. A trap taken in *kernel* mode is different:
it is a kernel bug and ends in `hal_kernel_fault` (see [debugging](../dev/debugging.md)).
