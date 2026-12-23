<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# System call ABI (version 0)

Normative. Shared definitions: `include/abi/trios_abi.h`. Implementation: `src/kernel/src/sched.rs`
(`KernelState::syscall`).

## Calling convention (RISC-V 64, user mode)

A thread makes a system call with the `ecall` instruction.

| Register | On entry | On return |
|---|---|---|
| `a7` | system call number | **preserved** |
| `a0` | argument 0 | **error code** (`0` = success) |
| `a1` | argument 1 | **result value** (`0` when `a0 != 0`) |
| `a2`-`a5` | arguments 2-5 | preserved |
| everything else (`x1`-`x31` not listed, `pc` aside) | | preserved |

Execution resumes at the instruction after `ecall`. The kernel clobbers *only* `a0` and `a1`.
A user program may therefore load `a7` once and issue several calls in a row.

The error code is in `a0`, and the value in `a1`, so that "did it work?" is a single comparison
against zero and the same shape serves every call (see [ADR-0007](../adr/0007-syscall-result-convention.md)).

## Error codes

| Code | Name | Meaning |
|---|---|---|
| 0 | `ERR_OK` | success |
| 1 | `ERR_NOSYS` | no such system call |
| 2 | `ERR_INVALID_ARG` | an argument is out of range (a slot number, a rights mask, a badge) |
| 3 | `ERR_EMPTY_SLOT` | the capability slot holds nothing |
| 4 | `ERR_SLOT_IN_USE` | the destination capability slot is taken |
| 5 | `ERR_NO_MEMORY` | the untyped object has too little room left |
| 6 | `ERR_NO_RIGHT` | the capability lacks the right the call needs |
| 7 | `ERR_NO_REPLY` | `SYS_REPLY` with no caller waiting for this thread |
| 8 | `ERR_IPC_CANCELED` | the peer died, or the endpoint was destroyed, while this thread waited |
| 9 | `ERR_NO_TRANSFER` | the message arrived but the capability sent with it did not (see [Endpoint IPC](ipc.md)) |
| 10 | `ERR_MAPPED` | a page table or page is already there, or the table is not empty (see [Address spaces](address-spaces.md)) |
| 11 | `ERR_NOT_MAPPED` | nothing is mapped or linked at that place |
| 12 | `ERR_NO_TABLE` | a page table that the call needs is not linked |

New codes are appended; existing values never change.

## Number ranges

| Range | Use |
|---|---|
| `0` | always invalid: a zeroed register must never mean something |
| `1`-`63` | native TriOS calls (`63` is `SYS_KTEST_DONE`, which exists only in the in-kernel test build; normal kernels answer `ERR_NOSYS`) |
| `64` and above | reserved for personality servers (Linux, BSD, Redox compatibility, Phase 8) |

Any number that is not assigned returns `ERR_NOSYS`; the calling thread keeps running.

## Calls

