// SPDX-License-Identifier: GPL-3.0-or-later
//! Address spaces made from untyped memory, and what is mapped in them (ADR-0022).
//!
//! `AddressSpace` and `PageTable` objects are pages of untyped memory. The core does not read or
//! write them: it keeps its own record of every table it has linked and every page it has mapped,
//! checks each request against that record, and tells the outside which entry to write
//! ([`Event`]). The record is what keeps memory safe: a range of untyped memory is handed out again
//! only when no capability names anything in it **and** no record refers to it.
//!
//! An address space that no capability names any more cannot be changed, and (until threads can run
//! in one) cannot be used, so its records are forgotten ([`MapState::collect`]).

use crate::aspace::{USER_BASE, USER_LIMIT};
use crate::caps::{frame_base, frame_bits, CapSpace, ObjectType, Rights, CSLOTS};
use crate::frames::FrameSource;
use crate::sched::{
    Event, KernelState, ERR_EMPTY_SLOT, ERR_INVALID_ARG, ERR_NO_MEMORY, ERR_NO_RIGHT, ERR_OK,
};
use crate::sv39::{self, PageSize, Perm, PhysMem};

pub const MAX_SPACES: usize = 8;
pub const MAX_TABLES: usize = 32;
pub const MAX_MAPS: usize = 128;
/// Page-table writes waiting to be done: at most one per record that can be removed.
const MAX_REMOVALS: usize = MAX_MAPS + MAX_TABLES;

/// Size of a page table, of the root table of an address space, and of the small page.
pub const PAGE: u64 = 1 << 12;
/// What one level-0 table covers, and the size of a large page.
pub const LARGE: u64 = 1 << 21;
/// First address in a boot space that its boot capability may map (ADR-0024). The boot image's
/// ELF and stack range `USER_BASE..BOOT_RESERVED_END` is reserved against mapping calls in the
/// root task's boot space only.
pub const BOOT_RESERVED_END: u64 = 0x4020_0000;

/// Rights asked for in `SYS_FRAME_MAP`.
pub const MAP_R: u64 = 1;
pub const MAP_W: u64 = 2;
pub const MAP_X: u64 = 4;

/// The address or the table is already in use.
pub const ERR_MAPPED: u64 = 10;
/// Nothing is mapped there.
pub const ERR_NOT_MAPPED: u64 = 11;
/// A table on the way to the address has not been linked yet.
pub const ERR_NO_TABLE: u64 = 12;

/// Where a page table is linked.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Link {
    /// Base of the address space it is part of.
    pub space: u64,
    /// The first virtual address the table covers.
    pub va: u64,
    /// 1 (linked in the root table, covers the whole user window) or 0 (linked in a level-1
    /// table, covers `LARGE` bytes).
    pub level: u8,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct Space {
    base: u64,
    /// Root's kernel-owned boot space: kept in `MapState` regardless of capabilities and freed
    /// only through boot-space cleanup before `destroy_user_space` (ADR-0024).
    boot: bool,
}

#[derive(Copy, Clone)]
struct Table {
    base: u64,
    link: Option<Link>,
    /// The kernel-created level-1 table of a boot space. It has no `PageTable` capability,
    /// survives `collect`, and its link cannot be unlinked (ADR-0024).
    kernel: bool,
}

/// One page mapped in an address space.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Mapping {
    pub space: u64,
    pub va: u64,
    /// Physical address of the frame.
    pub frame: u64,
    /// `PAGE` or `LARGE`.
    pub size: u64,
    /// `MAP_R`, `MAP_W`, `MAP_X`.
    pub perm: u64,
    /// The capability slot (see `CapSpace::index_of`) of the `Frame` capability that made the
    /// mapping. The mapping lasts only as long as that slot holds it.
    pub cap: u16,
}

/// The kernel's record of address spaces, their tables and their pages.
pub struct MapState {
    spaces: [Option<Space>; MAX_SPACES],
    tables: [Option<Table>; MAX_TABLES],
    maps: [Option<Mapping>; MAX_MAPS],
    removals: [Option<Removal>; MAX_REMOVALS],
}

/// A page-table entry that must be cleared because a capability went away.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Removal {
    Page { root: u64, va: u64 },
    Table { root: u64, va: u64, level: u8 },
}

impl Default for MapState {
    fn default() -> Self {
        Self::new()
    }
}

fn overlaps(a: u64, a_len: u64, b: u64, b_len: u64) -> bool {
    a < b + b_len && b < a + a_len
}

impl MapState {
    pub const fn new() -> Self {
        Self {
            spaces: [None; MAX_SPACES],
            tables: [None; MAX_TABLES],
            maps: [None; MAX_MAPS],
            removals: [None; MAX_REMOVALS],
        }
    }

    pub fn has_free_space(&self) -> bool {
        self.spaces.iter().any(Option::is_none)
    }

    pub fn has_free_table(&self) -> bool {
        self.tables.iter().any(Option::is_none)
    }

    /// Record a new address space whose root table is the page at `base`.
    pub fn add_space(&mut self, base: u64) -> bool {
        match self.spaces.iter_mut().find(|s| s.is_none()) {
            Some(s) => {
                *s = Some(Space { base, boot: false });
                true
            }
            None => false,
        }
    }

    /// Record a new page table in the page at `base`.
    pub fn add_table(&mut self, base: u64) -> bool {
        match self.tables.iter_mut().find(|t| t.is_none()) {
            Some(t) => {
                *t = Some(Table {
                    base,
                    link: None,
                    kernel: false,
                });
                true
            }
            None => false,
        }
    }

    /// Record root's kernel-owned boot space and its kernel-created level-1 table, linked at the
    /// start of the user window (ADR-0024). Unlike a retyped space or table, neither needs a
    /// capability to stay in the record. Returns `false` (changing nothing) when full or when
    /// either address is already recorded.
    pub fn add_boot_space(&mut self, base: u64, l1: u64) -> bool {
        if self.is_space(base) || self.table(l1).is_some() {
            return false;
        }
        let Some(si) = self.spaces.iter().position(Option::is_none) else {
            return false;
        };
        let Some(ti) = self.tables.iter().position(Option::is_none) else {
            return false;
        };
        self.spaces[si] = Some(Space { base, boot: true });
        self.tables[ti] = Some(Table {
            base: l1,
            link: Some(Link {
                space: base,
                va: USER_BASE,
                level: 1,
            }),
            kernel: true,
        });
        true
    }

    /// Whether `base` is a kernel-owned boot address space recorded by [`Self::add_boot_space`].
    /// At boot only root's boot space is recorded; other boot threads' kernel-built spaces are
    /// ordinary spaces and are not boot spaces here.
    pub fn is_boot_space(&self, base: u64) -> bool {
        self.spaces
            .iter()
            .flatten()
            .any(|s| s.boot && s.base == base)
    }

    pub fn is_space(&self, base: u64) -> bool {
        self.spaces.iter().flatten().any(|s| s.base == base)
    }

    fn table(&self, base: u64) -> Option<Table> {
        self.tables
            .iter()
            .flatten()
            .find(|t| t.base == base)
            .copied()
    }

    pub fn link_of(&self, table: u64) -> Option<Link> {
        self.table(table).and_then(|t| t.link)
    }

    /// The table linked in `space` at `level` that covers `va`.
    fn table_at(&self, space: u64, va: u64, level: u8) -> Option<u64> {
        let span = if level == 1 {
            USER_LIMIT - USER_BASE
        } else {
            LARGE
        };
        self.tables.iter().flatten().find_map(|t| {
            t.link
                .filter(|l| l.space == space && l.level == level && l.va == va - va % span)
                .map(|_| t.base)
        })
    }

    /// The page mapped in `space` whose range covers `va`.
    pub fn mapping_at(&self, space: u64, va: u64) -> Option<Mapping> {
        self.maps
            .iter()
            .flatten()
            .find(|m| m.space == space && va >= m.va && va - m.va < m.size)
            .copied()
    }

    pub fn mapping_count(&self) -> usize {
        self.maps.iter().flatten().count()
    }

    /// Whether `[va, va + size)` touches the boot ELF/stack range reserved in a recorded
    /// kernel-owned boot address space only (ADR-0024). Only root's boot space is recorded at
    /// boot; other spaces, including other boot threads' kernel-built spaces, are unaffected.
    fn reserved(&self, space: u64, va: u64, size: u64) -> bool {
        self.is_boot_space(space) && va < BOOT_RESERVED_END && va.saturating_add(size) > USER_BASE
    }

    /// Link the table at `table` into `space` at `va`.
    pub fn link(&mut self, table: u64, space: u64, va: u64, level: u64) -> Result<Link, u64> {
        if level > 1 {
            return Err(ERR_INVALID_ARG);
        }
        let level = level as u8;
        let span = if level == 1 {
            USER_LIMIT - USER_BASE
        } else {
            LARGE
        };
        if !(USER_BASE..USER_LIMIT).contains(&va) || va & (span - 1) != 0 {
            return Err(ERR_INVALID_ARG);
        }
        if self.reserved(space, va, span) {
            return Err(ERR_INVALID_ARG);
        }
        let Some(t) = self.table(table) else {
            return Err(ERR_INVALID_ARG);
        };
        if t.link.is_some() || self.table_at(space, va, level).is_some() {
            return Err(ERR_MAPPED);
        }
        if level == 0 {
            if self.table_at(space, va, 1).is_none() {
                return Err(ERR_NO_TABLE);
            }
            // A large page already sits where the table would go.
            if self.mapping_at(space, va).is_some() {
                return Err(ERR_MAPPED);
            }
        }
        let link = Link { space, va, level };
        for t in self.tables.iter_mut().flatten() {
            if t.base == table {
                t.link = Some(link);
            }
        }
        Ok(link)
    }

