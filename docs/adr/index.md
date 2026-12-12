<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Architecture decision records

One file per significant design decision. Copy [the template](0000-template.md),
number it with the next free number, and never rewrite history: to change a
decision, write a new ADR and mark the old one *superseded*.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-microkernel-and-capabilities.md) | Microkernel with capability-based access control | accepted |
| [0002](0002-rust-core-with-c-asm-hal.md) | Rust core with a C/assembly hardware layer | accepted |
| [0003](0003-verification-with-lean-and-aeneas.md) | Verification with Lean 4 and Aeneas, safe-Rust core | accepted |
| [0004](0004-riscv64-first.md) | RISC-V 64 first, QEMU `virt` as reference platform | accepted |
| [0005](0005-single-core-sequential-kernel.md) | Sequential kernel; multicore through a big kernel lock | accepted |
| [0006](0006-licensing.md) | Licensing: GPL-3.0 for everything | accepted |
| [0007](0007-syscall-result-convention.md) | System call result convention: error in a0, value in a1 | accepted |
| [0008](0008-interrupt-discipline.md) | Interrupt discipline: the kernel is never interrupted | proposed |
| [0009](0009-no-kernel-heap.md) | No kernel heap | proposed |
| [0010](0010-kernel-address-space-layout.md) | Kernel address-space layout | proposed |

!!! note "About the statuses"
    ADRs 0001 to 0004 record decisions already visible in the README and the code. 0005 and 0006
    were decided by the author on 2026-12-11. 0008, 0009 and 0010 are proposals: decide, then change their status line.
