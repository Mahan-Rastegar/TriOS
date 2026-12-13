<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0008: Interrupt discipline: the kernel is never interrupted

- **Status:** accepted (decided by the author on 2026-12-13)
- **Date:** 2026-12-11

## Context

[ADR-0005](0005-single-core-sequential-kernel.md) decides on a sequential, non-reentrant kernel with a big kernel lock for multicore. Phase 1 added
a timer interrupt, a PLIC external interrupt, and user-fault handling, so the rule now has to be stated
precisely and checked against the code. The Rust core is modelled as a function of one trap at a time; if a
second trap could arrive while the first is handled, that model, and the single `static mut` kernel state
behind it, would be unsound.

## Decision

1. **S-mode runs with `sstatus.SIE = 0`.** The kernel never sets it. The hardware clears it on every trap into
   S-mode, and `sret` restores it from `SPIE` only on the way back to user mode. Supervisor interrupts are
   therefore taken only while a user thread is running; while the kernel runs they stay pending.
2. **`sscratch == 0` means "kernel code is running".** `_start` sets it to 0, `trap_entry` zeroes it on entry, and
   `restore_user_context` stores the frame pointer there just before `sret`. A trap that finds `sscratch == 0` is a
   kernel fault: it is reported with a register dump and the system stops (`hal_kernel_fault`). It is a bug,
   never a path to recover from.
3. **`stvec` points to `trap_entry` from the first instruction of `_start`**, so no fault, even in early boot, can
   jump to an unrelated address.
4. **Long operations need preemption points, not interrupts.** Every kernel operation must be bounded. Today they all are
   (at most one scan of the fixed-size thread table). Later operations that are not (revoking a capability tree, for
   instance) will be split with explicit preemption points.
5. After boot, the only way to reach the Rust core is `rust_kernel_handle_trap`, called once per user trap from
   `hal_dispatch_trap`. The boot-time entry points (`rust_mem_init`, `rust_paging_init`, `rust_kernel_init`) each
   run once, before any user code, and the accessors `rust_get_thread_frame` and `rust_get_thread_satp` run only
   between those calls, never inside one. That is what justifies the single accessor `kernel()` in `ffi.rs`.

The full list of places where a trap can occur, and what happens in each, is in
[Interrupts and traps](../kernel/interrupts.md).

## Alternatives considered

* **Enable `SIE` in the kernel (preemptible kernel):** lower interrupt latency, but every kernel data structure and
  every proof would have to account for reentrancy. Rejected for now, as in ADR-0005.
* **Rely on the firmware's initial `sscratch`/`stvec`:** not guaranteed by the specification; replaced by explicit setup.

## Consequences

* Interrupt latency is bounded by the longest kernel operation, which must therefore stay short.
* Device interrupts that arrive during a system call are delayed until the return to user mode, which is acceptable
  for a kernel that is a handful of instructions per call.
* Multicore, when added, uses the big kernel lock of ADR-0005, with per-hart `sscratch` and kernel stacks.

## Verification impact

This is the premise of the model "the kernel is a state machine that handles one trap at a time". It sits in the
HAL contract (`docs/verification/hal-contract.md`) as an assumption the Lean proofs rely on and do not prove.
