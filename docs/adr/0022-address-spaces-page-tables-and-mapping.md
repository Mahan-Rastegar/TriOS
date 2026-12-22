<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# ADR-0022: Address spaces and page tables from untyped memory, and mapping frames

- **Status:** accepted by the author on 2026-12-22
- **Date:** 2026-12-22

## Context

ADR-0015 lets user programs make frames out of untyped memory, but they cannot put a frame anywhere. To start a program,
share memory or move data through a buffer, user space needs to build address spaces itself (the rest of task T4.3).
ADR-0009 rules out a kernel heap, so the memory for page tables has to come from the caller. ADR-0003 wants a core that
Aeneas can translate, so the core should not walk or write page tables through raw pointers.

Two questions have to be answered: who provides the memory for the tables, and what happens to a mapping when the
capability behind it goes away.

## Decision

1. **Two new objects, made by `SYS_UNTYPED_RETYPE`.** `AddressSpace` (kind 9) is a root page table. `PageTable` (kind 8) is
   a table of a lower level. Each is one page (2^12) taken from untyped memory. A new address space holds the kernel's
   root entries and nothing in the user part.
2. **The caller links the tables.** `SYS_PT_MAP` puts a level-1 table (the whole 1 GiB user window) or a level-0 table
   (2 MiB) into a space. The kernel never allocates a table by itself. `SYS_FRAME_MAP` maps a 4 KiB frame (through a
   level-0 table) or a 2 MiB frame (through a level-1 table).
3. **The kernel keeps its own record** of spaces, links and mappings in fixed tables (8, 32 and 128 entries). It decides
   from the record and never reads a page table. It tells the HAL side which entries to write.
4. **Nothing in an address space outlives its capability**, as in seL4.
     * A page is unmapped when the `Frame` capability that mapped it is deleted or revoked. A copy of that capability,
       or the original it was copied from, keeps its own mappings.
     * A page table is taken out of its space when the last capability naming it goes, together with what is below it.
     * An address space is forgotten when the last capability naming it goes.
5. **Permissions.** A mapping is always readable and never both writable and executable. Writing needs `WRITE` on the
   frame capability. Changing a space needs `WRITE` on its capability.

The specification is [Address spaces](../spec/address-spaces.md).

## Alternatives considered

* **The kernel allocates intermediate tables from its frame pool.** Fewer calls, but one program could use up the pool
  that all others depend on, and the pool is a second source of memory that capabilities do not govern.
* **Keep a mapping when the frame capability goes, and only keep the memory from being reused.** This was written first.
  It is rejected because revoking a shared frame would leave the borrower reading and writing it.
* **seL4's exact form: the mapping information lives in the frame capability**, so one capability maps once. We record the
  capability's slot in the mapping instead. This needs no change to the capability format and lets one capability map a
  frame in several places. The cost is a fixed table that limits the total number of mappings.
* **The core walks the page tables itself.** It would remove the second copy of the truth, but it needs physical memory
  access inside the code that is to be verified.

## Consequences

* A root task can now build an address space. It cannot run anything in it until threads can be made (next step).
* The limits (8 spaces, 32 tables, 128 mappings, 2 MiB at most per mapping) are small and fixed. Raising them costs kernel
  memory. A reverse index in the frame capabilities (CNodes, later) would remove the mapping limit.
* Deleting a capability can now change page tables, including as a side effect of a thread's death: the frames a dead
  thread mapped for others are unmapped from their spaces.
* The record and the page tables must agree. Host tests compare them after every step of a random walk; the HAL side stops
  the kernel if a write does not fit.
* The kernel flushes the whole TLB after any change. ASIDs and finer flushes are left for later.
* Page tables are zeroed when they are linked, so old entries cannot reappear.

## Verification impact

The record is plain data with a small invariant and a second one against the capability tables (`MapState::backed_by`):
every space, table and mapping has its capability. The statement "a page is reachable only while the capability that
mapped it exists" is a property of the core alone. The page-table writes are a separate, small function
(`mapping::apply`) over the `PhysMem` trait; that it matches the record is tested and is a proof obligation for later.
