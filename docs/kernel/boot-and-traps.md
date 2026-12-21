<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Boot and trap path

!!! warning "Draft: your job is to verify it"
    This walkthrough was drafted from reading `head.S`, `traps.S`, `hardware.c` and the
    linker script (commit `59d1d17`). Nothing here has been checked on a running system.
    Task T0.8 is for **you** to go through it against the RISC-V Privileged
    Specification, correct what is wrong, and rewrite it in your own words. The
    "Check yourself" boxes list what to confirm in the spec. Remove this banner when done.

## Overview

```mermaid
flowchart TD
    A[OpenSBI, M-mode] -->|jumps to 0x80200000, a0 = hart id, a1 = DTB| B[_start in head.S]
    B --> C[hal_main in hardware.c]
    C -->|rust_mem_init, rust_paging_init, satp| M[Rust: memory map, frames, kernel page table]
    C -->|rust_kernel_init| R1[Rust: address spaces and thread table]
    C -->|restore_user_context| U[user_ping, U-mode]
    U -->|ecall or timer interrupt| T[trap_entry in traps.S]
    T -->|hal_dispatch_trap| D[C HAL]
    D -->|rust_kernel_handle_trap| R2[Rust: decide, return HalAction]
    D -->|apply HalAction, pick next frame| E[restore_user_context]
    E -->|sret| U
```

## 1. Power-on to `hal_main` (`src/arch/riscv/head.S`)

| Step | Code | What happens | Why |
|---|---|---|---|
| 1 | `amoadd.w` on `boot_lottery`, `bnez t1, 3f` | Atomically add 1 to a counter in `.data`. The hart that read 0 is the boot hart and goes on; any hart that reads another value jumps to label 3 and sleeps in `wfi` | Only one hart runs the kernel (see ADR-0005), and the firmware decides which: OpenSBI on QEMU starts hart 0 on some boots and another hart on others. The counter is in `.data` because the boot hart clears `.bss` next, and the `la` that loads its address is not relaxed because `gp` is not set yet |
| 2 | `csrw sie, zero`, `csrw sip, zero` | Disable all supervisor interrupt sources and clear pending bits | Start from a known state |
| 3 | `la gp, __global_pointer$` inside `.option norelax` | Initialise the global pointer | The linker may use `gp`-relative addressing for small data; `norelax` prevents the linker from relaxing this very instruction into a `gp`-relative one |
| 4 | loop at label 1 | Zero `.bss` from `_bss_start` to `_bss_end`, 8 bytes at a time | C and Rust assume zero-initialised statics |
| 5 | `la sp, _kernel_stack_top`; `call hal_main` | Use the 64 KiB kernel stack defined in the linker script and enter C. `a0` (this hart's id) and `a1` (OpenSBI's device-tree pointer) are still what the firmware set, so they are `hal_main(hartid, dtb)`'s two arguments | C needs a stack; the memory size comes from the DTB, and the PLIC setup depends on the hart id |

The linker script places the image at `0x80200000`, where OpenSBI jumps for an S-mode payload on QEMU `virt`.

!!! question "Check yourself"
    - Which registers does OpenSBI guarantee at entry (`a0`, `a1`)? What is in `a1`, and what does the kernel read from it? (The device tree: the RAM banks and the ranges the firmware reserves; see [memory management](memory.md).)
    - What does the `.boot.text` ordering in `linker.lds` guarantee, and why does it matter?
    - Why is "hart 0 is the boot hart" a bad assumption? (Run `make smp-boot`: with `-smp 4` the firmware starts the kernel on a different hart from boot to boot, and on some real boards hart 0 cannot run supervisor code at all.)
    - Why is `boot_lottery` in `.data` and not in `.bss`, and why is the `la` that loads its address written with `.option norelax`?

## 2. `hal_main` (`src/arch/riscv/machine/hardware.c`)

1. `stvec` was already set in `head.S` (the low two bits select the mode; `& ~0x3` gives *direct* mode: every trap goes to one address).
1a. `rust_mem_init(dtb, ...)` reads RAM from the device tree and sets up the frame allocator; `rust_paging_init` builds the kernel page table and the HAL writes `satp` ([memory management](memory.md)).
2. Prints the boot hart (`[kernel] boot hart N`) and initialises the PLIC (UART priority, enable and threshold for the S-mode context of that hart: `2N + 1` on QEMU `virt`), then sets bits 5 (STIE) and 9 (SEIE) of `sie`: supervisor timer and external interrupts may fire.
3. Calls `rust_kernel_init(user_entries, n)`: the Rust side builds one address space per entry point and records the threads in its table, loads the table of free memory, and gives thread 0 (the root task) its boot capabilities and boot information in `a0` to `a4` (`give_boot_caps`, [boot protocol](../spec/boot-protocol.md), ADR-0020, ADR-0021).
4. Asks SBI to raise a timer interrupt `TIMER_TICK_INTERVAL` ticks from now (`sbi_set_timer`).
5. Switches to thread 0's `satp` and jumps to it with `restore_user_context(rust_get_thread_frame(0))`.

