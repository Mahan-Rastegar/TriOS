<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Continuous integration

Two GitHub Actions workflows live in `.github/workflows/`:

| Workflow | File | Runs on | Does |
|---|---|---|---|
| Documentation | `docs.yml` | push to `master`/`main` | builds the Zensical site and deploys it to GitHub Pages |
| CI | `ci.yml` | push, pull request, manual | builds and boots the kernel |

## What `ci.yml` checks

1. **Toolchain**: installs the RISC-V cross compiler and QEMU with `apt`, and
   the pinned Rust from `rust-toolchain.toml`. Versions are printed in the log.
2. **`make test`**: the host unit tests of the Rust core and of the user-space libraries under `lib/` (see [testing](testing.md)). Blocking.
3. **`make fmt-check`**: `cargo fmt --check` on the Rust core, the user crate and `lib/`. Blocking.
4. **`make license-check`**: `scripts/check-spdx.sh` fails if a tracked file lacks its `SPDX-License-Identifier: GPL-3.0-or-later` line ([ADR-0006](../adr/0006-licensing.md)). Blocking.
5. **`make clippy`**: Clippy on the Rust core, `lib/` and the user crate with `-D warnings`. Blocking.
6. **`make`**: builds `build/kernel.elf` (assembly, C HAL, Rust static
   library, link).
7. **`make smoke`** (after the two image checks, `check-image-layout.sh` and `check-image-code.sh`): runs `scripts/smoke-test.sh`, which boots the kernel in
   QEMU for 8 seconds and passes only if `[PING]` and `[PONG]` each appear at
   least twice, the kernel reports killing the deliberately faulty third demo thread
   (`thread 2 killed: scause=0x2`), the kernel reports the two characters the script types
   into the serial console three seconds after boot (`[uart] rx 'H'`, which exercises the PLIC and the
   UART interrupt), and no `KERNEL PANIC` banner is printed.

8. **`make ktest`**: builds the separate test flavour of the kernel and runs it under QEMU (see
   [testing](testing.md)): user programs that misbehave in fourteen ways, then one boot for each of fifteen faults
   the kernel provokes in itself. The verdict is QEMU's exit status. Blocking.

9. **`make smp-boot`**: boots the normal kernel repeatedly on a 4-hart QEMU machine and requires every boot to
   work, whichever hart the firmware starts it on (see [testing](testing.md)). About one minute. Blocking.

10. **`make mem-scale`**: boots the normal kernel on machines with 128 MiB up to 300 GiB of RAM and on machines
    with unusual memory maps (several banks, ranges the firmware reserves, RAM beyond what Sv39 reaches), and
    requires the memory bookkeeping to stay the same size and every ignored byte to be reported (see
    [testing](testing.md) and [ADR-0011](../adr/0011-untyped-memory-from-region-set.md)). About ten seconds. Blocking.

## Running the same checks locally

```sh
make fmt-check license-check clippy
make smoke          # builds first
make ktest          # in-kernel tests
make smp-boot       # repeated boots on 4 harts, about a minute
make mem-scale      # 128 MiB to 300 GiB of RAM and odd memory maps, about ten seconds
TIMEOUT=15 MIN_COUNT=5 scripts/smoke-test.sh   # stricter, longer
```

`scripts/smoke-test.sh` exit codes: `0` pass, `1` failed check or QEMU error,
`2` kernel image missing.

## Limits of the smoke test

It proves the kernel boots, takes timer interrupts, handles syscalls and
switches threads. It cannot tell you *why* something broke; for that use the
debugging notes (`docs/dev/debugging.md`, added in Phase 1) and the unit and
in-kernel tests that Phase 1 introduces.

## Adding a status badge

After the first green run, add to `README.md`:

```md
[![CI](https://github.com/Mahan-Rastegar/TriOS/actions/workflows/ci.yml/badge.svg)](https://github.com/Mahan-Rastegar/TriOS/actions/workflows/ci.yml)
```
