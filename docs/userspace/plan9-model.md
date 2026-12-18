<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# The Plan 9 model in TriOS

Status: **proposed** (ADR-0013). The libraries below exist and are tested; the services and the kernel IPC they will run
on do not exist yet.

## The four ideas, and where each lives

| Plan 9 idea | In Plan 9 | In TriOS | Where |
|---|---|---|---|
| Everything is a file | kernel devices (`#c`, `#e`, ...) and user servers | every resource is a file tree exported by a user-space server; no `ioctl`, control through text `ctl` files | servers (Phase 6) |
| Per-process namespaces | mount table in the kernel, per process group | a table in the process's own memory (`lib/ns`), copied or shared at process creation | `lib/ns`, libtrios |
| User-space services | file servers over pipes, `srv(3)` | file servers over kernel endpoints; discovery through a `/srv`-like directory served by `init` | Phase 4 IPC, Phase 6 |
| One interface | 9P, spoken by the kernel mount driver | 9P2000 as the payload of an IPC message; the "mount driver" is a user-space client library | `lib/ninep`, libtrios |

## What stays out of the kernel

Names, paths, mounts, files, 9P. The kernel only moves bytes between threads that hold the right capabilities, as in
ADR-0001. A namespace entry cannot create authority: to use a server you must hold a capability to its endpoint, and to
use a file you must also hold a fid the server gave you.

## How a path becomes a read

```mermaid
sequenceDiagram
    participant P as Process
    participant N as ns (in the process)
    participant S as File server
    P->>N: open("/tmp/log")
    N->>N: longest mounted prefix: /tmp -> (server S, root fid)
    N->>S: Twalk(root fid, newfid, ["log"])  via IPC
    S-->>N: Rwalk(qid)
    N->>S: Topen(newfid, OREAD)
    S-->>N: Ropen(qid, iounit)
    P->>S: Tread(newfid, offset, count)
    S-->>P: Rread(data)
    P->>S: Tclunk(newfid)
```

## Namespace operations

| Operation | Meaning | Plan 9 name |
|---|---|---|
| `bind(new, old, flag)` | make what `new` names appear also at `old` | `bind(2)` |
| `mount(server, old, flag)` | attach the root of a server at `old` | `mount(2)` |
| `unmount(old)` | undo | `unmount(2)` |
| flags | `REPLACE`, `BEFORE`, `AFTER` (plus `CREATE`: new files go here) | `MREPL`, `MBEFORE`, `MAFTER`, `MCREATE` |
| clone / share | child gets a copy, or the same table | `rfork(RFNAMEG)` and its absence |

A directory with several entries is a *union directory*: a walk takes the first entry that has the name; a directory
read lists all of them. Names are cleaned lexically (`.`, `..` and repeated slashes), and `..` at the root stays at the
root, so a path can never leave the namespace.

## Mapping to existing plans

* **POSIX (Phase 7):** `open`, `read`, `write`, `close`, `stat`, `unlink`, `mkdir`, `rename` are namespace walks followed by
  9P calls. File descriptors are a table of (connection, fid, offset). `fork` copies the namespace.
* **Linux personality (Phase 8):** `/proc`, `/dev`, `/sys`-lookalikes are small servers; nothing special in the kernel.
* **Redox schemes:** `tcp:`, `file:`, `display:` become directories under one mount (for example `/scheme/tcp`), so
  Redox-style programs map onto names, and the reverse is not needed.
* **Capsicum-style sandboxes:** a process created with an empty namespace and a few endpoints is a sandbox by
  construction.

## Task plan

Tasks are ordered by what they need. Those marked "now" were done with ADR-0013; the rest wait for the kernel.

| Task | Needs | Status |
|---|---|---|
| P9.1 9P2000 codec `lib/ninep` | nothing | now |
| P9.2 namespace library `lib/ns` | nothing | now |
| P9.3 `lib/ramfs`: the first server as a state machine, loopback tests | P9.1 | now |
| P9.4 transport over endpoint IPC; `msize` equals the IPC buffer | Phase 4 T4.4 | later |
| P9.5 `init` builds the first namespace; `/srv` registry of endpoints | T4.8, P9.4 | later (T6.1) |
| P9.6 console server `/dev/cons` (UART capability and interrupt notification) | T4.6, P9.4 | later (T6.2) |
| P9.7 `ramfs` as a program, mounted at `/` and `/tmp` | P9.4 | later (T6.4) |
| P9.8 process server: spawn with an explicit namespace and endpoint set | P9.5, T7.2 | later |
| P9.9 `ctl`-file conventions and a `/proc`-like server | P9.8 | later |
| P9.10 zero-copy reads and writes through a granted frame | T4.5 | later, with a benchmark |
| P9.11 authentication (`Tauth`), user names and group permission checks | P9.8 | later |

## Open questions for the author

1. Accept ADR-0013 as written (namespaces in user space, 9P2000 as the one protocol)?
2. Should a server be allowed to answer a walk with a *capability* (an endpoint) instead of a fid, for fast paths like
   a pipe? Plan 9 keeps this in the kernel (`srv`, pipes); here it would be a second mechanism, so it is left out.
