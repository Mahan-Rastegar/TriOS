<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0020: The root task's boot capabilities: the largest untyped blocks, an interrupt control, registers as boot information

- **Status:** accepted by the author on 2026-12-20 (written the same day with task T4.8)
- **Date:** 2026-12-20
- **Amended by:** ADR-0021 (accepted): slots 10 and up now hold `Thread` capabilities for the other boot threads, and `a3` and `a4` say where the free slots start and how many there are.
- **Amended by:** ADR-0024 (accepted): slot 14 is fixed for the root task's boot `AddressSpace` capability, and `a3`
  (the first free slot) is defined so it never points at slot 14; slots 10 to 13 are unchanged.

## Context

Every capability so far is made from another one or by the kernel at boot. Something must hold the first ones, or no
thread could ever create an endpoint, a notification or an interrupt capability. In seL4 this is the root task: the
first user thread, which receives all untyped memory and the interrupt control at boot and hands out the rest. The Plan 9
user space of ADR-0013 needs the same: `init` (P9.5) builds the first namespace and starts the servers, and for that it
needs memory to make endpoints from and interrupts to give to drivers.

The kernel already knows the free memory as a table of blocks (ADR-0011, ADR-0015) and keeps each interrupt capability
unique (ADR-0018). What is missing is the hand-over.

## Decision

1. **Thread 0 is the root task.** At boot, after the memory table is built and before the first user instruction, the
   kernel gives it capabilities in fixed slots of its own capability table (a thread has 16 slots; slot 0 is its own
   `Thread` capability):
   * slots 1 to 8: `Untyped` capabilities with all rights, for the eight largest blocks of free memory, the largest
     first (equal sizes in table order). If there are fewer than eight blocks the remaining slots stay empty.
   * slot 9: the **interrupt control** capability (`IrqControl`, kind 7) with all rights.
   * slot 10 is the first free slot.
2. **Boot information is passed in registers.** On entry the root task has `a0` = how many `Untyped` capabilities it
   was given, `a1` = the first untyped slot (1), `a2` = the interrupt control slot (9), `a3` = the first free slot (10).
   A fixed layout is also documented, so a program may ignore the registers.
3. **`SYS_IRQ_GET` (23) makes interrupt capabilities.** `a0` = slot of an interrupt control capability with `WRITE`,
   `a1` = interrupt number, `a2` = an empty slot. The new `Irq` capability is a child of the control capability. Only
   interrupts that may be handed out are allowed (1 to 31, not the console's 10). At most one `Irq` capability exists for
   each interrupt, counting copies; revoking the control capability removes all of them and so frees every interrupt.
4. **`SYS_CAP_INFO` also tells the size of untyped memory** (bits 16 and up of the result, as a power of two), because the
   root task has no other way to know how large each block it was given is.
5. **Only untouched blocks are given.** A block memory has already been taken from (by the kernel for its own use, or in a
   test) is not handed out, so a capability never gives access to memory in use.

## Alternatives considered

* **All blocks, in a larger table or a CNode.** seL4 gives every block. We have 16 slots per thread and no CNode objects
  yet, and eight blocks are already far more than a small system needs. The boot table can hold more blocks than that
  only on machines with scattered memory, and the root task can split the largest ones. Revisit when CNodes exist.
* **A boot information structure in memory (seL4's `seL4_BootInfo`).** Needs a mapped read-only page and a layout that
  grows with every field. Four registers carry everything the root task needs today. A page can be added when there is
  more to say (device regions, the command line), and the fixed slots stay as they are.
* **Create every interrupt capability at boot.** Hands the root task up to 30 capabilities it must then place, and
  makes it impossible to give an interrupt to a driver later without first finding the right slot. An interrupt control
  is a single capability, can be copied to a trusted server with fewer rights, and matches seL4's `IRQControl`.
* **A kernel-chosen first program with ambient access to everything.** Breaks the model of ADR-0014: authority would not
  be a capability.

## Consequences

* The root task can create endpoints and notifications (ADR-0016, ADR-0018) and bind interrupts, so `init` of the
  Plan 9 plan (P9.5) can start. Mapping frames and making thread objects are still missing; they are later tasks.
* The sixteen slots are a real limit: nine are taken at boot and one is the thread itself. `init` will have to pass
  capabilities on early, which is what a root task does.
* The boot test programs (the ping and pong threads) run as thread 0 and now start with these capabilities. They do not
  use them, and a1 to a3 are no longer zero on entry, which no program relied on.
* There is still no end-to-end test of a user program making a capability; the host tests cover the kernel side.
