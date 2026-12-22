<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Boot protocol (version 0)

Normative. Decision records: ADR-0020 (accepted) and ADR-0021 (accepted). Implementation: `src/kernel/src/ffi.rs`
(`rust_kernel_init`), `src/kernel/src/notify.rs` (`give_boot_caps`), the thread table in
`src/arch/riscv/machine/hardware.c`. How the machine gets there is in [Boot and traps](../kernel/boot-and-traps.md).

This page says what the first user thread can rely on when it starts, and what the kernel does and does not do on the
user's behalf. It is the boundary between the kernel and the first user program, so changes to it are changes to the ABI.

## What exists when the first thread runs

* **Threads.** One thread for each program in the boot image, numbered from 0 in the order of the image table. Each thread
  has its own address space (built from its ELF file), a stack of four pages ending at `0x4020_0000` (the initial `sp`), and
  starts at the entry point of its ELF file in user mode. All registers other than `sp` and `pc` are 0, except for the root
  task (below). Every thread holds one capability, to itself, in slot 0 (`Thread`, all rights).
* **The root task is thread 0.** It is the only thread that holds capabilities to anything else.
* **No kernel heap.** The kernel allocates nothing after boot. Everything a user program can create comes from untyped memory
  (`SYS_UNTYPED_RETYPE`).
* **Scheduling.** Priorities, time slices and the domain schedule are set by the boot image table (ADR-0012). The kernel
  starts the best thread, not necessarily thread 0.

## The root task's capabilities

The slots are fixed. A program may rely on them without reading the registers.

| Slot | Capability | Rights |
|---|---|---|
| 0 | `Thread`: itself | all |
| 1 to 8 | `Untyped`: the eight largest blocks of free memory that nobody has taken from, largest first, equal sizes in table order; fewer slots are used if there are fewer blocks | all |
| 9 | `IrqControl`: the right to make `Irq` capabilities (`SYS_IRQ_GET`) | all |
| 10 to 13 | `Thread`: the other threads that exist, in thread order, at most four (ADR-0021) | all |

All other slots are empty. A thread has 16 slots in total.

Registers on entry: `a0` = number of `Untyped` capabilities (0 to 8), `a1` = first untyped slot (1), `a2` = interrupt control
slot (9), `a3` = first free slot (10 plus the number in `a4`), `a4` = number of `Thread` capabilities for other threads.
The size of each block can be read with `SYS_CAP_INFO` (bits 16 and up of the result).

## What the root task can do from there

| Goal | How |
|---|---|
| Make an endpoint or a notification | `SYS_UNTYPED_RETYPE` on an untyped capability (kind 4 or 5, size 2^4 bytes) |
| Give another thread authority | `SYS_CAP_MINT` or `SYS_CAP_COPY` for a weaker copy, then `SYS_CAP_GIVE` with a `Thread` capability that has `GRANT` |
| Give a driver an interrupt | `SYS_IRQ_GET`, then `SYS_CAP_GIVE`, and the driver uses `SYS_IRQ_BIND` and `SYS_IRQ_ACK` |
| Divide memory | retype an untyped capability to smaller untyped capabilities, or to frames |
| Take back what it gave away | `SYS_CAP_REVOKE` on the original capability |

The boot image of the demonstration (`make smoke`) does the first two: `init` (thread 0) makes an endpoint, mints a badged
send-only copy, gives it to `hello` (thread 1) and serves the endpoint; `hello` calls it and prints the answers.

## What is not there yet

* Starting another program. Threads can be made ([Threads](threads.md)) and address spaces built
  ([Address spaces and mapping](address-spaces.md)), but nothing can yet put code into a new address space: the root task has
  no capability to its own space. New threads can run the code of the image.
* A boot information page. The registers above carry everything the root task needs today.
* More than 16 capability slots per thread (no CNodes).

## Compatibility

Version 0 of this protocol may change in any later phase; the slot numbers and registers above are what the code of this
repository relies on. A change comes with an ADR and an update of `user/src/lib.rs` and `include/abi/trios_abi.h`.
