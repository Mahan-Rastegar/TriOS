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
kernel `unsafe`; under the stop-and-ask rule the author must confirm them before merge. The ADR-0023 and
ADR-0024 files and specs still show `proposed` pending author/Kernel status updates.

**Next:** author confirmation of the PROPOSED-4-C user-space `unsafe`; start Kernel PROPOSED-4-J and
Testing PROPOSED-4-H (at most two tasks in progress), then Verification PROPOSED-4-F. Kernel PROPOSED-4-I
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
PROPOSED-4-I starts. PROPOSED-4-H remains the other active task.

**Later:** Verification's final PROPOSED-4-F report (169 lines) fixed the remaining issues: `write_bytes` line 524 is in `report()` `Event::ZeroMemory`, `reap_dead_spaces` is called from `rust_kernel_handle_trap:442`, `rust_ktest_fault_case` and `Event::KtestDone` names are correct, and summary counts match the rows (16 valid mapped entries, 3 missing entries with proposed rows, 2 corrected misattributions). PROPOSED-4-F is **done**; repository stayed clean. Kernel PROPOSED-4-I is ready from `9441842` (`docs/phase-4-specs-adr-0024`) to update `docs/spec/**`. Still open for the author: confirmation of PROPOSED-4-C user-space `unsafe` before merge; no branch was pushed or merged.

**Later:** the author confirmed the two PROPOSED-4-C user-space `unsafe` uses (`core::ptr::write_volatile`
in `user/src/bin/init.rs` and inline `fence.i` assembly in `user/src/lib.rs`) on 2026-12-23. The board
status and `ROADMAP-PLAN.md` now record that no stop-and-ask remains on 4-C; the integration of 4-B
(`fef475c`) + 4-C (`9441842`) + 4-G (`f93328e`) + 4-J (`f52d0d1`) has passed the full CI set and is
ready for external review before any merge recommendation. The active PROPOSED-4-H (Testing) and PROPOSED-4-I
(Kernel) reports are still outstanding; no branch was pushed or merged.

**Later:** Kernel delivered the PROPOSED-4-I report on branch `docs/phase-4-specs-adr-0024` at commit
`27e6297` (based on `9441842`): eight `docs/spec/*.md` files changed (147 insertions, 43 deletions), no
code/tests/ABI, `git diff --check` clean, `make license-check` passes (`spdx: OK`). The spec updates
record ADR-0023/0024 as accepted, fix the slot-0 self-capability contradiction, describe slot 14/`a3`,
the reserved `0x4000_0000..=0x401F_FFFF` range in root's boot space, boot-space cleanup and the trusted
loader's unmap + `fence.i` ordering, and remove stale notes in `ipc.md`, `faults.md` and
`syscall-abi.md`. Atlas returned the report for one correction before done: `docs/spec/capabilities.md`
and `docs/spec/address-spaces.md` state that slot 14 is "always" root's capability / "never a free
slot", contradicting ADR-0024 point 5 and the specs' own deletion/revocation text — the statements must
be scoped to boot entry, after which root may delete, revoke, copy or give the capability and reuse
the slot. PROPOSED-4-H remains open on Testing branch `test/end-to-end-loader-ktest` at `f93328e` with
no new commit or report yet. No branch was pushed or merged; external review remains to be run for the
mergeable branches once 4-I is corrected.

**Later:** Kernel amended the slot-14 wording at `f269bbd` (`docs: scope slot 14 wording to boot entry`)
on `docs/phase-4-specs-adr-0024`: `docs/spec/capabilities.md` and `docs/spec/address-spaces.md` now say
slot 14 holds root's boot `AddressSpace` capability at boot entry, the initial `a3` never names it, and
root may delete, revoke, copy or give the capability and reuse the emptied slot (ADR-0024 point 5).
Atlas verified the diff still touches only the eight `docs/spec/*.md` files (all within the allowed list), `git diff --check`
is clean and `make license-check` passes (`spdx: OK`). PROPOSED-4-I is **done** and ready for external
review; PROPOSED-4-H remains the active task and external review is pending for 4-B/4-C/4-G/4-J and
4-I. No branch was pushed or merged.

**Later:** Testing delivered PROPOSED-4-H on `test/end-to-end-loader-ktest` at `12294e2` (base
`f93328e`): +152/-0 lines limited to the allowed `user/ktest.S` and `scripts/ktest.sh`. Checks 79-105
write a frame through root's slot-14 boot `AddressSpace` capability at `0x40200000`, prove W^X
refusals (access bits 6, 7 and 2 refused), unmap the writable view, run `fence.i`, map the same frame
`READ|EXECUTE` both in root's boot space and in a new `AddressSpace`, and run a retyped thread that
prints `LOADER:OK` and stores a read-back word checked by the script. Atlas reviewed the diff (no
existing check changed), accepted the documented QEMU `virt` limitation that `fence.i` presence
cannot be distinguished from its absence, and ran the full CI set on a clean temp clone integrating
4-B + 4-C + 4-G + 4-J + 4-I + 4-H at `77b85f1`: `make test` (369 passed), `make fmt-check`,
`make license-check`, `make clippy`, `make`, `make smoke` (`HELLO=27`), `make ktest`, `make smp-boot`
and `make mem-scale` all pass. PROPOSED-4-H is **done**. No phase task remains open on the board;
external review is required for the six unmerged branches (4-B, 4-C, 4-G, 4-J, 4-I, 4-H), ADR-file
status updates remain outside Atlas ownership, and PROPOSED-4-E phase closure still requires those plus
the author's approval. No branch was pushed or merged.
