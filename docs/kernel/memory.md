<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Memory management

Phase 2 added physical memory management, kernel paging and per-thread address spaces. This page describes what
exists now. Decisions are in [ADR-0009](../adr/0009-no-kernel-heap.md) (no heap),
[ADR-0010](../adr/0010-kernel-address-space-layout.md) (layout) and
[ADR-0011](../adr/0011-untyped-memory-from-region-set.md) (how RAM is described, so that it scales; *proposed*).

!!! warning "Draft"
    Written from the code. Check it against the RISC-V privileged specification (Sv39, `satp`, `sfence.vma`) and rewrite
    it in your own words as part of the study tasks.

## Boot order

```mermaid
flowchart TD
    A["head.S: a1 = DTB pointer, moved to a0"] --> B["rust_mem_init: read the DTB, plan the memory\n(banks, usable, pool, untyped), check the plan,\nset up the frame pool"]
    B --> C["rust_paging_init: build the kernel page table from\nthe linker symbols and the plan's usable ranges"]
    C --> D["HAL writes satp + sfence.vma: MMU on"]
    D --> E["PLIC / UART init (through the new map)"]
    E --> F["rust_kernel_init: one address space per thread"]
    F --> G["HAL switches to thread 0's satp, sret to U-mode"]
```

The boot log shows the steps. This is the default QEMU machine (128 MiB):

```text
[kernel] boot hart 0
[kernel] memory: RAM 0x80000000..0x88000000 (128 MiB), kernel 0x80200000..0x8021f000
[kernel] memory: reserved by the device tree 0x80000000..0x80040000
[kernel] memory: reserved by the device tree 0x80040000..0x80060000
[kernel] memory: 125 MiB usable in 2 range(s), pool 0x8021f000..0x81400000 (18308 KiB)
[kernel] untyped: 16 blocks, 107 MiB (largest 2^25 bytes)
[kernel] frames: 4577 free of 4577 (4 KiB each)
[kernel] paging: Sv39 kernel map built, root 0x8021f000, 4569 frames free
[kernel] threads: 3 address spaces built, 4551 frames free
```

On a bigger machine only the numbers change. With `-m 64G`: `RAM 0x80000000..0x1080000000 (65536 MiB)`, the same pool
(`18308 KiB`, `4577` frames), and `untyped: 28 blocks, 65515 MiB (largest 2^35 bytes)`. The kernel's own bookkeeping
does not grow with RAM (see below).

## Physical memory

Free memory is described as address ranges, not as one bit per frame, the way seL4 starts up
(`init_freemem` and `create_untypeds`). `meminit::plan` is a pure function that turns what the firmware says into
what each page is for:

1. **Banks.** Every `memory` node of the device tree and every `(address, size)` pair in its `reg` is a bank (the
   reader keeps 8). A bank is rounded inwards to whole pages, cut to what Sv39 can identity-map (physical addresses
   below 2^38, 256 GiB), and stripped of the user window `0x4000_0000..0x8000_0000`.
2. **Firmware and kernel.** In the bank that holds the kernel image, everything from the start of the bank to the end
   of the image is taken out: OpenSBI, then the kernel. The plan fails if the image is in no bank.
3. **Reserved.** Page 0, the device-tree blob, the `/memreserve/` entries and every child of `/reserved-memory` are
   taken out (rounded *outwards*: a partly reserved page is reserved). On QEMU, OpenSBI adds two such children.
   What is left is **usable** memory.
4. **Pool.** The kernel's own frames (page tables, the pages of the demo threads) come from a *pool*: a quarter of the
   usable memory, at least 1 MiB and at most 16 MiB, from the lowest usable range that is big enough (the biggest one if none is), with its end
   rounded up to 2 MiB. So the pool is at most 18 MiB and the allocator needs a 1 KiB bitmap on every machine.
5. **Untyped blocks.** The rest is cut into naturally aligned power-of-two blocks (4 KiB to 256 GiB) with seL4's
   algorithm: starting at the lowest address, take the biggest block that fits in what is left *and* that the
   current address is aligned for, then move on. Nothing touches this memory yet. In Phase 4 the table becomes the
   untyped capabilities of the root task.
6. **Check.** `meminit::verify` re-checks the plan independently (usable memory is RAM and clear of everything it
   must not touch, the pool is inside it, the blocks are aligned, ordered and cover the free memory). A failure
   stops the boot.

On the default machine, step 5 works on two ranges. The blob of the device tree sits at `0x87e00000`, two pages
long, so the free memory is `0x81400000..0x87e00000` and `0x87e02000..0x88000000`. The first range becomes:

