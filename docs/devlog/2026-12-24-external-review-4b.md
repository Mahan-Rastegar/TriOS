<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-24: External reviews of PROPOSED-4-B, PROPOSED-4-C and PROPOSED-4-G and routing of findings

**Goal:** record the external review of PROPOSED-4-B (`feat/root-own-address-space` at
`fef475c`) and route every finding to a fix, rejection or escalation before any merge
recommendation.

**Done:** reviewed the returned external review findings and recorded them in
`~/trios-team/board/tasks/PROPOSED-4-B-root-own-address-space.md` and in
`~/trios-team/board/tasks/ROADMAP-PLAN.md` (Phase 4 state, task rows, detail notes and merge
preconditions). The review returned **B1 BLOCKING** on `fef475c`:
`MapState::remove_space_records` (`src/kernel/src/mapping.rs:527-557`, called from
`src/kernel/src/ffi.rs:498`) drops mapping records and unlinks user tables but may leave PTE
entries in a table that another thread can relink, letting an unrecorded mapping outlive
deletion; the existing test at `src/kernel/src/aspace.rs:635`/`:656` asserts the PTE remains
valid after cleanup/destruction. The review also returned S1 (threads configured via slot 14
are untested: `satp`/ASID recognition by `take_dead_space`, and delete/revoke of slot 14
must not end such a thread), S2 (no test fails if the cleanup call is removed or ordered
after `destroy_user_space`), S3 (ADR-0024 in the branch diff still says `proposed`), S4 (the
branch cannot merge alone), and a non-blocking NOTE that `src/kernel/src/notify.rs:248`
discards `insert_root`'s result. The reviewer did not check `destroy_user_space`,
`mapping::apply`, `take_dead_space`, `SYS_THREAD_CONFIGURE`, the real layout against the test,
or dead-thread table clearing, and ran no tests.

**What broke / was learned:** the earlier four-branch integration CI at `77b85f1` is real but
does not close review: it passed before this review, and the B1 finding is a blocking merge
stop. B1 and S1 are routed back to Kernel on `feat/root-own-address-space` (fix or disprove B1
with a relink/translate test, add S1 tests, consider/fix or explain the `notify.rs:248` NOTE).
S2 is routed to a PROPOSED-4-J follow-up on `test/root-exit-boot-space-host` sequenced after
the 4-B fix so only one Kernel task writes `src/kernel/src/aspace.rs`. S3 is outside 4-B's
files and remains pending with the author/Kernel for ADR status updates; S4 is recorded as a
merge-order rule (merge 4-B with 4-C/4-G or an approved integration and re-run full CI after
the fix). At that point the remaining external reviews (4-G, 4-J, 4-I, 4-H) had not
been run; PROPOSED-4-C was reviewed next (below). 4-B must be re-reviewed after its fix.

**Next:** open Kernel with the reopened `PROPOSED-4-B-root-own-address-space.md`; after its
report, open Kernel with PROPOSED-4-J for the S2 cleanup-order check. The human runs external
review one branch at a time for 4-G, 4-J, 4-I and 4-H, and re-runs 4-B after the fix. After the
kernel changes, Atlas re-runs the full integration CI on the new heads. No branch was pushed
or merged.

## Second review: PROPOSED-4-C (`feat/code-in-new-address-space` at `9441842` cumulative diff)

**Done:** recorded the returned PROPOSED-4-C external review in
`~/trios-team/board/tasks/PROPOSED-4-C-code-in-new-address-space.md`,
`~/trios-team/board/tasks/PROPOSED-4-B-root-own-address-space.md` (added the reviewer's
`MapState::collect` check to B1 and the boot-table `invariant_holds` note) and
`~/trios-team/board/tasks/ROADMAP-PLAN.md`. The review returned:

- **B1 BLOCKING — inherited from 4-B:** `remove_space_records` drops records/unlinks surviving
  untyped tables but leaves live PTE entries; tests at `aspace.rs:634`/`:654` even assert
  `PTE_V` stays set. The reviewer asks to check `MapState::collect` for the same issue on
  retyped spaces. Commit `9441842` itself changes only `user/src/bin/init.rs` and
  `user/src/lib.rs`; the cumulative diff is because 4-C is based on unmerged 4-B.
- **S1 — inherited from 4-B:** threads configured via slot 14 / ASID recognition by
  `take_dead_space` are untested; if configure builds a different ASID it could be blocking.
  Routed to 4-B.
- **S2 — new, on 4-C:** the root loader at `user/src/bin/init.rs:167` checks only that
  `thread_resume` returned 0 and never observes the `[LOADER]` marker or the loaded thread's
  exit, so a faulting or missing stub would still let hello start and `make smoke` pass.
  Routed to Kernel on `feat/code-in-new-address-space` (or a proposed Testing task if a smoke
  script check is needed, since 4-C excludes `scripts/**`).
