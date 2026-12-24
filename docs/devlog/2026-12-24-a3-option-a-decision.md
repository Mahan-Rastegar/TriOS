<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-24: `a3` boot slot rule — Option A selected

**Goal:** review the PROPOSED-4-B `a3` finding (the boot register is not the
first empty slot when fewer than eight untyped capabilities exist), recommend
one resolution, and record the author's decision without editing ADR, spec,
kernel, user or test files.

**What was reviewed (by inspection; no builds or tests run):**
ADR-0024 at `b0f20be`, the kernel at `f57ce00` (`notify.rs`, `caps.rs`,
`ffi.rs`), the specs at `f269bbd`, and the user loader/constants at
`01f83b1`.

- ADR-0024 point 2 says `a3` is the first empty slot but then gives an
  `a4`-only formula (`10 + a4` when `a4 < 4`, otherwise `15`);
  `notify.rs:257-262` implements that formula and ignores `given`.
- Slots in 1–8 beyond `a0` are genuinely empty, as are slots in 10–13 beyond
  `a4`. Slot 14 is always occupied by root's boot `AddressSpace`
  capability; slot 15 is always empty under the current maxima. At most 15
  boot capabilities exist, so a boot with no empty slot is unreachable today.
- After boot, deletion/revocation creates reusable holes, and every syscall
  that installs a capability takes an explicit destination slot: occupied
  destinations return `ERR_SLOT_IN_USE`, out-of-range slots
  `ERR_INVALID_ARG`. There is no kernel slot allocator and no distinct
  "table full" error.
- Tests `notify.rs:1320-1344` and `:1346-1391` load no untyped memory and
  encode the old formula; `:1068-1081` has three blocks and did not assert
  `a3`. The demo `user/src/bin/init.rs` scans dynamically and uses constant
  slot 15 as an always-empty endpoint slot; it does not read initial `a3`.

**Recommendation given:** Option A — define and compute `a3` as the
lowest-numbered empty slot in root's table after all boot capabilities
(including slot 14) are installed, using a bounded scan of slots `0..16` at
boot, with no persistent allocator and no syscall destination change.
Explanatory formula: `1 + a0` when `a0 < 8`, else `10 + a4` when
`a4 < 4`, else `15`. Option B (keep the formula and rewrite the contract)
would be false as "first empty" whenever fewer than eight untyped blocks are
present and is not cheaper in documentation. This was compared to seL4 only
as a behavioral analogy: seL4 does not normatively require a first-empty boot
rule and its capability invocations take explicit destinations.

**Author decision (2026-12-24):** Option A selected. The boot-contract value
of `a3` changes only on boots with fewer than eight untyped capabilities. It
requires author-approved ADR wording (accepted ADR-0024 still contains the old
formula and slot-pressure sentence) and the corresponding spec updates.

**What was done:** wrote the review report and replacement wording in the
session response; updated board task files
`PROPOSED-4-B-root-own-address-space.md` and
`PROPOSED-4-I-spec-updates.md` with the decision, implementation/spec
requirements, test matrix, failure semantics and ADR-recording route; updated
`ROADMAP-PLAN.md` priority/merge current-state text; added this devlog entry.
No source, ADR, spec, user, test or script file was edited. No branch was
pushed or merged; `master` remains `e5c71f0`.

**What broke:** nothing; this turn was review, decision recording and task
routing only.

**Learned / risks:** ADR-0024 is accepted and carries the now-outdated
formula; the project rule is that ADRs are not rewritten silently, so the
author/Kernel must record Option A through an author-approved correction or
amending ADR before PROPOSED-4-I can claim ADR/spec agreement. Kernel must
update the boot tests instead of weakening them; host tests cannot cover
future boot layouts with no empty slot except through an optional
`CapSpace::first_empty` helper test returning `None` on a full table.

**Next:** Kernel opens `PROPOSED-4-B` to implement Option A and the test
matrix on `feat/root-own-address-space`; author/Kernel record Option A in the
ADR route; Kernel updates `PROPOSED-4-I` specs once the ADR wording is
recorded; Kernel then handles `PROPOSED-4-J` without editing `notify.rs`.
No merge recommendation while those and the existing blockers remain open.
