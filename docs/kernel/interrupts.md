<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Interrupts and traps

The rule ([ADR-0008](../adr/0008-interrupt-discipline.md)): **the kernel is never interrupted.** Supervisor
interrupts are enabled in `sie` (timer bit 5, external bit 9), but `sstatus.SIE` is never set, so they are taken
only while a *user* thread runs. This page lists every way a trap can happen and what the kernel does.

## State that makes the rule work

| Register | Value | Set by |
|---|---|---|
| `sstatus.SIE` | 0 while in S-mode | hardware clears it on a trap; the kernel never sets it |
| `sstatus.SPIE` | 1 in a user thread's saved `sstatus` | `UMODE_INITIAL_SSTATUS` (`1 << 5`); `sret` copies it into `SIE` |
| `sscratch` | 0 in the kernel, the thread's frame address in user mode | `_start`, `trap_entry`, `restore_user_context` |
| `stvec` | address of `trap_entry` (direct mode) | `_start`, before anything else can fault |
| `sie` | bits 5 and 9 | `hal_main` |

## Every place a trap can occur

| # | When | Kind | What happens |
|---|---|---|---|
| 1 | a user thread executes `ecall` | synchronous | `trap_entry` saves the frame, Rust runs the system call, `sepc` advances by 4 |
| 2 | timer fires while a user thread runs | interrupt | the thread is preempted; the next runnable thread is chosen; the timer is re-armed |
| 3 | UART byte arrives while a user thread runs | interrupt | the HAL claims it from the PLIC and reads the byte; Rust reports it; the HAL completes the interrupt; the thread continues |
| 4 | a user thread faults (illegal instruction, page fault, misaligned access, ...) | synchronous | the thread is killed; the others continue |
| 5 | a timer or UART interrupt becomes pending **while the kernel runs** | interrupt, *not taken* | stays pending (`SIE = 0`); taken right after `sret` into user mode |
| 6 | the kernel faults: bad pointer, illegal instruction, misaligned access, stack problems | synchronous, in S-mode | `trap_entry` sees `sscratch == 0`, jumps to `_kernel_panic_hang`, which resets `sp`, prints `scause`, `sepc`, `stval`, `ra`, `t0` and stops (`hal_kernel_fault`) |
| 7 | the kernel faults during early boot, before `hal_main` | synchronous | same as 6, because `stvec` and `sscratch` are set in the first instructions of `_start` |
| 8 | the kernel calls the firmware (`sbi_set_timer`, an `ecall` from S-mode) | not a kernel trap | goes to M-mode (OpenSBI) and returns; S-mode interrupts stay masked |
| 9 | no thread can run, the HAL halts in a `wfi` loop | none | interrupts are masked on purpose: the system is stopped |

## Known windows and limits

* **The swap window in `trap_entry`.** Between `csrrw t0, sscratch, t0` and `csrrw t1, sscratch, zero`, `sscratch`
  holds the user's `t0`, not 0. A fault there would be misread as a user trap. It cannot happen as long as the
  frame being written is valid memory. With paging on that holds: the frames are in the static thread table, which
  is part of the kernel's read-write data, and the kernel map is part of every address space (HAL contract H9, H16).
* **The kernel stack has a guard page.** The 64 KiB stack has an unmapped page directly below it
  ([ADR-0010](../adr/0010-kernel-address-space-layout.md)), so an overflow is a store page fault in the kernel. It
  ends in `hal_kernel_fault` (case 6 above, which resets `sp` first) instead of corrupting memory silently. The
  test build recurses on purpose until it hits the guard (`make ktest`, kernel-fault case 15).
* **The first UART byte.** `plat_plic_init(hartid)` enables the UART interrupt for the boot hart before the first thread starts; a byte
  typed during boot is delivered at the first return to user mode.
* **A kernel fault is a bug by definition.** There is no recovery. The test build (`make ktest`) turns it into a failing
  exit status.

## How this is tested

* Case 4 and 2: unit tests (`every_exception_cause_other_than_ecall_kills`, `timer_interrupt_rotates_...`) and
  `make ktest` (illegal instruction thread, spinner preempted by the timer).
* Case 3: the smoke test types two characters and expects both echoes.
* Cases 6 and 7: `scripts/kfault-test.sh` (part of `make ktest`) boots the test flavour once for each of 15 faults the
  kernel provokes in itself with paging on (stores to code, loads from page 0 and the firmware, jumps into data, a stack
  overflow, ...) and checks the cause and the address that the trap reports. A fault *before* paging is on, right after
  `stvec` is set in `_start`, was checked by hand: it produced the register report (`scause=5`, an access fault, since
  there is no page table yet) and stopped.
