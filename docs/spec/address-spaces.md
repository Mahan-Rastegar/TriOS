<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Address spaces and mapping

Version 0, ADR-0022 (accepted, Phase 4). Implementation: `src/kernel/src/mapping.rs`.

## Objects

| Kind | Name | Made by | Size |
|---|---|---|---|
| 8 | `PageTable` | `SYS_UNTYPED_RETYPE`, size bits 12 | 4 KiB |
| 9 | `AddressSpace` | `SYS_UNTYPED_RETYPE`, size bits 12 | 4 KiB (the root table) |

The new capability is a child of the untyped capability. `ERR_NO_MEMORY` is also the answer when the kernel has no record
left: at most 8 address spaces and 32 page tables exist at a time.

User programs can map addresses from `0x4000_0000` up to, not including, `0x8000_0000`. The rest of an address space
belongs to the kernel.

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
| `ERR_INVALID_ARG` | slot out of range, wrong kind of capability, bad level, address, access bits or size |
| `ERR_EMPTY_SLOT` | a capability slot is empty |
| `ERR_NO_RIGHT` | a capability lacks a right the call needs |
| `ERR_NO_MEMORY` | no room left to record the mapping |
| `ERR_MAPPED` (10) | the table is already linked, the place is taken, or the table to unlink is not empty |
| `ERR_NOT_MAPPED` (11) | nothing is mapped or linked there |
| `ERR_NO_TABLE` (12) | the table needed above this one, or for this page, is not linked |

## Lifetime

Nothing in an address space outlives its capability. The changes below are made before any user instruction runs again.

| When this goes (delete, revoke, or the holder's death) | This happens |
|---|---|
| the `Frame` capability that was used to map a page | the page is unmapped |
| the last capability naming a `PageTable` | the table is unlinked, with the pages and tables below it |
| the last capability naming an `AddressSpace` | the space is forgotten; its tables become unlinked |

So revoking a frame takes it away from everyone who mapped it through a capability derived from the revoked one, and
revoking untyped memory removes everything that was built from it.

## Not there yet

A thread can run in an address space made this way ([Threads](threads.md)), but nothing can yet write code or data into its
frames from user code: that needs a mapping into the writer's own space, which the boot image's threads cannot make.
