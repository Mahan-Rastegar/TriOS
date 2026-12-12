<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0006: Licensing: GPL

- **Status:** accepted
- **Date:** 2026-12-11

## Context

The repository is licensed under GPL-3.0 (`LICENSE`). seLe4n, a project TriOS draws on, is GPL-3.0-or-later; musl
libc is MIT; Redox's relibc is MIT. The licence decides who may run proprietary software on TriOS and which
code can be reused.

## Decision

**TriOS is licensed under the GNU General Public License, version 3.** This covers the kernel, the user-space servers
and drivers, and the TriOS-specific libraries (system call headers, client libraries, libc glue). There is no separate,
more permissive licence for the client side.

Third-party code keeps its own licence (for example musl under MIT, if it is ported), recorded in a `THIRD_PARTY.md`
when it is added.

## Alternatives considered

* **Permissive licence (MIT or Apache-2.0) for the client-facing libraries:** would let proprietary applications link
  against `libtrios`. Not chosen: the project prefers copyleft throughout.
* **GPL with a linking exception, or LGPL, for the libraries:** a middle way that remains available if the library
  question becomes important later (a change toward more permissive terms is easier than the reverse).
* **Permissive everywhere:** maximises reuse, but loses copyleft protection of the kernel and could not incorporate GPL
  code such as the seLe4n specifications.

## Consequences

* Running an application on a GPL kernel does not make the application GPL: the system call and IPC boundary
  separates them. **Linking a GPL library does.** Applications that link TriOS's own libraries must therefore be
  GPL-compatible. Programs built against a separately licensed libc (musl, MIT) are unaffected by this.
* Code under GPL-3.0-or-later (such as seLe4n's) can be incorporated; MIT-style code can be incorporated; GPLv2-only
  code cannot.
* The "only" versus "or later" question was settled by the amendment below (GPL-3.0-or-later).

## Amendment 2026-12-17: GPL version 3 or later

The author decided: **GPL version 3 or (at the recipient's option) any later version, for everything in the
repository.** It is written as the SPDX identifier `GPL-3.0-or-later`. An earlier draft of this amendment used
`GPL-3.0-only`; the author changed it to "or later" on 2026-12-17.

* Every tracked source, script, configuration and documentation file starts with
  `SPDX-License-Identifier: GPL-3.0-or-later` (in the file's own comment syntax; after the `#!` line in scripts).
* Exempt: the `LICENSE` text, lock and JSON files, ignore files, and the binary device-tree fixtures (they are
  machine descriptions dumped from QEMU).
* `scripts/check-spdx.sh` (`make license-check`, also run in CI) fails if a tracked file lacks the identifier, so new
  files cannot slip in without it.
* The Rust crate declares `license = "GPL-3.0-or-later"`.

## Verification impact

None.

*Not legal advice; check the licence texts or ask a lawyer before relying on this.*