!!! question "Check yourself"
    - Interrupts are enabled in `sie` but `sstatus.SIE` is never set by the kernel. Why does the timer still fire?
      (Read the rule for when S-level interrupts are taken while running in U-mode versus S-mode.)

## 3. Entering user mode (`restore_user_context` in `traps.S`)

1. Load `sepc` and `sstatus` from the frame into the CSRs. The initial `sstatus` of a thread is `1 << 5` (SPIE = 1, SPP = 0).
2. `csrw sscratch, t0`: remember the frame pointer in `sscratch` so the next trap can find it.
3. Reload all general registers from the frame (`t0` last, because it holds the frame pointer).
4. `sret`: set the privilege to SPP (user), `sepc` becomes the program counter, and `sstatus.SIE` becomes SPIE.

!!! question "Check yourself"
    - Exactly what does `sret` do to `sstatus.SIE`, `SPIE` and `SPP`? Write it as a three-line table.
    - Why is the frame pointer kept in `sscratch` rather than a fixed global?

## 4. Taking a trap (`trap_entry`)

1. `csrrw t0, sscratch, t0`: swap `t0` and `sscratch`. Now `t0` is the frame pointer and the user's `t0` is parked in `sscratch`. If `t0 == 0` the trap came from the kernel itself (we zeroed `sscratch` on entry), so jump to `_kernel_panic_hang`.
2. Save every register except `t0` into the frame at fixed offsets (the `TF_*` constants; frame size 272 bytes).
3. `csrrw t1, sscratch, zero`: fetch the user's `t0` and zero `sscratch` (marks "we are in the kernel"); store it.
4. Save `sepc` (where to resume) and `sstatus`.
5. Switch to the kernel stack and call `hal_dispatch_trap(frame, scause, stval)`.
6. Fall through into `restore_user_context` with the return value (the next thread's frame).

The offsets in `traps.S`, the C `TrapFrame` and the Rust `TrapFrame` must agree. C asserts this at compile time (`_Static_assert`); the Rust side relies on `#[repr(C)]`.

!!! question "Check yourself"
    - What do `scause` values 8 (ecall from U-mode) and `1 << 63 | 5` (supervisor timer interrupt) mean?
    - Why does a syscall resume at `sepc + 4` while a timer interrupt resumes at `sepc` unchanged? (Who adds 4, and where?)
    - What would go wrong if a trap happened while `sscratch` was 0 and the CPU was in the kernel? (That is the `_kernel_panic_hang` case.)

## 5. Dispatch (`hal_dispatch_trap`)

1. Calls into Rust: `rust_kernel_handle_trap(frame, scause, stval)` returns a `HalAction`.
2. Applies it: switch `satp` (address space) or flush the TLB, re-arm the timer, acknowledge an external interrupt.
3. Returns the frame of the thread to run next (`rust_get_thread_frame(action.next_thread_idx)`).

All seven fields of `HalAction` are used (the last two, `irq_enable_mask` and `irq_disable_mask`, are bit masks of PLIC sources to enable and disable, for interrupts bound to notifications; the HAL disables before it completes the claim and enables after): `next_thread_idx` (which frame to resume), `next_timer_cmp` (when the next tick is due), `next_satp` (the address space to switch to; the HAL writes it, followed by `sfence.vma`, only when it is non-zero and differs from the current one), `flush_tlb` (a flush without a switch) and `ack_external_irq` (the PLIC interrupt number to complete).

## 6. What the Rust side does (`src/kernel/src/sched.rs`)

| `scause` | Meaning | Action |
|---|---|---|
| 8 | `ecall` from U-mode | advance `sepc` by 4 and dispatch on `a7` (see the [system call ABI](../spec/syscall-abi.md)): `PUTC`, `YIELD` (switch to the next thread), `EXIT`, `GETTID`; any other number returns `ERR_NOSYS` in `a0` |
| `1<<63 \| 5` | supervisor timer interrupt | switch to the next thread, request the next tick |
| `1<<63 \| 9` | supervisor external interrupt (the PLIC) | the HAL has already claimed the interrupt number and, for the UART (source 10), read the byte; the core reports `UartInput(byte)`, the interrupt is completed (`ack_external_irq`) and the interrupted thread keeps running |
| other interrupt (top bit set) | not enabled by the kernel | ignored |
| any other exception | a user fault (illegal instruction, page fault, ...) | if the thread has a fault handler it is blocked and the fault is sent to the handler ([Fault forwarding](../spec/faults.md)); otherwise the faulting thread becomes `Dead` and the kernel reports `[kernel] thread N killed: scause=... sepc=... stval=...`; the other threads keep running |

## Exercise log (fill in)

- [ ] I stepped through `_start` to the first `sret` in `gdb-multiarch` (`make run` with `-s -S`, then `target remote :1234`).
- [ ] I confirmed `scause` for the first timer interrupt in gdb.
- [ ] I can explain boot to the first `[PING]` without these notes.
