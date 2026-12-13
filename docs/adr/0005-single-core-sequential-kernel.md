<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0005: Sequential kernel; multicore through a big kernel lock

- **Status:** accepted
- **Date:** 2026-12-11

## Context

Aeneas does not support concurrency, and proving a concurrent kernel is a much larger undertaking. seL4 solved the
same problem for its multicore configuration by taking one **big kernel lock** (BKL) on every kernel entry, so the
kernel itself remains a sequential program, and that is the approach TriOS follows. `head.S` lets one hart run the
kernel (the first to arrive, which is the one the firmware starts and not always hart 0) and parks the others.

## Decision

* The kernel executes **one entry at a time**. Interrupts are disabled while in S-mode (`sstatus.SIE = 0`,
  [ADR-0008](0008-interrupt-discipline.md)), so a trap is never taken inside the kernel and the kernel is non-reentrant.
* The **multicore configuration uses a big kernel lock, as seL4 does**:
  * one global lock; a hart takes it on every entry from user mode (trap, system call, interrupt) and releases it
    just before returning to user mode;
  * the lock is implemented in the HAL (atomic instructions, a fair spin lock such as a ticket or queue lock),
    taken **before** the Rust core is entered and released **after** it returns, so the Rust core never sees a lock
    and stays the sequential state machine that is verified;
  * state that is naturally per hart (the current thread, the kernel stack, `sscratch`, the timer) becomes
    per-hart data in the HAL and in `KernelState`; everything else is protected by the lock;
  * user mode runs in parallel on all harts; only kernel work is serialised.
* The **single-core build stays lock-free**: the lock is a compile-time option (`SMP`) that is off by default, and is
  implemented **when multicore is actually needed** (the roadmap currently places it in Phase 9, T9.2), not before.
  Until then the kernel stays single-core and nothing in it depends on a lock.
* Long-running kernel operations must be bounded or have explicit preemption points, because everything else waits
  while the lock is held.

## Alternatives considered

* **Fine-grained locking or lock-free structures:** better scalability, much larger proof effort, out of reach for
  the tools in use.
* **Interruptible kernel (kernel preemption):** lower latency, but introduces reentrancy into every proof.
* **One kernel instance per core (multikernel, as in Barrelfish, or seL4's clustered configuration):** avoids the
  shared lock, but changes the programming model and needs inter-core messaging inside the kernel. Possible later,
  once the BKL kernel works.

## Consequences

* Only one core does kernel work at a time. This is acceptable for a microkernel whose operations are short, and
  it is a deliberate trade of scalability for verifiability (the same trade seL4 made).
* The proofs cover the Rust core under the assumption that it runs with the lock held; the lock and the per-hart
  state are part of the HAL contract and are **not** proved by the Aeneas/Lean work. This must be stated in
  `docs/verification/claims.md` and `hal-contract.md` when SMP lands.
* Hart bring-up needs the SBI Hart State Management extension (Phase 9).

## Verification impact

The sequential model of the kernel remains valid for the code under the lock. Memory-ordering facts about the lock
itself (acquire/release semantics) sit in the HAL contract.
