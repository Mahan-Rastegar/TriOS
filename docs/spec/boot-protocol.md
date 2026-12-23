<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Boot protocol (version 0)

Normative. Decision records: ADR-0020 (accepted), ADR-0021 (accepted) and ADR-0024 (accepted). Implementation:
`src/kernel/src/ffi.rs` (`rust_kernel_init`), `src/kernel/src/notify.rs` (`give_boot_caps`), and the thread table in
`src/arch/riscv/machine/hardware.c`. How the machine gets there is in [Boot and traps](../kernel/boot-and-traps.md).

This page says what the first user thread can rely on when it starts, and what the kernel does and does not do on the
user's behalf. It is the boundary between the kernel and the first user program, so changes to it are changes to the ABI.

## What exists when the first thread runs

* **Threads.** One thread for each program in the boot image, numbered from 0 in the order of the image table. Each thread
  has its own address space (built from its ELF file), a stack of four pages ending at `0x4020_0000` (the initial `sp`), and
  starts at the entry point of its ELF file in user mode. All registers other than `sp` and `pc` are 0, except for the root
  task (below). Every boot thread holds one capability, to itself, in slot 0 (`Thread`, all rights).
* **The root task is thread 0.** At boot it is the only thread that holds capabilities to anything else.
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
| 10 to 13 | `Thread`: the other live boot threads that exist, in thread order, at most four (ADR-0021) | all |
| 14 | `AddressSpace`: root's own boot address space (ADR-0024) | `READ \| WRITE` |
| 15 | empty (it is the first empty slot `a3` only when all four thread capabilities exist; otherwise the first empty slot is one of 10 to 13) | - |

Slots 10 to 13 not holding a `Thread` capability are empty. Slot 14 is never empty at boot: it is always root's
kernel-created `AddressSpace` capability for its own boot space. A thread has 16 slots in total.

Registers on entry: `a0` = number of `Untyped` capabilities (0 to 8), `a1` = first untyped slot (1), `a2` = interrupt control
slot (9), `a4` = number of `Thread` capabilities for other boot threads (0 to 4), and `a3` = first empty slot:
`10 + a4` when `a4 < 4`, or `15` when `a4 = 4`. `a3` never points at slot 14. The size of each untyped block can be read
with `SYS_CAP_INFO` (bits 16 and up of the result).

The boot `AddressSpace` capability is authority to map into root's boot space, not ownership of the space. The space stays
kernel-owned (ADR-0024): deleting, revoking, copying or giving that capability affects only capability tables, never the
space itself, root's program or any thread running in it. The capability has `READ | WRITE` and no `GRANT`; copies can
only have the same rights or fewer. The kernel keeps the boot space's `MapState` record and its kernel-created level-1
table record independently of the capability.

Slot pressure is part of the boot layout: with four other boot threads root has only slot 15 free. To load a program it may
delete boot capabilities it does not need (unused `Untyped`, `Thread`, `IrqControl` or other boot capabilities) to free
slots first. With fewer other boot threads, slots 10 to 13 after the thread capabilities are also free.

## Root's boot address space

Root's kernel-built boot space, and its kernel-created level-1 table at `0x4000_0000`, take one of the kernel's eight
address-space records and one of its 32 table records. The ELF and stack range `0x4000_0000..=0x401F_FFFF` is reserved in
root's boot space only: `SYS_PT_MAP`, `SYS_FRAME_MAP`, `SYS_PT_UNMAP` and `SYS_FRAME_UNMAP` refuse any call overlapping
that range with `ERR_INVALID_ARG` and change nothing. Other address spaces, including retyped `AddressSpace` objects and
other boot spaces, have no such reservation.

The kernel-created boot level-1 link cannot be unlinked: an unlink naming it is refused with `ERR_INVALID_ARG` even when
the supplied address lies outside the reserved range. Root's writable mappings start at `0x4020_0000`, in a fresh level-0
table it links itself with `SYS_PT_MAP` (level 0) under that boot level-1 table. The boot ELF's level-0 table is not
recorded or exposed.

