<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Study plan

Books: **MOS** is *Modern Operating Systems* (Tanenbaum and Bos, 4th ed.);
**OSTEP** is *Operating Systems: Three Easy Pieces*. Match chapters by title if your
edition numbers them differently.

Method: read first, then write code in TriOS, then do the exercises. A chapter only counts
as done when the last two columns of [progress.md](progress.md) are filled in.

## Reading by phase

| Phase | MOS | OSTEP |
|---|---|---|
| 0 | Ch. 1 Introduction | Ch. 1-2 (Introduction), 3-4 for the process idea |
| 1 | 1.5-1.6 (OS concepts, system calls); 5.1-5.4 (I/O hardware, interrupts) | Ch. 4-8 (process, process API, limited direct execution, scheduling intro, MLFQ), 36 (I/O devices) |
| 2 | Ch. 3 Memory management | Ch. 12-24 (address spaces through VAX/VMS) |
| 3 | 2.1 Processes, 2.4 Scheduling | Ch. 4-5 again, 7-11 (scheduling) |
| 4 | 2.3 IPC; 9.5 capabilities; ch. 12 OS design | Ch. 26-27 (concurrency intro, thread API), 33 (event-based concurrency) |
| 5 | Ch. 9 Security | (external references below) |
| 6 | Ch. 4 File systems; ch. 5 Input/output | Ch. 36-46 (persistence) |
| 7 | 2.2 Threads, 2.5 classical IPC problems, ch. 10 Unix/Linux | Ch. 26-34 (concurrency) |
| 8 | Ch. 10 again; ch. 7 Virtualization | optional distributed-systems chapters |
| 9 | Ch. 8 Multiple processor systems | Ch. 10, 28-31 |

## Phase 0 reading list (start here)

1. OSTEP ch. 1-2, then ch. 4-6.
2. MOS ch. 1.
3. RISC-V Privileged ISA: CSRs, supervisor-level ISA, traps (`sstatus`, `stvec`, `scause`, `sepc`, `sscratch`, `sret`).
4. RISC-V Unprivileged ISA: the RV64I chapter, skim.
5. Heiser, *The seL4 Microkernel: an introduction* (whitepaper).
6. Elphinstone and Heiser, *From L3 to seL4: What Have We Learnt in 20 Years of L4 Microkernels?*
7. The Rust Programming Language, ch. 1-4 if Rust is not yet comfortable.

## Other references to gather

- seL4 Reference Manual; Klein et al., *seL4: Formal Verification of an OS Kernel* (SOSP 2009); Liedtke, *On µ-Kernel Construction* (SOSP 1995).
- *Functional Programming in Lean* and *Theorem Proving in Lean 4*; the Aeneas paper (ICFP 2022) and docs.
- xv6-riscv source and book; the rCore tutorial book; the RISC-V SBI specification.
- Kerrisk, *The Linux Programming Interface*; the ELF and RISC-V psABI specifications.
- Anderson and Dahlin, *Operating Systems: Principles and Practice*; Bryant and O'Hallaron, *CS:APP*.

Keep notes per chapter or paper in `study/notes/` (one file each).