| # | Name | Arguments | Result (`a1`) | Effect |
|---|---|---|---|---|
| 1 | `SYS_PUTC` | `a0` = byte (only the low 8 bits are used) | 0 | print one byte on the debug console |
| 2 | `SYS_YIELD` | none | 0 | give up the CPU; the thread stays runnable |
| 3 | `SYS_EXIT` | `a0` = exit status | does not return | the thread becomes `Dead`; its status is recorded |
| 4 | `SYS_GETTID` | none | thread id | return the caller's thread index |
| 5 | `SYS_SLEEP` | `a0` = ticks | 0 | block for that many timer ticks (about 100 ms each on QEMU `virt`); 0 acts as `SYS_YIELD` |
| 6 | `SYS_CAP_COPY` | `a0` source slot, `a1` destination slot, `a2` rights mask | 0 | copy a capability with fewer rights |
| 7 | `SYS_CAP_MINT` | as 6, `a3` = badge | 0 | copy and badge an endpoint or notification capability |
| 8 | `SYS_CAP_DELETE` | `a0` slot | 0 | empty a slot |
| 9 | `SYS_CAP_REVOKE` | `a0` slot | 0 | remove everything derived from the capability |
| 10 | `SYS_CAP_INFO` | `a0` slot | kind \| rights << 8 (\| size bits << 16 for untyped) | inspect a capability |
| 11 | `SYS_UNTYPED_RETYPE` | `a0` untyped slot, `a1` kind, `a2` size bits, `a3` empty slot | 0 | make a frame, a thread, an endpoint, a notification, a page table, an address space or smaller untyped memory |
| 12 | `SYS_SEND` | `a0` endpoint slot, `a1` label, `a2` to `a5` words, `a6` capability slot or all ones | 0 | send a message, wait for a receiver |
| 13 | `SYS_RECV` | `a0` endpoint slot | label, words, badge in `a1` to `a6` | wait for a message |
| 14 | `SYS_CALL` | like `SYS_SEND` | the reply, as for `SYS_RECV` | send and wait for the answer |
| 15 | `SYS_REPLY` | `a1` label, `a2` to `a5` words | 0 | answer the caller being served |
| 16 | `SYS_REPLY_RECV` | `a0` endpoint slot, message | as `SYS_RECV` | reply, then wait for the next message |
| 17 | `SYS_SIGNAL` | `a0` notification slot | 0 | set signal bits |
| 18 | `SYS_WAIT` | `a0` notification slot | the bits | take the bits, block while there are none |
| 19 | `SYS_POLL` | `a0` notification slot | the bits | take the bits without blocking |
| 20 | `SYS_IRQ_BIND` | `a0` irq slot, `a1` notification slot | 0 | bind an interrupt to a notification |
| 21 | `SYS_IRQ_ACK` | `a0` irq slot | 0 | enable the interrupt again |
| 22 | `SYS_SET_FAULT_HANDLER` | `a0` thread slot, `a1` endpoint slot or all ones | 0 | send a thread's faults to an endpoint |
| 23 | `SYS_IRQ_GET` | `a0` interrupt control slot, `a1` interrupt number, `a2` empty slot | 0 | make an interrupt capability |
| 24 | `SYS_CAP_GIVE` | `a0` thread slot, `a1` source slot, `a2` empty slot in that thread, `a3` rights to keep | 0 | copy a capability into another thread's table |
| 25 | `SYS_PT_MAP` | `a0` page table slot, `a1` address space slot, `a2` address, `a3` level | 0 | link a page table into an address space |
| 26 | `SYS_FRAME_MAP` | `a0` frame slot, `a1` address space slot, `a2` address, `a3` access bits | 0 | map a frame |
| 27 | `SYS_FRAME_UNMAP` | `a0` address space slot, `a1` address | 0 | remove a page |
| 28 | `SYS_PT_UNMAP` | `a0` address space slot, `a1` address, `a2` level | 0 | remove an empty page table |
| 29 | `SYS_THREAD_CONFIGURE` | `a0` thread slot, `a1` address space slot or all ones, `a2` first instruction, `a3` stack pointer | 0 | set up a stopped thread |
| 30 | `SYS_THREAD_RESUME` | `a0` thread slot | 0 | start a configured thread |

Calls 6 to 11 are specified in [Capabilities](capabilities.md). They use arguments `a0` to `a3`, and still change
only `a0` and `a1`.

Call 22 is specified in [Fault forwarding](faults.md); it changes only `a0` and `a1`.

Call 24 is specified in [Capabilities](capabilities.md#handing-a-capability-to-another-thread-t49-adr-0021); it changes only `a0` and `a1`.

Calls 25 to 28 are specified in [Address spaces and mapping](address-spaces.md); they change only `a0` and `a1`. Calls 29 and 30 are specified in [Threads](threads.md), and also change only `a0` and `a1`.

Call 23 is specified in [Capabilities](capabilities.md#the-root-task-and-its-boot-capabilities-t48-adr-0020); it changes only `a0` and `a1`.

Calls 17 to 21 are specified in [Notifications and interrupts](notifications.md); they change only `a0` and `a1`.

Calls 12 to 16 are specified in [Endpoint IPC](ipc.md). They are the one exception to "only `a0` and `a1` change": a message
is carried in `a1` to `a5` and a receive also returns a badge in `a6`, so these calls may change `a0` to `a6`. They never
change any other register, and `a7` is preserved.

`SYS_PUTC` is a debugging aid and will be replaced by a console server in Phase 6.

## Guarantees checked by tests

* Only `a0` and `a1` change across a call (`a0` to `a6` for the IPC calls 12 to 16), and `a7` is preserved (unit test `syscalls_change_only_a0_and_a1`, and `ipc_calls_change_only_the_registers_they_should`).
* Unassigned numbers, including 0 and every number from 64 up, fail with `ERR_NOSYS` and do not disturb the caller.
* The C header and the Rust constants agree (unit test `constants_match_the_shared_c_header`).
* The same properties are checked from real user mode by the in-kernel tests (`make ktest`).

## Compatibility with Linux numbering

On RISC-V Linux the number is also in `a7`, the arguments are in `a0`-`a5`, and the result comes back in `a0`
(negative errno). TriOS's native calls use a different result convention on purpose. A Linux personality
(Phase 8) will intercept calls in the personality range and translate the results.
