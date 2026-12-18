<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# User space

TriOS user space follows the Plan 9 model, adapted to a capability microkernel (ADR-0013, proposed).

* [The Plan 9 model in TriOS](plan9-model.md): every Plan 9 concept and the TriOS mechanism that replaces it.
* [The 9P subset](9p-subset.md): the wire format and what `lib/ninep` accepts.

Libraries (all `no_std`, no heap, tested on the host): `lib/ninep` (9P2000 codec), `lib/ns` (per-process namespace),
`lib/ramfs` (a file server as a state machine). Services that use them arrive with IPC in Phase 4 and 6.