W^X applies per mapping. To load code the trusted root loader maps a frame `READ | WRITE` at `0x4020_0000` or above,
writes code or data, unmaps that writable view, executes `fence.i`, and maps the same frame `READ | EXECUTE` in a new
`AddressSpace`. The kernel does not inspect loaded code and does not issue `fence.i` on the loader's behalf;
unmapping the writable view and ordering instruction fetch after the stores are the trusted root loader's obligation
(ADR-0024).

Deleting or revoking the slot-14 capability (or letting all capabilities naming the boot space go) does not unmap root's
program or end root or another live thread running in the space. When a boot thread has died and no live thread runs in
that boot space, the kernel removes every capability naming the space in every thread's table and every `MapState` record
naming it, then returns only the frames the kernel itself took to build the space, exactly once. Frames and page tables
made from untyped memory are not returned by that cleanup; they stay with their capabilities and untyped memory. See
[Address spaces and mapping](address-spaces.md).

## What the root task can do from there

| Goal | How |
|---|---|
| Make an endpoint or a notification | `SYS_UNTYPED_RETYPE` on an untyped capability (kind 4 or 5, size 2^4 bytes) |
| Make a thread, page table or address space | `SYS_UNTYPED_RETYPE` on an untyped capability (kinds 3, 8 or 9; sizes 2^10 or 2^12 bytes) |
| Give another thread authority | `SYS_CAP_MINT` or `SYS_CAP_COPY` for a weaker copy, then `SYS_CAP_GIVE` with a `Thread` capability that has `GRANT` |
| Give a driver an interrupt | `SYS_IRQ_GET`, then `SYS_CAP_GIVE`, and the driver uses `SYS_IRQ_BIND` and `SYS_IRQ_ACK` |
| Divide memory | retype an untyped capability to smaller untyped capabilities, or to frames |
| Map into its own boot space and load code | use slot 14 with `SYS_PT_MAP` and `SYS_FRAME_MAP` from `0x4020_0000` upward; unmap the writable view, execute `fence.i`, map the frame `READ \| EXECUTE` in a new `AddressSpace`, then `SYS_THREAD_CONFIGURE` and `SYS_THREAD_RESUME` |
| Free slots for loading a program | `SYS_CAP_DELETE` on unused boot capabilities; then use the freed slots for retyped objects and an endpoint |
| Take back what it gave away | `SYS_CAP_REVOKE` on the original capability |

The boot image of the demonstration (`make smoke`) does these: `init` (thread 0) reads its boot `Untyped` capabilities
with `SYS_CAP_INFO`, picks a suitable block, deletes unused boot capabilities, and finds the freed slots dynamically for
the loader objects. It uses slot 14 to link a fresh level-0 table at `0x4020_0000`, map and write a frame there, unmap
the writable view and its table, execute `fence.i`, map the same frame read-execute in a new `AddressSpace`, and start a
retyped thread there. It then makes an endpoint in a free slot, mints a badged send-only copy into a dynamically chosen
empty slot, gives it to `hello` (thread 1) and serves the endpoint. The loaded thread prints its marker and exits;
`hello` calls the endpoint and receives the server's answer.

## What is not there yet

* Mapping capabilities for the other boot threads' own address spaces. Only root's own boot space has a capability and a
  `MapState` record (ADR-0024 point 8); the other boot spaces remain kernel-owned without a mapping capability.
* A boot information page. The registers above carry everything the root task needs today.
* More than 16 capability slots per thread (no CNodes); root must delete unused boot capabilities to make room.
* Stopping or reconfiguring a started thread, setting its priority or reading/writing its registers; see [Threads](threads.md).

## Compatibility

Version 0 of this protocol may change in any later phase; the slot numbers and registers above are what the code of this
repository relies on. A change comes with an ADR and an update of `user/src/lib.rs` and `include/abi/trios_abi.h`.
