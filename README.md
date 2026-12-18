<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# TriOS

[![CI](https://github.com/Mahan-Rastegar/TriOS/actions/workflows/ci.yml/badge.svg)](https://github.com/Mahan-Rastegar/TriOS/actions/workflows/ci.yml)

A research microkernel which aims to bring together efficiency with formal verification.
Built around a small low-level Rust core.
C and assembly are used for bootstrapping and hardware-specific interfaces;
the kernel's core logic is written in Rust. Formal verification is developed
in Lean 4, with Aeneas used to translate supported Rust code into Lean for proof.

Inspired by:

- https://www.redox-os.org/
- https://sel4.systems/
- https://sele4n.org/
- https://lean-lang.org/

## Status

**Early research prototype (Phase 3 complete).** On RISC-V 64 under QEMU: boot through OpenSBI, trap handling,
a fixed thread table with a fixed-priority round-robin scheduler, a defined system call ABI (`PUTC`, `YIELD`, `EXIT`, `GETTID`, `SLEEP`), Rust user programs loaded from ELF files,
user faults that kill only the faulting thread, timer preemption, UART receive interrupts through the PLIC, physical memory management from the device tree, Sv39 paging with W^X for the kernel, a separate address space per user
thread, a kernel console with panic reports, and three levels of tests (host unit tests, a boot smoke test, in-kernel tests).

Not there yet: capabilities, IPC, and any formal proofs. See [ROADMAP.md](ROADMAP.md).

## Goals

- A small, capability-based microkernel in the spirit of seL4.
- A kernel core in safe Rust that can be translated to Lean 4 with Aeneas and proved correct.
- A kernel that stays small enough for that to be tractable; policy lives in user space.
- Later: run existing software through user-space compatibility layers (POSIX first, then Linux, BSD and Redox applications).

## Non-goals (for now)

- Running on hardware other than RISC-V 64 / QEMU `virt`.
- Multicore support, until the single-core kernel is specified and proved. It will then use a big kernel lock, as seL4 does.
- Kernel-level compatibility with other operating systems. Compatibility is built outside the kernel.

## Build and run

Prerequisites: a RISC-V cross toolchain, QEMU, and Rust (the right version is
picked up from `rust-toolchain.toml`).

```sh
sudo apt-get install gcc-riscv64-linux-gnu binutils-riscv64-linux-gnu qemu-system-misc make
make            # build build/kernel.elf
make run        # boot it in QEMU (quit with Ctrl-A x)
make test       # unit tests of the Rust core, on the host
make smoke      # boot for a few seconds and check the output (used by CI)
make ktest      # in-kernel tests: user-mode checks run under QEMU
```

Details, versions, and a Docker option: [docs/dev/building.md](docs/dev/building.md).

## Repository layout

| Path | Contents |
|---|---|
| `src/arch/riscv/` | boot code, trap entry, linker script, RISC-V hardware access (C and assembly) |
| `src/plat/qemu-virt/` | platform code for QEMU's `virt` machine (UART, PLIC) |
| `src/kernel/` | the Rust kernel core (`no_std` static library) |
| `include/` | C headers mirroring `src/` |
| `user/` | user-mode demo programs |
| `docs/` | documentation (Zensical site source) |
| `scripts/` | helper scripts (smoke test) |

## Documentation

The documentation is written in Markdown under [docs/](docs/) and published
with GitHub Pages by `.github/workflows/docs.yml`. Start at
[docs/index.md](docs/index.md).

## Contributing and security

See [CONTRIBUTION.md](CONTRIBUTION.md) and [SECURITY.md](SECURITY.md).

## License

GNU General Public License v3.0 (SPDX `GPL-3.0-or-later`) for everything in this repository, see [LICENSE](LICENSE) and
[ADR-0006](docs/adr/0006-licensing.md).
