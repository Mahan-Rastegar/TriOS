<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Testing

TriOS is tested at three levels. Each level catches a different class of bug.

| Level | Command | Runs on | What it covers |
|---|---|---|---|
| 1. Host unit tests | `make test` | your computer | the pure Rust logic: scheduler, syscall results, frame allocator, Sv39 page tables, DTB reader, kernel map and address spaces |
| 1b. Library tests | `make test` (same command) | your computer | the user-space libraries of the Plan 9 model: the 9P codec, the namespace and the RAM file server, and a loopback test that runs all three together |
| 2. Boot smoke test | `make smoke` | QEMU | the whole stack boots and the demo threads run |
| 3. In-kernel tests | `make ktest` | QEMU | user-mode programs check the real syscall ABI, fault handling and preemption |

## 1. Host unit tests

The Rust kernel core is a state machine with no hardware access, so it compiles
and runs on the host as an ordinary Rust test binary:

```sh
make test          # cargo test --manifest-path src/kernel/Cargo.toml (both configurations), then lib/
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

`make mem-scale` (`scripts/mem-scale-test.sh`) boots the normal kernel on machines with very different memory and checks what the kernel says about them. QEMU hands the guest its memory lazily and the kernel only touches the first 18 MiB or so, so the script can boot machines of 128 MiB, 2, 4, 16 and 64 GiB, 254 GiB (the last size that fits Sv39's identity window completely), 255 GiB and 300 GiB (RAM that does not fit and must be reported as not used) in a few seconds. Plain `-m 16G` and above fail on a small host, so the script gives QEMU a `memory-backend-ram` object with `reserve=off`. Shapes QEMU cannot produce are made by rewriting the device tree with `scripts/dtb-memory.py` (a small stand-alone reader and writer of the flattened device tree format; it needs only Python 3) and booting with `-dtb`: two banks 128 GiB apart, ranges the firmware reserves, a bank above Sv39's reach, a bank inside the user window, ten banks (the kernel keeps eight and must say so), and a tree that puts the kernel image outside RAM, which has to stop the boot with `memory plan failed: KernelOutsideRam` before any thread runs. A scenario passes when the log has the lines it expects, both demo threads ran, there is no kernel panic, and the bookkeeping is bounded: the frame pool is at most 18 MiB, the frame table at most 8192 frames, the untyped table at most 64 blocks, and `untyped memory + pool` equals the usable memory to within 1 MiB. Set `ONLY=64G` to run one scenario, `TIMEOUT=30` on a slow machine.

Everything the plan computes is also covered by host unit tests (`meminit.rs` has a test that compares the plan of 5,000 random machines with an independent interval-arithmetic model), so the QEMU run only has to show that the real firmware's device tree and the real boot path agree with them.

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
| 10 | `user_ktest_fault_below_stack` | stores below its stack page, as a stack overflow would: scause 0xf at `0x401feff0` |
| 11 | `user_ktest_fault_uart` | stores to the UART, which only the kernel may touch: scause 0xf |
| 12 | `user_ktest_fault_jump_kernel` | jumps to the kernel's first instruction: scause 0xc |
| 13 | `user_ktest_fault_noncanonical` | loads from `0x0000800000000000`, which is not an Sv39 address: scause 0xd |
| 14 | `user_ktest_fault_misaligned_amo` | `amoadd.w` on an odd address: address misaligned (the specification says cause 6, QEMU 8.2 reports 4, so the script accepts both) |
| 15 | `user_ktest_fault_csr` | writes `satp`: illegal instruction |
| 16 | `user_ktest_fault_sret` | executes `sret`: illegal instruction |
| 17 | `user_ktest_fault_ebreak` | executes `ebreak`: breakpoint (scause 3) |
| 18 | `user_ktest_fault_fp` | executes a floating-point instruction: illegal instruction, because `sstatus.FS` is off (HAL contract H17) |

The test flavour has 24 thread slots instead of 16, so that every misbehaviour gets a thread of its own.
`scripts/ktest.sh` reads the kernel's `thread N killed: scause=... stval=...` lines and checks the cause and the
address of each kill. `user_ktest_fault_fp` holds the one floating-point instruction that is allowed in an image;
`scripts/check-image-code.sh` knows it by name.
The checker finishes with `SYS_KTEST_DONE` (number 63, present only in this flavour). The kernel then also
verifies that exactly threads 1, 3 and 4 to 18 are dead (a failure names the threads that are wrong), prints `KTEST PASS` or `KTEST FAIL: ...`, and powers QEMU off
through QEMU's `sifive_test` finisher device, so **QEMU's exit status is the verdict**. A kernel panic, a trap in
kernel mode or a broken scheduler invariant also end in a failing exit status, and a hang ends in the 20 s timeout.

To add a check: append it to `user_ktest_check` with the next check number, using `EXPECT_RESULT` or
`EXPECT_REG`; the number in `KTEST FAIL` tells you which one failed. To add a misbehaving program, give it a
thread (and a bit in `KTEST_EXPECTED_DEAD_MASK` in `ffi.rs`) and a line in `scripts/ktest.sh`.

### Faults in the kernel itself (`scripts/kfault-test.sh`)

User programs cannot show that the *kernel's* protections hold: a fault in kernel mode is a bug and stops the
machine. So the test flavour has a second mode. If the kernel command line says `kfault=N` (QEMU:
`-append "kfault=3"`), `hal_main` reads it before paging is on (the device-tree blob is not mapped afterwards),
builds everything as usual, and then, in kernel mode with the kernel's own page table active, makes access number N of
a table in `src/arch/riscv/machine/hardware.c`. The trap handler compares the cause and the address with the table,
prints `KTEST KFAULT PASS case N (...)` or `FAIL`, and powers QEMU off with status 0 or 1.

| Cases | What the kernel does | Protection it checks |
|---|---|---|
| 1 to 3 | stores to its code, its read-only data, the embedded user programs | no page is writable and executable; read-only stays read-only |
| 4, 5 | stores to the first and the last word of the stack guard | the guard page is unmapped |
| 6 to 10 | loads from page 0, from the firmware at the start of RAM, from the page below the kernel, from the first address past RAM (the script runs QEMU's default 128 MiB), from a device window that is not mapped | what the kernel does not map, it cannot touch |
| 11 | loads from a non-canonical address | the MMU rejects it |
| 12 to 14 | jumps into the kernel's data, into RAM above the image, into the stack | RAM and data are never executable |
| 15 | recurses until the stack runs into the guard | an overflow is caught, and the trap handler survives it because it resets `sp` |

Addresses come from the linker symbols, so the table follows the layout. `scripts/kfault-test.sh` boots every case
(it learns the number of cases from case 1 and fails if there are fewer than 15), then asks for a case that does not
exist and expects a failure, then boots without `kfault` and expects the normal test. The whole script takes a few
seconds, and `make ktest` runs it after `scripts/ktest.sh`.

To check that the test can fail, break a protection on purpose in `layout::build_kernel_map` and boot every case.
(`scripts/kfault-test.sh` stops at the first case that fails; to list all of them, boot each case yourself with
`-append "kfault=N"`.) When the test was written, each of these changes was made alone and made exactly the cases
named stop passing, and no others:

| Change in `build_kernel_map` | Cases that fail |
|---|---|
| kernel code also writable | 1 |
| read-only data writable | 2 |
| embedded user programs (`.user_images` in rodata) writable | 3 |
| stack guard page mapped | 4, 5, 15 |
| page 0 mapped | 6 |
| firmware range (`0x80000000` up to the kernel) mapped | 7, 8 |
| one page past the end of RAM mapped | 9 |
| the device page after the UART (`0x10001000`) mapped | 10 |
| kernel data executable | 12 |
| RAM executable | 13 |
| kernel stack executable | 14 |

Case 11 checks the MMU's own rule for non-canonical addresses, which `layout.rs` cannot break. With none of the
changes all 15 cases pass.

## 1b. The user-space libraries (`lib/`)

`lib/` is a Cargo workspace of three `no_std` crates (ADR-0013): `ninep`, `ns` and `ramfs`. They run on the host like
the kernel core. What the tests promise:

* **`ninep`**: every message type round-trips; known byte sequences (hand-derived from the manual) encode and decode
  exactly; every truncation, extension and single-byte change of every message is handled without a panic; random
  bytes never panic; a wire length can never make the decoder read outside its buffer; encoding into a too-small
  buffer fails and writes nothing past it.
* **`ns`**: paths are cleaned and `..` cannot leave the root; mount orders (replace, before, after) decide who wins in a
  union; unmounting brings the old contents back; a cloned namespace is independent; full tables are errors; a long
  random sequence of mounts, binds and unmounts keeps the tables consistent.
* **`ramfs`**: each 9P operation, including permission checks, the stale-fid rule (a removed file's fid cannot see the
  slot's next file), directory reads that must land on entry boundaries, and 40,000 random messages that must never
  panic or break the table invariants.
* **`lib/ramfs/tests/loopback.rs`**: a namespace over two file servers speaking real encoded 9P: mounts, a union with a
  create target, a child namespace that cannot see what its parent can, and a measured count of messages per path
  lookup.

Mutation checks were run by hand: 21 deliberate faults across the three crates, 19 caught (one only after a test was
added for it); the two survivors are equivalent mutants (a wrapping add that cannot overflow on a 64-bit target, and a
bound that can never be zero).
