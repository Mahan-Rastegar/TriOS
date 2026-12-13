<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Testing

TriOS is tested at three levels. Each level catches a different class of bug.

| Level | Command | Runs on | What it covers |
|---|---|---|---|
| 1. Host unit tests | `make test` | your computer | the pure Rust logic: scheduler, syscall results, frame allocator, Sv39 page tables, DTB reader, kernel map and address spaces |
| 2. Boot smoke test | `make smoke` | QEMU | the whole stack boots and the demo threads run |
| 3. In-kernel tests | `make ktest` | QEMU | user-mode programs check the real syscall ABI, fault handling and preemption |

## 1. Host unit tests

The Rust kernel core is a state machine with no hardware access, so it compiles
and runs on the host as an ordinary Rust test binary:

```sh
make test          # cargo test --manifest-path src/kernel/Cargo.toml
```

How it works:

* `src/kernel/src/lib.rs` is `#![cfg_attr(not(test), no_std)]`: `no_std` for the
  kernel, the normal standard library under `cargo test`.
* `ffi.rs` (the C boundary) and the panic handler are compiled only for the
  target (`#[cfg(not(test))]`).
* Tests live next to the code in `#[cfg(test)] mod tests`.

Guidelines:

* Test behaviour through the same entry point the hardware uses
  (`KernelState::handle_trap`), not through internals.
* When a rule is an invariant (for example "the scheduler never picks a thread that
  is not runnable"), write it as a function that returns `bool` and call it in tests.
  Those functions are the seeds of the Lean theorems in Phase 5.
* A test that documents behaviour you plan to change should say so in a comment.

## 2. Smoke test

See [CI](ci.md). `make smoke` boots the normal kernel for a few seconds and checks the serial output
(the 128 MiB memory line, PING/PONG, the faulty thread being killed, and the echo of two typed characters). Both `make smoke` and `make ktest` first run two checks on the linked ELF: `scripts/check-image-layout.sh` fails if a section lies outside the regions the kernel page table maps, and `scripts/check-image-code.sh` fails if the image contains a floating-point instruction (the kernel does not save floating-point state, see HAL contract H17) or if integer-overflow checks are not compiled in (`overflow-checks = true` in the release profile).

`make smp-boot` (`scripts/smp-boot-test.sh`) boots the normal kernel at least 12 times with `-smp 4`. OpenSBI starts the kernel on one hart and keeps the others stopped, and which hart it picks changes from boot to boot, so the kernel has to work on any of them. A boot passes when the kernel reports the same boot hart as OpenSBI's banner, both demo threads run, and the typed characters are echoed (which proves the UART interrupt reached the hart the kernel runs on). The test also fails if every boot happened to be on hart 0, since it would then not have tested anything; it keeps booting, up to 40 times, until it has seen another hart.

## 3. In-kernel tests (`make ktest`)

Unit tests cannot show that the assembly, the trap path and the Rust core work together on real
(emulated) hardware, so a separate **test flavour** of the kernel does that. `make ktest` builds it into
`build-ktest/` (`KTEST=1`: cargo feature `ktest`, `-DKTEST`, and `user/ktest.S` instead of the demo threads):

| Thread | Program | Purpose |
|---|---|---|
| 0 | `user_ktest_check` | checks the ABI from user mode: unassigned numbers give `ERR_NOSYS`, `PUTC` and `GETTID` results, all other registers (including `a7`) survive a call, yielding works |
| 1 | `user_ktest_fault` | executes an illegal instruction and must be killed without harming the others |
| 2 | `user_ktest_spin` | never yields: the checker can only get the CPU back through timer preemption |
| 3 | `user_ktest_exit` | calls `SYS_EXIT(7)` |
| 4, 5 | `user_ktest_iso_a/b` | write different values to the *same* data and stack addresses, yield, and exit 0 only if their own value survived (99 otherwise): proves address spaces are separate |
| 6 | `user_ktest_fault_unmapped` | loads from an unmapped user address: killed with scause 0xd |
| 7 | `user_ktest_fault_kernel` | loads from kernel text: scause 0xd |
| 8 | `user_ktest_fault_wtext` | stores to its own read-execute code: scause 0xf |
| 9 | `user_ktest_fault_exec` | jumps into its non-executable data page: scause 0xc |

The checker finishes with `SYS_KTEST_DONE` (number 63, present only in this flavour). The kernel then also
verifies that exactly threads 1, 3 and 4 to 9 are dead, prints `KTEST PASS` or `KTEST FAIL: ...`, and powers QEMU off
through QEMU's `sifive_test` finisher device, so **QEMU's exit status is the verdict**. A kernel panic, a trap in
kernel mode or a broken scheduler invariant also end in a failing exit status, and a hang ends in the 20 s timeout.

To add a check: append it to `user_ktest_check` with the next check number, using `EXPECT_RESULT` or
`EXPECT_REG`; the number in `KTEST FAIL` tells you which one failed.
