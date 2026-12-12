<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Contributing to TriOS

TriOS is a research project with a single maintainer at the moment. Issues,
questions and pull requests are welcome. Because it is a verification project,
small, well-explained changes are much easier to review than large ones.

## Getting set up

Follow [docs/dev/building.md](docs/dev/building.md). Before opening a pull
request, run:

```sh
make fmt-check
make clippy
make
make smoke
```

CI runs the same commands (see [docs/dev/ci.md](docs/dev/ci.md)).

## Branches and commits

- Work on a topic branch: `feature/<short-name>`, `fix/<short-name>`, `docs/<short-name>`.
- One logical change per commit. Messages use a short prefix and an imperative subject:
  `build:`, `ci:`, `docs:`, `feat:`, `fix:`, `refactor:`, `test:`, `verif:`.
  Explain *why* in the body, and reference the roadmap task (for example `(T1.2)`).
- Keep the kernel Rust core free of `unsafe`. Hardware access belongs in the C/assembly layer,
  and any new assumption about it is recorded in the HAL contract (`docs/verification/hal-contract.md`).

## Design decisions and documentation

- A change that affects the design needs an Architecture Decision Record in
  `docs/adr/` (copy `docs/adr/0000-template.md`).
- A change to behaviour needs the matching document under `docs/spec/` or
  `docs/kernel/` updated in the same pull request.

## Code style

- Rust: `cargo fmt` output, no new Clippy warnings.
- C: follow the existing style in `src/arch/riscv/machine/hardware.c`; build with `-Wall -Wextra` clean.
- Assembly: one instruction per line, a comment for anything that is not obvious from the
  RISC-V manual.

## Licensing

By contributing you agree that your contribution is licensed under GPL-3.0-or-later, like the rest of the project. Every new file starts with `SPDX-License-Identifier: GPL-3.0-or-later` in its comment syntax; `make license-check` verifies it.
