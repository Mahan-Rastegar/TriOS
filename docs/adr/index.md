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
| [0008](0008-interrupt-discipline.md) | Interrupt discipline: the kernel is never interrupted | accepted |
| [0009](0009-no-kernel-heap.md) | No kernel heap | accepted |
| [0010](0010-kernel-address-space-layout.md) | Kernel address-space layout | accepted |
| [0011](0011-untyped-memory-from-region-set.md) | Physical memory as regions, a bounded frame pool and untyped blocks | accepted |
| [0012](0012-fixed-priority-round-robin.md) | Fixed priorities with round-robin inside a priority, in static time partitions | accepted |
| [0013](0013-plan9-user-space-model.md) | Plan 9's user-space model: files, namespaces, servers and one protocol | accepted |
| [0014](0014-capability-model.md) | Capabilities: a flat table per thread and a global derivation tree | accepted |
| [0015](0015-retyping-untyped-memory.md) | Retyping untyped memory: a watermark per object, zeroed frames and reset on revoke | accepted |
| [0016](0016-ipc-priority-handling.md) | IPC and priorities: no donation, no inheritance, fixed server priorities | accepted |
| [0017](0017-capability-transfer-over-ipc.md) | Capability transfer over IPC: one capability per message, copied, with GRANT | accepted |
| [0018](0018-notifications-and-interrupt-capabilities.md) | Notifications and interrupt capabilities: signal bits, bound interrupts, mask until acknowledged | accepted |
| [0019](0019-fault-forwarding.md) | Fault forwarding: a faulting thread calls its handler; resume or end | accepted |
| [0020](0020-root-task-boot-capabilities.md) | The root task's boot capabilities: the largest untyped blocks, an interrupt control, registers as boot information | accepted |
| [0021](0021-giving-capabilities-to-boot-threads.md) | Handing capabilities to other threads: boot thread capabilities and `SYS_CAP_GIVE` | accepted |
| [0022](0022-address-spaces-page-tables-and-mapping.md) | Address spaces and page tables from untyped memory, and mapping frames | accepted |
| [0023](0023-threads-from-untyped-memory.md) | Threads from untyped memory: retype, configure, resume, and when they end | proposed |
| [0024](0024-root-task-own-address-space.md) | The root task's own address space: a boot capability for its boot space | proposed |

!!! note "About the statuses"
    ADRs 0001 to 0004 record decisions already visible in the README and the code. 0005 and 0006
    were decided by the author on 2026-12-11, and 0008, 0009 and 0010 on 2026-12-13, and 0011, 0012 and 0013
    on 2026-12-19. 0014 and 0015 came with Phase 4 and were accepted the same day. ADR-0016 was accepted the same day. ADR-0017 was accepted on 2026-12-20. ADR-0018 was accepted on 2026-12-20. ADR-0019 was accepted on 2026-12-20. ADR-0020 was accepted on 2026-12-20. ADR-0021 was accepted on 2026-12-21. ADR-0022 was accepted on 2026-12-22. ADR-0023 and ADR-0024 are proposed and wait for the author.
