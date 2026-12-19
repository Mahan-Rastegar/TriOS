<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
<p align="center">
  <img src="assets/logo.svg" alt="TriOS logo: a gray triangle outline" width="120" height="120">
</p>

<h1 align="center">TriOS</h1>

<p align="center">
  A small research microkernel for RISC-V 64, written in Rust, built to be proved correct.
</p>

<p align="center">
  <a href="https://github.com/Mahan-Rastegar/TriOS/actions/workflows/ci.yml"><img src="https://github.com/Mahan-Rastegar/TriOS/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later">
  <img src="https://img.shields.io/badge/status-early%20research-orange" alt="Status: early research">
  <img src="https://img.shields.io/badge/arch-RISC--V%2064-lightgrey" alt="Architecture: RISC-V 64">
</p>

---

## What is TriOS?

TriOS is an operating-system kernel. It is a **microkernel**: the part that runs with full privilege is kept as small
as possible, and everything else (drivers, file systems, the network) runs as ordinary programs in user space. A small
kernel has fewer places for bugs to hide, and it is small enough that someone can *prove* it does what its
specification says.

That proof is the point of the project. The kernel's core logic is written in safe Rust. The plan is to translate that
Rust into [Lean 4](https://lean-lang.org/) with [Aeneas](https://github.com/AeneasVerif/aeneas) and prove properties
about it there: for example that one process can never touch another's memory.

TriOS is a research project with one maintainer. It is not usable as an everyday operating system, and it is not
finished. This README says what works today and what does not.

## Status

**Early research prototype. Phase 3 of 9 is complete.** Today, on RISC-V 64 under QEMU, TriOS:

- boots through OpenSBI, handles traps, and prints through the UART, with a panic report if the kernel itself fails;
- reads the device tree, manages physical memory (including RAM above 1 GiB) and uses Sv39 paging with write-xor-execute for the kernel;
- loads separately compiled user programs from ELF files, each in its own address space, and gives the memory back when a program ends;
- runs threads with fixed priorities, round-robin among equals, time slices and timer preemption, and lets a thread sleep;
- offers a small system call interface (`PUTC`, `YIELD`, `EXIT`, `GETTID`, `SLEEP`) and kills only the thread that faults;
- takes UART input through the PLIC interrupt controller.

**Not there yet:** capabilities, inter-process communication (IPC), user-space servers and any formal proof. These are
the next phases. See the [roadmap](ROADMAP.md).

## Ideas behind the design

| Idea | What it means here |
|---|---|
| **Small kernel** | The kernel only schedules threads, switches address spaces, passes messages and hands out memory. Policy lives in user space. |
| **Capabilities** (as in [seL4](https://sel4.systems/)) | A program can only use what it was explicitly given a handle for. *Planned, Phase 4.* |
| **Verification** | The kernel core is a pure state machine in safe Rust with no heap, so it can be translated to Lean and proved. `unsafe` is confined to a short, listed C and assembly boundary. |
| **Plan 9 style user space** | Every resource is a file served by a user-space server over the 9P protocol, and every process has its own namespace. The kernel knows nothing about files or names. *Proposed in [ADR-0013](docs/adr/0013-plan9-user-space-model.md); the protocol, namespace and file-server libraries already exist and are tested.* |
| **Compatibility outside the kernel** | Running POSIX, Linux, BSD or Redox programs is a later job for user-space layers, not for the kernel. |

## How it fits together

```mermaid
flowchart TB
    subgraph U["User space (unprivileged)"]
        P1["your programs<br/>(ELF files)"]
        S["servers and drivers<br/>(planned, Phase 6)"]
    end
    subgraph K["Kernel (privileged, small)"]
        SC["scheduler"] --- AS["address spaces"] --- IPC["capabilities and IPC<br/>(planned, Phase 4)"]
    end
    subgraph H["Hardware"]
        HW["RISC-V 64 core, memory, UART, interrupt controller"]
    end
    P1 -- "system calls" --> K
    S -- "system calls" --> K
    K --> H
```

The Rust core never touches hardware directly. It receives events from a thin C and assembly layer (a trap, a timer
tick) and returns a decision (which thread runs next). That is what makes it testable on an ordinary computer.

## Quick start

You need a RISC-V cross toolchain, QEMU and Rust (the exact version is chosen by `rust-toolchain.toml`).

```sh
sudo apt-get install gcc-riscv64-linux-gnu binutils-riscv64-linux-gnu qemu-system-misc make

make            # build build/kernel.elf
make run        # boot it in QEMU (quit with Ctrl-A, then x)
```

You will see the kernel boot and three demo programs run: `ping` and `pong` print a line and sleep, `idle` prints while
they sleep, and `bad` is stopped by the kernel for writing where it must not, without disturbing the others.

More detail, version numbers and a Docker option: [docs/dev/building.md](docs/dev/building.md).

## Testing

| Command | What it checks |
|---|---|
| `make test` | unit tests of the Rust core and the user-space libraries, on your computer |
| `make smoke` | boots in QEMU for a few seconds and checks the output |
| `make ktest` | in-kernel tests: user-mode programs check the real system call interface and fault handling |
| `make smp-boot` | boots many times on a multi-core QEMU machine and checks that it works on whichever core the firmware picks |
| `make mem-scale` | memory management across many RAM sizes and layouts |
| `make fmt-check`, `make clippy`, `make license-check` | formatting, lints and licence headers |

How the tests work and what they promise: [docs/dev/testing.md](docs/dev/testing.md).

## Repository layout

| Path | Contents |
|---|---|
| `src/kernel/` | the Rust kernel core (`no_std` static library) |
| `src/arch/riscv/` | boot code, trap entry, linker script, RISC-V hardware access (C and assembly) |
| `src/plat/qemu-virt/` | platform code for QEMU's `virt` machine (UART, interrupt controller) |
| `include/` | C headers, including the system call numbers shared with user space |
| `user/` | the user programs and their small runtime (Rust) |
| `lib/` | user-space libraries for the Plan 9 model: 9P codec, namespaces, a RAM file server |
| `docs/` | documentation, including every design decision as an ADR |
| `scripts/` | test and check scripts |
| `assets/` | the logo |

## Roadmap

| Phase | What it adds | State |
|---|---|---|
| 0 to 3 | foundations, solid baseline, memory management, processes and user programs | done |
| 4 | capabilities and IPC | next |
| 5 | formal verification, first proofs | planned |
| 6 | user-space servers and drivers | planned |
| 7 | a POSIX layer | planned |
| 8 | Linux, BSD and Redox compatibility | planned |
| 9 | hardening, multicore, performance | planned |

The full plan, with the design rules for every phase, is in [ROADMAP.md](ROADMAP.md).

## Documentation

The documentation is Markdown under [docs/](docs/), published with GitHub Pages. Start at
[docs/index.md](docs/index.md). Good places to begin:

- [Goals and non-goals](docs/vision/goals-and-non-goals.md) and the [comparison with other kernels](docs/vision/comparison-with-other-kernels.md)
- [Design decisions (ADRs)](docs/adr/index.md)
- [The Plan 9 model in TriOS](docs/userspace/plan9-model.md)
- [Kernel objects](docs/kernel/objects.md) and [the scheduler](docs/kernel/scheduler.md)

## Inspired by

[seL4](https://sel4.systems/) and [seLe4n](https://sele4n.org/) (capabilities and proofs),
[Redox OS](https://www.redox-os.org/) (a Rust operating system), [Plan 9](https://9p.io/plan9/) (files and
namespaces) and [Lean 4](https://lean-lang.org/) (the proof language).

## Contributing and security

Questions, issues and small, well-explained pull requests are welcome. See [CONTRIBUTION.md](CONTRIBUTION.md) and
[SECURITY.md](SECURITY.md).

## License

GNU General Public License, version 3 or later (SPDX `GPL-3.0-or-later`), for everything in this repository. See
[LICENSE](LICENSE) and [ADR-0006](docs/adr/0006-licensing.md).
