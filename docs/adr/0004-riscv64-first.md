<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0004: RISC-V 64 first, QEMU `virt` as reference platform

- **Status:** accepted
- **Date:** 2026-12-10

## Context

RISC-V has a small, open, well-documented privileged architecture, ideal for a research
kernel, and QEMU's `virt` machine provides a reproducible test platform. The code already
targets `rv64gc`, S-mode, with OpenSBI as the firmware (kernel loaded at 0x80200000).

## Decision

Support RISC-V 64 (`rv64gc`, Sv39 paging, S-mode under SBI) on QEMU `virt` only, until
the kernel API stabilises. Platform code lives in `src/plat/qemu-virt`.

## Alternatives considered

- **x86-64:** huge installed base, but a far more complex architecture to specify and boot.
- **AArch64:** a reasonable second target; deferred until the HAL contract is stable.

## Consequences

- Linux binary compatibility (Phase 8) only covers riscv64 binaries.
- Adding a second architecture later tests whether the HAL boundary is really clean.

## Verification impact

Architecture-specific facts (page-table format, trap semantics) enter the proofs only
through the HAL contract, which must be written per architecture.
