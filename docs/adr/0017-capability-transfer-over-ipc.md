<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0017: Capability transfer over IPC: one capability per message, copied, with GRANT

- **Status:** proposed (written 2026-12-20 with task T4.5; waiting for the author's decision)
- **Date:** 2026-12-20

## Context

Endpoint IPC (ADR-0016) moves words between threads. A system built from servers (ADR-0013) also needs to move
*authority*: a client has to give a file server a capability to a frame, a server has to hand a client the endpoint of
a session. Without this the root task would have to build every capability by hand. The kernel needs one rule for how a
capability travels in a message.

## Decision

1. **A message carries at most one capability.** The sender names a slot of its own table in `a6` (all ones means none).
   The receiver names an empty slot of its own table in `a6` when it receives (all ones means "do not accept one").
2. **The capability is copied, never moved.** The receiver's capability is a child of the sender's in the derivation
   tree (ADR-0014), with the same rights and badge. The sender keeps its capability and can take the copy back with
   `SYS_CAP_REVOKE`.
3. **Sending a capability needs the `GRANT` right on the endpoint capability used for the send or call.** Without it
   the call is refused with `ERR_NO_RIGHT`; the named slot must also hold a capability (`ERR_EMPTY_SLOT`,
   `ERR_INVALID_ARG`). A refusal changes nothing.
4. **The message arrives even when the capability cannot.** If the receiver named no slot, a slot out of range or one
   that is taken, or the sender lost the capability while it waited, the receive returns `ERR_NO_TRANSFER` with the
   message in place. The sender is not told: it continues as usual, as in seL4.
5. **Replies carry no capability.** A reply has no endpoint capability to hold `GRANT`, and the caller does not name a
   slot for one. A server that wants to give a client a capability does so in a later call that the client makes with a
   slot ready, or the client passes it in the call.

## Alternatives considered

* **Move instead of copy.** Simpler accounting, but the sender loses access, which is wrong for a server that hands out
  an endpoint to many clients. A client that wants move semantics can send a copy and then delete its own.
* **Several capabilities per message (seL4 has up to three).** More registers or a message buffer in memory. A single
  capability fits the register message and is enough for the 9P model (one fid, one endpoint). Can be raised later
  with the transfer buffer.
* **The `GRANT_REPLY` right** (seL4): lets a server send capabilities in its reply. Left for when a reply buffer
  exists; the right already exists in the capability model.
* **Fail the whole send when the capability cannot be delivered.** The sender may have gone on already (non-blocking
  hand-over), so this would need a second wake-up path. Delivering the message and reporting to the receiver keeps
  the kernel simple.

## Consequences

* The receiver must keep a free slot ready (16 per thread). A server with many clients will want a larger table (CNode),
  which is noted in `docs/kernel/objects.md` as a future need.
* Authority only grows along endpoints that carry `GRANT`: whoever holds an endpoint capability without `GRANT` can
  never pass capabilities through it.
* The 9P-sized transfer buffer in the original T4.5 plan is not part of this decision; it comes with the memory
  mapping of frames.
