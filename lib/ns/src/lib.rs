// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-process namespaces (ADR-0013, task P9.2).
//!
//! A namespace maps path prefixes to server nodes. It lives in the memory of the process that owns it, so
//! the kernel needs no mount table. `Namespace` is a plain value: cloning it is how a child process gets a
//! copy (Plan 9's `rfork` with `RFNAMEG`), and giving the child a reference to the same table is how it
//! shares one.
//!
//! Names are authority-free: a [`Target`] says where a server is, and a process can only use it if it holds
//! the capability behind `channel`. This crate never talks to a server; it asks a [`Walker`] to, so it can
//! be tested without any, and the same code serves the 9P client library later.
//!
//! No heap, no `unsafe`. Every table has a fixed size and a full table is an error, not a panic.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// Longest cleaned path, in bytes.
pub const MAX_PATH: usize = 128;
/// Most mount points in one namespace.
pub const MAX_POINTS: usize = 16;
/// Most entries in one union directory.
pub const MAX_UNION: usize = 8;

/// A node on a server: `channel` names the connection (a capability the process holds), `node` is the
/// server's own handle for the node (for 9P, a fid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub channel: u32,
    pub node: u64,
}

/// Where a new entry goes in a union directory (Plan 9's `MREPL`, `MBEFORE`, `MAFTER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// Replace whatever is there: the old contents become invisible.
    Replace,
    /// Search the new entries first.
    Before,
    /// Search the new entries last.
    After,
}

/// What can go wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The path does not start with `/`.
    NotAbsolute,
    /// The cleaned path is longer than `MAX_PATH`.
    TooLong,
    /// A name contains a NUL byte.
    BadName,
    /// No more mount points.
    TableFull,
    /// A union directory would have more than `MAX_UNION` entries.
    UnionFull,
    /// `unmount` found nothing to remove.
    NotMounted,
    /// Nothing is mounted at `/`.
    NoRoot,
    /// A name was not found.
    NotFound,
    /// The walker reported a failure other than "not found" (for example a dead server).
    Walk,
}

/// The only thing the namespace asks of a server connection.
pub trait Walker {
    /// Find the child `name` of `from`. `Err(Error::NotFound)` means the name is not there; any other
    /// error is passed up unchanged.
    fn walk(&mut self, from: Target, name: &str) -> Result<Target, Error>;
}

/// A cleaned absolute path: `/`, or `/a/b/c`. Never ends in `/` except as the root, has no `.` or `..`.
#[derive(Clone, Copy)]
pub struct Path {
    buf: [u8; MAX_PATH],
    len: usize,
}

impl Path {
    pub fn root() -> Path {
        let mut buf = [0u8; MAX_PATH];
        buf[0] = b'/';
        Path { buf, len: 1 }
    }

    /// Clean `s` lexically: drop empty and `.` elements, resolve `..` (at the root it stays at the root, so
    /// a path can never leave the namespace).
    pub fn parse(s: &str) -> Result<Path, Error> {
        if !s.starts_with('/') {
            return Err(Error::NotAbsolute);
        }
        let mut p = Path::root();
        for e in s.split('/') {
            match e {
                "" | "." => {}
                ".." => p.pop(),
                _ => p.push(e)?,
            }
        }
        Ok(p)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("/")
    }

    pub fn is_root(&self) -> bool {
        self.len == 1
    }

    /// The elements, in order.
    pub fn elements(&self) -> impl Iterator<Item = &str> {
        self.as_str().split('/').filter(|e| !e.is_empty())
    }

    fn pop(&mut self) {
        if self.len > 1 {
            let mut i = self.len;
            while i > 1 && self.buf[i - 1] != b'/' {
                i -= 1;
            }
            self.len = if i > 1 { i - 1 } else { 1 };
        }
    }

    fn push(&mut self, e: &str) -> Result<(), Error> {
        if e.as_bytes().contains(&0) {
            return Err(Error::BadName);
        }
        let sep = if self.len > 1 { 1 } else { 0 };
        let need = self.len + sep + e.len();
        if need > MAX_PATH {
            return Err(Error::TooLong);
        }
        if sep == 1 {
            self.buf[self.len] = b'/';
        }
        self.buf[self.len + sep..need].copy_from_slice(e.as_bytes());
        self.len = need;
        Ok(())
    }
}

