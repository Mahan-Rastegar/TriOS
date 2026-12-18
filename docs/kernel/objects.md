<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Kernel objects

Every kind of thing the kernel keeps today, with its fields and the rules that must hold. There are no capabilities yet
(Phase 4), so these are plain tables owned by the kernel and not reachable from user space except through the system
calls. "Checked by" names the test or script that would fail if the rule broke.

## Thread (`sched::Thread`)

A fixed table of `MAX_THREADS` slots (16; 24 in the test flavour) in `KernelState::threads`.

| Field | Meaning | Rule |
|---|---|---|
| `frame` | saved registers (`TrapFrame`) | only `a0` and `a1` change across a system call |
| `state` | `Inactive`, `Runnable`, `Running`, `Blocked`, `Dead` | see the life cycle in [Scheduler](scheduler.md); at most one `Running` |
| `exit_status` | argument of `SYS_EXIT` | meaningful only after an exit |
| `satp` | the thread's address space, 0 for none | non-zero for every thread of the production image; handed out once after death |
| `priority` | 0 to 255, higher first | no `Runnable` thread outranks the `Running` one |
| `slice`, `slice_left` | time slice length and ticks left | `slice` at least 1 |
| `queued` | position in line | meaningful only while `Runnable`; smaller runs first within a priority |
| `block`, `wake_at` | why the thread is `Blocked`, and the tick it wakes at | `block` is `None` unless `Blocked`; a sleeper wakes at the first tick with `ticks >= wake_at` |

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

What the core reports to the HAL for printing: `PutChar`, `ThreadExited`, `ThreadKilled`, `UartInput`, `KtestDone`.
They carry data and have no effect on state.

## What is missing

Endpoints, notifications, capability slots and derivation tree, CNodes, and the root task's initial capabilities. These
are the content of Phase 4, and this page grows one section per object when they exist.
