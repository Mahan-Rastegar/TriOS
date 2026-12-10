# ADR-0005: Single-core, sequential kernel first

- **Status:** proposed
- **Date:** 2026-12-10

## Context

Aeneas does not support concurrency, and proving a concurrent kernel is a much larger
undertaking. seL4 uses a big kernel lock for its multicore configuration for this reason.
`head.S` already parks every hart except hart 0.

## Decision

The kernel executes one entry at a time. Interrupts are disabled while in S-mode
(`sstatus.SIE = 0`), so a trap is never taken inside the kernel and the kernel is
non-reentrant. Multicore, if added, uses a single big kernel lock (Phase 9) so that
the verified sequential model remains valid for the code under the lock.

## Alternatives considered

- **Fine-grained locking or lock-free structures:** better scalability, much larger proof
  effort, out of reach for the tools in use.
- **Interruptible kernel (kernel preemption):** lower latency, but introduces reentrancy
  into every proof. Long operations would have to be split with explicit preemption
  points instead.

## Consequences

- Long-running kernel operations must be bounded or have preemption points.
- Only one core does useful kernel work at a time once SMP exists.

## Verification impact

Allows modelling the kernel as a sequential state machine.