impl PartialEq for Path {
    fn eq(&self, other: &Path) -> bool {
        self.as_str() == other.as_str()
    }
}

impl core::fmt::Debug for Path {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// One entry of a union directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// Whatever the path named before anything was mounted on it.
    Underlying,
    /// A mounted node; `create` marks where new files go (Plan 9's `MCREATE`).
    Mounted { target: Target, create: bool },
}

#[derive(Clone, Copy)]
struct Point {
    path: Path,
    items: [Item; MAX_UNION],
    len: usize,
}

/// One entry of a resolved union directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub target: Target,
    pub create: bool,
}

/// What a path resolved to: one node, or the entries of a union directory in search order.
#[derive(Debug, Clone, Copy)]
pub struct Resolved {
    entries: [Entry; MAX_UNION],
    len: usize,
}

impl Resolved {
    pub fn entries(&self) -> &[Entry] {
        &self.entries[..self.len]
    }

    /// The node an `open` or a `stat` uses.
    pub fn first(&self) -> Option<Target> {
        self.entries().first().map(|e| e.target)
    }

    /// The node a `create` uses: the first entry marked `create`, else the first.
    pub fn create_target(&self) -> Option<Target> {
        self.entries()
            .iter()
            .find(|e| e.create)
            .or_else(|| self.entries().first())
            .map(|e| e.target)
    }

    pub fn is_union(&self) -> bool {
        self.len > 1
    }
}

/// A process's namespace.
#[derive(Clone)]
pub struct Namespace {
    points: [Point; MAX_POINTS],
    n: usize,
}

impl Default for Namespace {
    fn default() -> Self {
        Self::new()
    }
}

impl Namespace {
    pub fn new() -> Namespace {
        let empty = Point {
            path: Path::root(),
            items: [Item::Underlying; MAX_UNION],
            len: 0,
        };
        Namespace {
            points: [empty; MAX_POINTS],
            n: 0,
        }
    }

    /// Number of mount points.
    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// The `i`-th mount point and its union entries, for listing a namespace.
    pub fn point(&self, i: usize) -> Option<(&str, &[Item])> {
        if i < self.n {
            let p = &self.points[i];
            Some((p.path.as_str(), &p.items[..p.len]))
        } else {
            None
        }
    }

    fn find(&self, path: &Path) -> Option<usize> {
        (0..self.n).find(|&i| self.points[i].path == *path)
    }

    /// Mount `target` at `point`.
    pub fn mount(
        &mut self,
        point: &str,
        target: Target,
        order: Order,
        create: bool,
    ) -> Result<(), Error> {
        let items = [Item::Mounted { target, create }];
        self.add(&Path::parse(point)?, &items, order)
    }

    /// Make what `new` names appear at `old` (Plan 9's `bind new old`). If `new` is a union, every entry of
    /// it is bound, in order.
    pub fn bind<W: Walker>(
        &mut self,
        new: &str,
        old: &str,
        order: Order,
        create: bool,
        w: &mut W,
    ) -> Result<(), Error> {
        let src = self.resolve(new, w)?;
        let mut items = [Item::Underlying; MAX_UNION];
        for (i, e) in src.entries().iter().enumerate() {
            items[i] = Item::Mounted {
                target: e.target,
                create: create || e.create,
            };
        }
        self.add(&Path::parse(old)?, &items[..src.len], order)
    }

    fn add(&mut self, path: &Path, new: &[Item], order: Order) -> Result<(), Error> {
        let idx = match self.find(path) {
            Some(i) => i,
            None => {
                if self.n == MAX_POINTS {
                    return Err(Error::TableFull);
                }
                let i = self.n;
                self.points[i].path = *path;
                self.points[i].items[0] = Item::Underlying;
                self.points[i].len = 1;
                self.n += 1;
                i
            }
        };
        let r = Self::combine(&mut self.points[idx], new, order);
        if r.is_err() && self.points[idx].len == 1 && self.points[idx].items[0] == Item::Underlying
        {
            self.remove_point(idx);
        }
        r
    }

