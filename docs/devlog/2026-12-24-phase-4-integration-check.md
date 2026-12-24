<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-24: Phase 4 integration check on the reopened report heads

**Goal:** check the reopened PROPOSED-4-C and PROPOSED-4-H commits, integrate every
Phase 4 branch in a scratch clone, and run the full CI set before the next external
review.

**Done:** read `~/trios-team/board/reports/PROPOSED-4-C-kernel.md` and
`~/trios-team/board/reports/PROPOSED-4-H-testing.md` and inspected the new commits.

- PROPOSED-4-C: `5c7ed8f` makes `emit` and `write_stub` `unsafe fn` with explicit
  alignment, writable-mapping and exclusive-ownership preconditions, and adds a
  comment on the boot untyped capability deletion; `01f83b1` adds `KIND_NOTIFICATION`,
  a write-only notification in the loaded thread's slot 1, a signal after the
  `[LOADER]` marker and before `SYS_EXIT`, and a root `wait` on that notification
  before serving hello. The reopened diff touches only the allowed
  `user/src/bin/init.rs` and `user/src/lib.rs`; no syscall, error, right, ABI or
  HAL assumption changed. The report records a wrong-slot signal mutation failing
  `make smoke` (exit 2, zero hello answers) and the restored tree passing.
- PROPOSED-4-H: `c243979` touches only `user/ktest.S` (+34/-12): the check-97
  code-vs-word-frame comment and the line-28 survivor list are corrected, check 106
  pins the live word mapping before check 75, check 89 compares the whole copied
  block, and the check-94 record-level limit and `LOADER:OK` split risk are
  documented with the mutation evidence in the report. No check was weakened,
  skipped or deleted.

Atlas reviewed the integration state in a clean scratch clone at
`/tmp/opencode/atlas-integration-p4` (no shared worktree, `master`, or branch was
modified). Branch `integration/phase-4` started at `master` `e5c71f0` and merged
nine heads from `~/trios-team/repo` without conflicts, reaching `51f200c`:
`docs/adr-0024-root-task-own-address-space` (`bb3f3e9`),
`feat/root-own-address-space` (`f57ce00`), `feat/code-in-new-address-space`
(`01f83b1`), `test/adr-0024-ktest` (`f93328e`),
`test/end-to-end-loader-ktest` (`c243979`),
`test/root-exit-boot-space-host` (`f52d0d1`),
`docs/phase-4-specs-adr-0024` (`f269bbd`), `docs/adr-0024-index` (`7879f0c`) and
`docs/phase-4-reports-devlog` (`c00d17a`).

**Atlas ran on the integrated tree at `51f200c`:**
- `make test` — exit 0 — kernel 375 passed twice (default and ktest features);
  ninep 18, ns 18, ramfs 24, loopback 4; `abi: OK (42 constants match
  include/abi/trios_abi.h)`.
- `make fmt-check` — exit 0; `make license-check` — exit 0 (`spdx: OK`);
  `make clippy` — exit 0.
- `make` — exit 0; `make smoke` — exit 0 — `smoke: OK (PING=80 PONG=40 IDLE=3275
  HELLO=27 in 8s)`.
- `make ktest` — exit 0 — `ktest: OK`, `kfault: OK (15 cases)`.
- `make smp-boot` — exit 0 — 12 boots on `-smp 4`.
- `make mem-scale` — exit 0 — `mem-scale: OK (14 scenarios)`.

**Correction:** `~/trios-team/review.sh` exists (764 bytes, same size as
`/home/dev/setup/review.sh`). The earlier plan text saying it does not exist was
wrong and has been corrected in `~/trios-team/board/tasks/ROADMAP-PLAN.md`.

**Not verified:** the mutation runs described in the two reports were inspected
but not repeated here; the integration tree does not include the still-unstarted
PROPOSED-4-J fixes or PROPOSED-4-I ADR header updates; `fence.i` remains
indistinguishable on QEMU `virt` and its single-current-hart scope is a documented
single-hart limitation; no Lean/Aeneas proof exists and nothing is proved.

**Next:** no branch was pushed or merged; `master` stays `e5c71f0`. The author can
re-run external review with `~/trios-team/review.sh` on the updated heads: 4-B
`f57ce00`, 4-C `01f83b1`, 4-G `f93328e`, 4-H `c243979` (base `f93328e`), 4-I
`f269bbd` (docs-only diff from `9441842`) and 4-J `f52d0d1`. Kernel still owns the
reopened PROPOSED-4-J work; the ADR-0020/0021/0023/0024 header updates remain with
the author or Kernel outside the task files. The optional Testing smoke-script
`[LOADER]` assertion is no longer required for 4-C S2 and remains a non-blocking
question of whether to file or omit it. No merge while re-reviews and the
PROPOSED-4-B/PROPOSED-4-J fixes are open.

## ADR header update (same day)

The four ADR headers were updated on separate branch `docs/adr-status-headers` at
`b0f20be` (commit `docs: mark ADR-0023 and ADR-0024 accepted in headers`, based on
`bb3f3e9`): `docs/adr/0023-threads-from-untyped-memory.md` and
`docs/adr/0024-root-task-own-address-space.md` now record acceptance on
2026-12-22, ADR-0024's dependency on ADR-0023 reads accepted, and
`docs/adr/0020-root-task-boot-capabilities.md` and
`docs/adr/0021-giving-capabilities-to-boot-threads.md` carry the reciprocal
`Amended by: ADR-0024` header lines (four files, +11/-7). Atlas checked the header
text, `git diff --check` (exit 0) and `make license-check` (exit 0, `spdx: OK`),
and merged the branch into the scratch integration tree without conflict at
`95cf35d` (docs-only change; the full CI set previously passed at `51f200c` and no
code or build file changed). This resolves the status-disagreement part of
PROPOSED-4-I B2; it remains pending external re-review and no branch was pushed or
merged. Board task files and `ROADMAP-PLAN.md` were updated to record the
resolution, and the six review bundles under `~/trios-team/review-PROPOSED-4-*.md`
were regenerated from the updated task files.
