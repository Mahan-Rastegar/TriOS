<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0009: No kernel heap

- **Status:** accepted (decided by the author on 2026-12-13)
- **Date:** 2026-12-12

## Context

The Rust core is meant to be verified with Lean and Aeneas ([ADR-0003](0003-verification-with-lean-and-aeneas.md)):
safe Rust, arena/index data structures, no hidden allocation. Phase 2 added a physical frame allocator, which
would make a kernel heap (`alloc`, `Box`, `Vec`) easy to add. The question is whether to add one.

## Decision

The kernel has **no heap**. Everything it owns is one of:

1. a field of a fixed-size static table (`KernelState.threads`, sized by `MAX_THREADS`), or
2. a 4 KiB frame taken from the frame allocator and used as a page table, a user page or (later) the
   backing store of a kernel object.

Sizes of the static tables are compile-time constants. Running out is an error code, never an abort.

## Alternatives considered

* **A bump or slab heap on top of the frame allocator.** Convenient (`Vec`, `Box`) but allocation can fail anywhere,
  Aeneas would have to model the allocator, and the capability design wants *user-controlled* memory instead
  (see below).
* **Heap only in non-verified code (drivers).** Drivers move to user space ([ADR-0001](0001-microkernel-and-capabilities.md)),
  so there is no such code left.

## Consequences

* `MAX_THREADS = 16` and the frame bitmap are fixed. Raising them is a constant change. (The bitmap was 32 KiB and
  covered 1 GiB of RAM when this was written. [ADR-0011](0011-untyped-memory-from-region-set.md) (accepted) gives a
  bitmap of 1 KiB for a bounded pool whatever the size of the machine, with the rest of RAM kept as untyped blocks.)
* In Phase 4 memory for kernel objects should come from untyped memory handed out as capabilities (seL4 style),
  which is the same idea without a general-purpose allocator.
* Failure paths must be written out. `build_user_space` leaks its frames on error today; that is acceptable only
  because it runs at boot, and must change before threads can be created at run time.
