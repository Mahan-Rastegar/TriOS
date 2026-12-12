<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0001: Microkernel with capability-based access control

- **Status:** accepted
- **Date:** 2026-12-10

## Context

TriOS is a research kernel whose goal is to combine efficiency with formal verification
(README). Proof effort grows with the amount of code, so the trusted kernel must be as
small as possible. The designs the project is inspired by, seL4 and seLe4n, are
capability-based microkernels.

## Decision

TriOS is a microkernel. The kernel provides only: address-space and thread management,
scheduling, inter-process communication (IPC), interrupt delivery and capability
management. Everything else (drivers, filesystems, networking, process management,
compatibility layers) runs in user space. Access to every kernel object is mediated
by unforgeable capabilities held by threads.

## Alternatives considered

- **Monolithic kernel (Linux, BSD style):** better raw performance in simple cases, but
  the trusted code base is orders of magnitude larger and not realistically verifiable.
- **Hybrid kernel:** blurs the line of what must be trusted, which weakens any proof.
- **Exokernel / unikernel:** interesting, but does not match the stated goal of
  running existing applications through compatibility layers.
- **Access-control lists instead of capabilities:** need a global naming scheme and
  ambient authority, which complicates both the proofs and isolation arguments.

## Consequences

- Services live outside the kernel, so IPC performance matters (benchmarked in Phase 9).
- Compatibility with Linux, BSD and Redox is built in user space (Phases 7-8).
- Capability, IPC and untyped-memory semantics must be specified early (Phase 4).

## Verification impact

The small kernel is the point: every feature added to the kernel increases the proof
burden, so each addition needs a justification for why it cannot live in user space.
