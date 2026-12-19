<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# TriOS

TriOS is a research microkernel for RISC-V 64: capability-based, written around a
small Rust core, with the goal of proving that core correct in Lean 4 using Aeneas.

!!! warning "Status"
    Early research prototype (Phase 3 complete). Today it boots under QEMU, loads separately compiled user programs
    from ELF files, gives each its own Sv39 address space, schedules them by priority with timer preemption, and kills a
    thread that faults without harming the others. See the [roadmap](https://github.com/Mahan-Rastegar/TriOS/blob/master/ROADMAP.md)
    for what is planned.

## How these docs are organised

| Section | What it is for | Style |
|---|---|---|
| [Vision](vision/goals-and-non-goals.md) | why TriOS exists, goals, comparison with other kernels | narrative |
| [Decisions (ADRs)](adr/index.md) | one file per design decision, with alternatives | record |
| [Specification](spec/index.md) | what the kernel *promises*: ABI, capabilities, IPC | normative |
| [Kernel](kernel/index.md) | how the code is organised and why | descriptive |
| [User space](userspace/index.md) | servers, drivers, filesystems | descriptive |
| [Compatibility](compat/index.md) | POSIX, Linux, BSD, Redox layers and their status | tables |
| [Verification](verification/index.md) | what is proved, assumed and *not* claimed | precise |
| [Development](dev/building.md) | build, test, CI, debug | how-to |
| [Study](study/index.md) | reading plan and notes | personal |
| [Devlog](devlog/index.md) | dated working notes | diary |
| [Research](research/index.md) | open questions, related work, benchmarks | academic |

Rules of thumb: one document per decision, one per component, one devlog entry per
working session. Write the document before or while writing the code.
