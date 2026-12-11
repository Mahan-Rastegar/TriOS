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
* **Open detail:** `CONTRIBUTION.md` says contributions are GPL-3.0-only, while `LICENSE` is the plain GPL-3.0 text
  without a stated variant. Decide between "only" and "or later", then add an SPDX identifier
  (`SPDX-License-Identifier: GPL-3.0-only` or `GPL-3.0-or-later`) to each source file and align `CONTRIBUTION.md`.

## Verification impact

None.

*Not legal advice; check the licence texts or ask a lawyer before relying on this.*