    /// Take the table that covers `va` at `level` out of `space`. It must be empty.
    pub fn unlink(&mut self, space: u64, va: u64, level: u64) -> Result<Link, u64> {
        if level > 1 {
            return Err(ERR_INVALID_ARG);
        }
        let level = level as u8;
        if !(USER_BASE..USER_LIMIT).contains(&va) {
            return Err(ERR_INVALID_ARG);
        }
        let span = if level == 1 {
            USER_LIMIT - USER_BASE
        } else {
            LARGE
        };
        if self.reserved(space, va, span) {
            return Err(ERR_INVALID_ARG);
        }
        let Some(base) = self.table_at(space, va, level) else {
            return Err(ERR_NOT_MAPPED);
        };
        let Some(t) = self.table(base) else {
            return Err(ERR_NOT_MAPPED);
        };
        // The kernel-created boot link has no `PageTable` capability and cannot be unlinked.
        if t.kernel {
            return Err(ERR_INVALID_ARG);
        }
        let link = t.link.ok_or(ERR_NOT_MAPPED)?;
        let used = self
            .maps
            .iter()
            .flatten()
            .any(|m| m.space == space && overlaps(m.va, m.size, link.va, span))
            || (level == 1
                && self
                    .tables
                    .iter()
                    .flatten()
                    .any(|t| t.link.is_some_and(|l| l.space == space && l.level == 0)));
        if used {
            return Err(ERR_MAPPED);
        }
        for t in self.tables.iter_mut().flatten() {
            if t.base == base {
                t.link = None;
            }
        }
        Ok(link)
    }

    /// Record the page `m`. The tables it needs must be linked and the addresses free.
    pub fn map(&mut self, m: Mapping) -> Result<(), u64> {
        let end = m.va.checked_add(m.size).ok_or(ERR_INVALID_ARG)?;
        if (m.size != PAGE && m.size != LARGE)
            || m.va < USER_BASE
            || end > USER_LIMIT
            || m.va & (m.size - 1) != 0
            || m.frame & (m.size - 1) != 0
        {
            return Err(ERR_INVALID_ARG);
        }
        let level = if m.size == PAGE { 0 } else { 1 };
        if self.reserved(m.space, m.va, m.size) {
            return Err(ERR_INVALID_ARG);
        }
        if self.table_at(m.space, m.va, level).is_none() {
            return Err(ERR_NO_TABLE);
        }
        // Another page, or (for a large page) a level-0 table, is in the way.
        let taken = self
            .maps
            .iter()
            .flatten()
            .any(|o| o.space == m.space && overlaps(o.va, o.size, m.va, m.size))
            || (m.size == LARGE && self.table_at(m.space, m.va, 0).is_some());
        if taken {
            return Err(ERR_MAPPED);
        }
        match self.maps.iter_mut().find(|s| s.is_none()) {
            Some(s) => {
                *s = Some(m);
                Ok(())
            }
            None => Err(ERR_NO_MEMORY),
        }
    }

    /// Forget the page that starts at `va` in `space`.
    pub fn unmap(&mut self, space: u64, va: u64) -> Result<Mapping, u64> {
        if self.reserved(space, va, 1) {
            return Err(ERR_INVALID_ARG);
        }
        for s in &mut self.maps {
            if let Some(m) = *s {
                if m.space == space && m.va == va {
                    *s = None;
                    return Ok(m);
                }
            }
        }
        Err(ERR_NOT_MAPPED)
    }

    /// Apply the rule that nothing in an address space outlives its capability:
    ///
    /// * an address space that no capability names is forgotten, with everything in it;
    /// * a page table that no capability names is taken out of its space and forgotten;
    /// * a page is unmapped when the `Frame` capability that mapped it is deleted or revoked.
    ///
    /// Page-table writes this calls for are queued; `take_removal` hands them out, and they must
    /// all be done before user code runs again.
    pub fn collect(&mut self, caps: &CapSpace) {
        for i in 0..MAX_SPACES {
            let Some(space) = self.spaces[i] else {
                continue;
            };
            // The kernel-owned boot space stays recorded independently of capabilities.
            if space.boot
                || caps.any(|c| c.kind == ObjectType::AddressSpace && c.object == space.base)
            {
                continue;
            }
            let base = space.base;
            // Nobody can run in it, so its tables need no writes.
            self.spaces[i] = None;
            for m in &mut self.maps {
                if m.is_some_and(|m| m.space == base) {
                    *m = None;
                }
            }
            for t in self.tables.iter_mut().flatten() {
                if t.link.is_some_and(|l| l.space == base) {
                    t.link = None;
                }
            }
        }
        // Level-1 tables first: losing one takes the level-0 tables below it out too, and those
        // then need no write of their own.
        for level in [Some(1), Some(0), None] {
            for i in 0..MAX_TABLES {
                let Some(t) = self.tables[i] else {
                    continue;
                };
                if t.kernel
                    || t.link.map(|l| l.level) != level
                    || caps.any(|c| c.kind == ObjectType::PageTable && c.object == t.base)
                {
                    continue;
                }
                self.tables[i] = None;
                if let Some(link) = t.link {
                    self.drop_below(link);
                }
            }
        }
        for i in 0..MAX_MAPS {
            let Some(m) = self.maps[i] else {
                continue;
            };
            let held = caps
                .at(m.cap)
                .is_some_and(|c| c.kind == ObjectType::Frame && frame_base(c.object) == m.frame);
            if !held {
                self.maps[i] = None;
                self.queue(Removal::Page {
                    root: m.space,
                    va: m.va,
                });
            }
        }
    }

    /// Forget what hangs below the table that was linked at `link`, and queue the one write that
    /// takes all of it out of the walk.
    fn drop_below(&mut self, link: Link) {
        let span = if link.level == 1 {
            USER_LIMIT - USER_BASE
        } else {
            LARGE
        };
        for m in &mut self.maps {
            if m.is_some_and(|m| m.space == link.space && overlaps(m.va, m.size, link.va, span)) {
                *m = None;
            }
        }
        if link.level == 1 {
            for t in self.tables.iter_mut().flatten() {
                if t.link.is_some_and(|l| l.space == link.space) {
                    t.link = None;
                }
            }
        }
        self.queue(Removal::Table {
            root: link.space,
            va: link.va,
            level: link.level,
        });
    }

    fn queue(&mut self, r: Removal) {
        let free = self.removals.iter_mut().find(|s| s.is_none());
        // Every trap empties the queue and no call both adds and removes records, so it fits.
        debug_assert!(free.is_some(), "removal queue overflow");
        if let Some(s) = free {
            *s = Some(r);
        }
    }

    pub fn has_removals(&self) -> bool {
        self.removals.iter().any(Option::is_some)
    }

    /// The next page-table write that `collect` called for, as an event for `apply`.
    pub fn take_removal(&mut self) -> Option<Event> {
        let r = self.removals.iter_mut().find_map(Option::take)?;
        Some(match r {
            Removal::Page { root, va } => Event::UnmapPage { root, va },
            Removal::Table { root, va, level } => Event::UnlinkTable { root, va, level },
        })
    }

    /// Whether every record still has the capability that keeps it. Root's kernel-owned boot
    /// space and its kernel-created level-1 table are exempt (ADR-0024): they stay recorded even
    /// when no capability names them.
    pub fn backed_by(&self, caps: &CapSpace) -> bool {
        self.spaces.iter().flatten().all(|s| {
            s.boot || caps.any(|c| c.kind == ObjectType::AddressSpace && c.object == s.base)
        }) && self.tables.iter().flatten().all(|t| {
            t.kernel || caps.any(|c| c.kind == ObjectType::PageTable && c.object == t.base)
        }) && self.maps.iter().flatten().all(|m| {
            caps.at(m.cap)
                .is_some_and(|c| c.kind == ObjectType::Frame && frame_base(c.object) == m.frame)
        })
    }

    /// Remove every mapping and the space record naming `space`, and unlink every table linked
    /// into it, before a kernel-owned boot address space is freed (ADR-0024). No page-table write
    /// is queued and no frame or page table is returned here: the space is about to be destroyed.
    /// A table that still has a `PageTable` capability keeps its record with no link, so its
    /// untyped memory and capability stay usable; a table with no capability (the kernel-created
    /// boot table) is forgotten. Returns how many records were removed or unlinked.
    pub fn remove_space_records(&mut self, space: u64, caps: &CapSpace) -> usize {
        let mut removed = 0;
        for s in &mut self.spaces {
            if s.is_some_and(|s| s.base == space) {
                *s = None;
                removed += 1;
            }
        }
        for t in &mut self.tables {
            let Some(table) = t else {
                continue;
            };
            if !table.link.is_some_and(|l| l.space == space) {
                continue;
            }
            let held = !table.kernel
                && caps.any(|c| c.kind == ObjectType::PageTable && c.object == table.base);
            table.link = None;
            removed += 1;
            if !held {
                *t = None;
            }
        }
        for m in &mut self.maps {
            if m.is_some_and(|m| m.space == space) {
                *m = None;
                removed += 1;
            }
        }
        removed
    }

