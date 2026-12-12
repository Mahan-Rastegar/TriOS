<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0003: Verification with Lean 4 and Aeneas, safe-Rust core

- **Status:** accepted
- **Date:** 2026-12-10

## Context

The README states that formal verification is developed in Lean 4, with Aeneas
translating supported Rust into Lean. Aeneas translates *safe* Rust into a pure
functional model; at the time of the research behind this plan it did not handle
`unsafe` code or concurrency. Its feature support changes quickly and must be
re-checked before each phase.

## Decision

- The verified kernel core is written in safe Rust only. `unsafe` is confined to the
  FFI boundary and listed in the HAL contract.
- Kernel data structures use fixed-size arrays and indices instead of pointers,
  `Box`, `Rc` or a heap.
- The core avoids features Aeneas cannot translate; each phase's code is run through
  Charon/Aeneas early to find out.
- Specifications are written in Lean first (abstract state, transitions, invariants);
  proofs relate the extracted code to them.

## Alternatives considered

- **Verus (verification inside Rust):** used by the Atmosphere kernel; attractive, but a
  different proof workflow and Lean is the project's stated direction.
- **Isabelle/HOL on C (seL4 approach):** proven, but needs C semantics and a very large
  proof effort.
- **Coq/CertiKOS-style:** strong results, but a different ecosystem again.
- **Testing only:** cannot meet the project goal.

## Consequences

- Design choices (no heap, index-based queues, sequential kernel) follow from the tool's limits.
- A pinned Charon/Aeneas version is needed (Phase 5); it may require a nightly Rust, kept in a
  separate toolchain file from the stable one that builds the kernel.

## Verification impact

This ADR *is* the verification policy. Every later ADR must state its impact on it.
