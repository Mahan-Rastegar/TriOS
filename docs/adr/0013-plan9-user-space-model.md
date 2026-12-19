<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0013: Plan 9's user-space model: files, namespaces, servers and one protocol

- **Status:** accepted by the author on 2026-12-19 as written (namespaces in user space, 9P2000 as the one protocol;
  written 2026-12-18)
- **Date:** 2026-12-18

## Context

The author wants TriOS user space built on the ideas of Plan 9: everything is a file, every process has its own
namespace, services are user-space servers, and every resource is reached through one interface. TriOS already has a
different kernel philosophy (ADR-0001): a small capability microkernel in the style of seL4, with the verification
goal of ADR-0003. Plan 9 itself is the opposite in one respect: it is a monolithic-ish kernel that contains the mount
table, the name space, the per-process namespace groups and the 9P client (the "mount driver"). Adopting Plan 9's
*model* therefore means deciding which part is kernel and which part is user space. The roadmap (Phases 6 to 8) already
puts servers, POSIX and personalities in user space, so this ADR also fixes how they look from the inside.

## Decision

1. **The kernel does not learn about files or names.** It keeps exactly the mechanisms of ADR-0001: threads, address
   spaces, untyped memory, capabilities, endpoint IPC, notifications. There is no mount table, no path, no file and no
   9P code in the kernel. The trusted code base does not grow because of this ADR.
2. **One protocol: 9P2000.** Every service speaks the original 9P2000 message set (version, auth, attach, flush, walk,
   open, create, read, write, clunk, remove, stat, wstat, error), with the wire format of the Plan 9 manual, so that
   Plan 9, Linux (`v9fs`) and QEMU tools can talk to it and the specification is not ours to maintain. The Linux-specific
   variant 9P2000.L and the Unix variant 9P2000.u are not used. A 9P message travels as the payload of a kernel IPC
   message on an endpoint (Phase 4); until IPC exists, servers are tested through an in-memory transport.
3. **Services are file servers.** Console, RAM file system, device drivers, the process table, the network stack and the
   POSIX pseudo-file-systems (`/proc`, `/dev`) are user-space programs that export a tree of files. Control goes through
   text `ctl` files and data through `data` files; there is no `ioctl`. A driver holds its MMIO and interrupt
   capabilities privately and exports only the file tree.
4. **Namespaces are per process and live in user space.** A process has a namespace: a table that maps path prefixes
   to (server connection, node) pairs, built with `bind` and `mount` and the four Plan 9 orders (replace, before,
   after, create), with union directories. It is a library (`lib/ns`) linked into the process, and it is *copied* when
   a process is created, or *shared* if the parent says so (Plan 9's `rfork` RFNAMEG and its absence). Names are only
   a convenience: **a process can use a server only if it holds a capability to that server's endpoint**, so a
   namespace entry cannot grant authority. A new process gets exactly the namespace and the endpoints its parent chose.
5. **A fid is a server-local capability.** The 9P fid a client holds is meaningful only on the connection it was
   attached on, and the server alone decides what it permits (permission bits at open, create and remove). The
   kernel capability to the endpoint is the outer layer; the fid is the inner one. Two layers, two owners.
6. **Libraries come in layers, all `no_std`, no heap, host-testable:** `ninep` (wire codec), `ns` (namespace),
   `ramfs` (a first server as a pure state machine). The POSIX layer (Phase 7) implements `open`, `read` and the rest
   as namespace walks followed by 9P calls; the Linux personality (Phase 8) serves `/proc` and `/dev` as servers; Redox
   schemes map to names mounted under one directory.

## Alternatives considered

- **Namespaces in the kernel, as Plan 9 does.** Simplest for programs and fastest, but a mount table, path walking and
  a 9P client would enter the verified kernel and the proofs. Rejected for ADR-0001's reason; the price is that
  namespace operations cost IPC, which is measured in Phase 9.
- **A custom protocol per service, over bare IPC (seL4 style).** Fewest bytes, but every client needs a library per
  service and nothing is uniform. Rejected: uniformity is the goal.
- **9P2000.L or a new protocol.** `.L` follows Linux system-call semantics and is large; a new protocol means we
  maintain a specification and lose interoperability. Rejected.
- **FIDL-style typed interfaces (Fuchsia).** Strong typing, but not uniform and much heavier. Rejected.
- **Capabilities only, with no names.** Cleanest security, hostile to POSIX and to people. Names stay, but they confer
  no authority (point 4).

## Consequences

- Phase 4 gains one requirement: IPC messages must carry a 9P message up to a negotiated `msize` (first an IPC
  buffer of one page; large reads later use a granted frame). Nothing else in the kernel changes.
- Phase 6 changes shape: `init` builds the first namespace and hands each service its connections (task list in
  `docs/userspace/plan9-model.md`).
- 9P is chatty (a walk, an open, a read, a clunk). Mitigations are built in: multi-element walks, `iounit`, and
  caching in the libc layer; the cost is a Phase 9 benchmark, not a guess.
- Per-connection state (fids) is in the server, so a server crash drops its clients' fids. Servers must be restartable;
  clients get a clear error.
- No verification burden on the kernel. The pure Rust cores of `ninep`, `ns` and `ramfs` could be verified later with
  the same tools (Aeneas); candidate properties: decoding never reads out of bounds, a path cannot escape the root.

## Verification impact

None on the kernel. The user-space libraries are written in the same style as the kernel core (no heap, no `unsafe`,
checked arithmetic) so that they remain extractable.
