<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-15: Hardening, and RAM above 1 GiB

**Goal:** fix the seven findings of the project review (F1 to F7), and replace the silent 1 GiB RAM limit with the way
seL4 handles memory: free RAM described as ranges, carved into naturally aligned untyped blocks.

**What was done**

* F3 and F2: integer overflow checks stay on in the release kernel; the link uses `--gc-sections`, and
  `scripts/check-image-code.sh` fails the build if the image holds a floating-point instruction or lost its overflow checks
  (HAL contract H17).
* F1: the first hart to reach `head.S` wins a lottery (`amoadd.w` on a word in `.data`) and becomes the boot hart; the
  PLIC context is computed from its id (H18). `make smp-boot` boots with `-smp 4` at least 12 times.
* F4 and F5, and the RAM scaling: `regions.rs` (sorted range sets), `untyped.rs` (seL4's `create_untypeds_for_region`),
  `meminit.rs` (the boot plan, checked a second time by `verify`), a bounded frame pool (at most 18 MiB, one bitmap of
  1 KiB in `.bss`), and a kernel map that covers every usable range with the largest pages that fit. The device-tree
  reader now reads every memory node, `/memreserve/` and `/reserved-memory`. ADR-0011 records the design; it is *proposed*.
* `make mem-scale`: 14 boots from 128 MiB to 300 GiB, including trees QEMU cannot make (banks 128 GiB apart, reserved
  ranges, a kernel outside RAM), with a bound on the bookkeeping.
* F6: stale statements corrected in six pages; the Sv39 walk is drawn in `kernel/memory.md`; HAL contract H12 and H16
  rewritten to match the new memory plan.
* F7: a kernel-mode fault battery (`kfault=N` on the kernel command line, 15 cases, `scripts/kfault-test.sh`) and nine
  more hostile user programs in `ktest`.

**What broke and why**

* The review counted 4,930 floating-point instructions in 138 functions. The new check, which looks at both code
  sections, counted 5,012 in 140 in the same image. The review's figure was low.
* ADR-0011 first said the eight-bank worst case needs "about 100" blocks. I had not measured it. The host test says 39;
  the ADR was corrected. Numbers that go into docs now come from a run.
* The first version of the F7 commit message listed per-change mutation results that came from one combined run. I ran
  the changes one at a time before keeping the claim; each one fails exactly the cases the message names.
* The full check run found a rustfmt difference in the new device-tree tests. Fixed before the commit.
* The device-tree blob is not mapped once paging is on (its pages are not usable RAM), so the command line has to be read
  before the MMU is switched on.
* With the firmware range mapped, a load there ends in an access fault (cause 5, OpenSBI's PMP), not a page fault; the
  fault battery only separates the two because it compares the cause.
* QEMU 8.2.2 reports a misaligned `amoadd.w` as cause 4; the specification says 6. The script accepts both.
* Again: Rust 1.84 (the RISC-V build in this sandbox) has no `is_multiple_of`, which clippy on 1.97 asks for. Bit masks work for both.
* No independent review exists for this work: the helper agents hit their usage limit twice. Everything here was checked by
  tests, by mutation runs and by re-reading the diffs.

**Learned / open**

* A protection that no test can fail is a hope. Breaking `layout.rs` on purpose, one change at a time, showed that each of
  the fault cases (except the non-canonical address, which tests the MMU) fails for the change it is meant to catch.
* Decisions for the author: accept or change ADR-0011; what the kernel does without a device tree (it guesses 128 MiB and
  warns); the pool constants (1 to 16 MiB, a quarter of usable RAM). The licence question is settled: the author chose `GPL-3.0-or-later` on 2026-12-17.
* Still open from the review: floating-point state for user threads (G1), calls that take pointers (G2), freeing frames
  (G3), a first Aeneas spike (G4), the user address-space layout (D3) and the kernel's ISA (D4).

**Next:** Phase 3 (ELF loader, first user programs). Decide D3 first; the loader will put user addresses into code and tests.
