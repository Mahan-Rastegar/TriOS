<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# 2026-12-22: Phase 4, address spaces and mapping

**Goal:** the first half of the rest of T4.3: address spaces and page tables made from untyped memory, and frames mapped
into them.

**Done:** ADR-0022 (accepted the same day) and [its specification](../spec/address-spaces.md). Retype kinds 8 and 9; system calls 25 to
28; a record of spaces, links and mappings in the kernel, which the page-table writes follow. `make ktest` makes the
calls from user mode on the real page tables.

**What broke:** the first design kept a page mapped after its frame capability was revoked and only stopped the memory from
being reused. Writing the ADR showed that this lets a borrower keep access after a revoke. Mappings now end with the
capability that made them, which also removed the extra rule for reusing untyped memory.

The first version of the hardware check lived in the root task of the boot image. It panicked in the `mem-scale`
scenarios whose device trees claim RAM that QEMU does not have, because it was the first user program to make the kernel
write into untyped memory. A check that needs real memory belongs in the test build.

**Limits:** no thread can run in these address spaces yet, so no user code has read or written through a mapping made this
way. The QEMU test checks that the calls succeed and fail as specified, not that the hardware translates through the
new tables.

**Next:** threads from untyped memory (retype, configure, resume), which makes a mapping usable.