    /// Internal consistency of the record.
    pub fn invariant_holds(&self) -> bool {
        let spaces_unique = (0..MAX_SPACES)
            .all(|i| self.spaces[i].is_none() || !self.spaces[..i].contains(&self.spaces[i]));
        let tables_ok = self.tables.iter().enumerate().all(|(i, t)| {
            let Some(t) = t else {
                return true;
            };
            let unique = !self.tables[..i].iter().flatten().any(|o| o.base == t.base);
            let linked_ok = t.link.is_none_or(|l| {
                self.is_space(l.space)
                    && (l.level == 1 || self.table_at(l.space, l.va, 1).is_some())
                    && self.table_at(l.space, l.va, l.level) == Some(t.base)
            });
            // The kernel-created table of a boot space is always its level-1 link at the start
            // of the user window in that recorded boot space (ADR-0024).
            let kernel_ok = !t.kernel
                || t.link.is_some_and(|l| {
                    l.level == 1 && l.va == USER_BASE && self.is_boot_space(l.space)
                });
            unique && linked_ok && kernel_ok
        });
        let maps_ok = self.maps.iter().enumerate().all(|(i, m)| {
            let Some(m) = m else {
                return true;
            };
            let level = if m.size == PAGE { 0 } else { 1 };
            self.is_space(m.space)
                && self.table_at(m.space, m.va, level).is_some()
                && !self.maps[..i]
                    .iter()
                    .flatten()
                    .any(|o| o.space == m.space && overlaps(o.va, o.size, m.va, m.size))
        });
        spaces_unique && tables_ok && maps_ok
    }
}

/// A frame source with nothing in it: every table a mapping needs was linked by the user.
struct NoFrames;

impl FrameSource for NoFrames {
    fn alloc_frame(&mut self) -> Option<u64> {
        None
    }
    fn free_frame(&mut self, _frame: u64) -> bool {
        false
    }
}

/// Carry out a page-table [`Event`] in physical memory. `kernel_root` is the kernel's own root
/// table, whose entries every address space shares. Returns `false` if the event could not be
/// carried out, which means the record and the tables disagree (a kernel bug).
pub fn apply<M: PhysMem>(mem: &mut M, kernel_root: u64, event: Event) -> bool {
    match event {
        Event::InitSpace { root } => {
            mem.zero_frame(root);
            let user_slot = USER_BASE >> 30;
            for slot in 0..512u64 {
                let pte = mem.read_u64(kernel_root + slot * 8);
                if pte & sv39::PTE_V != 0 && slot != user_slot {
                    mem.write_u64(root + slot * 8, pte);
                }
            }
            true
        }
        Event::LinkTable {
            root,
            va,
            level,
            table,
        } => {
            // A table that was part of an address space that has since gone may still hold old
            // entries, so it starts empty every time it is linked.
            mem.zero_frame(table);
            sv39::link_table(mem, root, va, u32::from(level), table)
        }
        Event::UnlinkTable { root, va, level } => {
            sv39::unlink_table(mem, root, va, u32::from(level))
        }
        Event::MapPage {
            root,
            va,
            pa,
            size,
            perm,
        } => {
            let size = if size == LARGE {
                PageSize::Size2M
            } else {
                PageSize::Size4K
            };
            let perm = Perm::new(
                perm & MAP_R != 0,
                perm & MAP_W != 0,
                perm & MAP_X != 0,
                true,
            );
            sv39::map(mem, &mut NoFrames, root, va, pa, size, perm).is_ok()
        }
        Event::UnmapPage { root, va } => sv39::unmap(mem, root, va).is_ok(),
        _ => true,
    }
}

impl KernelState {
    /// `SYS_PT_MAP` (25): `a0` = `PageTable` slot (`WRITE`), `a1` = `AddressSpace` slot (`WRITE`),
    /// `a2` = virtual address, `a3` = level (1 or 0).
    ///
    /// `SYS_FRAME_MAP` (26): `a0` = `Frame` slot, `a1` = `AddressSpace` slot (`WRITE`), `a2` =
    /// virtual address, `a3` = `MAP_R`/`MAP_W`/`MAP_X`.
    ///
    /// `SYS_FRAME_UNMAP` (27): `a0` = `AddressSpace` slot (`WRITE`), `a1` = address of the page.
    ///
    /// `SYS_PT_UNMAP` (28): `a0` = `AddressSpace` slot (`WRITE`), `a1` = virtual address, `a2` =
    /// level.
    pub(crate) fn map_syscall(&mut self, number: u64) -> (Event, bool) {
        let me = self.current;
        let x = self.threads[me].frame.x;
        let a = [x[10], x[11], x[12], x[13]];
        let (code, event) = match self.map_call(me, number, a) {
            Ok(e) => (ERR_OK, e),
            Err(e) => (e, Event::None),
        };
        let t = &mut self.threads[me];
        t.frame.x[10] = code;
        t.frame.x[11] = 0;
        (event, false)
    }

    /// The object of the capability in slot `s`, which must be of `kind` and hold `need`.
    pub(crate) fn object_in(
        &self,
        me: usize,
        s: u64,
        kind: ObjectType,
        need: Rights,
    ) -> Result<u64, u64> {
        let s = usize::try_from(s)
            .ok()
            .filter(|&s| s < CSLOTS)
            .ok_or(ERR_INVALID_ARG)?;
        let c = self.caps.lookup(me, s).map_err(|_| ERR_EMPTY_SLOT)?;
        if c.kind != kind {
            return Err(ERR_INVALID_ARG);
        }
        if need.and(c.rights) != need {
            return Err(ERR_NO_RIGHT);
        }
        Ok(c.object)
    }

    fn map_call(&mut self, me: usize, number: u64, a: [u64; 4]) -> Result<Event, u64> {
        use crate::sched::{SYS_FRAME_MAP, SYS_FRAME_UNMAP, SYS_PT_MAP, SYS_PT_UNMAP};
        let space_at = |k: &Self, s| k.object_in(me, s, ObjectType::AddressSpace, Rights::WRITE);
        match number {
            SYS_PT_MAP => {
                let table = self.object_in(me, a[0], ObjectType::PageTable, Rights::WRITE)?;
                let space = space_at(self, a[1])?;
                let link = self.maps.link(table, space, a[2], a[3])?;
                Ok(Event::LinkTable {
                    root: space,
                    va: link.va,
                    level: link.level,
                    table,
                })
            }
            SYS_FRAME_MAP => {
                let perm = a[3];
                // Readable, optionally writable or executable, never both.
                if perm & !(MAP_R | MAP_W | MAP_X) != 0
                    || perm & MAP_R == 0
                    || perm & (MAP_W | MAP_X) == (MAP_W | MAP_X)
                {
                    return Err(ERR_INVALID_ARG);
                }
                let need = if perm & MAP_W != 0 {
                    Rights(Rights::READ.0 | Rights::WRITE.0)
                } else {
                    Rights::READ
                };
                let object = self.object_in(me, a[0], ObjectType::Frame, need)?;
                let space = space_at(self, a[1])?;
                // `object_in` has checked the slot number.
                let cap = CapSpace::index_of(me, a[0] as usize).ok_or(ERR_INVALID_ARG)?;
                let m = Mapping {
                    cap,
                    space,
                    va: a[2],
                    frame: frame_base(object),
                    size: 1u64 << frame_bits(object),
                    perm,
                };
                self.maps.map(m)?;
                Ok(Event::MapPage {
                    root: space,
                    va: m.va,
                    pa: m.frame,
                    size: m.size,
                    perm,
                })
            }
            SYS_FRAME_UNMAP => {
                let space = space_at(self, a[0])?;
                let m = self.maps.unmap(space, a[1])?;
                Ok(Event::UnmapPage {
                    root: space,
                    va: m.va,
                })
            }
            SYS_PT_UNMAP => {
                let space = space_at(self, a[0])?;
                let link = self.maps.unlink(space, a[1], a[2])?;
                Ok(Event::UnlinkTable {
                    root: space,
                    va: link.va,
                    level: link.level,
                })
            }
            _ => Err(ERR_INVALID_ARG),
        }
    }

