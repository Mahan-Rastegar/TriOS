<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-23: Phase 4 address-space reports and integration check

**Goal:** process the Kernel report for PROPOSED-4-C (put code into a new address space end to end) and
the Testing report for PROPOSED-4-G (ADR-0024 ktest cases), and decide the next Phase 4 work.

**Done:** checked both branches against `fef475c` and re-ran the full CI set on a clean temp checkout
integrating PROPOSED-4-B (`fef475c`), PROPOSED-4-C (`9441842`) and PROPOSED-4-G (`f93328e`):
`make test`, `make fmt-check`, `make license-check`, `make clippy`, `make`, `make smoke`, `make ktest`,
`make smp-boot` and `make mem-scale` all pass. The loader maps a frame writable at `0x4020_0000`, writes
a marker stub, unmaps the writable view, runs `fence.i`, maps the frame read-execute in a new
`AddressSpace` and starts a thread that runs it. Testing remapped the old slot-14 assumptions and added
ktest checks 37-78 for ADR-0024.

**What broke / was learned:** PROPOSED-4-G is partial because its root-exit/frame-accounting clause
cannot be expressed in `user/ktest.S` (the root thread must stay alive for the expected dead mask);
that host-test gap is split to PROPOSED-4-J (Kernel). PROPOSED-4-C adds two user-space `unsafe` uses
(`core::ptr::write_volatile` in `init.rs` and inline `fence.i` assembly in `user/src/lib.rs`), with no
kernel `unsafe`; under the stop-and-ask rule the human must confirm them before merge. The ADR-0023 and
ADR-0024 files and specs still show `proposed` pending author/Kernel status updates.

**Next:** human confirmation of the PROPOSED-4-C user-space `unsafe`; start Kernel PROPOSED-4-J and
Testing PROPOSED-4-H (at most two active agents), then Verification PROPOSED-4-F. Kernel PROPOSED-4-I
follows PROPOSED-4-F; no branch was pushed or merged.

**Later the same day:** PROPOSED-4-J reported done on `test/root-exit-boot-space-host` (`f52d0d1`): a
safe `reap_dead_space` helper in `sched.rs` used by production `ffi.rs`, plus the root-exit host test in
`aspace.rs`, with no new `unsafe`. Atlas re-ran the full CI set on a clean temp checkout integrating
4-B + 4-C + 4-G + 4-J (369 host tests, smoke, ktest, smp-boot, mem-scale all pass). PROPOSED-4-G is
closed across 4-G + 4-J; Testing's PROPOSED-4-H branch `test/end-to-end-loader-ktest` is active at
`f93328e`. Verification can now start PROPOSED-4-F.

**Later:** Verification delivered an expanded PROPOSED-4-F report covering the previously missing README
items and more of the HAL `unsafe` table, but Atlas returned it as partial again: `ffi.rs::report` and
`ffi.rs::ktest_done` are still not mapped, `write_bytes` at line 524 is wrongly attributed to
`reap_dead_spaces`, `rust_ktest_fault_case` is misnamed, and the "Not yet covered" assessment does not
distinguish implementation from verification coverage. Verification must correct those points before
PROPOSED-4-I starts. PROPOSED-4-H remains the other active agent task.
