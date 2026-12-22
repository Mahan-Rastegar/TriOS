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

**Later the same day:** threads from untyped memory (ADR-0023, accepted; [specification](../spec/threads.md)). `make ktest`
starts one thread in the checker's own space and one in a new, empty space, which faults on its first instruction as it
should.

**Acceptance later the same day:** ADR-0023 and ADR-0024 were accepted by the author on 2026-12-22. ADR-0024 decides a
boot `AddressSpace` capability in slot 14 so the root task can map frames into its own space.

**Next:** implement ADR-0024, then let the root task map frames into its own address space so that it can put code into a
new one.
