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

**Not done yet:** T4.4 to T4.8 (IPC, notifications, fault forwarding, root task), mapping frames, retyping to threads.
The capability and retype system calls have no end-to-end test on the real image; the host tests cover them, and the production
user programs do not call them yet.
