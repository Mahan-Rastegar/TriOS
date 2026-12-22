<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0024: The root task's own address space: a boot capability for its boot space

- **Status:** proposed
- **Date:** 2026-12-22
- **Amends:** ADR-0020 (accepted) and ADR-0021 (accepted): slot 14 is fixed for the root task's boot `AddressSpace`
  capability and `a3` (first free slot) is defined accordingly. Neither ADR is superseded; their other decisions stand.
  ADR-0020 and ADR-0021 will get their "Amended by: ADR-0024" header lines when ADR-0024 is accepted; they are not
  edited while it is proposed.
- **Depends on:** ADR-0023 (proposed): point 5 (the boot image's address spaces are owned by the kernel) stays literal.

## Context

A user program can now make frames, page tables, address spaces and threads (ADR-0022, ADR-0023), and can map frames
into an address space it holds a capability for. But the root task has no way to map anything into the address space it
itself runs in: `SYS_PT_MAP`, `SYS_FRAME_MAP`, `SYS_PT_UNMAP` and `SYS_FRAME_UNMAP` all take an `AddressSpace`
capability with `WRITE`, and the boot image's address spaces are built and owned by the kernel with no capability
naming them. The `OWN_SPACE` sentinel (all ones) in `SYS_THREAD_CONFIGURE` lets a new thread run in its creator's
space, but authorizes no mapping into it. So root can build a new address space, and can start a helper in its own
space, yet it cannot write code or data into any frame it maps; putting code into a new address space is blocked.

The constraints are those already in force:

* authority is a capability (ADR-0014), and only the kernel creates root capabilities at boot (ADR-0020, ADR-0021);
* a thread has 16 fixed capability slots and there are no CNodes; with four other boot threads root's slots 0 to 13
  are already occupied (slot 0 itself, 1 to 8 untyped, 9 interrupt control, 10 to 13 thread capabilities);
* no kernel heap and fixed tables (ADR-0009, ADR-0022): eight address spaces, 32 page tables, 128 mappings;
* the verified core is safe Rust, and the HAL boundary is unchanged (ADR-0003, ADR-0007);
* boot address spaces are kernel-owned and returned only when no live thread runs in them (ADR-0023 point 5), while
  nothing in an address space built from untyped memory outlives its capability (ADR-0022 point 4);
* W^X holds for every mapping: no mapping has both write and execute (ADR-0022 point 5).

## Decision

1. **Authority is an `AddressSpace` capability created by the kernel for the root task's own boot space.** At boot,
   after the root task's ELF is loaded and before the first user instruction, the kernel creates an `AddressSpace`
   capability naming root's boot root table and installs it with `insert_root` (no parent) in root's capability table.
   There is no `OWN_SPACE` sentinel on mapping calls, no boot-information page or extra register that hands over a root
   PPN or ASID, and no separate workspace address space.

2. **Boot slot 14 holds that capability; slots 0 to 13 are unchanged.** Slot 0 (`Thread` to root), 1 to 8 (`Untyped`),
   9 (`IrqControl`) and 10 to 13 (`Thread` for up to four other live boot threads, ADR-0021) keep their exact meanings
   and rights. Slot 14 is always root's boot `AddressSpace` capability, so the boot layout is:

   | Slot | Capability | Rights |
   |---|---|---|
   | 0 | `Thread`: root itself | all |
   | 1 to 8 | `Untyped`: eight largest untouched blocks, largest first | all |
   | 9 | `IrqControl` | all |
   | 10 to 13 | `Thread`: other live boot threads, in thread order (at most four) | all |
   | 14 | `AddressSpace`: root's own boot address space | `READ \| WRITE` |
   | 15 | empty (root's only free slot when all four thread capabilities exist) | - |

   Entry registers: `a0` = number of `Untyped` capabilities (0 to 8), `a1` = first untyped slot (1), `a2` = interrupt
   control slot (9), `a4` = number of `Thread` capabilities for other boot threads (0 to 4), all as before, and
   **`a3` = the first empty slot**: if `a4 < 4`, `a3 = 10 + a4` (one of slots 10 to 13 is free because there is no
   `Thread` capability there); if `a4 = 4`, slots 10 to 14 are occupied, so `a3 = 15`. Equivalently, `a3` is
   `10 + a4`, except that when that would be 14 it is 15. `a3` never points at slot 14. This amends ADR-0020's and
   ADR-0021's boot layout and `a3` formula without superseding either ADR; ADR-0020 and ADR-0021 will get their
   "Amended by: ADR-0024" header lines when ADR-0024 is accepted.

3. **The boot `AddressSpace` capability has `READ | WRITE` and no other right.** Those are the rights mapping calls 25
   to 28 and `SYS_THREAD_CONFIGURE` (29) require on an address-space capability. `GRANT` is not needed and is not
   given; copies (copy, IPC transfer, `SYS_CAP_GIVE`) can only have the same rights or fewer.

4. **Boot-space lifetime is A2: the boot space stays kernel-owned.** ADR-0023 point 5 stays literal: root's boot
   address space belongs to the kernel and is returned to the frame pool only when no live thread runs in it. Giving
   root a capability authorizes mapping into the space; it does not transfer ownership, and deleting or revoking the
   capability does not free the space, end root or any other thread running in it, or unmap pages already mapped under
   a `Frame` capability. The kernel keeps both the boot space's `MapState` record and its kernel-created level-1 table
   record independently of capabilities: `MapState::collect` must keep both the boot space and its kernel-created
   level-1 table without an `AddressSpace` or `PageTable` capability naming them. Deleting capabilities therefore
   does not unmap root's program.

5. **Deleting or revoking the boot-space capability is allowed.** It is an ordinary capability: root may delete it,
   revoke it (removing capabilities derived from it as usual, ADR-0014) or copy a weaker one to another thread. With
   no such capability in a thread's table, mapping calls and configuration calls naming the space are refused with
   the ordinary empty-slot or right error; the kernel-owned space, root's program and its existing mappings are
   unaffected. Before a boot address space is freed, the kernel must remove **every** capability naming that space in
   every thread's table (including copies and capabilities transferred to other threads) and **every** `MapState`
   record naming it (all mappings, all linked tables and the space record). Cleanup removes capabilities and records
   only: frames and page tables made from `Untyped` memory are never returned to the kernel frame pool by this
   cleanup; they stay governed by their `Untyped`, `Frame` and `PageTable` capabilities and untyped memory, with only
   the mapping and link records dropped. The only frames returned to the kernel frame pool are the frames the kernel
   itself took to build the boot space (its root and boot tables, ELF and stack pages), returned once through the
   normal boot-space destruction path. A capability naming a freed boot space therefore cannot dangle or later name a
   reused physical page, and no user frame or table can be freed twice or leaked. This applies when root exits while
   copied or transferred capabilities and user-mapped frames exist: if another live thread still runs in the boot
   space it stays until that thread ends; then the cleanup above happens, and only then are the kernel's boot-space
   frames returned.

6. **`MapState` gains root's boot level-1 link with a kernel-created exemption, and the boot ELF range is reserved.**
   Root's boot address space is registered in `MapState` and its existing user-window level-1 link at `0x4000_0000` is
   recorded as a kernel-created table link. Because that table has no `PageTable` capability, `MapState::backed_by`
   gets an explicit exemption for kernel-created boot tables, and the link is protected from unlink: `MapState::unlink`
   refuses it. In root's boot space only, the whole boot ELF range **`0x4000_0000` to `0x401F_FFFF` inclusive** is
   reserved against `SYS_PT_MAP`, `SYS_FRAME_MAP`, `SYS_PT_UNMAP` and `SYS_FRAME_UNMAP` (link, map, unlink and unmap
   alike): any call targeting root's boot space whose address lies in that range is refused, changing nothing. The
   reservation is per space and applies only to root's boot space; other address spaces, including retyped
   `AddressSpace` objects and any other boot spaces, are unaffected and may link, map, unlink and unmap in that range
   normally. Root's writable mappings therefore start at **`0x4020_0000`**, in a fresh level-0 table it links itself
   with `SYS_PT_MAP` (level 0) under the already-recorded boot level-1 table. The boot ELF's level-0 table is not
   registered or exposed.

   **W^X is per mapping.** No mapping has write and execute together. Root loads code by mapping a frame
   `READ | WRITE` into its own space at `0x4020_0000` and above, writing it, unmapping that writable view (the kernel
   flushes the TLB after the change as usual, ADR-0022), and mapping the same frame `READ | EXECUTE` into the new
   address space. The root loader is trusted to unmap its writable view and to run `fence.i` before the new code
   executes, so instruction fetch observes the stores; the kernel does not inspect loaded code and does not issue
   `fence.i` on the loader's behalf. This trust is in the root loader, not an ambient kernel service.

7. **Slot pressure is accepted; root must delete unused boot capabilities to load a program.** With four other boot
   threads root has one free slot (slot 15) after slot 14 is taken. Loading a program needs several free slots (a
   frame, a page table, an address space and a thread at least), so root must delete the boot capabilities it does not
   use (unused `Thread` and `Untyped` capabilities, and any other boot capability it does not need) to free slots
   before loading a program. Deleting them is allowed; deleting the boot `AddressSpace` capability itself is governed
   by point 5. No boot capability count is reduced and no slot is shifted in this ADR.

8. **Scope is root's own boot address space only.** Other boot threads' address spaces are not given capabilities,
   are not registered in `MapState` in this ADR, and remain kernel-owned without a mapping capability. Giving them
   capabilities or registering their tables is left for a later ADR if needed.

No new system call number, error code, argument convention or right bit is introduced: calls 25 to 30 (address-space
mapping and thread configuration) already take an `AddressSpace` slot with `WRITE`. Calls 1 to 30 keep their numbers,
31 to 62 stay free and 63 remains `SYS_KTEST_DONE`. No new `unsafe`, heap allocation or concurrency is introduced.

## Alternatives considered

* **Option B: an `OWN_SPACE` sentinel on `SYS_PT_MAP`, `SYS_FRAME_MAP`, `SYS_PT_UNMAP` and `SYS_FRAME_UNMAP`.**
  It would avoid a boot slot, but it grants mapping authority by identity rather than by a delegable, revocable
  capability, adds a sentinel branch to four syscalls, and would still need the `MapState` boot-space work and an
  exemption in `MapState::backed_by`. Rejected; ADR-0014's capability discipline is stronger and costs no new call.
* **Option C: a boot information page or an extra boot register naming the root's space or PPN/ASID.** A page costs
  a frame and a mapping and grows the boot ABI for one number; a register naming a raw PPN or ASID would grant
  authority by knowledge, not by capability. Publishing a slot number is redundant with the fixed layout. ADR-0020
  already deferred a boot information page until there is more to hand over. Rejected.
* **Option D: a separate workspace address space or retyping and switching to a new space.** Root has no call to
  switch the address space of a running thread (ADR-0023), and a helper in a new space has no code until code can be
  written into some existing space first, so this is circular or needs an extra syscall and another boot space.
  Rejected.
* **A1: cap-backed boot space, forgotten when its last `AddressSpace` capability goes.** This would treat the boot
  space like a retyped space under ADR-0022 point 4 and conflict with ADR-0023 point 5's kernel ownership; a live
  thread could lose the space it runs in when a capability is revoked. Rejected in favour of A2, which keeps ADR-0023
  literal and reconciles the capability as an authority handle only, with explicit cleanup before free.
* **Put the `AddressSpace` capability in slot 10 and shift boot `Thread` capabilities to slots 11 to 14.** It breaks
  the established boot layout and the demonstration programs for no functional gain; slot 14 leaves slots 0 to 13
  and `a0` to `a2`, `a4` untouched. Rejected.
* **Supersede ADR-0020 and ADR-0021.** Their decisions remain in force; only the fixed layout and `a3` are amended.
  Amending is less churn and keeps the history. Rejected in favour of amendment.
* **Give every boot thread an `AddressSpace` capability and register every boot space.** It costs boot slots root
  does not have, spends `MAX_SPACES`/`MAX_TABLES` entries on spaces not needed to load code, and is outside this
  step's goal. Rejected for now; possible later.
* **Have the kernel load code into frames or write page tables on the root task's behalf.** That puts policy and
  image handling in the kernel and breaks ADR-0001/ADR-0013 and the safe-Rust core boundary. Rejected.
* **Do not reserve the boot ELF range, or expose the boot level-0 table.** Without the reservation root could unlink
  its own boot level-1 link or overwrite ELF pages through the record while the hardware PTEs and `MapState` disagree.
  Rejected.

## Consequences

* Root can now build an address space, map frames `READ | WRITE` into its own space from `0x4020_0000` upward, write
  code and data, unmap that view, map the frames `READ | EXECUTE` into the new space, run `fence.i`, and configure and
  resume a retyped thread there. Putting code into a new address space (the next step after ADR-0023) is unblocked
  using only existing calls 25 to 30.
* The boot protocol changes only by adding slot 14 and redefining `a3` as stated; the implementation branch must
  update the boot protocol, address-space and thread specifications and the user ABI docs together with the code.
  Programs that relied on `a3` being `10 + a4` when `a4 < 4` still see that, and with `a4 = 4` must now see 15.
* Slot 14 is permanently consumed at boot; with four other boot threads root has only slot 15 free. Root must delete
  unused boot capabilities to get enough slots to load a program. This is another argument for CNodes later.
* Root's boot space occupies one of the eight `MapState` spaces (seven remain for retyped spaces) and its boot level-1
  link occupies one of 32 table records (31 remain). The 128-mapping limit is unchanged. The 16-slot thread table,
  the thread table and the untyped/thread boot maxima are unchanged.
* The capability model now has two lifetimes: retyped objects die with their last capability (ADR-0022 point 4), while
  kernel-owned boot spaces survive capability deletion and are freed only when no live thread runs in them, after all
  capabilities and records naming them are purged (ADR-0023 point 5). The purge is a bounded walk over the fixed
  capability tables and `MapState` arrays; cleanup removes capabilities and records only, and it must run before
  `destroy_user_space` so frames and page tables made from untyped memory are not treated as kernel frames or returned
  twice, no mapping is left to leak, and only the frames the kernel took to build the boot space are returned to the
  kernel frame pool.
* W^X remains a per-mapping rule, not a per-frame or per-physical-page rule: the same frame may be writable in root's
  view and executable in the new space after root unmaps the writable view. Correctness of the loaded code depends on
  the trusted root loader unmapping that view and running `fence.i`; this is recorded as an assumption, not a kernel
  guarantee.
* Other boot threads still cannot map into their own boot spaces; root can still serve as loader for them through a
  new address space.

## Verification impact

* **Nothing is proved yet.** There is no Lean code or extraction crate in the tree; Phase 5 will have to model this
  decision. The core changes required by the later implementation are plain data and bounded loops over fixed arrays:
  a root `AddressSpace` capability with `parent = NO_PARENT` (which preserves `CapSpace::invariant_holds`), a
  kernel-created flag on root's boot level-1 link, a per-space reserved-range check on mapping calls, and a purge loop
  over the capability tables and `MapState`.
* **Invariants to state and later prove.** `MapState::backed_by` gains the explicit kernel-created boot-table
  exemption; the boot space's record and its kernel-created level-1 link persist while the boot space is kernel-owned
  regardless of its capability's lifetime, and `MapState::collect` must keep both without an `AddressSpace` or
  `PageTable` capability naming them; mapping calls refuse the reserved `0x4000_0000` to `0x401F_FFFF` range **in
  root's boot space only**, leaving other spaces unaffected; the boot level-1 link cannot be unlinked; and before a
  boot space is freed, no capability in any table and no `MapState` mapping, table or space record names it, frames
  and page tables from untyped memory are not returned to the kernel frame pool, and the frame accounting
  (`SPACE_COST`, the count returned by `destroy_user_space` matching the frames the kernel took to build the boot
  space) has no leak or double free. The purge and `MapState` cleanup loops terminate because each round removes at
  least one fixed-table entry.
* **Required testing for the later implementation phase.**
  * (a) **Reserved boot range, root only.** Host and kernel/user tests must show that `SYS_PT_MAP`,
    `SYS_FRAME_MAP`, `SYS_PT_UNMAP` and `SYS_FRAME_UNMAP` are refused for addresses inside `0x4000_0000` to
    `0x401F_FFFF` (link, map, unlink and unmap) when targeting root's boot space, changing nothing, leaving root's
    ELF/stack page tables and mappings intact, and that mapping and unmapping at or above `0x4020_0000` through root's
    boot capability succeeds. Unlinking root's boot level-1 link must be impossible. A test must also show that
    other spaces are unaffected: another `AddressSpace` (for example one made by retyping) can link, map, unmap and
    unlink inside `0x4000_0000` to `0x401F_FFFF` normally.
  * (b) **Root exit and cleanup.** A test must end root (or free the boot space) while copied and transferred
    `AddressSpace` capabilities and user-mapped frames in the boot space exist, and check that no capability in any
    thread's table and no `MapState` space, table or mapping record names the boot space; that frames and page tables
    made from `Untyped` memory are **not** returned to the kernel frame pool (and remain governed by their untyped
    memory, frame and page-table capabilities); that only the frames the kernel took to build the boot space are
    returned to the kernel frame pool, exactly once; and that the `SPACE_COST`/frame-accounting check succeeds with no
    leaked or double-freed kernel frames. It must also check that the boot space is not freed while a live thread
    still runs in it, and that deleting or revoking the boot-space capability alone is allowed and leaves the space
    and root running.
  * (c) **Deleting capabilities keeps root's program.** A test must delete capabilities (including the boot
    `AddressSpace` capability and derived copies) and check that `MapState::collect` keeps both the boot space and its
    kernel-created level-1 table without a capability, that root's ELF/stack mappings are not unmapped, and that root
    continues executing its program.
* **W^X and the trusted loader.** The per-mapping W^X check stays as ADR-0022 states; the loader assumption that the
  root loader unmaps its writable view and runs `fence.i` is a user-space obligation recorded here, not something the
  kernel proves. No new `unsafe` or HAL assumption is added.
