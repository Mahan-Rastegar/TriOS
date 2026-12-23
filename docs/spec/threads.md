<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Threads

Version 0, ADR-0023 and ADR-0024 (accepted, Phase 4). Implementation: `src/kernel/src/threads.rs`.

## Making a thread

`SYS_UNTYPED_RETYPE` with `a1` = 3 (`Thread`) and `a2` = 10. The new capability has all rights and is a child of the untyped
capability. `ERR_NO_MEMORY` means the untyped memory or the thread table is full.

The thread is **stopped**: it does not run, its capability table is empty, including slot 0, and its registers are zero.
It has its creator's priority, maximum controlled priority, domain and time slice.

## Calls

Both change only `a0` (the error) and `a1` (0). A refused call changes nothing.

| # | Name | Arguments |
|---|---|---|
| 29 | `SYS_THREAD_CONFIGURE` | `a0` thread slot (`WRITE`), `a1` address space slot (`WRITE`) or all ones, `a2` first instruction, `a3` stack pointer |
| 30 | `SYS_THREAD_RESUME` | `a0` thread slot (`WRITE`) |

Both work only on a stopped thread. With all ones in `a1` the thread runs in the caller's address space. The first
instruction is an even address in the user window `0x4000_0000..0x8000_0000`; the stack pointer is at most `0x8000_0000`.
`SYS_THREAD_RESUME` needs a configured thread.

| Error | When |
|---|---|
| `ERR_INVALID_ARG` | wrong kind of capability, thread not stopped or not configured, bad address |
| `ERR_EMPTY_SLOT` | a capability slot is empty |
| `ERR_NO_RIGHT` | a capability lacks a right the call needs |

Capabilities are handed to the thread with `SYS_CAP_GIVE`, before or after it starts.

## The end of a thread

A thread ends by `SYS_EXIT` or a fault, like any thread. A thread made by retyping also ends

* when the last capability naming it is deleted or revoked (or its holder ends), and
* when the `AddressSpace` object it runs in goes away.

Its capability table is then emptied, and threads waiting for it get `ERR_IPC_CANCELED`. A capability to a thread that has
ended stays valid as a name, and every call on it except capability operations answers `ERR_INVALID_ARG`. The table entry is
free again when no capability names it, and revoking the untyped memory makes the memory reusable.

These rules cover threads made by retyping. A boot thread's own address space stays kernel-owned and is returned only when
no live thread runs in it (ADR-0023 point 5, ADR-0024; see [Address spaces and mapping](address-spaces.md)).

## Not there yet

Stopping or re-configuring a started thread, setting its priority, and reading or writing its registers. Other boot
threads' own address spaces still have no mapping capability; root's own boot space does (ADR-0024).