    /// Remove every capability naming the boot address space `space` in every thread's table,
    /// and every `MapState` mapping, linked table and space record naming it, before the kernel
    /// frees that space (ADR-0024). Capabilities to frames and page tables made from untyped
    /// memory are left alone, together with their memory; their table records become unlinked.
    pub fn purge_boot_space(&mut self, space: u64) {
        self.caps.purge(ObjectType::AddressSpace, space);
        self.maps.remove_space_records(space, &self.caps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regions::RegionSet;
    use crate::sched::{
        ERR_SLOT_IN_USE, SYS_CAP_DELETE, SYS_CAP_REVOKE, SYS_FRAME_MAP, SYS_FRAME_UNMAP,
        SYS_PT_MAP, SYS_PT_UNMAP, SYS_THREAD_CONFIGURE, SYS_UNTYPED_RETYPE,
    };
    use crate::testutil::{SimMem, XorShift};
    use crate::untyped::UntypedTable;

    const ECALL: u64 = 8;
    const KERNEL_ROOT: u64 = 0x8000_1000;
    /// The kernel's own entry in its root table: a 1 GiB identity page in slot 2.
    const KERNEL_ENTRY: u64 = (0x8000_0000 >> 12 << 10) | 0xcf;
    const BIG: u64 = 1; // untyped capability for the 16 MiB block
    const SMALL: u64 = 2; // untyped capability for the 8 MiB block
    const SPACE: u64 = 11;
    const L1: u64 = 12;
    const L0: u64 = 13;
    const FRAME: u64 = 8;
    const SPARE: u64 = 15;
    const BOOT_ROOT_PA: u64 = 0x9000_0000;
    const BOOT_L1_PA: u64 = 0x9000_1000;
    const BOOT_ELF_L0_PA: u64 = 0x9000_2000;
    const BOOT_ELF_PAGE_PA: u64 = 0x9000_3000;

    fn table_pte(pa: u64) -> u64 {
        ((pa >> 12) << 10) | sv39::PTE_V
    }

    struct World {
        k: KernelState,
        mem: SimMem,
    }

    impl World {
        fn new() -> Self {
            let mut k = KernelState::new();
            k.init(&[0x1000, 0x2000]);
            let mut r = RegionSet::new();
            r.insert(0x8100_0000, 0x8200_0000).unwrap();
            r.insert(0x8300_0000, 0x8380_0000).unwrap();
            let mut t = UntypedTable::new();
            crate::untyped::carve(&r, &mut t);
            k.load_untyped(&t);
            k.give_boot_caps(0);
            let mut mem = SimMem::default();
            mem.write_u64(KERNEL_ROOT + 2 * 8, KERNEL_ENTRY);
            Self { k, mem }
        }

        /// A kernel whose thread 0 runs in a kernel-owned boot space recorded in `MapState`,
        /// with its kernel-created level-1 link and one hardware ELF page (ADR-0024).
        fn with_boot_space() -> Self {
            let mut w = Self::new();
            w.k.threads[0].satp = sv39::satp_value(BOOT_ROOT_PA, 1);
            assert!(w.k.caps.delete(0, crate::notify::BOOT_SPACE_SLOT).is_ok());
            w.k.caps
                .insert_root(
                    0,
                    crate::notify::BOOT_SPACE_SLOT,
                    crate::caps::Cap {
                        kind: ObjectType::AddressSpace,
                        object: BOOT_ROOT_PA,
                        rights: Rights(Rights::READ.0 | Rights::WRITE.0),
                        badge: 0,
                    },
                )
                .unwrap();
            assert!(w.k.maps.add_boot_space(BOOT_ROOT_PA, BOOT_L1_PA));
            // Hardware: root slot 1 -> boot L1; L1 index 0 -> boot ELF L0; its page 0 is RX.
            w.mem
                .write_u64(BOOT_ROOT_PA + (USER_BASE >> 30) * 8, table_pte(BOOT_L1_PA));
            w.mem.write_u64(BOOT_L1_PA, table_pte(BOOT_ELF_L0_PA));
            w.mem.write_u64(
                BOOT_ELF_L0_PA,
                table_pte(BOOT_ELF_PAGE_PA)
                    | sv39::PTE_R
                    | sv39::PTE_X
                    | sv39::PTE_U
                    | sv39::PTE_A
                    | sv39::PTE_D,
            );
            w
        }

        /// Make a system call as thread 0, carry out what it asks for, return `a0`.
        fn call(&mut self, number: u64, a: [u64; 4]) -> u64 {
            let cur = self.k.current;
            assert_eq!(cur, 0);
            let f = &mut self.k.threads[0].frame;
            f.x[17] = number;
            f.x[10..14].copy_from_slice(&a);
            let (action, event) = self.k.handle_trap(ECALL, 0);
            let changes_tables = matches!(
                event,
                Event::LinkTable { .. }
                    | Event::UnlinkTable { .. }
                    | Event::MapPage { .. }
                    | Event::UnmapPage { .. }
            );
            assert!(!changes_tables || action.flush_tlb != 0, "TLB flush");
            assert!(apply(&mut self.mem, KERNEL_ROOT, event), "{event:?}");
            let removes = self.k.maps.has_removals();
            assert!(!removes || action.flush_tlb != 0, "TLB flush for removals");
            while let Some(e) = self.k.maps.take_removal() {
                assert!(apply(&mut self.mem, KERNEL_ROOT, e), "{e:?}");
            }
            assert!(
                self.k.invariant_holds(),
                "invariant broken by call {number}"
            );
            self.k.threads[0].frame.x[10]
        }

        fn retype(&mut self, from: u64, kind: u64, bits: u64, dst: u64) -> u64 {
            self.call(SYS_UNTYPED_RETYPE, [from, kind, bits, dst])
        }

        /// A space, a level-1 and a level-0 table (from the big block) and a 4 KiB frame.
        fn build(&mut self, frame_from: u64) {
            assert_eq!(self.retype(BIG, 9, 12, SPACE), ERR_OK);
            assert_eq!(self.retype(BIG, 8, 12, L1), ERR_OK);
            assert_eq!(self.retype(BIG, 8, 12, L0), ERR_OK);
            assert_eq!(self.retype(frame_from, 2, 12, FRAME), ERR_OK);
        }

        fn link_both(&mut self) {
            assert_eq!(self.call(SYS_PT_MAP, [L1, SPACE, USER_BASE, 1]), ERR_OK);
            assert_eq!(self.call(SYS_PT_MAP, [L0, SPACE, USER_BASE, 0]), ERR_OK);
        }

        fn object(&self, slot: u64) -> u64 {
            self.k.caps.lookup(0, slot as usize).unwrap().object
        }

        /// What the page tables themselves say about `va` in the space in slot `SPACE`.
        fn translate(&self, va: u64) -> Option<(u64, Perm)> {
            sv39::translate(&self.mem, self.object(SPACE), va)
        }

        fn watermark(&self, untyped_slot: u64) -> u64 {
            let o = self.object(untyped_slot);
            self.k.untyped.watermark(o as usize).unwrap()
        }
    }

    const PAGE_VA: u64 = USER_BASE + 0x3000;
    const RW: u64 = MAP_R | MAP_W;

    #[test]
    fn a_new_address_space_holds_the_kernels_entries_and_nothing_else() {
        let mut w = World::new();
        // Old contents of the memory must not survive.
        let next = 0x8100_0000;
        for i in 0..512 {
            w.mem.write_u64(next + i * 8, 0xdead_beef);
        }
        assert_eq!(w.retype(BIG, 9, 12, SPACE), ERR_OK);
        let root = w.object(SPACE);
        assert_eq!(root, next);
        for slot in 0..512 {
            let want = if slot == 2 { KERNEL_ENTRY } else { 0 };
            assert_eq!(w.mem.read_u64(root + slot * 8), want, "slot {slot}");
        }
    }

    #[test]
    fn a_page_can_be_mapped_and_unmapped() {
        let mut w = World::new();
        w.build(BIG);
        w.link_both();
        assert_eq!(w.translate(PAGE_VA), None);
        assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]), ERR_OK);
        let frame = frame_base(w.object(FRAME));
        assert_eq!(w.translate(PAGE_VA + 8), Some((frame + 8, Perm::USER_RW)));
        assert_eq!(w.call(SYS_FRAME_UNMAP, [SPACE, PAGE_VA, 0, 0]), ERR_OK);
        assert_eq!(w.translate(PAGE_VA), None);
        assert_eq!(w.call(SYS_PT_UNMAP, [SPACE, USER_BASE, 0, 0]), ERR_OK);
        assert_eq!(w.call(SYS_PT_UNMAP, [SPACE, USER_BASE, 1, 0]), ERR_OK);
    }

    #[test]
    fn a_large_frame_goes_straight_into_the_level_1_table() {
        let mut w = World::new();
        assert_eq!(w.retype(BIG, 9, 12, SPACE), ERR_OK);
        assert_eq!(w.retype(BIG, 8, 12, L1), ERR_OK);
        assert_eq!(w.retype(SMALL, 2, 21, FRAME), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [L1, SPACE, USER_BASE, 1]), ERR_OK);
        let va = USER_BASE + LARGE;
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, SPACE, va, MAP_R | MAP_X]),
            ERR_OK
        );
        let frame = frame_base(w.object(FRAME));
        assert_eq!(
            w.translate(va + 0x1234),
            Some((frame + 0x1234, Perm::USER_RX))
        );
        // A level-0 table cannot go where the large page is.
        assert_eq!(w.retype(BIG, 8, 12, L0), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [L0, SPACE, va, 0]), ERR_MAPPED);
    }

    #[test]
    fn requests_that_must_be_refused() {
        let mut w = World::new();
        w.build(BIG);
        // No tables yet.
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]),
            ERR_NO_TABLE
        );
        assert_eq!(w.call(SYS_PT_MAP, [L0, SPACE, USER_BASE, 0]), ERR_NO_TABLE);
        // Bad levels, addresses, and capabilities of the wrong kind.
        for (a, e) in [
            ([L1, SPACE, USER_BASE, 2], ERR_INVALID_ARG),
            ([L1, SPACE, USER_BASE + PAGE, 1], ERR_INVALID_ARG),
            ([L1, SPACE, 0, 1], ERR_INVALID_ARG),
            ([L1, SPACE, USER_LIMIT, 1], ERR_INVALID_ARG),
            ([FRAME, SPACE, USER_BASE, 1], ERR_INVALID_ARG),
            ([L1, L0, USER_BASE, 1], ERR_INVALID_ARG),
            ([SPARE, SPACE, USER_BASE, 1], ERR_EMPTY_SLOT),
            ([99, SPACE, USER_BASE, 1], ERR_INVALID_ARG),
        ] {
            assert_eq!(w.call(SYS_PT_MAP, a), e, "{a:?}");
        }
        w.link_both();
        assert_eq!(w.call(SYS_PT_MAP, [L1, SPACE, USER_BASE, 1]), ERR_MAPPED);
        assert_eq!(
            w.call(SYS_PT_MAP, [L0, SPACE, USER_BASE + LARGE, 0]),
            ERR_MAPPED
        );
        // Rights: never writable and executable, always readable.
        for perm in [0, MAP_W, MAP_X, MAP_R | MAP_W | MAP_X, 8] {
            assert_eq!(
                w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, perm]),
                ERR_INVALID_ARG,
                "perm {perm}"
            );
        }
        for va in [
            USER_BASE + 8,
            USER_BASE - PAGE,
            USER_LIMIT,
            u64::MAX - 0xfff,
        ] {
            assert_eq!(
                w.call(SYS_FRAME_MAP, [FRAME, SPACE, va, RW]),
                ERR_INVALID_ARG,
                "va {va:#x}"
            );
        }
        // A read-only copy of the frame cannot be mapped writable.
        w.k.caps
            .copy((0, FRAME as usize), (0, SPARE as usize), Rights::READ)
            .unwrap();
        assert_eq!(
            w.call(SYS_FRAME_MAP, [SPARE, SPACE, PAGE_VA, RW]),
            ERR_NO_RIGHT
        );
        assert_eq!(
            w.call(SYS_FRAME_MAP, [SPARE, SPACE, PAGE_VA, MAP_R]),
            ERR_OK
        );
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, MAP_R]),
            ERR_MAPPED
        );
        // Tables with something in them stay.
        assert_eq!(w.call(SYS_PT_UNMAP, [SPACE, USER_BASE, 0, 0]), ERR_MAPPED);
        assert_eq!(w.call(SYS_PT_UNMAP, [SPACE, USER_BASE, 1, 0]), ERR_MAPPED);
        assert_eq!(
            w.call(SYS_FRAME_UNMAP, [SPACE, USER_BASE, 0, 0]),
            ERR_NOT_MAPPED
        );
        assert_eq!(
            w.call(SYS_PT_UNMAP, [SPACE, USER_BASE + LARGE, 0, 0]),
            ERR_NOT_MAPPED
        );
        // Without the write right on the address space nothing changes it.
        const READ_ONLY: u64 = 5; // an empty boot slot: there are only two untyped blocks
        w.k.caps
            .copy((0, SPACE as usize), (0, READ_ONLY as usize), Rights::READ)
            .unwrap();
        assert_eq!(
            w.call(SYS_FRAME_UNMAP, [READ_ONLY, PAGE_VA, 0, 0]),
            ERR_NO_RIGHT
        );
        assert_eq!(w.k.maps.mapping_count(), 1);
        // A space cannot be made with another size, and a taken slot stays.
        assert_eq!(w.call(SYS_CAP_DELETE, [SPARE, 0, 0, 0]), ERR_OK);
        assert_eq!(w.retype(BIG, 9, 13, SPARE), ERR_INVALID_ARG);
        assert_eq!(w.retype(BIG, 8, 12, SPACE), ERR_SLOT_IN_USE);
    }

    #[test]
    fn deleting_the_frame_capability_takes_the_page_away() {
        let mut w = World::new();
        w.build(BIG);
        w.link_both();
        assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]), ERR_OK);
        assert_eq!(w.call(SYS_CAP_DELETE, [FRAME, 0, 0, 0]), ERR_OK);
        assert_eq!(w.translate(PAGE_VA), None);
        assert_eq!(w.k.maps.mapping_count(), 0);
    }

    #[test]
    fn revoke_takes_back_the_pages_mapped_through_copies_and_nothing_else() {
        let mut w = World::new();
        w.build(BIG);
        w.link_both();
        w.k.caps
            .copy((0, FRAME as usize), (0, SPARE as usize), Rights::READ)
            .unwrap();
        let other = PAGE_VA + PAGE;
        assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]), ERR_OK);
        assert_eq!(w.call(SYS_FRAME_MAP, [SPARE, SPACE, other, MAP_R]), ERR_OK);
        assert_eq!(w.call(SYS_CAP_REVOKE, [FRAME, 0, 0, 0]), ERR_OK);
        assert!(w.translate(PAGE_VA).is_some(), "the owner keeps its page");
        assert_eq!(w.translate(other), None, "the borrower loses its page");
    }

    #[test]
    fn a_mapping_goes_with_the_capability_that_made_it_even_if_another_names_the_frame() {
        let mut w = World::new();
        w.build(BIG);
        w.link_both();
        w.k.caps
            .copy((0, FRAME as usize), (0, SPARE as usize), Rights::ALL)
            .unwrap();
        assert_eq!(w.call(SYS_FRAME_MAP, [SPARE, SPACE, PAGE_VA, RW]), ERR_OK);
        assert_eq!(w.call(SYS_CAP_DELETE, [SPARE, 0, 0, 0]), ERR_OK);
        assert_eq!(w.translate(PAGE_VA), None);
    }

    #[test]
    fn deleting_a_table_capability_takes_the_table_and_what_is_below_it() {
        for (gone, level) in [(L0, 0), (L1, 1)] {
            let mut w = World::new();
            w.build(BIG);
            w.link_both();
            assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]), ERR_OK);
            assert_eq!(w.call(SYS_CAP_DELETE, [gone, 0, 0, 0]), ERR_OK);
            assert_eq!(w.translate(PAGE_VA), None, "level {level}");
            assert_eq!(w.k.maps.mapping_count(), 0);
            assert_eq!(
                w.call(SYS_PT_UNMAP, [SPACE, USER_BASE, level, 0]),
                ERR_NOT_MAPPED
            );
        }
    }

    #[test]
    fn revoking_the_untyped_memory_empties_the_space_and_frees_the_memory() {
        let mut w = World::new();
        // The space is from the big block; everything in it from the small one.
        assert_eq!(w.retype(BIG, 9, 12, SPACE), ERR_OK);
        assert_eq!(w.retype(SMALL, 8, 12, L1), ERR_OK);
        assert_eq!(w.retype(SMALL, 8, 12, L0), ERR_OK);
        assert_eq!(w.retype(SMALL, 2, 12, FRAME), ERR_OK);
        w.link_both();
        assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]), ERR_OK);
        assert_eq!(w.call(SYS_CAP_REVOKE, [SMALL, 0, 0, 0]), ERR_OK);
        assert_eq!(w.watermark(SMALL), 0);
        assert_eq!(w.translate(PAGE_VA), None);
        let root = w.object(SPACE);
        assert_eq!(w.mem.read_u64(root + 8), 0, "no table left in the root");
    }

    #[test]
    fn a_table_from_a_dead_space_comes_back_empty() {
        let mut w = World::new();
        w.build(BIG);
        w.link_both();
        assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]), ERR_OK);
        let l0 = w.object(L0);
        let leaf = l0 + ((PAGE_VA >> 12) & 0x1ff) * 8;
        assert_ne!(w.mem.read_u64(leaf) & sv39::PTE_V, 0);
        assert_eq!(w.call(SYS_CAP_DELETE, [SPACE, 0, 0, 0]), ERR_OK);
        assert_eq!(w.k.maps.mapping_count(), 0);
        assert_eq!(w.k.maps.link_of(w.object(L1)), None);
        assert_eq!(w.k.maps.link_of(l0), None);
        // Collect forgot the dead space and unlinked the tables that keep their capabilities;
        // it did not write them, so the old leaf is still in the untyped table memory.
        assert!(w.k.caps.lookup(0, L1 as usize).is_ok());
        assert!(w.k.caps.lookup(0, L0 as usize).is_ok());
        assert_ne!(
            w.mem.read_u64(leaf) & sv39::PTE_V,
            0,
            "collect does not write the dead space's tables"
        );
        // A new space, the same two tables: relinking through SYS_PT_MAP must clear both tables
        // so nothing of the old mapping shows through.
        assert_eq!(w.retype(BIG, 9, 12, SPACE), ERR_OK);
        w.link_both();
        let new_space = w.object(SPACE);
        assert_eq!(w.translate(PAGE_VA), None);
        assert_eq!(
            w.mem.read_u64(leaf) & sv39::PTE_V,
            0,
            "relinking cleared the table"
        );
        assert_eq!(w.k.maps.mapping_count(), 0);
        assert_eq!(w.k.maps.mapping_at(new_space, PAGE_VA), None);
        assert_eq!(
            w.call(SYS_FRAME_UNMAP, [SPACE, PAGE_VA, 0, 0]),
            ERR_NOT_MAPPED
        );
        assert!(w.k.maps.backed_by(&w.k.caps));
        assert!(w.k.maps.invariant_holds());
    }

    #[test]
    fn kernel_created_boot_records_are_exempt_and_cannot_be_unlinked() {
        let mut maps = MapState::new();
        let empty = crate::caps::CapSpace::new();
        assert!(maps.add_boot_space(BOOT_ROOT_PA, BOOT_L1_PA));
        assert!(
            !maps.add_boot_space(BOOT_ROOT_PA, BOOT_L1_PA),
            "duplicate refused"
        );
        assert!(maps.is_space(BOOT_ROOT_PA));
        assert!(maps.is_boot_space(BOOT_ROOT_PA));
        assert!(!maps.is_boot_space(BOOT_ELF_L0_PA));
        assert_eq!(
            maps.link_of(BOOT_L1_PA),
            Some(Link {
                space: BOOT_ROOT_PA,
                va: USER_BASE,
                level: 1,
            })
        );
        assert!(
            maps.backed_by(&empty),
            "boot space and kernel L1 need no cap"
        );
        assert!(maps.invariant_holds());
        // Collecting without any capability keeps both kernel-created records.
        maps.collect(&empty);
        assert!(maps.is_space(BOOT_ROOT_PA));
        assert!(maps.link_of(BOOT_L1_PA).is_some());
        assert!(maps.backed_by(&empty));
        assert!(maps.invariant_holds());
        // The kernel-created link cannot be unlinked, whether addressed at its base or above it.
        assert_eq!(
            maps.unlink(BOOT_ROOT_PA, USER_BASE, 1),
            Err(ERR_INVALID_ARG)
        );
        assert_eq!(
            maps.unlink(BOOT_ROOT_PA, BOOT_RESERVED_END, 1),
            Err(ERR_INVALID_ARG)
        );
        assert!(maps.link_of(BOOT_L1_PA).is_some());
        // Cleanup removes the space record and the kernel table record, and nothing else.
        assert_eq!(maps.remove_space_records(BOOT_ROOT_PA, &empty), 2);
        assert!(!maps.is_space(BOOT_ROOT_PA));
        assert_eq!(maps.link_of(BOOT_L1_PA), None);
        assert!(maps.invariant_holds());
    }

    #[test]
    fn boot_cleanup_unlinks_tables_whose_page_table_capability_stays() {
        let mut maps = MapState::new();
        let mut caps = crate::caps::CapSpace::new();
        const USER_L0_PA: u64 = 0x9000_4000;
        const OTHER_SPACE: u64 = 0x9000_5000;
        const OTHER_L1_PA: u64 = 0x9000_6000;
        assert!(maps.add_boot_space(BOOT_ROOT_PA, BOOT_L1_PA));
        assert!(maps.add_table(USER_L0_PA));
        assert!(caps
            .insert_root(
                0,
                1,
                crate::caps::Cap {
                    kind: ObjectType::PageTable,
                    object: USER_L0_PA,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .is_ok());
        assert!(maps
            .link(USER_L0_PA, BOOT_ROOT_PA, BOOT_RESERVED_END, 0)
            .is_ok());
        assert_eq!(
            maps.remove_space_records(BOOT_ROOT_PA, &caps),
            3,
            "space, kernel table and the user table's link"
        );
        assert!(!maps.is_space(BOOT_ROOT_PA));
        assert_eq!(maps.link_of(BOOT_L1_PA), None);
        assert_eq!(maps.link_of(USER_L0_PA), None);
        assert!(maps.invariant_holds());
        assert!(
            maps.backed_by(&caps),
            "the PageTable capability still backs its record"
        );
        // The unlinked table record survives, so its capability can be linked into another space.
        assert!(maps.add_space(OTHER_SPACE));
        assert!(maps.add_table(OTHER_L1_PA));
        assert!(caps
            .insert_root(
                0,
                2,
                crate::caps::Cap {
                    kind: ObjectType::AddressSpace,
                    object: OTHER_SPACE,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .is_ok());
        assert!(caps
            .insert_root(
                0,
                3,
                crate::caps::Cap {
                    kind: ObjectType::PageTable,
                    object: OTHER_L1_PA,
                    rights: Rights::ALL,
                    badge: 0,
                },
            )
            .is_ok());
        assert!(maps.link(OTHER_L1_PA, OTHER_SPACE, USER_BASE, 1).is_ok());
        assert!(maps
            .link(USER_L0_PA, OTHER_SPACE, BOOT_RESERVED_END, 0)
            .is_ok());
        assert_eq!(maps.link_of(USER_L0_PA).map(|l| l.space), Some(OTHER_SPACE));
        assert!(maps.invariant_holds());
        assert!(maps.backed_by(&caps));
    }

    #[test]
    fn reserved_boot_range_is_refused_only_in_root_boot_space() {
        let mut w = World::with_boot_space();
        let boot = crate::notify::BOOT_SPACE_SLOT as u64;

        // Another, retyped space operates normally across the whole reserved range.
        w.build(BIG);
        w.link_both();
        assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, RW]), ERR_OK);
        assert_eq!(
            w.translate(PAGE_VA),
            Some((frame_base(w.object(FRAME)), Perm::USER_RW))
        );
        assert_eq!(w.call(SYS_FRAME_UNMAP, [SPACE, PAGE_VA, 0, 0]), ERR_OK);
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, SPACE, PAGE_VA, MAP_R]),
            ERR_OK
        );
        assert_eq!(w.call(SYS_FRAME_UNMAP, [SPACE, PAGE_VA, 0, 0]), ERR_OK);
        assert_eq!(w.call(SYS_PT_UNMAP, [SPACE, USER_BASE, 0, 0]), ERR_OK);
        assert_eq!(w.call(SYS_PT_UNMAP, [SPACE, USER_BASE, 1, 0]), ERR_OK);
        assert!(w.translate(PAGE_VA).is_none());

        // Root's boot space: a page table can only be linked at or above 0x4020_0000.
        assert_eq!(w.retype(BIG, 8, 12, 7), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [7, boot, USER_BASE, 0]), ERR_INVALID_ARG);
        assert_eq!(
            w.call(SYS_PT_MAP, [7, boot, BOOT_RESERVED_END - LARGE, 0]),
            ERR_INVALID_ARG
        );
        assert_eq!(w.call(SYS_PT_MAP, [7, boot, USER_BASE, 1]), ERR_INVALID_ARG);
        assert_eq!(w.call(SYS_PT_MAP, [7, boot, BOOT_RESERVED_END, 0]), ERR_OK);

        // Frame mappings are refused inside the reserved range and allowed from its end.
        for va in [USER_BASE, PAGE_VA, BOOT_RESERVED_END - PAGE] {
            assert_eq!(
                w.call(SYS_FRAME_MAP, [FRAME, boot, va, RW]),
                ERR_INVALID_ARG,
                "va {va:#x}"
            );
            assert_eq!(
                w.call(SYS_FRAME_UNMAP, [boot, va, 0, 0]),
                ERR_INVALID_ARG,
                "unmap va {va:#x}"
            );
        }
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, boot, BOOT_RESERVED_END, RW]),
            ERR_OK
        );
        let frame = frame_base(w.object(FRAME));
        assert_eq!(
            sv39::translate(&w.mem, BOOT_ROOT_PA, BOOT_RESERVED_END),
            Some((frame, Perm::USER_RW))
        );
        for va in [PAGE_VA, BOOT_RESERVED_END - PAGE] {
            assert!(sv39::translate(&w.mem, BOOT_ROOT_PA, va).is_none());
        }
        assert_eq!(w.k.maps.mapping_count(), 1);
        assert!(sv39::translate(&w.mem, BOOT_ROOT_PA, BOOT_RESERVED_END).is_some());

        // Unlinking tables inside the reserved range is refused; the boot L1 link never unlinks.
        for level in [0, 1] {
            assert_eq!(
                w.call(SYS_PT_UNMAP, [boot, USER_BASE, level, 0]),
                ERR_INVALID_ARG
            );
        }
        assert_eq!(
            w.call(SYS_PT_UNMAP, [boot, BOOT_RESERVED_END - LARGE, 0, 0]),
            ERR_INVALID_ARG
        );
        assert_eq!(
            w.call(SYS_PT_UNMAP, [boot, BOOT_RESERVED_END, 1, 0]),
            ERR_INVALID_ARG
        );
        // Unmap and unlink at the boundary succeed, and the ELF mapping was never touched.
        assert_eq!(
            w.call(SYS_FRAME_UNMAP, [boot, BOOT_RESERVED_END, 0, 0]),
            ERR_OK
        );
        assert!(sv39::translate(&w.mem, BOOT_ROOT_PA, BOOT_RESERVED_END).is_none());
        assert_eq!(
            w.call(SYS_PT_UNMAP, [boot, BOOT_RESERVED_END, 0, 0]),
            ERR_OK
        );
        assert!(w.k.maps.link_of(BOOT_L1_PA).is_some());
        assert!(sv39::translate(&w.mem, BOOT_ROOT_PA, USER_BASE).is_some());
    }

    #[test]
    fn deleting_or_revoking_the_boot_space_capability_keeps_the_space_and_program() {
        let mut w = World::with_boot_space();
        let boot = crate::notify::BOOT_SPACE_SLOT as u64;
        assert_eq!(w.retype(BIG, 8, 12, 7), ERR_OK);
        assert_eq!(w.retype(BIG, 2, 12, FRAME), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [7, boot, BOOT_RESERVED_END, 0]), ERR_OK);
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, boot, BOOT_RESERVED_END, RW]),
            ERR_OK
        );
        let frame = frame_base(w.object(FRAME));
        // A derived copy is removed by revoking the boot capability; the boot cap stays.
        w.k.caps
            .copy(
                (0, crate::notify::BOOT_SPACE_SLOT),
                (0, SPARE as usize),
                Rights::READ,
            )
            .unwrap();
        assert_eq!(w.call(SYS_CAP_REVOKE, [boot, 0, 0, 0]), ERR_OK);
        assert!(w.k.caps.lookup(0, crate::notify::BOOT_SPACE_SLOT).is_ok());
        assert!(w.k.caps.lookup(0, SPARE as usize).is_err());
        assert!(w.k.maps.is_space(BOOT_ROOT_PA));
        assert!(w.k.maps.link_of(BOOT_L1_PA).is_some());
        assert_eq!(
            w.k.maps.mapping_at(BOOT_ROOT_PA, BOOT_RESERVED_END),
            Some(Mapping {
                space: BOOT_ROOT_PA,
                va: BOOT_RESERVED_END,
                frame,
                size: PAGE,
                perm: RW,
                cap: CapSpace::index_of(0, FRAME as usize).unwrap(),
            })
        );
        assert!(sv39::translate(&w.mem, BOOT_ROOT_PA, USER_BASE).is_some());
        assert_eq!(w.k.threads[0].state, crate::sched::ThreadState::Running);

        // Deleting the last capability naming the boot space leaves the kernel-owned records
        // and the ELF mapping intact; `collect` is run by the delete.
        assert_eq!(w.call(SYS_CAP_DELETE, [boot, 0, 0, 0]), ERR_OK);
        assert!(!w
            .k
            .caps
            .any(|c| c.kind == ObjectType::AddressSpace && c.object == BOOT_ROOT_PA));
        assert!(w.k.maps.is_space(BOOT_ROOT_PA));
        assert!(w.k.maps.link_of(BOOT_L1_PA).is_some());
        assert_eq!(w.k.maps.mapping_count(), 1);
        assert!(!w.k.maps.has_removals(), "nothing is unmapped or unlinked");
        assert!(sv39::translate(&w.mem, BOOT_ROOT_PA, USER_BASE).is_some());
        assert_eq!(
            sv39::translate(&w.mem, BOOT_ROOT_PA, BOOT_RESERVED_END),
            Some((frame, Perm::USER_RW))
        );
        assert_eq!(w.k.threads[0].state, crate::sched::ThreadState::Running);
        assert!(w.k.maps.backed_by(&w.k.caps));
        assert!(w.k.invariant_holds());
    }

    #[test]
    fn boot_cleanup_with_a_surviving_table_is_cleared_when_relinked() {
        let mut w = World::with_boot_space();
        let boot = crate::notify::BOOT_SPACE_SLOT as u64;
        assert_eq!(w.retype(BIG, 8, 12, 7), ERR_OK);
        assert_eq!(w.retype(BIG, 2, 12, FRAME), ERR_OK);
        let table = w.object(7);
        let frame = frame_base(w.object(FRAME));
        assert_eq!(w.call(SYS_PT_MAP, [7, boot, BOOT_RESERVED_END, 0]), ERR_OK);
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, boot, BOOT_RESERVED_END, RW]),
            ERR_OK
        );
        assert_eq!(
            sv39::translate(&w.mem, BOOT_ROOT_PA, BOOT_RESERVED_END),
            Some((frame, Perm::USER_RW))
        );
        let leaf = table + ((BOOT_RESERVED_END >> 12) & 0x1ff) * 8;
        assert_ne!(w.mem.read_u64(leaf) & sv39::PTE_V, 0);

        // This is the cleanup ffi runs before destroy_user_space: capabilities and records
        // naming the boot space go, while untyped table/frame capabilities and memory stay.
        w.k.purge_boot_space(BOOT_ROOT_PA);
        assert!(w.k.caps.lookup(0, crate::notify::BOOT_SPACE_SLOT).is_err());
        assert_eq!(w.k.caps.lookup(0, 7).unwrap().kind, ObjectType::PageTable);
        assert_eq!(
            w.k.caps.lookup(0, FRAME as usize).unwrap().kind,
            ObjectType::Frame
        );
        assert!(!w.k.maps.is_space(BOOT_ROOT_PA));
        assert_eq!(w.k.maps.link_of(BOOT_L1_PA), None);
        assert_eq!(w.k.maps.link_of(table), None);
        assert_eq!(w.k.maps.mapping_count(), 0);
        assert_ne!(
            w.mem.read_u64(leaf) & sv39::PTE_V,
            0,
            "cleanup leaves the untyped table memory alone"
        );

        // Link the surviving untyped table into another address space through SYS_PT_MAP.
        assert_eq!(w.retype(BIG, 9, 12, SPACE), ERR_OK);
        assert_eq!(w.retype(BIG, 8, 12, L1), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [L1, SPACE, USER_BASE, 1]), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [7, SPACE, BOOT_RESERVED_END, 0]), ERR_OK);
        let new_space = w.object(SPACE);
        assert_eq!(sv39::translate(&w.mem, new_space, BOOT_RESERVED_END), None);
        assert_eq!(
            w.mem.read_u64(leaf) & sv39::PTE_V,
            0,
            "relinking cleared the surviving table"
        );
        assert_eq!(w.k.maps.mapping_count(), 0);
        assert_eq!(w.k.maps.mapping_at(new_space, BOOT_RESERVED_END), None);
        assert_eq!(
            w.call(SYS_FRAME_UNMAP, [SPACE, BOOT_RESERVED_END, 0, 0]),
            ERR_NOT_MAPPED
        );
        assert!(w.k.maps.backed_by(&w.k.caps));
        assert!(w.k.maps.invariant_holds());
    }

    #[test]
    fn boot_space_cleanup_purges_caps_and_records_but_keeps_untyped_objects() {
        let mut w = World::with_boot_space();
        let boot = crate::notify::BOOT_SPACE_SLOT as u64;
        assert!(w
            .k
            .caps
            .copy(
                (0, crate::notify::BOOT_SPACE_SLOT),
                (0, SPARE as usize),
                Rights::READ,
            )
            .is_ok());
        assert!(w
            .k
            .caps
            .copy((0, crate::notify::BOOT_SPACE_SLOT), (1, 6), Rights::READ,)
            .is_ok());
        // A page table and frame from untyped memory, mapped in the boot space.
        assert_eq!(w.retype(BIG, 8, 12, 7), ERR_OK);
        assert_eq!(w.retype(BIG, 2, 12, FRAME), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [7, boot, BOOT_RESERVED_END, 0]), ERR_OK);
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, boot, BOOT_RESERVED_END, RW]),
            ERR_OK
        );
        // An independent retyped space with its own records must be untouched.
        assert_eq!(w.retype(BIG, 9, 12, 3), ERR_OK);
        assert_eq!(w.retype(BIG, 8, 12, 4), ERR_OK);
        assert_eq!(w.retype(BIG, 8, 12, 5), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [4, 3, USER_BASE, 1]), ERR_OK);
        assert_eq!(w.call(SYS_PT_MAP, [5, 3, USER_BASE, 0]), ERR_OK);
        assert_eq!(w.call(SYS_FRAME_MAP, [FRAME, 3, PAGE_VA, RW]), ERR_OK);
        let (other_space, other_l1, other_l0) = (w.object(3), w.object(4), w.object(5));
        let used = w.watermark(BIG);
        assert!(w
            .k
            .maps
            .mapping_at(BOOT_ROOT_PA, BOOT_RESERVED_END)
            .is_some());

        w.k.purge_boot_space(BOOT_ROOT_PA);

        // No capability in any thread names the boot space.
        assert!(!w
            .k
            .caps
            .any(|c| c.kind == ObjectType::AddressSpace && c.object == BOOT_ROOT_PA));
        assert!(w.k.caps.lookup(0, crate::notify::BOOT_SPACE_SLOT).is_err());
        assert!(w.k.caps.lookup(0, SPARE as usize).is_err());
        assert!(w.k.caps.lookup(1, 6).is_err());
        // Frame and PageTable capabilities remain with their untyped memory.
        assert_eq!(w.k.caps.lookup(0, 7).unwrap().kind, ObjectType::PageTable);
        assert_eq!(
            w.k.caps.lookup(0, FRAME as usize).unwrap().kind,
            ObjectType::Frame
        );
        assert_eq!(w.watermark(BIG), used);
        // No MapState space, table or mapping record names the boot space.
        assert!(!w.k.maps.is_space(BOOT_ROOT_PA));
        assert_eq!(w.k.maps.link_of(BOOT_L1_PA), None);
        assert_eq!(w.k.maps.link_of(w.object(7)), None);
        assert_eq!(w.k.maps.mapping_at(BOOT_ROOT_PA, BOOT_RESERVED_END), None);
        // The other space's records are still there and its capability still maps.
        assert_eq!(w.k.maps.link_of(other_l1).unwrap().space, other_space);
        assert_eq!(w.k.maps.link_of(other_l0).unwrap().space, other_space);
        assert!(w.k.maps.mapping_at(other_space, PAGE_VA).is_some());
        assert_eq!(
            w.call(SYS_FRAME_MAP, [FRAME, 3, PAGE_VA + PAGE, MAP_R]),
            ERR_OK
        );
        assert!(w.k.maps.mapping_at(other_space, PAGE_VA + PAGE).is_some());
        assert!(w.k.maps.invariant_holds());
        assert!(w.k.maps.backed_by(&w.k.caps));
        assert!(w.k.caps.invariant_holds());
        assert!(w.k.invariant_holds());
    }

    #[test]
    fn a_thread_configured_from_slot_14_survives_deleting_or_revoking_the_boot_capability() {
        for revoke in [false, true] {
            let mut w = World::with_boot_space();
            let boot = crate::notify::BOOT_SPACE_SLOT as u64;
            assert_eq!(w.retype(BIG, 3, 10, 7), ERR_OK);
            let tid = w.k.caps.lookup(0, 7).unwrap().object as usize;
            assert_eq!(
                w.call(
                    SYS_THREAD_CONFIGURE,
                    [7, boot, USER_BASE + 0x100, USER_BASE + 0x2000]
                ),
                ERR_OK
            );
            let expected_satp = sv39::satp_value(BOOT_ROOT_PA, tid as u16 + 1);
            assert_eq!(w.k.threads[tid].satp, expected_satp);
            assert_eq!((w.k.threads[tid].satp >> 44) & 0xffff, tid as u64 + 1);
            assert_eq!(w.k.threads[tid].space_root, Some(BOOT_ROOT_PA));
            assert_eq!(w.k.threads[tid].state, crate::sched::ThreadState::Stopped);

            if revoke {
                assert!(w
                    .k
                    .caps
                    .copy(
                        (0, crate::notify::BOOT_SPACE_SLOT),
                        (0, SPARE as usize),
                        Rights::READ,
                    )
                    .is_ok());
                assert_eq!(w.call(SYS_CAP_REVOKE, [boot, 0, 0, 0]), ERR_OK);
                assert!(w.k.caps.lookup(0, SPARE as usize).is_err());
            } else {
                assert_eq!(w.call(SYS_CAP_DELETE, [boot, 0, 0, 0]), ERR_OK);
                assert!(w.k.caps.lookup(0, crate::notify::BOOT_SPACE_SLOT).is_err());
            }
            // The configured thread and root's kernel-owned space/program are untouched.
            assert!(w.k.caps.lookup(0, 7).is_ok());
            assert_eq!(w.k.threads[tid].state, crate::sched::ThreadState::Stopped);
            assert_eq!(w.k.threads[tid].satp, expected_satp);
            assert_eq!(w.k.threads[tid].space_root, Some(BOOT_ROOT_PA));
            assert!(w.k.maps.is_space(BOOT_ROOT_PA));
            assert!(w.k.maps.link_of(BOOT_L1_PA).is_some());
            assert!(sv39::translate(&w.mem, BOOT_ROOT_PA, USER_BASE).is_some());
            assert_eq!(w.k.threads[0].state, crate::sched::ThreadState::Running);
            assert!(w.k.maps.backed_by(&w.k.caps));
            assert!(w.k.invariant_holds());
        }
    }

    #[test]
    fn space_records_are_not_used_up_by_making_and_deleting() {
        let mut w = World::new();
        for _ in 0..3 * MAX_SPACES {
            assert_eq!(w.retype(BIG, 9, 12, SPACE), ERR_OK);
            assert_eq!(w.call(SYS_CAP_DELETE, [SPACE, 0, 0, 0]), ERR_OK);
        }
        for _ in 0..3 * MAX_TABLES {
            assert_eq!(w.retype(BIG, 8, 12, L1), ERR_OK);
            assert_eq!(w.call(SYS_CAP_DELETE, [L1, 0, 0, 0]), ERR_OK);
        }
    }

    #[test]
    fn mapping_calls_change_only_a0_and_a1() {
        let mut w = World::new();
        w.build(BIG);
        for (i, r) in w.k.threads[0].frame.x.iter_mut().enumerate() {
            *r = 0x4444_0000 + i as u64;
        }
        let before = w.k.threads[0].frame;
        w.call(SYS_PT_MAP, [L1, SPACE, USER_BASE, 1]);
        let after = w.k.threads[0].frame;
        for i in 0..32 {
            if ![10, 11, 12, 13, 17].contains(&i) {
                assert_eq!(after.x[i], before.x[i], "x{i}");
            }
        }
        assert_eq!(after.sepc, before.sepc + 4);
    }

    #[test]
    fn a_frame_must_be_aligned_to_its_size() {
        let mut s = MapState::new();
        assert!(s.add_space(0x1000));
        assert!(s.add_table(0x2000));
        s.link(0x2000, 0x1000, USER_BASE, 1).unwrap();
        let m = Mapping {
            space: 0x1000,
            va: USER_BASE,
            frame: LARGE + PAGE,
            size: LARGE,
            perm: MAP_R,
            cap: 0,
        };
        assert_eq!(s.map(m), Err(ERR_INVALID_ARG));
        assert_eq!(s.map(Mapping { frame: LARGE, ..m }), Ok(()));
    }

    #[test]
    fn the_invariant_notices_a_record_that_does_not_fit() {
        let mut s = MapState::new();
        assert!(s.add_space(0x1000));
        assert!(s.add_table(0x2000));
        assert!(s.invariant_holds());
        s.maps[0] = Some(Mapping {
            space: 0x1000,
            va: USER_BASE,
            frame: 0x5000,
            size: PAGE,
            perm: MAP_R,
            cap: 0,
        });
        assert!(!s.invariant_holds(), "a page without its tables");
        s.maps[0] = None;
        s.tables[0] = Some(Table {
            base: 0x2000,
            link: Some(Link {
                space: 0x9000,
                va: USER_BASE,
                level: 1,
            }),
            kernel: false,
        });
        assert!(
            !s.invariant_holds(),
            "a table in a space that does not exist"
        );
    }

    #[test]
    fn the_invariant_requires_kernel_tables_to_be_boot_level_1_links() {
        let mut s = MapState::new();
        assert!(s.add_boot_space(0x1000, 0x2000));
        assert!(s.invariant_holds());
        // Clearing the kernel table's link is not a valid state.
        s.tables[0].as_mut().unwrap().link = None;
        assert!(!s.invariant_holds(), "kernel table without its link");
        // It must be a level-1 link at the start of the user window in a boot space.
        s.tables[0].as_mut().unwrap().link = Some(Link {
            space: 0x1000,
            va: USER_BASE,
            level: 0,
        });
        assert!(
            !s.invariant_holds(),
            "kernel table linked as a level-0 table"
        );
        s.tables[0].as_mut().unwrap().link = Some(Link {
            space: 0x1000,
            va: USER_BASE + LARGE,
            level: 1,
        });
        assert!(
            !s.invariant_holds(),
            "kernel table linked away from USER_BASE"
        );
        // A kernel table cannot belong to an ordinary (non-boot) space.
        let mut ordinary = MapState::new();
        assert!(ordinary.add_space(0x1000));
        assert!(ordinary.add_table(0x2000));
        assert!(ordinary.link(0x2000, 0x1000, USER_BASE, 1).is_ok());
        for t in ordinary.tables.iter_mut().flatten() {
            if t.base == 0x2000 {
                t.kernel = true;
            }
        }
        assert!(
            !ordinary.invariant_holds(),
            "kernel table in a space that is not a boot space"
        );
    }

    /// Random calls, after each of which the real page tables agree with the record.
    #[test]
    fn random_calls_keep_the_page_tables_and_the_record_in_step() {
        let vas = [
            USER_BASE,
            USER_BASE + PAGE,
            USER_BASE + LARGE,
            USER_BASE + LARGE + PAGE,
        ];
        let (mut most_maps, mut seeds_with_maps) = (0, 0);
        for seed in 1..=40u64 {
            let mut had_map = false;
            let mut rng = XorShift(seed * 0x9e37_79b9);
            let mut w = World::new();
            let slots = [SPACE, L1, L0, FRAME, SPARE];
            for _ in 0..600 {
                let va = vas[rng.below(4) as usize];
                // Mostly the slot that holds the right kind of thing, sometimes any slot.
                let mut pick = |usual: u64| {
                    if rng.below(8) == 0 {
                        slots[rng.below(5) as usize]
                    } else {
                        usual
                    }
                };
                let (space, table, frame) = (pick(SPACE), pick(L0), pick(FRAME));
                let any = slots[rng.below(5) as usize];
                let level = rng.below(2);
                match rng.below(16) {
                    0 => {
                        let (kind, bits) =
                            [(9, 12), (8, 12), (2, 12), (2, 21)][rng.below(4) as usize];
                        let from = if rng.below(2) == 0 { BIG } else { SMALL };
                        w.retype(from, kind, bits, any);
                    }
                    1 | 2 => {
                        let (table, at) = if level == 1 {
                            (L1, USER_BASE)
                        } else {
                            (table, va - va % LARGE)
                        };
                        w.call(SYS_PT_MAP, [table, space, at, level]);
                    }
                    3..=7 => {
                        let perm = [MAP_R, RW, MAP_R | MAP_X][rng.below(3) as usize];
                        let frame = if rng.below(3) == 0 { SPARE } else { frame };
                        w.call(SYS_FRAME_MAP, [frame, space, va, perm]);
                    }
                    8 => {
                        w.call(SYS_FRAME_UNMAP, [space, va, 0, 0]);
                    }
                    9 => {
                        w.call(SYS_PT_UNMAP, [space, va, level, 0]);
                    }
                    10 => {
                        if rng.below(3) == 0 {
                            w.call(SYS_CAP_DELETE, [any, 0, 0, 0]);
                        }
                    }
                    11 => {
                        if rng.below(6) == 0 {
                            let from = if rng.below(2) == 0 { BIG } else { SMALL };
                            w.call(SYS_CAP_REVOKE, [from, 0, 0, 0]);
                        }
                    }
                    // Put missing pieces back, so that the walk gets far.
                    _ => {
                        w.retype(BIG, 9, 12, SPACE);
                        w.retype(BIG, 8, 12, L1);
                        w.retype(BIG, 8, 12, L0);
                        w.retype(SMALL, 2, 12, FRAME);
                        w.retype(SMALL, 2, 21, SPARE);
                        w.call(SYS_PT_MAP, [L1, SPACE, USER_BASE, 1]);
                        w.call(SYS_PT_MAP, [L0, SPACE, USER_BASE, 0]);
                    }
                }
                // Every space that has a capability: the tables say what the record says.
                for s in slots {
                    let Ok(c) = w.k.caps.lookup(0, s as usize) else {
                        continue;
                    };
                    if c.kind != ObjectType::AddressSpace {
                        continue;
                    }
                    for va in vas {
                        let real = sv39::translate(&w.mem, c.object, va).map(|(pa, _)| pa);
                        let record =
                            w.k.maps
                                .mapping_at(c.object, va)
                                .map(|m| m.frame + (va - m.va));
                        assert_eq!(real, record, "seed {seed}, va {va:#x}");
                    }
                }
                most_maps = most_maps.max(w.k.maps.mapping_count());
                had_map |= w.k.maps.mapping_count() > 0;
            }
            seeds_with_maps += u32::from(had_map);
        }
        // The walk is only worth something if it gets as far as mapping pages.
        assert!(
            seeds_with_maps >= 30 && most_maps >= 3,
            "{seeds_with_maps} {most_maps}"
        );
    }
}
