<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Kernel objects

Every kind of thing the kernel keeps today, with its fields and the rules that must hold. User space reaches these
tables only through system calls, and (from Phase 4) only through capabilities in its own table. "Checked by" names the test or script that would fail if the rule broke.

## Thread (`sched::Thread`)

A fixed table of `MAX_THREADS` slots (16; 24 in the test flavour) in `KernelState::threads`.

| Field | Meaning | Rule |
|---|---|---|
| `frame` | saved registers (`TrapFrame`) | only `a0` and `a1` change across a system call |
| `state` | `Inactive`, `Runnable`, `Running`, `Blocked`, `Dead` | see the life cycle in [Scheduler](scheduler.md); at most one `Running` |
| `exit_status` | argument of `SYS_EXIT` | meaningful only after an exit |
| `satp` | the thread's address space, 0 for none | non-zero for every thread of the production image; handed out once after death |
| `priority` | 0 to 255, higher first | no `Runnable` thread outranks the `Running` one |
| `mcp` | maximum controlled priority | `set_priority_as` refuses a priority above the caller's `mcp`; `set_mcp_as` cannot raise it above the caller's own |
| `domain` | scheduling domain (0 to 3) | only a thread of the open domain runs |
| `slice`, `slice_left` | time slice length and ticks left | `slice` at least 1 |
| `queued` | position in line | meaningful only while `Runnable`; smaller runs first within a priority |
| `block`, `wake_at` | why the thread is `Blocked` (`Sleep`, or `Send`, `Call`, `Recv` at an endpoint, `Reply` to a server), and the tick it wakes at | `block` is `None` unless `Blocked`; a sleeper wakes at the first tick with `ticks >= wake_at` |
| `fault`, `faulted`, `fault_msg` | the endpoint and badge that get the thread's faults, whether it waits for its handler, and the message the handler sees | see [Fault forwarding](../spec/faults.md) |
| `ipc_seq`, `ipc_badge`, `reply_to` | arrival number while waiting at an endpoint, the badge to deliver, and the caller this thread serves | see [Endpoint IPC](../spec/ipc.md); checked by `ipc_invariant_holds` |

Checked by `KernelState::invariant_holds` in the random-walk tests and in `make ktest`.

## Scheduler state (`sched::KernelState`)

`current` (index of the running or last-running thread), `ticks` (timer ticks since boot), and the two counters
`tail` and `head` that number the ready queues. `ticks` only grows; `tail` only grows; `head` only shrinks, so a
thread preempted by a higher priority always gets a number below every other.

## Address space (`aspace::UserSpace`)

`root` (physical address of the root table) and `satp` (Sv39 mode, ASID `tid + 1`, root PPN). Contents are the kernel
map's entries (supervisor only) plus the user pages of one ELF program and its stack. Rules: no page is writable and
executable; every user page is user-accessible and none lies outside the user window; all frames come from the pool and
are returned when the thread dies. Checked by the `aspace` tests and the `LEAK` check at run time.

## Frame (`frames::FrameAllocator`)

One bit per 4 KiB frame of the pool (at most 8192 frames, 1 = free). Rules: a frame is allocated at most once; `free`
refuses unaligned, out-of-range and double frees; the free count plus the used count equals the pool size. The
allocator manages only the kernel's pool (page tables and user frames); the rest of RAM is in the untyped table.

## Untyped block (`untyped::Untyped`) and table (`UntypedTable`)

`(base, bits)`: a block of `1 << bits` bytes whose base is a multiple of its size; at most 256 blocks, in address order,
covering exactly the usable memory outside the pool. Nothing uses them yet; in Phase 4 they become the untyped
capabilities of the root task. Checked by `meminit::verify`.

## Memory plan (`meminit::MemoryPlan`)

The result of `meminit::plan`: banks, usable ranges, the pool, the untyped blocks and `Diagnostics` for everything that
was ignored. A plan that fails `verify` stops the boot.

## ELF image (`elf::Image`)

Entry point and up to 8 segments `(vaddr, offset, filesz, memsz, r, w, x)`. Rules: pages do not overlap, `filesz` is not
larger than `memsz`, no segment is writable and executable, the entry lies in an executable segment. Produced only by
`elf::parse`, which is tested against truncations of valid files and against hostile headers.

## Events (`sched::Event`)

What the core asks the HAL side to do: print (`PutChar`, `ThreadExited`, `ThreadKilled`, `UartInput`, `KtestDone`), zero
memory, and write page tables (`InitSpace`, `LinkTable`, `UnlinkTable`, `MapPage`, `UnmapPage`).

## Capability slot and table (`caps::CapSpace`)

`MAX_THREADS * CSLOTS` slots (16 per thread), each empty or `(kind, object, rights, badge)` plus a `parent` slot index.
Rules: parents are used slots and the chain of parents ends at a root; a child has the kind and object of its parent, a
subset of its rights and an allowed badge; an empty slot has no parent; a dead thread's slots are empty. Specification:
[Capabilities](../spec/capabilities.md). Checked by `CapSpace::invariant_holds` in the random-walk tests.

## Untyped object (`untyped::UntypedObjects`)

`MAX_UT_OBJECTS` = 320 entries, each `(base, bits, watermark, used, child)`. The first entries are the boot blocks of
ADR-0011, in address order; later entries are made by splitting. Rules: a used entry is aligned to its size, within
2^12 to 2^38 bytes and inside the identity map; its watermark does not exceed its size; memory is only handed out above
the watermark. Specification: [Capabilities](../spec/capabilities.md), ADR-0015. Checked by `UntypedObjects::invariant_holds`
in the random tests.

## Endpoint (`ipc::EndpointTable`)

Up to 16 endpoints, each `(used, base)`; `base` is the address of the 2^4 bytes of untyped memory it was made from. An
endpoint capability's `object` is the index. It holds no message and no queue: waiting threads are found by scanning the
thread table for the longest `ipc_seq`. It is freed (and its waiters released) when the last capability goes.
Specification: [Endpoint IPC](../spec/ipc.md), ADR-0016.

## Notification (`notify::NotificationTable`) and interrupt table (`notify::IrqTable`)

Up to 16 notifications, each `(used, base, word)`; `word` holds the signal bits nobody has taken yet. A notification
capability's `object` is the index. `IrqTable` records, for each PLIC source 1 to 31, which notification and badge it is
bound to and whether it is masked until acknowledged. Specification: [Notifications and interrupts](../spec/notifications.md),
ADR-0018.

## Address-space records (`mapping::MapState`)

Up to 8 address spaces, 32 page tables (each with the place it is linked, if any), 128 mappings (space, address, frame,
size, access, and the capability slot that made it) and the queue of page-table writes still to be done. Rules: a mapping
has its tables linked, pages do not overlap, and every record has its capability. Specification:
[Address spaces and mapping](../spec/address-spaces.md), ADR-0022. Checked by `MapState::invariant_holds` and
`MapState::backed_by` in the random tests, which also compare the real page tables with the record.

## What is missing

CNodes if the flat table is outgrown, and a capability to a boot thread's own address space. This page grows one section per object when they exist.

## The root task's capabilities

Thread 0 receives untyped capabilities for the eight largest untouched blocks (slots 1 to 8), an `IrqControl` capability (slot 9),
`Thread` capabilities for the other boot threads (slots 10 to 13, ADR-0021) and boot information in `a0` to `a4` (`KernelState::give_boot_caps`, called from `rust_kernel_init` after the memory table is
loaded). Specification: [Boot protocol](../spec/boot-protocol.md), [Capabilities](../spec/capabilities.md), ADR-0020.
