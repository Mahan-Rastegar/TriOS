<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Notifications and interrupts (version 0)

Normative. Decision record: ADR-0018 (accepted). Implementation: `src/kernel/src/notify.rs`. Numbers and error codes are
in [System call ABI](syscall-abi.md) and `include/abi/trios_abi.h`.

## Notification

A notification holds one word of 64 signal bits, initially zero. It is made from untyped memory with
`SYS_UNTYPED_RETYPE` (kind 5, size 2^4 bytes, see [Capabilities](capabilities.md)); the capability has all rights. The
kernel keeps up to 16. It exists while a capability to it exists; when the last one goes, threads waiting at it are
released with `ERR_IPC_CANCELED` and interrupts bound to it are unbound.

## Calls

| Number | Name | Arguments | Result in `a1` | Behaviour |
|---|---|---|---|---|
| 17 | `SYS_SIGNAL` | `a0` notification slot (`WRITE`) | 0 | Set the badge bits of the capability (bit 0 if it has no badge). If a thread waits, give it the bits instead. Never blocks. |
| 18 | `SYS_WAIT` | `a0` notification slot (`READ`) | the bits | Take and clear the word. If it is zero, block until a signal. |
| 19 | `SYS_POLL` | `a0` notification slot (`READ`) | the bits, or 0 | Take and clear the word; never blocks. |
| 20 | `SYS_IRQ_BIND` | `a0` irq slot (`WRITE`), `a1` notification slot (`WRITE`) | 0 | Bind the interrupt to the notification and enable it. |
| 21 | `SYS_IRQ_ACK` | `a0` irq slot (`WRITE`) | 0 | Enable the interrupt again after it fired. |

These calls change only `a0` and `a1`. Errors: `ERR_INVALID_ARG` (slot out of range, wrong kind of capability),
`ERR_EMPTY_SLOT`, `ERR_NO_RIGHT`; `SYS_IRQ_ACK` also gives `ERR_INVALID_ARG` for an interrupt that is not bound. A
refused call changes nothing. A waiter that is woken by a signal has `a0 = ERR_OK`, `a1 = bits`; one released because the
notification was destroyed has `a0 = ERR_IPC_CANCELED`.

Several waiters: the one that has waited longest gets the bits. A woken thread goes to the back of its priority's queue and
preempts the running thread if it outranks it (the check at the end of every trap).

## Interrupt capabilities

An `Irq` capability's `object` is a PLIC source number, 1 to 31, never 10 (the UART). Only the kernel creates them: the root task asks it to with `SYS_IRQ_GET`
(see [Capabilities](capabilities.md), ADR-0020), and `KernelState::grant_irq` does the same inside the kernel. When a bound interrupt fires:

1. the HAL claims it and the kernel reports `ack_external_irq` as for any interrupt;
2. the kernel signals the bound notification with the badge it was bound with (bit 0 if the capability had no badge);
3. the kernel asks the HAL to disable the source (`HalAction::irq_disable_mask`) and marks it *masked*.

`SYS_IRQ_ACK` (or binding again) clears the mark and asks the HAL to enable the source (`irq_enable_mask`). An interrupt
that is not bound is only completed.

## Rules that always hold

Clause 6 of `KernelState::invariant_holds` (`notify_invariant_holds`):

1. A thread blocked in `Wait(n)` waits at a notification that exists, and its word is zero.
2. An interrupt is bound only if it can be granted (1 to 31, not the UART) and its notification exists.
3. Only a bound interrupt can be masked.

## Not specified yet

* Unbinding an interrupt without destroying the notification, and interrupts above 31.
* Timeouts on `SYS_WAIT`; signalling a thread directly.
