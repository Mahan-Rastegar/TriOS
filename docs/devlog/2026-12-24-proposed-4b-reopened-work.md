<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-24: PROPOSED-4-B reopened work checked

**Goal:** check Kernel's reopened PROPOSED-4-B work on `feat/root-own-address-space`
against the 2026-12-24 external review findings before giving Kernel the next task.

**Done:** read `~/trios-team/board/reports/PROPOSED-4-B-kernel.md` and verified the branch at
`f57ce00` (commits `08b64fa`, `556c0cf`, `f57ce00` on `fef475c`). The reopened diff from
`fef475c` touches only the four allowed kernel files (`aspace.rs`, `mapping.rs`, `notify.rs`,
`threads.rs`, +517/-7), adds no `unsafe`, no syscall/error/right/ABI change, and `git
diff --check` is clean. The cumulative `master...branch` diff still includes ADR-0024
`bb3f3e9` and the two earlier 4-B commits as designed.

Kernel addressed:
- **B1/B2:** added boot-cleanup and `collect`/capability-delete relink-and-translate tests
  asserting the old leaf is cleared, `translate` returns `None`, no mapping/capability grants
  it, and `SYS_FRAME_UNMAP` returns `ERR_NOT_MAPPED`; added a `meminit::plan`-based 128 MiB
  RAM test placing untyped memory outside `plan.pool`, showing `FrameAllocator::free` rejects
  it as `OutOfRange` with free count unchanged, cleanup leaves untyped PTEs untouched, and
  `destroy_user_space` returns only `PROGRAM_FRAMES` once. Kernel reported a temporary
  mutation removing `mem.zero_frame(table)` failed both relink tests (exit 101) and restored
  cleanly; Atlas inspected the tests and did not independently repeat the temporary mutation.
- **S1:** added tests for threads configured via slot 14: `satp`/ASID bits, `space_root`,
  `take_dead_space` while the configured thread is live, returning the root space once after
  it ends, and delete/revoke of slot 14 leaving the configured thread, root thread and boot
  space/link intact.
- **NOTEs:** `notify.rs` now asserts the slot-14 `insert_root` result; `MapState::invariant_holds`
  requires kernel tables to be level-1 `USER_BASE` links in a recorded boot space with a
  negative test; `is_boot_space`/`reserved` docs now match recorded boot-space behavior. No
  production change to `mapping::apply`, `destroy_user_space`, `FrameAllocator` or `meminit`.

Left open by design: S2 cleanup-order mutation test with PROPOSED-4-J, S3 ADR status/`Amended
by` updates outside this task, S4 merge-order rule.

**Atlas re-ran on a clean temp clone of `feat/root-own-address-space` at `f57ce00`:**
- `make test` — exit 0 — kernel 374 passed twice (default and ktest features), ninep 18,
  ns 18, ramfs 24, loopback 4, `abi: OK (42 constants match include/abi/trios_abi.h)`.
- `make fmt-check` — exit 0; `make license-check` — exit 0 (`spdx: OK`); `make clippy` — exit 0.
- `make` — exit 0; `make smp-boot` — exit 0 (`smp-boot: OK, 12 boots on -smp 4`).
- `make mem-scale` — exit 0 (`mem-scale: OK (14 scenarios)`).

**Not verified by Atlas:** `make smoke`/`make ktest` on this branch alone (still expected to
wait on out-of-scope PROPOSED-4-C/PROPOSED-4-G user assumptions), the temporary mutation run,
and full integration CI on the new heads. No Lean/Aeneas proof work exists yet; nothing is
proved.

**Next:** record the report as accepted for the reopened work and ready for external
re-review at `f57ce00` (not a merge recommendation). Open Kernel with the reopened
PROPOSED-4-C task next, then PROPOSED-4-J; Testing remains on the reopened PROPOSED-4-H task
(no path overlap). Author/human still needs to resolve ADR status headers for PROPOSED-4-I.
Re-review 4-B/4-C/4-G/4-H/4-I/4-J after fixes and re-run full integration CI on the new
heads. No branch was pushed or merged; `master` stays `e5c71f0`.
