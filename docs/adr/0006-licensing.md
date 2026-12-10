# ADR-0006: Licensing

- **Status:** proposed
- **Date:** 2026-12-10

## Context

The repository is licensed under GPL-3.0 (`LICENSE`). seLe4n, a project TriOS draws on,
is also GPL-3.0-or-later; musl libc is MIT; Redox's relibc is MIT. Decisions here
determine who may run proprietary software on TriOS and which code can be reused.

## Decision

- The kernel, and the user-space servers written for TriOS, are GPL-3.0.
- **Open question for the author:** whether the client-facing parts (syscall headers,
  libc port, `libtrios` wrappers) should be GPL-3.0 or a permissive licence
  (MIT or Apache-2.0). A GPL libc would force every program linked against it to be GPL.
  The recommendation is permissive for these, so applications, including proprietary
  ones, can link to them; this needs the author's confirmation before Phase 3 creates
  `libtrios`.
- Third-party code keeps its own licence, recorded in a `THIRD_PARTY.md` when added.

## Alternatives considered

- **GPL everywhere:** simple and consistent, but limits adoption of the compatibility layers.
- **Permissive everywhere:** maximises reuse, but loses copyleft protection of the kernel,
  and could not incorporate GPL code such as seLe4n specifications.

## Consequences

Running an application on a GPL kernel does not make the application GPL; the system call
and IPC boundary separates them. Linking a GPL library does.

## Verification impact

None.

*Not legal advice; check the licence texts or ask a lawyer before relying on this.*
