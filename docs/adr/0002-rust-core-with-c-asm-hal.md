<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0002: Rust core with a C/assembly hardware layer

- **Status:** accepted
- **Date:** 2026-12-10

## Context

The kernel needs code that no safe language can express: boot, trap entry, CSR access,
context restore. It also needs a core of logic (scheduling, capabilities, IPC) that
should be as easy to reason about as possible. The existing code already separates
these: `src/arch/riscv` and `src/plat/qemu-virt` (C and assembly) and `src/kernel` (Rust).

## Decision

- Hardware access, boot and trap entry are written in C and assembly (the *HAL*).
- Kernel logic is written in Rust (`no_std`). It is a state-transition function: the HAL
  passes in the trap cause, Rust returns a description of what to do (`HalAction`), and
  the HAL performs it. The Rust core performs no hardware effects itself.
- Data crossing the boundary has a fixed `#[repr(C)]` layout, checked at compile time on
  both sides (as done today for `TrapFrame`).

## Alternatives considered

- **Everything in Rust with inline assembly:** possible, but the verified core would then
  contain `unsafe`, which Aeneas does not translate (ADR-0003).
- **Everything in C:** the seL4 approach, but verification then needs a C semantics and
  loses Rust's memory-safety guarantees for the unproved parts.

## Consequences

- The C/assembly code is part of the trusted computing base; its assumed behaviour must
  be written down in the HAL contract (`docs/verification/hal-contract.md`).
- Adding hardware features means extending `HalAction` (data), not adding side effects
  to the Rust core.

## Verification impact

This split is what makes the core extractable. Treat it as an invariant of the design.
