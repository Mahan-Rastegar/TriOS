<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Fault forwarding (version 0)

Normative. Decision record: ADR-0019 (accepted). Implementation: `src/kernel/src/ipc.rs` (`deliver_fault`,
`set_fault_handler`). Numbers are in [System call ABI](syscall-abi.md) and `include/abi/trios_abi.h`.

## Setting a handler

`SYS_SET_FAULT_HANDLER` (22): `a0` = slot of a `Thread` capability with `WRITE`, `a1` = slot of an endpoint capability
with `WRITE`, or all ones to remove the handler. The badge of the endpoint capability is delivered with every fault of the
thread. Errors: `ERR_INVALID_ARG` (slot out of range, wrong kind, or the thread is dead), `ERR_EMPTY_SLOT`,
`ERR_NO_RIGHT`. A refused call changes nothing. Only `a0` and `a1` change.

## What happens on a fault

An exception in user mode other than a system call (illegal instruction, access or page fault, misaligned access, and so
on) is a fault. If the thread has a handler whose endpoint exists:

1. The thread stops and is blocked as if it had called the endpoint (`SYS_CALL`). It waits for a receiver if none waits.
2. The receiver gets `a0 = ERR_OK`, `a1 = FAULT_USER_EXCEPTION` (1), `a2 = scause`, `a3 = sepc`, `a4 = stval`,
   `a5 = 0`, `a6` = the badge.
3. The receiver holds the thread in its reply slot, as for any call (see [Endpoint IPC](ipc.md)).

Without a handler, the thread is killed (it becomes `Dead`, loses its capabilities and the kernel reports it).

## The answer

`SYS_REPLY` (or `SYS_REPLY_RECV`) with label `a1`:

* `FAULT_REPLY_RESUME` (0): the thread becomes runnable and continues at `sepc`; the faulting instruction runs again. Its
  registers are exactly as they were when it faulted.
* any other label: the thread is ended.

The words of the reply are ignored.

## When the handler goes away

The faulted thread is ended (not woken with an error) if the handler dies, receives again without replying, or its
endpoint is destroyed while the thread waits. If an endpoint is destroyed, every thread that had it as its handler loses
the handler and is killed by its next fault.

## Rules that always hold

Part of clause 5 of `KernelState::invariant_holds` (`ipc_invariant_holds`): a faulted thread is blocked in a call or
waiting for a reply, and a thread's fault handler names an endpoint that exists.

## Not specified yet

* Changing the registers or `pc` of the faulted thread from the handler; there is no call yet to read or write a
  thread's registers.
* Faults other than user exceptions; a limit on how often a thread may be resumed.
