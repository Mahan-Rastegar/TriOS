<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# HAL contract

!!! warning "Draft, Phase 2 snapshot"
    The Rust core is only as trustworthy as the assumptions below, which are about the C and assembly layer
    and the hardware. They are **not proved**. Any change to `src/arch/`, `src/plat/` or `ffi.rs` must update
    this page. Phase 5 (T5.8) turns it into the final contract.

## What the Rust core assumes about the HAL

| # | Assumption | Where it comes from |
|---|---|---|
| H1 | The core is entered only through `rust_mem_init`, `rust_paging_init` and `rust_kernel_init` (each once, in that order, before any trap) and then `rust_kernel_handle_trap` (once per user trap). The accessors `rust_get_thread_frame` and `rust_get_thread_satp` run only between those calls, never inside one. It is never entered re-entrantly or concurrently. | [ADR-0008](../adr/0008-interrupt-discipline.md): `SIE = 0` in S-mode, one hart |
| H2 | When `rust_kernel_handle_trap` runs, the register state of the thread that trapped has already been saved in `threads[current].frame`, with exactly the layout of `TrapFrame` (checked by `_Static_assert` in C; `#[repr(C)]` in Rust). | `trap_entry`, `hal_dispatch_trap` |
| H3 | `sepc` in the saved frame is the address of the trapping instruction. The core adds 4 itself for `ecall`. | RISC-V privileged spec |
| H4 | `scause` and `stval` are the values the hardware wrote for this trap. | hardware |
| H5 | For a supervisor external interrupt, `irq` is the number claimed from the PLIC (0 if none) and `irq_data` the byte read from the UART (`u64::MAX` if none). | `hal_dispatch_trap` |
| H6 | `current` indexes the thread that was running when the trap happened. | the HAL only resumes the frame the core returned last |
| H7 | `restore_user_context(frame)` resumes user mode with exactly the registers, `sepc` and `sstatus` in `frame`, and does not return. | `traps.S` |
| H8 | The HAL performs the `HalAction` it gets: switches to `next_thread_idx` (or halts when it is `NO_THREAD`), re-arms the timer if `next_timer_cmp != 0`, completes the interrupt in `ack_external_irq`, disables the PLIC sources in `irq_disable_mask` (before completing) and enables those in `irq_enable_mask` (after). | `hal_dispatch_trap` |
| H9 | `rust_get_thread_frame(i)` returns a pointer that stays valid, since the thread table is a static array. | `ffi.rs` |
| H10 | A trap taken while kernel code runs never reaches the core; it ends in `hal_kernel_fault`. | `trap_entry` (`sscratch == 0`) |
| H11 | The core's console and power functions (`plat_uart_putc`, `plat_poweroff`) only have the effect their names say. They are not used by the verified part. | `console.rs` |
| H12 | A non-null `dtb` passed to `rust_mem_init` is 4-byte aligned (otherwise the core refuses it and falls back) and points to readable memory holding the 8-byte header and, if the magic number is right, `totalsize` bytes (the core accepts 40 bytes to 2 MiB). The MMU is still off, so it is a physical address. When the tree can be read the core trusts it: every `memory` node and `reg` entry (it keeps 8), every `/memreserve/` entry and every `/reserved-memory` child (it keeps 16) are honoured, RAM the kernel cannot use is reported, and a tree that puts the kernel image outside RAM stops the boot. With no usable tree the core assumes 128 MiB of RAM at `0x80000000` (QEMU `virt`'s default) and prints a warning that says why; on a machine with less it would hand out memory that does not exist. | OpenSBI boot protocol (`a1` at entry); `dtb_slice`, `FALLBACK_REGION`, [ADR-0011](../adr/0011-untyped-memory-from-region-set.md); `make mem-scale` boots machines whose trees say otherwise |
| H13 | The `ImageLayout` that `hal_main` passes to `rust_paging_init` is built from the linker script's symbols and describes the image that is really loaded. The core checks its shape (page-aligned, ascending, guard page directly below the stack); that the symbols match the ELF is checked at build time by `scripts/check-image-layout.sh` (run by `make smoke` and `make ktest`). | `linker.lds`, `hal_main`, `ImageLayout::check` |
| H14 | `plat_mmio_regions(hartid, out)` lists every device register block the kernel touches when it runs on that hart (today the test finisher, the PLIC from its base to the claim/complete register of that hart's supervisor context, and the UART) and nothing else. The core maps exactly these, read/write and never executable; every other device address faults. | `src/plat/*/machine/hardware.c` |
| H15 | The HAL activates an address space only by writing `satp` and then executing `sfence.vma` (a full flush), as `setVSpaceRoot` does: once for the kernel map (the value `rust_paging_init` returns; 0 means failure and the HAL halts), once for the first thread, and on a thread switch when `next_satp` is non-zero and differs from the current `satp`. It executes `sfence.vma` alone when `flush_tlb` is set. | `hal_main`, `hal_dispatch_trap`, `setVSpaceRoot` |
| H16 | While the MMU is on, every frame the allocator can hand out is reachable at its physical address: the kernel map identity-maps every *usable* range of the memory plan (all the RAM the kernel may use, in however many pieces) read/write and never executable, and every user address space contains that map. The firmware and everything else below the kernel image in its bank, the device-tree blob, the ranges the tree reserves, page 0, the user window and RAM at or above 2^38 are not usable: they are never mapped as RAM and never allocated. Before the MMU is on, physical addressing gives the same result. The map is built from a plan that passed `meminit::verify`, and `build_kernel_map` refuses unaligned, empty, overlapping or out-of-reach regions on its own (`MapError::BadRegion`, `MapError::Overlap`). `IdentityMem` relies on this to read and write page tables and user frames. | [ADR-0010](../adr/0010-kernel-address-space-layout.md), [ADR-0011](../adr/0011-untyped-memory-from-region-set.md), `layout::build_kernel_map`, `meminit::plan`, `meminit::verify` |
| H17 | The kernel never uses the floating-point unit. No instruction in the kernel image (`.text`) and no user program (`scripts/check-image-code.sh` scans the user ELF files too, and refuses writable and executable segments) is a floating-point instruction, and every thread starts with `sstatus.FS` off (`UMODE_INITIAL_SSTATUS`), so there is no floating-point state to save when threads switch. The link uses `--gc-sections` because the Rust toolchain's math library contains about 5,000 such instructions that nothing calls. The test flavour has one exception, `user_ktest_fault_fp`, a user program that executes a single floating-point instruction to prove that it traps; the check knows it by name. | `scripts/check-image-code.sh` (run by `make smoke` and `make ktest`), `linker.lds`, `sched.rs`; `make ktest` thread 18 is killed with an illegal-instruction fault |
| H18 | The kernel runs on exactly one hart: the first to reach `_start`, which wins an atomic counter (`boot_lottery`), whatever id the firmware gave it. Any hart that arrives later parks in `wfi` and never runs kernel code. `hal_main(hartid, dtb)` receives the firmware's `a0` and `a1` unchanged, and everything that depends on the hart is derived from `hartid` by the platform code: the PLIC context (`plat_plic_init(hartid)`) and the PLIC window in the MMIO list. Nothing assumes hart 0. On QEMU `virt` the supervisor context of hart h is `2h + 1`. | [ADR-0005](../adr/0005-single-core-sequential-kernel.md), `head.S`, `src/plat/qemu-virt/machine/hardware.c`; `make smp-boot` boots repeatedly on 4 harts, so the firmware picks different boot harts |

## Where `unsafe` is allowed

| Place | Why | Safety argument |
|---|---|---|
| `ffi.rs`: `kernel()` | the one access path to the global `KernelState` | H1 |
| `ffi.rs`: `rust_kernel_init` | builds a slice from a C pointer and length; builds slices from the C arrays of embedded ELF images and thread specs, and from each image's bytes | the caller passes valid arrays; each image is checked to lie inside the kernel's read-only data, and its bytes are parsed by `elf::parse`, which trusts nothing |
| `ffi.rs`: `rust_mem_init`, `dtb_slice` | turns the firmware's pointer into a slice | H12; header is checked before the size is trusted |
| `ffi.rs`: `rust_paging_init`, `IdentityMem` | reads the `ImageLayout`, builds a slice from the platform's MMIO list, and does raw reads and writes of page-table frames | `hal_main` passes a valid `ImageLayout` and the static `plat_mmio_regions` array (H13, H14); frames come from the allocator, identity-mapped (H16) |
| `ffi.rs`: `frames()` | access to the global allocator | same single-hart argument as `kernel()` |
| `ffi.rs`: `rust_get_thread_frame` | returns a raw pointer into the static table | index is range-checked |
| `console.rs` | calls C functions | they are plain polling register accesses |

The verified core (`sched.rs`) contains no `unsafe`.

## Not yet covered

The capability and IPC interfaces, DMA, copying data to and from user memory (`sstatus.SUM` is never set), freeing frames and page tables, and multiple harts. Each adds assumptions in its own phase.
