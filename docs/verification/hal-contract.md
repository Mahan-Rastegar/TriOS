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
| H8 | The HAL performs the `HalAction` it gets: switches to `next_thread_idx` (or halts when it is `NO_THREAD`), re-arms the timer if `next_timer_cmp != 0`, completes the interrupt in `ack_external_irq`. | `hal_dispatch_trap` |
| H9 | `rust_get_thread_frame(i)` returns a pointer that stays valid, since the thread table is a static array. | `ffi.rs` |
| H10 | A trap taken while kernel code runs never reaches the core; it ends in `hal_kernel_fault`. | `trap_entry` (`sscratch == 0`) |
| H11 | The core's console and power functions (`plat_uart_putc`, `plat_poweroff`) only have the effect their names say. They are not used by the verified part. | `console.rs` |

## Where `unsafe` is allowed

| Place | Why | Safety argument |
|---|---|---|
| `ffi.rs`: `kernel()` | the one access path to the global `KernelState` | H1 |
| `ffi.rs`: `rust_kernel_init` | builds a slice from a C pointer and length; reads the user-text section of the image | the caller passes a valid array (`user_entries`); the section is inside the image, mapped R |
| `ffi.rs`: `rust_mem_init`, `dtb_slice` | turns the firmware's pointer into a slice | H12; header is checked before the size is trusted |
| `ffi.rs`: `rust_paging_init`, `IdentityMem` | raw reads and writes of page-table frames | frames come from the allocator, identity-mapped (H16) |
| `ffi.rs`: `frames()` | access to the global allocator | same single-hart argument as `kernel()` |
| `ffi.rs`: `rust_get_thread_frame` | returns a raw pointer into the static table | index is range-checked |
| `console.rs` | calls C functions | they are plain polling register accesses |

The verified core (`sched.rs`) contains no `unsafe`.

## Not yet covered

The capability and IPC interfaces, DMA, copying data to and from user memory (`sstatus.SUM` is never set), freeing frames and page tables, and multiple harts. Each adds assumptions in its own phase.