| Block | Size | Why this size |
|---|---|---|
| `0x81400000` | 4 MiB | the address is a multiple of 4 MiB and no more |
| `0x81800000` | 8 MiB | now a multiple of 8 MiB |
| `0x82000000` | 32 MiB | a multiple of 32 MiB, and more than 32 MiB is left |
| `0x84000000` | 32 MiB | a multiple of 64 MiB, but only 62 MiB is left |
| `0x86000000` | 16 MiB | 30 MiB is left |
| `0x87000000` | 8 MiB | 14 MiB is left |
| `0x87800000` | 4 MiB | 6 MiB is left |
| `0x87c00000` | 2 MiB | exactly what is left |

The second range (2040 KiB, starting at a multiple of only 8 KiB) gives eight more blocks, from 8 KiB at
`0x87e02000` up to 1 MiB at `0x87f00000`. That is 16 blocks for 107 MiB. The blocks grow while the address gets more
aligned and shrink towards the end of the range, so a range costs at most about two blocks per power of two it
spans, whatever its size: 28 blocks for 64 GiB, 29 for 254 GiB.

| Piece | File | Notes |
|---|---|---|
| Device-tree reader | `dtb.rs` | bounds-checked, no allocation; returns all RAM ranges (8 kept) and all reserved ranges (16 kept), counting the ones it had no room for; honours `#address-cells`/`#size-cells` |
| Range sets | `regions.rs` | up to 32 sorted, non-overlapping, page-aligned ranges, with `insert` and `remove`; the rounding helpers that cannot overflow |
| Boot plan | `meminit.rs` | `plan` and `verify` (pure functions); the fallback when there is no usable tree; `Diagnostics` for everything that was ignored |
| Untyped blocks | `untyped.rs` | `carve` and a table of 256 `(base, bits)` entries |
| Frame allocator | `frames.rs` | manages the pool only: one bit per 4 KiB frame (1 = free, so the static is all zeros and lives in `.bss`), at most 8192 frames; `alloc`, `free` (rejects unaligned, out-of-range and double frees), `reserve`; refuses a pool that is too big instead of cutting it |

### What is reported, and what stops the boot

Nothing the firmware says is dropped silently. Each of these prints a `[kernel] warning:` line with the size:

| Warning | Meaning |
|---|---|
| `no device tree, assuming 128 MiB of RAM at 0x80000000` (or `bad device tree (reason), ...`) | `a1` was 0, misaligned or not a tree; the kernel guesses QEMU's default |
| `N RAM range(s) in the device tree beyond the first 8 are ignored` | more banks than the reader keeps |
| `N reserved range(s) in the device tree beyond the first 16 are ignored; memory they cover may be in use` | same for reserved ranges |
| `N RAM entr(ies) in the device tree are unusable` | an entry runs past the end of the address space or holds no whole page |
| `N reserved entr(ies) run past the end of the address space; ...` | taken to reserve everything above their start |
| `N MiB of RAM at or above 0x4000000000 cannot be identity-mapped and is not used` | RAM beyond 256 GiB (a 300 GiB machine loses 47104 MiB) |
| `N MiB of RAM inside the user window ... is not used` | RAM at `0x4000_0000..0x8000_0000` |
| `N KiB of free memory did not fit the untyped table and is not used` | more than 256 blocks were needed |

These stop the boot with a `KERNEL PANIC` banner: a tree that puts the kernel image outside every RAM bank
(`memory plan failed: KernelOutsideRam`), less than 1 MiB for the pool (`NoMemory`), a plan that fails `verify`
(`memory plan check failed: ...`) and a pool that does not fit the frame table.

## The kernel's address space

Identity mapped; permissions by region (built by `layout::build_kernel_map`):

