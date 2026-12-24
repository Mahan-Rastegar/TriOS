<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-24: Author review of all six Phase 4 bundles

**Goal:** record the author's 2026-12-24 review of the six regenerated Phase 4
bundles, update the task files and roadmap plan with the dispositions, and keep
the merge state truthful.

The author reviewed PROPOSED-4-B, 4-C, 4-G, 4-H, 4-I and 4-J, ran no builds or
tests, and returned no new kernel defect. Verdicts: 4-B, 4-C, 4-G and 4-H had
no blocking finding; 4-I and 4-J are blocked.

- **PROPOSED-4-B (`f57ce00`): no blocking finding.** Earlier B1/B2 (stale PTEs)
  are accepted as disproved: the new relink test goes through `SYS_PT_MAP` and
  shows the old leaf is cleared. **SHOULD FIX (`a3` is not always the first
  empty slot):** `src/kernel/src/notify.rs:188` and `:257` compute `a3` only
  from the thread count, so with fewer than eight untyped blocks a slot in 1–8
  is empty earlier; the test at `notify.rs:1376` loads no untyped memory, so
  slot 1 is empty and the "a3 is the first empty slot" assertion never checks
  it. The author's options are to compute `a3` by scanning or redefine it in
  ADR-0024 and the specs; ADR-0024 point 2 currently gives the `a4`-only
  formula. This needs an ADR/spec decision, so it is escalated to the author
  and no kernel change was made. 4-B is not merge-ready until it is resolved.
- **PROPOSED-4-C (`01f83b1`): no blocking finding.** The loader now waits for
  the loaded thread's signal, and `emit`/`write_stub` are `unsafe fn`, addressing
  earlier S2 and S4. **NOTE (`init.rs:208`):** if the loaded stub faults, `wait`
  blocks forever. Confirmed by reading `scripts/smoke-test.sh` at `01f83b1`:
  timeout exit 124 is accepted, then the script requires `[INIT] hello server
  ready` and at least two hello answers at lines 71–75 and rejects a kernel panic
  at lines 53–57; so `make smoke` fails by missing output or timeout. Confirmed
  by script inspection, not by running QEMU or tests.
- **PROPOSED-4-G (`f93328e`) and PROPOSED-4-H (`c243979`): no blocking finding.**
  The reserved-range and loader checks look able to fail for their targets; host
  tests cover the upper edge of the reserved range. **4-H NOTE:** a missing
  `fence.i` cannot be expected to show up under QEMU, and no check tries a store
  through the new read-execute mapping; recorded as a residual test limitation.
  No Testing change is required; the single-hart `fence.i`/SMP obligation stays
  with PROPOSED-4-I, T5.8 and T9.2.
- **PROPOSED-4-I (`f269bbd`): blocked.** The branch diff still carries ADR-0024
  marked `proposed` while the specs call it accepted, because
  `docs/adr-status-headers` `b0f20be` is on a separate branch; Kernel must
  incorporate `b0f20be` into `docs/phase-4-specs-adr-0024` without authoring new
  ADR text. Three spec errors remain: `docs/spec/boot-protocol.md:98` omits the
  notification handshake (root gives the loaded thread a capability, the thread
  signals, root waits before serving hello); `boot-protocol.md:50` says "only
  slot 15 free", false with fewer than eight untyped blocks (same cause as the
  `a3` finding, wording waits on the author decision); and the single-hart
  `fence.i` limit and SMP obligation are missing from `address-spaces.md` and
  `boot-protocol.md`. Kernel fixes are pending; the task's files-allowed note
  permits bringing in existing `b0f20be` only.
- **PROPOSED-4-J (`f52d0d1`): blocked.** The bundle still ends at `f52d0d1` and
  does not include the requested fixes. **B1:** `src/kernel/src/aspace.rs:715`
  still hardcodes untyped memory at `0x9000_0000` instead of using a real boot
  plan. **Blocking:** there is still no root-exit test with a 2 MiB mapping.
  **SHOULD FIX:** moving `purge_boot_space` after `destroy_user_space` still
  leaves the test passing because purge writes no page-table memory and all
  assertions run after both; the ordering is unobservable without a hook. Atlas
  dropped the task's "reordering must fail" requirement on 2026-12-24 and kept
  the deletion mutation check, with no test-only production hook. The earlier
  B2 stale-PTE finding is resolved on 4-B; 4-J assertions are to be reconciled
  with the `f57ce00` base. Kernel also to cover or report TLB flushing across
  ASIDs, that a dead thread holding the freed root's `satp` cannot be resumed,
  the smoke script, and that the boot ELF and stack fit below `0x4020_0000`.
  The updated branch base is `f57ce00`, and 4-J must not edit `notify.rs` while
  4-B's `a3` finding owns it.

**Actions:** updated the six board task files and `ROADMAP-PLAN.md` with verdicts,
findings, the `a3` escalation, the dropped 4-J ordering requirement, and the
open cleanup questions. No code branch, ADR file or report owned by another role
was edited. No branch was pushed or merged; `master` stays `e5c71f0`.
The scratch integration clone remains at `95cf35d` (it already merged
`docs/adr-status-headers` `b0f20be`). No builds or tests were run in this review
turn; the earlier full CI at `51f200c` remains the latest run on these code
heads. Nothing is proved and no Lean code exists.

**Next:** the author decides whether `a3` is computed by scanning or redefined
in ADR-0024 and the specs. Kernel then fixes PROPOSED-4-I (incorporate `b0f20be`
and the three spec errors) and PROPOSED-4-J on base `f57ce00` (real boot-plan
untyped placement, 2 MiB root-exit test, deletion mutation, cleanup/ASID checks).
Testing has no open task. No merge recommendation while the 4-B `a3` SHOULD FIX,
4-I blockers and 4-J blockers are open; 4-B must not merge alone.
