<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0010: Kernel address-space layout

- **Status:** accepted (decided by the author on 2026-12-13)
- **Date:** 2026-12-12

## Context

Once paging is on, every trap runs kernel code under some `satp`. The design has to say where kernel and user memory
live, whether a trap switches page tables, and what protections the kernel gives itself.

## Decision

1. **The kernel is identity-mapped** (virtual address = physical address) in a 4 KiB-granular map of its own image
   with W^X permissions, a rest-of-RAM mapping (read/write, never executable), and an explicit list of device windows
   supplied by the platform code. Page 0, the firmware area and everything else are unmapped.
2. **Every user address space contains the kernel mappings**, supervisor-only. A thread's root table is built by
   copying the valid entries of the kernel root, so the lower-level tables are shared. A trap therefore runs on the
   thread's own `satp`, with no switch on entry or exit.
3. **User memory is the window `0x4000_0000..0x8000_0000`** (root slot 1), which the kernel map never uses.
4. **The kernel stack has an unmapped guard page** below it.
5. A context switch writes `satp` and executes a full `sfence.vma`. The ASID field is set to `tid + 1` for the day the
   flush is narrowed; it does not do anything yet.
6. **Leaf entries always have `A` and `D` set**, because QEMU (and some real cores) raise a page fault instead of
   updating them.

## Alternatives considered

* **Higher-half kernel** (e.g. at `0xFFFF_FFC0_...`). Standard for Linux; it keeps the low half for user space. It needs
  a relocation step during boot for a benefit that does not matter yet. Revisit if the user window needs more than
  1 GiB.
* **Separate kernel page table, switched on every trap** (a "trampoline" as in xv6). Isolates the kernel completely, at
  the cost of two `satp` writes per trap. The kernel is already supervisor-only, and Meltdown-style leaks are not a
  RISC-V problem the way they are on x86.
* **Sharing code pages between threads.** Saves frames (each thread copies the code today) but the copy step goes
  away with the ELF loader in Phase 3 anyway.

## Consequences

* **The kernel map must not change after boot.** The sub-tables below the root entries are shared, so changes at lower
  levels would be seen everywhere, but a *new root-level entry* would not reach address spaces that were already
  copied. Any later change to the kernel map must either respect this or copy to all roots.
* The kernel can read and write the whole of RAM, including user frames, without special handling (it never accesses
  user memory through user virtual addresses, so `sstatus.SUM` stays 0).
* A kernel bug can still corrupt user memory. Isolation of the kernel *from itself* is not provided.
* Layout constants (`USER_BASE`, `USER_DATA`, `USER_STACK_TOP`) are provisional until the ELF loader exists.
* **Known limit.** The user window starts at `0x4000_0000`, so a program linked at `0x10000`, the default for non-PIE
  statically linked riscv64 Linux executables, cannot be loaded unchanged; TriOS programs are linked into the window.
  Lifting the limit means the higher-half kernel listed under the alternatives, as a new ADR that supersedes this one.
