<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Address spaces and mapping

Version 0, ADR-0022 and ADR-0024 (accepted, Phase 4). Implementation: `src/kernel/src/mapping.rs`,
`src/kernel/src/ffi.rs`.

## Objects

| Kind | Name | Made by | Size |
|---|---|---|---|
| 8 | `PageTable` | `SYS_UNTYPED_RETYPE`, size bits 12 | 4 KiB |
| 9 | `AddressSpace` | `SYS_UNTYPED_RETYPE`, size bits 12 | 4 KiB (the root table) |

The new capability is a child of the untyped capability. `ERR_NO_MEMORY` is also the answer when the kernel has no record
left: at most 8 address spaces and 32 page tables exist at a time. Root's kernel-owned boot address space and its
kernel-created level-1 table take one address-space record and one table record, leaving at most 7 further spaces and 31
further tables for retyped objects.

User programs can map addresses from `0x4000_0000` up to, not including, `0x8000_0000`. The rest of an address space
belongs to the kernel. Root's boot space has a further boot-image reservation described below.

## Calls

All four change only `a0` (the error) and `a1` (0). A refused call changes nothing.

| # | Name | Arguments |
|---|---|---|
| 25 | `SYS_PT_MAP` | `a0` page table slot (`WRITE`), `a1` address space slot (`WRITE`), `a2` address, `a3` level |
| 26 | `SYS_FRAME_MAP` | `a0` frame slot, `a1` address space slot (`WRITE`), `a2` address, `a3` access bits |
| 27 | `SYS_FRAME_UNMAP` | `a0` address space slot (`WRITE`), `a1` first address of the page |
| 28 | `SYS_PT_UNMAP` | `a0` address space slot (`WRITE`), `a1` address, `a2` level |

**Levels.** Level 1 covers the whole user window, so its address is `0x4000_0000`. Level 0 covers 2 MiB, its address is a
multiple of 2 MiB, and it needs the level-1 table first. A table can be linked in one place at a time.

**Mapping.** A 4 KiB frame needs a level-0 table; a 2 MiB frame needs the level-1 table. The address is a multiple of the
size. At most 128 mappings exist at a time.

**Access bits.** 1 read, 2 write, 4 execute. Read is required. Write and execute are never both set. Write needs the
`READ` and `WRITE` rights on the frame capability; otherwise `READ` is enough.

| Error | When |
|---|---|
| `ERR_INVALID_ARG` | slot out of range, wrong kind of capability, bad level, address, access bits or size; reserved range or protected boot link in root's boot space |
| `ERR_EMPTY_SLOT` | a capability slot is empty |
| `ERR_NO_RIGHT` | a capability lacks a right the call needs |
| `ERR_NO_MEMORY` | no room left to record the mapping |
| `ERR_MAPPED` (10) | the table is already linked, the place is taken, or the table to unlink is not empty |
| `ERR_NOT_MAPPED` (11) | nothing is mapped or linked there |
| `ERR_NO_TABLE` (12) | the table needed above this one, or for this page, is not linked |

## Root's boot address space (ADR-0024)

At boot, after loading root's ELF and before the first user instruction, the kernel records root's own address space in
`MapState` and records its kernel-created level-1 table (linked at `0x4000_0000`) as a kernel table. Before root starts,
the kernel installs a parentless `AddressSpace` capability naming that root table in root's slot 14 with `READ | WRITE`.
The initial `a3` never names slot 14. Slot 14 holds this capability at boot entry; root may delete or revoke it, or copy
or give it, like any other capability, and once deleted or revoked slot 14 is an ordinary empty slot that root can reuse
(ADR-0024 point 5).

This capability is an authority handle only. The boot space stays kernel-owned (lifetime A2 in ADR-0024): `MapState`
keeps both the boot space and its kernel-created level-1 table without any capability naming them. Deleting or revoking
slot 14, or copying or transferring it to another thread, affects only capability tables; it does not free the space, end
root or another thread running in it, or unmap root's program or pages mapped under `Frame` capabilities. A stopped thread can
be configured in root's boot space through an `AddressSpace` capability for it with `WRITE` (for example root's slot 14
before it is deleted), or through `OWN_SPACE` when the caller already runs in that space.

The boot image's ELF and stack cover `0x4000_0000..=0x401F_FFFF`. In root's boot space only, `SYS_PT_MAP`,
`SYS_FRAME_MAP`, `SYS_PT_UNMAP` and `SYS_FRAME_UNMAP` refuse a call whose link, mapping, unlink or unmap overlaps that
range with `ERR_INVALID_ARG`, changing nothing. The kernel-created boot level-1 link cannot be unlinked: an unlink naming
it is refused with `ERR_INVALID_ARG`, even when the supplied address lies outside the reserved range. Other address spaces,
including retyped `AddressSpace` objects and other boot spaces, are unaffected and may link, map, unlink and unmap in that
range normally. Root's writable mappings start at `0x4020_0000`, in a fresh level-0 table linked with `SYS_PT_MAP` (level
0) under the recorded boot level-1 table; the boot ELF's level-0 table is not recorded or exposed.

W^X is per mapping, not per frame. The trusted root loader maps a frame `READ | WRITE` at `0x4020_0000` or above, writes
code or data, unmaps that writable view, runs `fence.i`, and maps the same frame `READ | EXECUTE` in a new address space
(or otherwise avoids write and execute together). The kernel does not inspect loaded code and does not issue `fence.i` on
the loader's behalf; the loader's unmap and `fence.i` ordering is a user-space obligation recorded by ADR-0024.

## Lifetime

For address spaces retyped from untyped memory, nothing in the space outlives its capability. The changes below are made
before any user instruction runs again.

| When this goes (delete, revoke, or the holder's death) | This happens |
|---|---|
| the `Frame` capability that was used to map a page | the page is unmapped |
| the last capability naming a `PageTable` | the table is unlinked, with the pages and tables below it |
| the last capability naming an `AddressSpace` | the space is forgotten; its tables become unlinked |

So revoking a frame takes it away from everyone who mapped it through a capability derived from the revoked one, and
revoking untyped memory removes everything that was built from it.

Root's kernel-owned boot address space is the exception to the last row: it stays recorded in `MapState` independently of
capabilities and is returned only when no live thread runs in it (ADR-0023 point 5, ADR-0024). Before its frames are
freed, the kernel removes every capability naming that boot space in every thread's table (including copies and
transfers to other threads) and every `MapState` space, table and mapping record naming it. This cleanup removes capabilities and records only: frames and page tables made from untyped memory are never
returned to the kernel frame pool by it, and remain governed by their `Untyped`, `Frame` and `PageTable` capabilities and
untyped memory (only mapping and link records are dropped). The only frames returned to the kernel frame pool are the
frames the kernel itself took to build the boot space; they go back through the normal boot-space destruction path,
exactly once, matching the space's recorded frame cost. A live thread running in a boot space keeps it alive; once the
last such thread ends, the space can be reaped, and afterwards no capability or record names it.

## Not there yet

Other boot threads' own address spaces have no capabilities and are not recorded in `MapState` (ADR-0024 point 8): only
root's own boot space can be mapped from user code. Mapping calls can only link, map, unmap and unlink tables and frames
through existing capabilities; there is no separate call to copy or move the contents of an address space.