    fn combine(p: &mut Point, new: &[Item], order: Order) -> Result<(), Error> {
        let mut out = [Item::Underlying; MAX_UNION];
        let mut n = 0;
        let mut put = |it: Item, out: &mut [Item; MAX_UNION]| -> Result<(), Error> {
            if n == MAX_UNION {
                return Err(Error::UnionFull);
            }
            out[n] = it;
            n += 1;
            Ok(())
        };
        match order {
            Order::Replace => {
                for &it in new {
                    put(it, &mut out)?;
                }
            }
            Order::Before => {
                for &it in new {
                    put(it, &mut out)?;
                }
                for &it in &p.items[..p.len] {
                    put(it, &mut out)?;
                }
            }
            Order::After => {
                for &it in &p.items[..p.len] {
                    put(it, &mut out)?;
                }
                for &it in new {
                    put(it, &mut out)?;
                }
            }
        }
        p.items = out;
        p.len = n;
        Ok(())
    }

    fn remove_point(&mut self, idx: usize) {
        for i in idx..self.n - 1 {
            self.points[i] = self.points[i + 1];
        }
        self.n -= 1;
    }

    /// Remove mounted entries at `point`: the ones for `target`, or all of them if `None`. Whatever was
    /// underneath shows again once nothing is mounted.
    pub fn unmount(&mut self, point: &str, target: Option<Target>) -> Result<(), Error> {
        let path = Path::parse(point)?;
        let idx = self.find(&path).ok_or(Error::NotMounted)?;
        let p = &mut self.points[idx];
        let mut kept = [Item::Underlying; MAX_UNION];
        let mut k = 0;
        let mut removed = false;
        for &it in &p.items[..p.len] {
            let drop_it = match (it, target) {
                (Item::Mounted { .. }, None) => true,
                (Item::Mounted { target: t, .. }, Some(want)) => t == want,
                _ => false,
            };
            if drop_it {
                removed = true;
            } else {
                kept[k] = it;
                k += 1;
            }
        }
        if !removed {
            return Err(Error::NotMounted);
        }
        p.items = kept;
        p.len = k;
        let only_underlying = k == 0 || kept[..k].iter().all(|i| *i == Item::Underlying);
        if only_underlying {
            self.remove_point(idx);
        }
        Ok(())
    }

    fn expand(p: &Point, underlying: Option<Target>, out: &mut Resolved) {
        out.len = 0;
        for &it in &p.items[..p.len] {
            let e = match it {
                Item::Underlying => match underlying {
                    Some(t) => Entry {
                        target: t,
                        create: false,
                    },
                    None => continue,
                },
                Item::Mounted { target, create } => Entry { target, create },
            };
            out.entries[out.len] = e;
            out.len += 1;
        }
    }

    /// Find what `path` names, walking through servers with `w`. At each element the first entry of the
    /// directory so far that has the name wins; a mount point on the way replaces or extends the result as
    /// its order says.
    pub fn resolve<W: Walker>(&self, path: &str, w: &mut W) -> Result<Resolved, Error> {
        let p = Path::parse(path)?;
        let mut cur = Path::root();
        let dummy = Entry {
            target: Target {
                channel: 0,
                node: 0,
            },
            create: false,
        };
        let mut union = Resolved {
            entries: [dummy; MAX_UNION],
            len: 0,
        };
        match self.find(&cur) {
            Some(i) => Self::expand(&self.points[i], None, &mut union),
            None => return Err(Error::NoRoot),
        }
        if union.len == 0 {
            return Err(Error::NoRoot);
        }
        for e in p.elements() {
            cur.push(e)?;
            let mut found = None;
            for ent in union.entries() {
                match w.walk(ent.target, e) {
                    Ok(t) => {
                        found = Some(t);
                        break;
                    }
                    Err(Error::NotFound) => {}
                    Err(other) => return Err(other),
                }
            }
            let mut next = Resolved {
                entries: [dummy; MAX_UNION],
                len: 0,
            };
            match self.find(&cur) {
                Some(i) => Self::expand(&self.points[i], found, &mut next),
                None => {
                    if let Some(t) = found {
                        next.entries[0] = Entry {
                            target: t,
                            create: false,
                        };
                        next.len = 1;
                    }
                }
            }
            if next.len == 0 {
                return Err(Error::NotFound);
            }
            union = next;
        }
        Ok(union)
    }
}

#[cfg(test)]
mod tests;
