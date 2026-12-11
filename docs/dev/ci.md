# Continuous integration

Two GitHub Actions workflows live in `.github/workflows/`:

| Workflow | File | Runs on | Does |
|---|---|---|---|
| Documentation | `docs.yml` | push to `master`/`main` | builds the Zensical site and deploys it to GitHub Pages |
| CI | `ci.yml` | push, pull request, manual | builds and boots the kernel |

## What `ci.yml` checks

1. **Toolchain**: installs the RISC-V cross compiler and QEMU with `apt`, and
   the pinned Rust from `rust-toolchain.toml`. Versions are printed in the log.
2. **`make test`**: the host unit tests of the Rust core (see [testing](testing.md)). Blocking.
3. **`make fmt-check`**: `cargo fmt --check` on the Rust core. Blocking.
4. **`make clippy`**: Clippy on the Rust core. **Report only for now.** It
   currently reports four findings (a missing `Default` for `KernelState`, and
   `static_mut_refs` on the `static mut KERNEL` accesses in `ffi.rs`). These
   are removed by the kernel-state refactor in Phase 1 (T1.3 / T1.4), at which
   point the target gets `-- -D warnings` and becomes blocking.
5. **`make`**: builds `build/kernel.elf` (assembly, C HAL, Rust static
   library, link).
6. **`make smoke`**: runs `scripts/smoke-test.sh`, which boots the kernel in
   QEMU for 8 seconds and passes only if `[PING]` and `[PONG]` each appear at
   least twice and no `KERNEL PANIC` banner is printed.

## Running the same checks locally

```sh
make fmt-check clippy
make smoke          # builds first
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
