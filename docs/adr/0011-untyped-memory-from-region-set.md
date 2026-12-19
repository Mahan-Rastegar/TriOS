<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0011: Physical memory as regions, a bounded frame pool and untyped blocks

- **Status:** accepted by the author on 2026-12-19 as written, including the 128 MiB fallback when there is no device
  tree (written 2026-12-15 on the author's request to scale RAM past 1 GiB the way seL4 does)
- **Date:** 2026-12-15

## Context

Until this change the kernel tracked every 4 KiB frame of RAM with one bit in a static 32 KiB bitmap. That covers
1 GiB. Past that, the boot code cut the RAM down to 1 GiB **without saying so**: on a QEMU machine with 4 GiB the log
read `RAM 0x80000000..0x180000000 (4096 MiB)` and then `frames: 261596 free of 262144`, so three quarters of the
machine were ignored and nothing in the log showed it. The device-tree reader also looked only at the first `memory`
node's first `reg` entry, and the RAM range was computed with unchecked additions.

Making the bitmap bigger does not solve this. One bit per page costs 2 MiB for 64 GiB and 8 MiB for 256 GiB, paid
by every machine whether or not it has that much RAM, it is still a fixed ceiling, and the cost grows with the
machine instead of staying constant.

seL4 avoids the problem by not tracking free memory per page at all. At boot it keeps a short list of free regions
(`init_freemem`), cuts each region into naturally aligned power-of-two blocks (`create_untypeds_for_region`: the
biggest block that fits and that the start address is aligned for, repeated) and gives those blocks to the first user
task as *untyped memory* capabilities. The kernel needs only the few frames it uses for itself. A region of any size
becomes at most about two blocks per power of two it spans, so a 64 GiB machine needs a few dozen table entries.
TriOS already intends to hand memory to user space this way (ADR-0009: "In Phase 4 memory for kernel objects should
come from untyped memory handed out as capabilities").

## Decision

1. **Free memory is a set of address ranges**, not per-page state: `RegionSet`, a sorted list of at most 32
   non-overlapping page-aligned ranges, with `insert` and `remove`.
2. **The boot plan is a pure function** (`meminit::plan`) from what the firmware says to what each page is for:
    * every RAM bank in the device tree (all `memory` nodes, all `reg` pairs; the reader keeps 8) is rounded inwards
      to whole pages and cut to what Sv39 can identity-map (below 2^38, 256 GiB);
    * the user window `0x4000_0000..0x8000_0000` is removed, because the kernel page tables must leave it empty
      (ADR-0010);
    * the firmware and the kernel are removed: everything from the start of the bank the kernel is in to the end of
      the image (as before), plus page 0, the device-tree blob, the `/memreserve/` entries and every
      `/reserved-memory` child (the reader keeps 16 reserved ranges);
    * what is left is **usable** memory. If the kernel image is not inside any bank, or there is not even 1 MiB
      for the pool, the plan fails.
3. **The frame allocator manages a bounded pool**, not all of RAM. The pool is a quarter of the usable memory,
   at least 1 MiB and at most 16 MiB (`POOL_MIN`, `POOL_MAX`), taken from the lowest usable range that is big
   enough, with its end rounded up to 2 MiB so the memory after it starts well aligned. It is therefore at most
   18 MiB, and the allocator's bitmap is fixed at 1 KiB (`MAX_FRAMES = 8192`), on any machine. `init` refuses a pool
   that does not fit instead of truncating it. The kernel takes its page tables and the pages of the demo threads
   from the pool. The bitmap's polarity is "1 = free", so the static is all zero and stays in `.bss`.
4. **Everything else is cut into untyped blocks** with seL4's algorithm (`untyped::carve`): at each step take
   `bits = min(floor_log2(remaining), trailing_zeros(start), 38)` and emit the block if `bits >= 12`. Blocks are
   stored as `(base, bits)`, 16 bytes each, in a table of 256 entries (seL4's default is 230). On a 128 MiB QEMU
   machine this gives 16 blocks, on 64 GiB 28, on 254 GiB 29.
5. **Nothing is dropped silently.** Everything the plan had to leave out is counted in `Diagnostics` and printed as
   a warning: RAM above 2^38, RAM inside the user window, device-tree ranges beyond the ones the reader keeps,
   entries that run past the end of the address space, and bytes that did not fit in the untyped table.
6. **The plan is checked a second time, independently** (`meminit::verify`), before anything uses it. A failure
   stops the boot with `KERNEL PANIC`. So does a plan error for a device tree that parsed (for example
   `KernelOutsideRam`).
7. **No device tree, or one that cannot be read:** the kernel falls back to one 128 MiB bank at `0x8000_0000`
   (QEMU `virt`'s default) and says so with a loud warning that names the reason.
8. **The kernel maps all usable memory read-write and never executable**, with large pages where it can, from the
   plan's ranges and not from "the end of the image to the end of RAM". This keeps ADR-0010's rule that the kernel map
   does not change after boot: retyping untyped memory later needs no new mapping.
9. **The untyped table is not handed to anyone yet.** Until Phase 4 it is accounted, printed (`untyped: 28 blocks,
   65515 MiB (largest 2^35 bytes)`), mapped and untouched. How blocks become capabilities, how they are retyped and
   how they are revoked are not decided here.

## Alternatives considered

* **A bigger static bitmap.** The simplest change, but 8 MiB of `.bss` for every machine to cover 256 GiB, a new
  ceiling, and boot time and image size that depend on the largest machine anyone might build.
* **A frame table sized at boot and placed in RAM** (Linux's `memblock` and `memmap`). It needs an early allocator to
  decide where the table lives, which is the problem untyped memory solves without one, and it keeps a cost per page
  forever.
* **A buddy allocator inside the kernel.** It would put the allocation policy in the kernel and keep per-order free
  lists, against the direction of ADR-0001 and ADR-0009 (user space decides how memory is used; the kernel checks
  authority). It is also a much larger state to specify and prove.
* **Keep the cap, but print it.** Honest, and the cheapest change, but it leaves the machine's RAM unused for no
  reason other than a table size.
* **Support more than 256 GiB** with a higher-half kernel and a direct map, or Sv48. A different layout (ADR-0010
  lists the higher-half kernel as an alternative to revisit). Not needed to scale from 1 GiB to hundreds of GiB.

## Consequences

* **Fixed cost.** The kernel's bookkeeping is the same size on every machine: a 1 KiB bitmap, a few `RegionSet`s
  of 32 ranges, a 4 KiB untyped table. Booted on QEMU with 128 MiB, 2, 4, 16, 64 and 254 GiB the pool was always
  4577 frames (18308 KiB), and the number of untyped blocks stayed between 16 and 29 (`make mem-scale`).
* **RAM the kernel cannot use is reported, not hidden.** RAM at or above 256 GiB (2^38), which the identity map
  cannot reach, shows as a warning with its size: on a 300 GiB machine the log says 47104 MiB are unused.
  Lifting the limit means a different kernel layout, as a new ADR superseding ADR-0010.
* **The user window costs RAM on some machines.** On a board with RAM at `0x4000_0000..0x8000_0000` that gigabyte is
  not used, and the log says so. On QEMU `virt`, whose RAM starts at `0x8000_0000`, it costs nothing.
* **Page 0 is never used**, so a frame can never have the address 0 (`KERNEL_ROOT` uses 0 as "none").
* **Frames are still never freed** when a thread dies (the open item from Phase 2 stays open).
* **The table can overflow on a very fragmented map.** Eight 16 GiB banks aligned the way real memory is (the most
  the device-tree reader keeps, 128 GiB in all) need 39 blocks. Only a map of several large ranges that begin and end
  on a 4 KiB boundary and nothing more can fill all 256 entries, as a host test shows with eight such banks; the
  bytes that do not fit are counted and printed, never lost silently. seL4 has the same kind of bound.
* **Policy constants the author may want to change.** `POOL_MIN` (1 MiB), `POOL_MAX` (16 MiB), the quarter, the 2 MiB
  rounding, the table sizes (8 RAM ranges, 16 reserved ranges, 32 region ranges, 256 blocks), and the fallback.
  The fallback guesses 128 MiB at `0x8000_0000` when there is no usable device tree, which keeps QEMU working
  when launched oddly, and which would be wrong on any other machine. The alternative is to halt with a message.
  A device tree that *parses* is never second-guessed.
* **The kernel does not touch untyped memory.** Nothing zeroes it, and the first kernel to give it to user space
  will have to (a user task must not see another's old data).

## Verification impact

The planner and the allocators are pure functions over fixed-size arrays: no `unsafe`, no global state, no
allocation. Reading the blob and printing stay in `ffi.rs`. That makes them candidates for Aeneas, and their
properties are stated as functions that return `bool`, the seeds of the Lean theorems:

* `RegionSet::invariant_holds`: sorted, non-empty, page-aligned, non-overlapping, non-adjacent.
* `meminit::verify`: usable memory lies in RAM and outside the firmware, the kernel image, page 0, the user window, the
  device tree, every reserved range and everything beyond 2^38; the pool is inside one usable range; the untyped
  blocks are naturally aligned, disjoint, in order, and cover the free memory exactly, less what the table dropped.
* `FrameAllocator::invariant_holds`: the free count equals the number of free bits, and no frame beyond the pool is
  marked free.

The host tests check the planner against an independent model: 5,000 random machines are planned and compared with a
`u128` interval oracle that shares no code with the kernel. The only bit operations in the new code are
`leading_zeros` and `trailing_zeros` in `carve`; if the Aeneas library of the day cannot translate them, they can be
replaced by a loop of at most 64 steps with the same results, and the host tests would show it.
