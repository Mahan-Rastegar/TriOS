<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Endpoint IPC (version 0)

Normative. Decision record: ADR-0016 (accepted). Implementation: `src/kernel/src/ipc.rs`. System call numbers and error
codes are in [System call ABI](syscall-abi.md) and `include/abi/trios_abi.h`.

## Endpoints

An **endpoint** is a rendezvous point. It holds no data: a message passes directly from a sender to a receiver, so one of
them always waits for the other. An endpoint is made from untyped memory with `SYS_UNTYPED_RETYPE` (kind 4, size 2^4
bytes, see [Capabilities](capabilities.md)); the new capability has all rights. The kernel keeps up to 16 endpoints.
An endpoint exists as long as at least one capability to it exists. When the last one is deleted or revoked, the
endpoint is destroyed and every thread waiting at it is released with `ERR_IPC_CANCELED`.

Rights: `WRITE` is needed to send and to call, `READ` to receive. The **badge** of the capability used for a send or call
is delivered to the receiver, so a server can tell its clients apart without the clients being able to forge it.

## Message

A message is one **label** and four **words**, all 64 bits wide, carried in registers.

| Register | Send, call, reply | Receive result |
|---|---|---|
| `a0` | endpoint slot (not used by reply) | `ERR_OK` or an error |
| `a1` | label | label |
| `a2` to `a5` | words | words |
| `a6` | slot of a capability to hand over, or `NO_SLOT` | on entry: slot to accept a capability in, or `NO_SLOT`; on return: badge of the sender's capability (0 for a reply) |

## Calls

| Number | Name | Behaviour |
|---|---|---|
| 12 | `SYS_SEND` | If a receiver waits at the endpoint, hand it the message and continue. Otherwise block until a receiver comes. Returns `a0 = ERR_OK`, `a1 = 0`. |
| 13 | `SYS_RECV` | If a sender waits, take its message (the longest waiting one first). Otherwise block until one comes. Returns the message. |
| 14 | `SYS_CALL` | Like send, then wait for the reply. The thread that receives the call may answer it once. Returns the reply as a receive does. |
| 15 | `SYS_REPLY` | Answer the caller this thread is serving. `ERR_NO_REPLY` if there is none. Returns at once. |
| 16 | `SYS_REPLY_RECV` | `SYS_REPLY` then `SYS_RECV` on the endpoint in `a0`, in one call. Both checks come first: if either fails, nothing happens. |

A refused call changes nothing except `a0` (the error) and `a1` (0). The error codes are `ERR_INVALID_ARG` (slot out of
range, or not an endpoint capability), `ERR_EMPTY_SLOT`, `ERR_NO_RIGHT`, `ERR_NO_REPLY` and (on receive only) `ERR_NO_TRANSFER`.

## Capabilities in a message (ADR-0017, accepted)

`a6` is also an argument. When sending (`SYS_SEND`, `SYS_CALL`), `a6` is the slot of a capability to hand over, or
all ones (`NO_SLOT`) for none. When receiving (`SYS_RECV`, `SYS_REPLY_RECV`), `a6` is the empty slot in which to
accept one, or all ones to accept none. After a receive `a6` holds the badge, as before.

* Handing a capability over needs `GRANT` on the endpoint capability used, and a capability in the named slot;
  otherwise the send is refused with `ERR_NO_RIGHT`, `ERR_EMPTY_SLOT` or `ERR_INVALID_ARG` and nothing happens.
* The receiver gets a copy (same rights and badge), a child of the sender's capability.
* If the copy cannot be made (no slot named, slot taken or out of range), the message still arrives and the receive
  returns `ERR_NO_TRANSFER`. If the sender sent nothing, the result is `ERR_OK`; use `SYS_CAP_INFO` on the slot to see
  whether a capability arrived.
* A reply carries no capability; `a6` is ignored by `SYS_REPLY`.

## Reply

A receiver of a `SYS_CALL` holds one implicit reply slot (`reply_to`); it is not a capability and cannot be copied or
sent. It is used once by `SYS_REPLY` (or `SYS_REPLY_RECV`). The caller stays blocked until then. The slot is released
with `ERR_IPC_CANCELED` to the caller when the server

* receives again without replying (a server must reply to a caller before taking the next message), or
* dies, or is killed by a fault.

A thread that faults and has a handler also waits in a call; see [Fault forwarding](faults.md).

If the caller dies first, the server's slot is cleared, and its reply fails with `ERR_NO_REPLY`.

## Scheduling

A thread that becomes runnable by IPC goes to the back of the queue of its priority. If it outranks the running thread it
takes the CPU at the end of the same trap. The kernel never changes a priority because of IPC (ADR-0016): servers must be
given a priority at least as high as their clients to avoid priority inversion.

## Rules that always hold

Clause 5 of `KernelState::invariant_holds` (`ipc_invariant_holds`):

1. A thread blocked on `Reply(s)` has `threads[s].reply_to == Some(that thread)`, and the other way round.
2. A thread waiting in `Send`, `Call` or `Recv` waits at an endpoint that exists.
3. A server's `reply_to == Some(c)` means that thread `c` is blocked on `Reply(server)`.

## Not specified yet

* A larger transfer buffer (more than four words, more than one capability); it comes with mapping frames.
* Notifications and interrupt delivery (T4.6).
* Timeouts. A blocked thread can only be released by its peer, by the death of its peer, or by the end of the endpoint.
