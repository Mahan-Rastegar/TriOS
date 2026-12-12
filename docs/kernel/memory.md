<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Memory management

Phase 2 added physical memory management, kernel paging and per-thread address spaces. This page describes what
exists now. Decisions are in [ADR-0009](../adr/0009-no-kernel-heap.md) (no heap) and
[ADR-0010](../adr/0010-kernel-address-space-layout.md) (layout).

!!! warning "Draft"
    Written from the code. Check it against the RISC-V privileged specification (Sv39, `satp`, `sfence.vma`) and rewrite
    it in your own words as part of the study tasks.

## Boot order

```mermaid
flowchart TD
    A["head.S: a1 = DTB pointer, moved to a0"] --> B["rust_mem_init: parse DTB /memory, init frame allocator,\nreserve RAM start .. kernel end and the DTB"]
    B --> C["rust_paging_init: build kernel page table from linker symbols"]
    C --> D["HAL writes satp + sfence.vma: MMU on"]
    D --> E["PLIC / UART init (through the new map)"]
    E --> F["rust_kernel_init: one address space per thread"]
    F --> G["HAL switches to thread 0's satp, sret to U-mode"]
```

The boot log shows the steps:

```text
[kernel] memory: RAM 0x80000000..0x88000000 (128 MiB), kernel 0x80200000..0x80235000
[kernel] frames: 32201 free of 32768 (4 KiB each)
[kernel] paging: Sv39 kernel map built, root 0x80235000, 32194 frames free
[kernel] threads: 3 address spaces built, 32176 frames free
```

## Physical memory

| Piece | File | Notes |
|---|---|---|
| Device-tree reader | `dtb.rs` | bounds-checked, no allocation; returns the first `memory` node's first `reg` range, honouring `#address-cells`/`#size-cells` |
| Boot decisions | `meminit.rs` | uses the DTB when it parses and the memory is sane, otherwise falls back to 128 MiB at `0x80000000` and prints a warning |
| Frame allocator | `frames.rs` | one bit per 4 KiB frame, 32 KiB of static bitmap, up to 1 GiB; `alloc`, `free` (rejects unaligned, out-of-range and double frees), `reserve` |

Reserved at boot: from the start of RAM to the end of the kernel image (this covers OpenSBI and the kernel) and the
DTB blob itself. Any frame handed out is therefore ordinary free RAM.

## The kernel's address space

Identity mapped; permissions by region (built by `layout::build_kernel_map`):

| Region | Permissions |
|---|---|
| firmware (`0x80000000` to the kernel start) | unmapped |
| kernel text | R X |
| user-text templates (`.user.text`) | R (the code copied into each thread) |
| read-only data | R |
| data and bss | R W |
| stack guard page | **unmapped** |
| kernel stack (64 KiB) | R W |
| rest of RAM (frames, page tables, user pages) | R W, never X |
| device windows (UART, PLIC, test finisher) | R W |
| everything else, including page 0 | unmapped |

No page is both writable and executable. The section boundaries are linker symbols (`linker.lds`), and
`scripts/check-image-layout.sh` (run by `make smoke` and `make ktest`) fails the build if a section of the ELF lies
outside these regions. It exists because the linker once placed `.srodata` and `.sbss` on unmapped pages.

## User address spaces

Built by `aspace::build_user_space`. Each thread has a root table whose kernel entries are copies of the kernel root's.

```text
0x4000_0000  code   R X   private copy of .user.text (until the Phase 3 ELF loader)
0x4010_0000  data   R W   one zeroed page
0x401f_e000  (unmapped: stack guard)
0x401f_f000  stack  R W   initial sp = 0x4020_0000
```

Cost: six frames per thread (root, level-1 and level-0 tables, code, data, stack).

`satp` = `8 << 60` (Sv39) | ASID (`tid + 1`) | root PPN. On a thread switch the core returns the next thread's `satp`
in `HalAction.next_satp`; the HAL writes it (if different) and runs `sfence.vma`.

## Faults

A user-mode page fault kills the thread and the kernel reports the cause:

```text
[kernel] thread 6 killed: scause=0xd sepc=0x400002ae stval=0x40010000 (load page fault)
```

`scause` 0xc, 0xd and 0xf are instruction, load and store page faults; `stval` is the faulting address.

## Tests

| What | Where |
|---|---|
| allocator, Sv39 walker, DTB, boot decisions, kernel map, address spaces | host unit tests (`make test`) |
| boot log has the 128 MiB memory line; section layout | `make smoke`, `scripts/check-image-layout.sh` |
| address-space isolation (two threads, same addresses, different data) | `make ktest`, threads 4 and 5 |
| unmapped load, kernel load, store to code, execute from data each kill the thread with the right cause | `make ktest`, threads 6 to 9 |
| W^X, stack guard, null page and firmware faults **in the kernel** | by hand: see the Phase 2 review notes (no automated test, because a kernel fault stops the machine) |

## Not done yet

* No `mmap`-style system calls: address spaces are built at boot only (Phase 3 and later).
* Single hart, one kernel stack; no per-thread kernel stacks (not needed while the kernel is never preempted).
* No page-table frees: frames are never returned when a thread dies.
* `sstatus.SUM` is never set, so the kernel cannot dereference user pointers directly; system calls that take buffers
  will need a copy-in/copy-out helper.