| Region | Permissions |
|---|---|
| firmware (start of the kernel's RAM bank to the kernel start) | unmapped |
| kernel text | R X |
| read-only data | R |
| data and bss | R W |
| stack guard page | **unmapped** |
| kernel stack (64 KiB) | R W |
| usable RAM (the frame pool and the untyped blocks, in however many ranges) | R W, never X; 1 GiB, 2 MiB or 4 KiB pages, the largest that fit |
| device windows (UART, PLIC, test finisher) | R W |
| device-tree blob, reserved ranges, page 0, the user window, RAM beyond 256 GiB | unmapped |

No page is both writable and executable. The section boundaries are linker symbols (`linker.lds`), and
`scripts/check-image-layout.sh` (run by `make smoke` and `make ktest`) fails the build if a section of the ELF lies
outside these regions. It exists because the linker once placed `.srodata` and `.sbss` on unmapped pages.
`build_kernel_map` also checks its arguments before it maps anything: unaligned, empty or overlapping regions,
regions beyond 2^38 and regions that touch the user window are refused (`MapError::BadRegion`, `MapError::Overlap`).

Large pages keep the map small: a host test maps the RAM of a 64 GiB machine with at most ten page-table frames.

## How an address is translated (Sv39)

A virtual address has three 9-bit indices and a 12-bit offset. The MMU starts at the root table named by `satp`,
indexes it with `VPN[2]`, follows the entry to a level-1 table, indexes that with `VPN[1]`, and so on:

```mermaid
flowchart LR
    S["satp.PPN\nroot table (level 2)"] -->|"entry VPN[2]"| L1["level-1 table"]
    L1 -->|"entry VPN[1]"| L0["level-0 table"]
    L0 -->|"entry VPN[0]"| F["4 KiB frame\n+ offset (bits 11..0)"]
```

An entry that is a *leaf* ends the walk early: at level 2 it maps a 1 GiB page, at level 1 a 2 MiB page. The kernel
uses that for RAM; user pages are always 4 KiB.

The three pages of a thread, and the first kernel page, split like this:

| Address | What | `VPN[2]` | `VPN[1]` | `VPN[0]` |
|---|---|---|---|---|
| `0x4000_0000` | user code | 1 | 0 | 0 |
| `0x4010_0000` | user data | 1 | 0 | 256 |
| `0x401f_f000` | user stack page | 1 | 0 | 511 |
| `0x8020_0000` | start of the kernel image | 2 | 1 | 0 |

All three user pages share root entry 1 (the user window) and level-1 entry 0, which covers `0x4000_0000..0x4020_0000`.
That is why a thread costs one level-1 and one level-0 table, six frames with the root and the three pages.

!!! question "Check yourself"
    - Compute `VPN[2..0]` for `0x4010_0000` by hand: shift right by 30, 21 and 12 and keep 9 bits each time.
    - Why is root entry 1 the *only* one that differs between two threads' root tables? (Read `aspace::build_user_space`
      and ADR-0010 item 2.)
    - What does the HAL write on a thread switch, and why does it execute `sfence.vma` afterwards?

## User address spaces

Built by `aspace::build_user_space_elf` from an ELF file ([ELF loading](elf-loading.md)). Each thread has a root
table whose kernel entries are copies of the kernel root's.

```text
0x4000_0000  text    R X   from the ELF file (user/user.ld)
             rodata  R     its own page
0x4010_0000  data+bss R W  from the ELF file
0x401f_b000  (unmapped: stack guard)
0x401f_c000  stack  R W   four pages, initial sp = 0x4020_0000
```

Cost: three table frames (root, level 1, level 0), one frame per page the program occupies, and four stack frames.
The `bad` demo program (one page of code) takes 8; the boot log prints the figure when a thread's space is freed. When a
thread dies, a later trap gives all of these frames back (`destroy_user_space`).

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
| allocator, range sets, untyped blocks, Sv39 walker, DTB reader, the memory plan (including 5,000 random machines against an independent model), kernel map, address spaces | host unit tests (`make test`) |
| boot log has the memory line; section layout | `make smoke`, `scripts/check-image-layout.sh` |
| 128 MiB to 300 GiB of RAM, several banks, reserved ranges, RAM out of reach, RAM in the user window, a tree that puts the kernel outside RAM, all on the real kernel | `make mem-scale` (`scripts/mem-scale-test.sh`, `scripts/dtb-memory.py`) |
| address-space isolation (two threads, same addresses, different data) | `make ktest`, threads 4 and 5 |
| user programs that load from unmapped memory or the kernel, store to code, to the UART or below the stack, jump to data or to the kernel, use a non-canonical address, a misaligned AMO, `csr satp`, `sret`, `ebreak` or a floating-point instruction each get killed with the right cause and address | `make ktest`, threads 6 to 18 |
| W^X, the stack guard, page 0, the firmware and device ranges, and an overflow of the kernel stack, **in the kernel** | `make ktest`, `scripts/kfault-test.sh`: one boot per fault, 15 in all |

## Not done yet

* No `mmap`-style system calls: address spaces are built at boot only (Phase 3 and later).
* The untyped table is not handed to anyone: no capabilities exist yet (Phase 4), and nothing zeroes or retypes that memory.
* Single hart, one kernel stack; no per-thread kernel stacks (not needed while the kernel is never preempted).
* No page-table frees: frames are never returned when a thread dies.
* RAM at or above 256 GiB is not used (the kernel identity-maps all it uses, and Sv39 reaches 2^38 bytes with that).
* `sstatus.SUM` is never set, so the kernel cannot dereference user pointers directly; system calls that take buffers
  will need a copy-in/copy-out helper.
