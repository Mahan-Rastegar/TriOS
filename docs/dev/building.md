<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Building and running TriOS

## Prerequisites

| Tool | Version used | Why |
|---|---|---|
| Rust (via `rustup`) | 1.97.0, pinned by `rust-toolchain.toml` | kernel core |
| `riscv64-linux-gnu-gcc` / `-ld` | GCC 13.2 (Ubuntu 24.04 package `gcc-riscv64-linux-gnu` 4:13.2.0-7ubuntu1) | assembly, C HAL, linking |
| `qemu-system-riscv64` | 8.2.2 (Ubuntu 24.04 package `qemu-system-misc`) | running the kernel |
| GNU make | any recent | build driver |

On Ubuntu/Debian:

```sh
sudo apt-get install gcc-riscv64-linux-gnu binutils-riscv64-linux-gnu qemu-system-misc make
curl https://sh.rustup.rs -sSf | sh   # then reopen the shell
```

`rustup` reads `rust-toolchain.toml` and installs the pinned compiler, the
`riscv64gc-unknown-none-elf` target, `rustfmt` and `clippy` automatically the
first time you run `cargo` or `make` inside the repository.

!!! note "Record your own versions"
    The versions above are the ones this guide was written against. Run
    `riscv64-linux-gnu-gcc --version`, `qemu-system-riscv64 --version` and
    `rustc --version` and update the table if yours differ.

## Build

```sh
make          # builds build/kernel.elf (runs cargo for the Rust core first)
make clean
```

## Run

```sh
make run      # qemu-system-riscv64 -machine virt -nographic -kernel build/kernel.elf
```

Quit QEMU with `Ctrl-A` then `x`.

Expected output, derived from reading `user/src/bin/` (`ping` and `pong` print a
line and sleep; `idle` prints while they sleep, so you see `[IDLE]` runs with a `[PING]` every tick and a `[PONG]`
every second tick):

```text
[IDLE] [IDLE] [PING] [IDLE] [PONG]
...
```

## Troubleshooting

* `riscv64-linux-gnu-gcc: command not found`: install the cross toolchain above.
* `error: toolchain ... is not installed` or a missing target: run `rustup show`
  inside the repository to trigger installation of the pinned toolchain.
* Blank screen after `make run`: OpenSBI should print its banner first. If it
  does not, check `qemu-system-riscv64 --version` (use 7.0 or newer).

## Using the development container

If you prefer not to install anything locally:

```sh
docker build -t trios-dev .
docker run --rm -it -v "$PWD":/work -w /work trios-dev make run
```

The same `Dockerfile` backs `.devcontainer/devcontainer.json` for VS Code
"Reopen in Container", and is what CI should be kept consistent with.
