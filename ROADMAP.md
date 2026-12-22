<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Roadmap

TriOS aims to be a capability-based, formally verified microkernel for RISC-V 64,
on which compatibility layers for POSIX, Linux, BSD and Redox applications can
later be built in user space.

Each phase ends with a working, demonstrable system, tagged in git. A phase
is complete only when its exit check passes and its documentation is written.

| Phase | Name | Outcome |
|---|---|---|
| 0 | Foundations and repo hygiene | pinned toolchain, CI, docs skeleton, design decisions recorded |
| 1 | Solid bare-metal baseline | defined syscall ABI, user faults do not crash the kernel, host and QEMU tests |
| 2 | Memory management | frame allocator, Sv39 paging, per-process address spaces |
| 3 | Processes, threads, user mode | ELF loader, real user programs, priorities, blocking |
| 4 | Capabilities and IPC | capability table, endpoints, synchronous IPC, untyped memory, fault forwarding |
| 5 | Formal verification v1 | Lean model, Aeneas extraction, first proofs (scheduler, capabilities, IPC) |
| 6 | User-space servers and drivers | init and the first namespace, `/srv`, console, pager, process server, virtio-blk, file servers, all speaking 9P2000 (ADR-0013) |
| 7 | POSIX layer | libc port, `fork`/`exec` emulation, signals, threads, shell and utilities |
| 8 | Compatibility personalities | Linux riscv64 binary compatibility, BSD and Redox source compatibility |
| 9 | Hardening, SMP, performance | benchmarks, big-kernel-lock multicore, fuzzing, publication |

Phase 5 starts in parallel with Phases 3 and 4: specify and prove each piece
while it is still small.

## Design rules that apply to every phase

1. Keep the kernel small. If something can live in user space, it does.
2. The verified Rust core is safe Rust; `unsafe` is confined to the C/assembly boundary,
   which is listed explicitly in the HAL contract.
3. No kernel heap. Kernel objects are carved out of untyped memory handed to the root task.
4. The kernel is sequential (one entry at a time); the multicore configuration uses a big kernel lock, as in seL4 (ADR-0005).
5. Every design decision gets an ADR in `docs/adr/`.
6. User space follows the Plan 9 model (ADR-0013, accepted): every resource is a file served by a user-space server over 9P2000, and every process has its own namespace, kept in user space. The kernel knows nothing about files or names.

## Current status

Phases 0 to 3 are done. Phase 4 (capabilities and IPC) has started: the capability model and table (T4.1, T4.2) and untyped retyping to frames (T4.3) are in, endpoint IPC (T4.4, ADR-0016 accepted) is in; capability transfer over IPC (T4.5, ADR-0017 accepted) is in; notifications and the IRQ capability (T4.6, ADR-0018 accepted) are in; fault forwarding (T4.7, ADR-0019 accepted) is in; the root task's boot capabilities (T4.8, ADR-0020 accepted) are in; handing capabilities to other threads (ADR-0021 accepted) and a user-space hello server called over IPC (the Phase 4 exit check, `make smoke`) are in, and the boot protocol is specified; address spaces and page tables from untyped memory and mapping frames are in (ADR-0022 accepted); threads from untyped memory are in (ADR-0023 accepted); the root task's own address-space capability is decided (ADR-0024 accepted) and its implementation is next. See `docs/` for the detailed task plan per phase.