- **S3 — inherited:** the cleanup call in `ffi.rs:498` is untested (this is 4-B's S2).
  Routed to the PROPOSED-4-J follow-up.
- **S4 — new, on 4-C:** `emit`/`write_stub` are safe fns that write to any address.
  Routed to Kernel on 4-C to make them `unsafe fn` or constrain the address; no unconfirmed
  unsafe outside the confirmed user-space `write_volatile`/`fence.i` scope.
- **S5 — docs/escalate:** ADR says `proposed` and says implementation branches update specs
  while tasks defer docs to 4-I. Covered by PROPOSED-4-I specs plus pending author/Kernel ADR
  status updates; no 4-C edit.
- **NOTEs:** cumulative diff scope confirmed; `notify.rs:247` `insert_root` result; missing
  `invariant_holds` boot-table rule; `fence.i` single-hart scope (record in 4-I/T5.8 and
  revisit before SMP); 4-B/4-C need 4-G. The reviewer ran no builds/tests and had no repo.

**Next:** sequentially open Kernel with 4-B (fix or disprove B1, S1 tests, notes), then 4-C
(fix S2 and S4 after the 4-B fix), then PROPOSED-4-J (cleanup-order test). The human still
runs external review for 4-J, 4-I and 4-H and re-reviews 4-B/4-C after fixes (4-G was
reviewed next; below). No merge while B1 stands; no branch pushed or merged.

## Third review: PROPOSED-4-G (`test/adr-0024-ktest` at `f93328e` cumulative diff)

**Done:** recorded the returned PROPOSED-4-G external review in
`~/trios-team/board/tasks/PROPOSED-4-G-adr-0024-ktest.md`,
`~/trios-team/board/tasks/PROPOSED-4-B-root-own-address-space.md`,
`~/trios-team/board/tasks/PROPOSED-4-C-code-in-new-address-space.md`,
`~/trios-team/board/tasks/PROPOSED-4-J-root-exit-boot-space-host-test.md` and
`~/trios-team/board/tasks/ROADMAP-PLAN.md`. The review returned:

- **B1 BLOCKING (unconfirmed) — inherited cleanup/untyped-memory concern:** purge clears
  capabilities and `MapState` records but writes no PTEs, so `destroy_user_space` still walks
  user tables linked in the boot space; the test's untyped pages at `0x9000_0000` are outside
  the pool, so it does not prove real untyped pages are safe. Reviewer asks to show
  `destroy_user_space`/`FrameSource::free` cannot accept untyped memory or clear those PTEs,
  and add a test with untyped memory placed as the real boot plan places it.
- **S1 — cleanup-call test:** no test fails if the purge call is deleted; needs a root-exit
  test through `reap_dead_spaces`. Same as 4-B S2 / 4-C S3.
- **S2 — rejected with evidence:** reviewer claims removing `space.boot ||` from
  `MapState::collect` leaves checks 75–78 passing and the ktest comment at `user/ktest.S:297–300`
  is wrong for the space record. Testing's mutation M2 removed that exemption and
  `make ktest` failed check 76 (`dead, should be alive: 19`); `threads.rs::is_doomed` kills the
  live child in the boot space when `MapState` loses the space after check 73's delete runs
  `collect_objects`. The comment holds for both the space record and the kernel level-1
  table; check 75 is a harmless second delete. No Testing edit required.
- **S3 — docs:** specs/ABI not updated in this branch and ADR still `proposed`; covered by
  PROPOSED-4-I's eight `docs/spec/*.md` edits (including `syscall-abi.md`) plus pending
  author/Kernel ADR status updates.
- **S4 — cumulative diff confirmed:** base is `bb3f3e9` (ADR-0024) + `fef475c` (4-B) + the two
  4-G commits `fab97aa`/`f93328e`, which touch only `user/ktest.S`.
- **NOTEs:** `mapping.rs:243` `reserved` covers every boot space while comment/ADR say root
  only (routed to 4-B to align); `notify.rs:247` already with 4-B; `ktest.S:251` check 44
  would pass without the reservation due to the kernel-table flag, while checks 40/42/43
  discriminate (Testing mutations M1a/M1c/M1b). Reviewer did not read the frame allocator,
  `destroy_user_space`, `take_dead_space`, boot untyped plan, ASID handling, pending removals,
  `scripts/ktest.sh`, 4-J or mutation reports, and ran no tests.

**Next:** B1 extends 4-B (Kernel proof/test; real-placement cleanup test), and 4-J adds the
real-boot-plan placement plus the cleanup-order mutation check after the 4-B fix. 4-G needs
no Testing edit but its cumulative branch must be re-reviewed after the 4-B fix is included.
The human still runs external review for 4-J, 4-I and 4-H. No branch pushed or merged.
