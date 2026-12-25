<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-25: PROPOSED-4-B Option A `a3` implementation verified

**Goal:** verify the Kernel's implementation of the author's Option A `a3`
decision on `feat/root-own-address-space` at `5653da0` (parent `f57ce00`),
re-run the claimed branch checks, re-run the full integration CI on the new
heads, and update the board.

**What was verified (by diff inspection):**

- `git diff f57ce00..5653da0 --stat` touches only `src/kernel/src/caps.rs`
  (+31) and `src/kernel/src/notify.rs` (+234/-22), both in PROPOSED-4-B's
  allowed files. No other file changed.
- `CapSpace::first_empty(space)` does a bounded scan of slots `0..CSLOTS`
  (`CSLOTS = 16`) and returns the lowest empty slot, `None` when the table is
  full or the space is out of range. `give_boot_caps` installs the untyped,
  interrupt-control, thread and slot-14 capabilities first and computes
  `a3 = first_empty(root)` only afterwards, so `a3` is the lowest-numbered slot
  still empty after all boot capabilities including slot 14. Boot panics
  loudly if no slot is empty; `None` is unreachable under current limits
  (at most 15 boot capabilities). No persistent allocator, no syscall
  destination change, no new `unsafe`, syscall, error code or right bit.
- Tests match the acceptance checks: the full `a0 = 0..=8` × `a4 = 0..=4`
  matrix (45 boots) with expected values `1 + a0` / `10 + a4` / `15`,
  `a3 != 14`, all lower slots occupied and the `a3` slot empty; sparse
  untyped holes (`a0 ∈ {0, 3, 7}`); reuse of the `a3` slot through
  `SYS_UNTYPED_RETYPE`/`SYS_CAP_DELETE`/`SYS_IRQ_GET` including deleted
  slot 14 becoming an ordinary destination; `first_empty` `None` on a full
  table with lowest-freed-slot ordering. The old-formula tests were updated,
  not deleted, and no assertion was weakened (confirmed by reading the diff).

**Commands re-run by Atlas on a clean clone at `5653da0`:**

- `make test` — exit 0 — kernel `379 passed; 0 failed` in both the default
  and `ktest` feature runs (374 before this round + 5 new tests); libraries
  18/18/24/4; `abi: OK (42 constants match include/abi/trios_abi.h)`.
- `make fmt-check`, `make license-check` (`spdx: OK`), `make clippy` — exit 0.
- `make smp-boot` — exit 0 — `smp-boot: OK, 12 boots on -smp 4`.
- `make mem-scale` — exit 0 — `mem-scale: OK (14 scenarios)`.

**Integration CI (scratch clone `integration/p4-optiona` at `eb6d213`, from
`e5c71f0` merging `bb3f3e9`, `5653da0`, `01f83b1`, `f93328e`, `c243979`,
`f52d0d1`, `f269bbd`, `b0f20be` with no conflicts):** `make test` (kernel
`380 passed` twice — 379 + the PROPOSED-4-J host test — libraries and ABI),
`make fmt-check`, `make license-check`, `make clippy`, `make`, `make smoke`
(`PING=80 PONG=40 IDLE=3290 HELLO=27 in 8s`), `make ktest` (`ktest: OK`,
`kfault: OK (15 cases)`), `make smp-boot` (12 boots), `make mem-scale`
(14 scenarios) — all exit 0. The scratch clone was not pushed or shared.

**Mutation evidence:** corroborated, not re-run (the harness denies Atlas
edits outside its worktree, and Atlas does not write around that). The
Kernel's logs show the old `a4`-only formula restored makes both `boot_a3`
tests fail (exit 101, panic `a0=0, a4=0 / left: 10 / right: 1`) and the
restored tree passes. Inspection agrees: with `a0 = 0` the old formula
reports slot 10 while slot 1 is empty, so the matrix test must fail.

**What broke:** nothing. Minor note: the `user/src/lib.rs` boot comment says
"with four thread capabilities it is slot 15"; under Option A that holds
only when all eight untyped blocks are also given (always true on the real
QEMU `virt` boot plan). Comment-only, no behaviour change; `init.rs` scans
slots dynamically and never reads initial `a3`. Aligning it is optional
(PROPOSED-4-C/4-I).

**Learned / risks:** the code, the specs and the accepted ADR-0024 now
disagree: the implemented and author-selected rule is Option A, while the
ADR text still carries the old formula. The author must pick the recording
route — a new amending ADR (next free number) or an author-edited amendment
note — before PROPOSED-4-I can claim ADR/spec agreement. Real QEMU boots give
eight untyped blocks, so `a3` is unchanged there and smoke/ktest behave as
before; only host tests and hypothetical smaller boots see the earlier hole.

**Next:** external re-review of PROPOSED-4-B at `5653da0` (human runs
`~/trios-team/review.sh feat/root-own-address-space
~/trios-team/board/tasks/PROPOSED-4-B-root-own-address-space.md`); the author
picks the ADR route; then PROPOSED-4-I spec updates (now including the
Option A `a3`/slot-pressure wording) and PROPOSED-4-J fixes on base
`5653da0`. No merge recommendation while the re-review, the ADR wording
record and the 4-I/4-J blockers stand. No branch pushed or merged;
`master` remains `e5c71f0`.
