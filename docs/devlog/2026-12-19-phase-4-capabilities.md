<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-19: Phase 4 begins, the capability table

**Goal:** make access control concrete before adding IPC: what a capability is, where it lives, how it shrinks and how
it is taken back.

**What was done**

* Same day, before Phase 4: ADR-0011, ADR-0012 and ADR-0013 accepted by the author. ADR-0012 now includes seL4's
  classic scheduler features: a static domain schedule and a maximum controlled priority.
* T4.1: ADR-0014 (proposed) and `docs/spec/capabilities.md`. Flat table of 16 slots per thread, one derivation tree over
  all tables, rights only shrink, badges set once, every thread holds a capability to itself in slot 0.
* T4.2: `caps.rs` and system calls 6 to 10 (`SYS_CAP_COPY`, `MINT`, `DELETE`, `REVOKE`, `INFO`).

**What was learned**

* A first version of the "the invariant notices corruption" test passed for the wrong reason: raising the child's rights
  to `ALL` is legal when the parent has `ALL`. The test now lowers the parent instead. Mutation checks found two more
  gaps (the last slot of a table was never cleared in tests, and a cycle of equal capabilities was not tested).
* A failed copy must leave nothing behind: `mint` checks the badge before it writes the destination.

* T4.3: ADR-0015 (proposed). `SYS_UNTYPED_RETYPE` makes zeroed 4 KiB or 2 MiB frames, or smaller untyped objects, from an
  untyped capability; memory comes from a watermark and is reusable after a revoke when nothing made from it is left.

* T4.4: ADR-0016 (accepted) and `docs/spec/ipc.md`. Endpoints are retyped from untyped memory (16 bytes each, at most 16).
  `SYS_SEND`, `RECV`, `CALL`, `REPLY` and `REPLY_RECV` pass a label, four words and the sender's badge in registers, with no
  kernel buffer. Each thread has one implicit reply slot. Death of a client, death of a server, a server that receives
  again without replying, and the loss of the last capability to an endpoint all release the waiting threads with
  `ERR_IPC_CANCELED`. Clause 5 of the scheduler invariant covers the reply links and the waiters. The IPC calls are the one
  exception to "only a0 and a1 change"; they may change a0 to a6.

**What was learned (T4.4)**

* A woken thread does not preempt inside `ipc_syscall`: the priority check at the end of `handle_trap` already does it, so the
  IPC code only has to make the thread runnable.
* The random walk deadlocks when every thread waits; the test cancels one waiter then. Mutation checks on rights, the
  reply links, the reply cleanup and the result registers were all caught by the tests.

* T4.5 (2026-12-20): ADR-0017 (accepted). A message may carry one capability: the sender names a slot in `a6`, the
  receiver names an empty slot in `a6`; the kernel copies it as a child of the sender's capability. It needs `GRANT` on the
  endpoint capability. If the copy fails the message still arrives with `ERR_NO_TRANSFER`. Replies carry none. The larger
  transfer buffer is moved to the frame-mapping work.

* T4.6 (2026-12-20): ADR-0018 (accepted). Notifications are a word of signal bits (`SYS_SIGNAL`, `SYS_WAIT`, `SYS_POLL`),
  made from untyped memory like endpoints. An `Irq` capability (made by the kernel) is bound to a notification with
  `SYS_IRQ_BIND`; when the device interrupts, the kernel signals the notification, disables the source in the PLIC and
  waits for `SYS_IRQ_ACK`. `HalAction` gained two masks and the HAL a function to enable and disable a PLIC source.
  Limit: the host tests call the trap handler with an interrupt number; no device in the QEMU test image interrupts, so the
  PLIC enable and disable path is built and linked but never triggered.

* T4.7 (2026-12-20): ADR-0019 (accepted). `SYS_SET_FAULT_HANDLER` gives a thread an endpoint and badge for its faults.
  A user exception makes the thread call that endpoint with label 1 and the words scause, sepc, stval, 0; its registers
  are not touched. The handler's reply resumes it (label 0, the instruction runs again) or ends it (any other label). A
  faulted thread is ended if its handler dies, receives again without replying, or its endpoint goes. The handler cannot yet
  change the thread's registers or pc: that needs thread objects.

* T4.8 (2026-12-20): ADR-0020 (accepted). Thread 0 is the root task. At boot it receives `Untyped` capabilities for the
  eight largest untouched blocks (slots 1 to 8, largest first), an `IrqControl` capability (slot 9) and boot information in
  `a0` to `a3`. `SYS_IRQ_GET` makes `Irq` capabilities from the control (one per interrupt; revoking the control takes them
  all back), and `SYS_CAP_INFO` now tells the size of untyped memory. Limits: 16 slots per thread (ten are taken at boot) and
  no CNodes; still no end-to-end user test of these calls.

* T4.9 to T4.11 (2026-12-21): ADR-0021 (accepted). The root task gets a `Thread` capability for each other boot thread (slots
  10 to 13) and `SYS_CAP_GIVE` (24) copies a capability into another thread's table. `user/src/bin/init.rs` makes an endpoint, gives a
  badged send-only copy to `hello`, and serves it; `hello` calls it over IPC. `make smoke` checks the answers (HELLO count), the
  first end-to-end test of IPC, capabilities and the boot capabilities on the real image. The boot image's thread numbers
  changed (`bad` is thread 4). `docs/spec/boot-protocol.md` is written.

**Not done yet:** creating threads and address spaces from untyped memory, mapping frames (the rest of T4.3).
The capability, retype and IPC system calls have no end-to-end test on the real image; the host tests cover them, and the production
user programs do not call them yet.
