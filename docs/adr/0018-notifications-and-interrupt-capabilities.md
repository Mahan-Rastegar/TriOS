<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0018: Notifications and interrupt capabilities: signal bits, bound interrupts, mask until acknowledged

- **Status:** proposed (written 2026-12-20 with task T4.6; waiting for the author's decision)
- **Date:** 2026-12-20

## Context

Endpoint IPC (ADR-0016) is synchronous: both sides must meet. A device driver also needs the opposite: a way to be told
that something happened without the sender waiting for it. An interrupt handler cannot block, and a thread that is busy
must not lose the event. The kernel needs an asynchronous object, and a way to turn a hardware interrupt into a message
for a user-space driver (ADR-0013 puts drivers in user space as file servers).

## Decision

1. **A notification is a word of 64 signal bits** (as in seL4). `SYS_SIGNAL` ORs the badge of the capability used into the
   word; an unbadged capability signals bit 0. `SYS_WAIT` returns the word and clears it, and blocks while it is zero.
   `SYS_POLL` does the same without blocking. A signal never blocks and nothing is queued but the bits, so repeated
   signals merge and the kernel needs no memory that grows with load (ADR-0009).
2. **A thread that waits gets the bits at once.** When a thread is waiting, a signal hands it the badge directly and does
   not touch the word. When several wait, the one that has waited longest is served, as in ADR-0016.
3. **A notification is 16 bytes of untyped memory** (`SYS_UNTYPED_RETYPE` kind 5, size 4), with all rights. At most 16
   exist. It is destroyed when the last capability to it goes, and its waiters are released with `ERR_IPC_CANCELED`.
   `WRITE` is needed to signal, `READ` to wait or poll.
4. **An interrupt capability (`Irq`) names one PLIC source, 1 to 31, except the UART (10), which the kernel serves.**
   Only the kernel creates these (the root task gets them at boot, T4.8); they cannot be retyped, copied into another
   kind or invented.
5. **`SYS_IRQ_BIND` ties an interrupt to a notification.** From then on every interrupt signals the notification with the
   badge of the notification capability named at bind time. Binding enables the interrupt in the PLIC; binding again
   replaces the old binding.
6. **A fired interrupt stays masked until acknowledged.** The kernel completes the claim with the PLIC, signals the
   notification and disables the source. The handler talks to the device and then calls `SYS_IRQ_ACK`, which enables it
   again. This is seL4's discipline and stops a level-triggered device that has not been serviced from interrupting
   forever.
7. **When the notification is destroyed its interrupts are unbound and left disabled.**

## Alternatives considered

* **Deliver an interrupt as an IPC message to an endpoint.** Needs a receiver that waits, or a queue; a signal needs
  neither.
* **A counter instead of bits.** Cannot tell sources apart; the badge bits let one notification collect several
  interrupts and events (the handler sees which).
* **Keep the interrupt enabled and rely on the driver to be fast.** An unserviced level-triggered device would take the
  whole CPU.
* **Let user code create `Irq` capabilities from untyped memory.** An interrupt is a hardware resource, not memory; only
  the thing that owns the hardware (the kernel, then the root task) can give it out.

## Consequences

* The HAL gets two bit masks in `HalAction` (`irq_enable_mask`, `irq_disable_mask`) and a function to enable and disable
  a PLIC source. Only sources 1 to 31 can be bound, because the PLIC enable word of the current platform covers 32
  sources; more need a second word.
* There is no way yet to unbind an interrupt without destroying the notification; rebinding replaces it.
* The first real driver (T6.x) will show whether one notification per interrupt is enough.
* The in-kernel tests exercise the logic by calling the trap handler with an interrupt number. QEMU's `virt` machine has
  no device in the test image that interrupts, so the PLIC enable path itself is built and linked but not triggered.
