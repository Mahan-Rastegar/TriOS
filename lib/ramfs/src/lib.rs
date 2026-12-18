// SPDX-License-Identifier: GPL-3.0-or-later
//! A RAM file server as a 9P2000 state machine (ADR-0013, task P9.3).
//!
//! [`Ramfs::handle`] takes one encoded request and writes one encoded reply. It knows nothing about how
//! messages arrive: today the tests call it directly, in Phase 4 a thread will call it with the payload of
//! an IPC message. All storage is inside the value (`NODES` nodes of up to `FILE` bytes each): no heap, no
//! `unsafe`, and a full table is an `Rerror`, never a panic.
//!
//! Permissions follow Plan 9: the owner's bits apply to the owner, the "other" bits to everyone else. There
//! is no group (every file's group is its owner) and no authentication (`Tauth` answers that none is
//! needed). A file removed while a fid still points at it makes that fid fail with "file removed" instead
//! of aliasing whatever reuses the slot.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

use ninep::{
    encode_error, Error as WireError, Fcall, Msg, Names, Qid, Qids, Stat, DMDIR, HEADER, IOHDRSZ,
    MAX_WALK, NOFID, NOTAG, OEXEC, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE, QTDIR, VERSION,
};

/// Longest file name in bytes.
pub const NAME_MAX: usize = 32;
/// Longest user name in bytes.
pub const USER_MAX: usize = 16;
/// Most fids open at once (all connections together: this server has one connection).
pub const MAX_FIDS: usize = 32;
/// Largest message size the server offers.
pub const MSIZE_MAX: u32 = 8192;
/// Smallest message size the server accepts.
pub const MSIZE_MIN: u32 = 128;

type R<T> = Result<T, &'static str>;

#[derive(Clone, Copy)]
struct Node<const FILE: usize> {
    used: bool,
    gen: u32,
    parent: u16,
    dir: bool,
    perm: u16,
    name: [u8; NAME_MAX],
    name_len: u8,
    owner: [u8; USER_MAX],
    owner_len: u8,
    version: u32,
    mtime: u32,
    len: usize,
    data: [u8; FILE],
}

impl<const FILE: usize> Node<FILE> {
    const EMPTY: Node<FILE> = Node {
        used: false,
        gen: 0,
        parent: 0,
        dir: false,
        perm: 0,
        name: [0; NAME_MAX],
        name_len: 0,
        owner: [0; USER_MAX],
        owner_len: 0,
        version: 0,
        mtime: 0,
        len: 0,
        data: [0; FILE],
    };

    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("")
    }
    fn owner(&self) -> &str {
        core::str::from_utf8(&self.owner[..self.owner_len as usize]).unwrap_or("")
    }
}

#[derive(Clone, Copy)]
struct Fid {
    used: bool,
    id: u32,
    node: u16,
    gen: u32,
    /// `Some(mode & 3)` once opened.
    open: Option<u8>,
    remove_on_close: bool,
    user: [u8; USER_MAX],
    user_len: u8,
}

impl Fid {
    const EMPTY: Fid = Fid {
        used: false,
        id: 0,
        node: 0,
        gen: 0,
        open: None,
        remove_on_close: false,
        user: [0; USER_MAX],
        user_len: 0,
    };
    fn user(&self) -> &str {
        core::str::from_utf8(&self.user[..self.user_len as usize]).unwrap_or("")
    }
}

/// The server. `NODES` is the most files and directories (the root counts), `FILE` the most bytes in a file.
pub struct Ramfs<const NODES: usize, const FILE: usize> {
    nodes: [Node<FILE>; NODES],
    fids: [Fid; MAX_FIDS],
    msize: u32,
    now: u32,
}

impl<const NODES: usize, const FILE: usize> Default for Ramfs<NODES, FILE> {
    fn default() -> Self {
        Self::new()
    }
}

fn copy_name(dst: &mut [u8], s: &str) -> Option<u8> {
    if s.len() > dst.len() {
        return None;
    }
    dst[..s.len()].copy_from_slice(s.as_bytes());
    Some(s.len() as u8)
}

impl<const NODES: usize, const FILE: usize> Ramfs<NODES, FILE> {
    /// Evaluated when `new` is instantiated: a bad `NODES` is a compile error, not a run-time panic.
    const SIZE_OK: () = assert!(NODES >= 1 && NODES <= u16::MAX as usize);

    /// An empty file system: a root directory owned by "none", writable by everyone (mode 0777).
    pub fn new() -> Self {
        let () = Self::SIZE_OK;
        let mut fs = Ramfs {
            nodes: [Node::EMPTY; NODES],
            fids: [Fid::EMPTY; MAX_FIDS],
            msize: 0,
            now: 0,
        };
        let root = &mut fs.nodes[0];
        root.used = true;
        root.dir = true;
        root.perm = 0o777;
        root.owner_len = copy_name(&mut root.owner, "none").unwrap_or(0);
        fs
    }

    /// Set the time stamped on files that change (the server has no clock of its own).
    pub fn set_time(&mut self, now: u32) {
        self.now = now;
    }

    /// The negotiated message size (0 before `Tversion`).
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// Answer one request. `req` is exactly one encoded message; the reply is written to `resp` and its
    /// length returned (0 only if even an error reply does not fit, which needs `resp.len() < 9`).
    pub fn handle(&mut self, req: &[u8], resp: &mut [u8]) -> usize {
        let fc = match Fcall::decode(req) {
            Ok(fc) => fc,
            Err(e) => {
                let tag = req
                    .get(5..7)
                    .map_or(NOTAG, |t| u16::from_le_bytes([t[0], t[1]]));
                let text = match e {
                    WireError::Type(_) => "unknown message type",
                    WireError::TooMany => "too many walk elements",
                    _ => "malformed message",
                };
                return encode_error(tag, text, resp).unwrap_or(0);
            }
        };
        match self.dispatch(&fc, req.len(), resp) {
            Ok(n) => n,
            Err(text) => encode_error(fc.tag, text, resp).unwrap_or(0),
        }
    }

    fn dispatch(&mut self, fc: &Fcall, req_len: usize, resp: &mut [u8]) -> R<usize> {
        let tag = fc.tag;
        let reply = |m: Msg, resp: &mut [u8]| -> R<usize> {
            Fcall { tag, msg: m }
                .encode(resp)
                .map_err(|_| "reply does not fit")
        };
        if let Msg::Tversion { msize, version } = fc.msg {
            return self.version(tag, msize, version, resp);
        }
        if self.msize == 0 {
            return Err("version not negotiated");
        }
        if req_len > self.msize as usize {
            return Err("message too long");
        }
        match fc.msg {
            Msg::Tauth { .. } => Err("authentication not required"),
            Msg::Tflush { .. } => reply(Msg::Rflush, resp),
            Msg::Tattach {
                fid, afid, uname, ..
            } => {
                if afid != NOFID {
                    return Err("authentication not required");
                }
                self.attach(fid, uname)?;
                reply(Msg::Rattach { qid: self.qid(0) }, resp)
            }
            Msg::Twalk { fid, newfid, names } => {
                let mut qids = [Qid::default(); MAX_WALK];
                let n = self.walk(fid, newfid, &names, &mut qids)?;
                reply(
                    Msg::Rwalk {
                        qids: Qids::List(&qids[..n]),
                    },
                    resp,
                )
            }
            Msg::Topen { fid, mode } => {
                let qid = self.open(fid, mode)?;
                reply(
                    Msg::Ropen {
                        qid,
                        iounit: self.msize - IOHDRSZ,
                    },
                    resp,
                )
            }
            Msg::Tcreate {
                fid,
                name,
                perm,
                mode,
            } => {
                let qid = self.create(fid, name, perm, mode)?;
                reply(
                    Msg::Rcreate {
                        qid,
                        iounit: self.msize - IOHDRSZ,
                    },
                    resp,
                )
            }
            Msg::Tread { fid, offset, count } => {
                // Reply layout: header, count[4], data. Write the data first, then the header around it.
                if resp.len() < HEADER + 4 {
                    return Err("reply does not fit");
                }
                let room = resp.len() - (HEADER + 4);
                let limit = (count as usize)
                    .min((self.msize - IOHDRSZ) as usize)
                    .min(room);
                let n = self.read(fid, offset, &mut resp[HEADER + 4..HEADER + 4 + limit])?;
                let total = HEADER + 4 + n;
                resp[..4].copy_from_slice(&(total as u32).to_le_bytes());
                resp[4] = 117;
                resp[5..7].copy_from_slice(&tag.to_le_bytes());
                resp[7..11].copy_from_slice(&(n as u32).to_le_bytes());
                Ok(total)
            }
            Msg::Twrite { fid, offset, data } => {
                let n = self.write(fid, offset, data)?;
                reply(Msg::Rwrite { count: n as u32 }, resp)
            }
            Msg::Tclunk { fid } => {
                self.clunk(fid)?;
                reply(Msg::Rclunk, resp)
            }
            Msg::Tremove { fid } => {
                self.remove(fid)?;
                reply(Msg::Rremove, resp)
            }
            Msg::Tstat { fid } => {
                let i = self.fid_node(fid)?;
                let stat = self.stat_of(i);
                reply(Msg::Rstat { stat }, resp)
            }
            Msg::Twstat { fid, stat } => {
                self.wstat(fid, &stat)?;
                reply(Msg::Rwstat, resp)
            }
            // Reply messages and Tversion (handled above) are not requests.
            _ => Err("not a request"),
        }
    }

    fn version(&mut self, tag: u16, msize: u32, version: &str, resp: &mut [u8]) -> R<usize> {
        // A new version message starts the connection over: every fid is gone.
        self.fids = [Fid::EMPTY; MAX_FIDS];
        self.msize = 0;
        if msize < MSIZE_MIN {
            return Err("msize too small");
        }
        let m = msize.min(MSIZE_MAX);
        let v = if version.starts_with(VERSION) {
            self.msize = m;
            VERSION
        } else {
            "unknown"
        };
        Fcall {
            tag,
            msg: Msg::Rversion {
                msize: m,
                version: v,
            },
        }
        .encode(resp)
        .map_err(|_| "reply does not fit")
    }

    // ---- helpers ------------------------------------------------------------------------------

    fn qid(&self, i: usize) -> Qid {
        let n = &self.nodes[i];
        Qid {
            ty: if n.dir { QTDIR } else { 0 },
            version: n.version,
            path: i as u64,
        }
    }

    fn fid_index(&self, id: u32) -> R<usize> {
        self.fids
            .iter()
            .position(|f| f.used && f.id == id)
            .ok_or("unknown fid")
    }

    /// The node a fid names, checking it was not removed (and its slot reused) meanwhile.
    fn fid_node(&self, id: u32) -> R<usize> {
        let f = &self.fids[self.fid_index(id)?];
        let n = &self.nodes[f.node as usize];
        if n.used && n.gen == f.gen {
            Ok(f.node as usize)
        } else {
            Err("file removed")
        }
    }

    fn new_fid(&mut self, id: u32, node: usize, user: ([u8; USER_MAX], u8)) -> R<()> {
        let slot = self
            .fids
            .iter()
            .position(|f| !f.used)
            .ok_or("too many fids")?;
        self.fids[slot] = Fid {
            used: true,
            id,
            node: node as u16,
            gen: self.nodes[node].gen,
            open: None,
            remove_on_close: false,
            user: user.0,
            user_len: user.1,
        };
        Ok(())
    }

    fn attach(&mut self, fid: u32, uname: &str) -> R<()> {
        if self.fids.iter().any(|f| f.used && f.id == fid) {
            return Err("fid in use");
        }
        let mut user = [0u8; USER_MAX];
        let uname = if uname.is_empty() { "none" } else { uname };
        let len = copy_name(&mut user, uname).ok_or("user name too long")?;
        self.new_fid(fid, 0, (user, len))
    }

    /// May `user` do what `want` (4 read, 2 write, 1 search or execute) to node `i`?
    fn allowed(&self, i: usize, user: &str, want: u16) -> bool {
        let n = &self.nodes[i];
        let bits = if n.owner() == user {
            (n.perm >> 6) & 7
        } else {
            n.perm & 7
        };
        bits & want == want
    }

    fn child(&self, dir: usize, name: &str) -> Option<usize> {
        (1..NODES).find(|&i| {
            let n = &self.nodes[i];
            n.used && n.parent as usize == dir && n.name() == name
        })
    }

    fn walk(
        &mut self,
        fid: u32,
        newfid: u32,
        names: &Names,
        qids: &mut [Qid; MAX_WALK],
    ) -> R<usize> {
        let fi = self.fid_index(fid)?;
        let start = self.fid_node(fid)?;
        if self.fids[fi].open.is_some() {
            return Err("cannot walk an open fid");
        }
        if newfid != fid && self.fids.iter().any(|f| f.used && f.id == newfid) {
            return Err("fid in use");
        }
        let user = (self.fids[fi].user, self.fids[fi].user_len);
        let mut cur = start;
        let mut n = 0;
        for (k, name) in names.iter().enumerate() {
            let step = if !self.nodes[cur].dir {
                Err("not a directory")
            } else if !self.allowed(cur, self.fids[fi].user(), 1) {
                Err("permission denied")
            } else if name == ".." {
                Ok(self.nodes[cur].parent as usize)
            } else {
                self.child(cur, name).ok_or("file does not exist")
            };
            match step {
                Ok(next) => {
                    cur = next;
                    qids[k] = self.qid(cur);
                    n = k + 1;
                }
                // Failing on the first name is an error; failing later is a short walk and newfid is not set.
                Err(e) if k == 0 => return Err(e),
                Err(_) => return Ok(n),
            }
        }
        if newfid == fid {
            self.fids[fi].node = cur as u16;
            self.fids[fi].gen = self.nodes[cur].gen;
        } else {
            self.new_fid(newfid, cur, user)?;
        }
        Ok(n)
    }

    fn open(&mut self, fid: u32, mode: u8) -> R<Qid> {
        let fi = self.fid_index(fid)?;
        let i = self.fid_node(fid)?;
        if self.fids[fi].open.is_some() {
            return Err("fid already open");
        }
        let acc = mode & 3;
        let user = self.fids[fi].user;
        let ulen = self.fids[fi].user_len as usize;
        let user = core::str::from_utf8(&user[..ulen]).unwrap_or("");
        let want = match acc {
            OREAD => 4,
            OWRITE => 2,
            ORDWR => 6,
            _ => 1, // OEXEC
        };
        if self.nodes[i].dir && (acc != OREAD || mode & OTRUNC != 0) {
            return Err("is a directory");
        }
        if mode & !(3 | OTRUNC | ORCLOSE) != 0 {
            return Err("bad open mode");
        }
        if !self.allowed(i, user, want) {
            return Err("permission denied");
        }
        if mode & OTRUNC != 0 && !self.allowed(i, user, 2) {
            return Err("permission denied");
        }
        if mode & ORCLOSE != 0 {
            let parent = self.nodes[i].parent as usize;
            if i == 0 || !self.allowed(parent, user, 2) {
                return Err("permission denied");
            }
        }
        if mode & OTRUNC != 0 {
            self.nodes[i].len = 0;
            self.nodes[i].version = self.nodes[i].version.wrapping_add(1);
            self.nodes[i].mtime = self.now;
        }
        self.fids[fi].open = Some(acc);
        self.fids[fi].remove_on_close = mode & ORCLOSE != 0;
        Ok(self.qid(i))
    }

    fn create(&mut self, fid: u32, name: &str, perm: u32, mode: u8) -> R<Qid> {
        let fi = self.fid_index(fid)?;
        let dir = self.fid_node(fid)?;
        if self.fids[fi].open.is_some() {
            return Err("fid already open");
        }
        if !self.nodes[dir].dir {
            return Err("not a directory");
        }
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err("bad character in file name");
        }
        if name.len() > NAME_MAX {
            return Err("file name too long");
        }
        let user_buf = (self.fids[fi].user, self.fids[fi].user_len);
        let user = self.fids[fi].user();
        if !self.allowed(dir, user, 2) {
            return Err("permission denied");
        }
        if self.child(dir, name).is_some() {
            return Err("file exists");
        }
        if perm & !(DMDIR | 0o777) != 0 {
            return Err("unsupported file type");
        }
        let is_dir = perm & DMDIR != 0;
        let acc = mode & 3;
        if mode & !(3 | OTRUNC | ORCLOSE) != 0 {
            return Err("bad open mode");
        }
        if is_dir && (acc != OREAD || mode & (OTRUNC | ORCLOSE) != 0) {
            return Err("is a directory");
        }
        let parent_perm = self.nodes[dir].perm;
        let bits = (perm & 0o777) as u16;
        let perm = if is_dir {
            bits & parent_perm
        } else {
            bits & (0o111 | parent_perm & 0o666)
        };
        let slot = (1..NODES)
            .find(|&i| !self.nodes[i].used)
            .ok_or("out of nodes")?;
        let gen = self.nodes[slot].gen;
        let mut node = Node::<FILE>::EMPTY;
        node.used = true;
        node.gen = gen;
        node.parent = dir as u16;
        node.dir = is_dir;
        node.perm = perm;
        node.name_len = copy_name(&mut node.name, name).ok_or("file name too long")?;
        node.owner = user_buf.0;
        node.owner_len = user_buf.1;
        node.mtime = self.now;
        self.nodes[slot] = node;
        self.nodes[dir].version = self.nodes[dir].version.wrapping_add(1);
        self.nodes[dir].mtime = self.now;
        self.fids[fi].node = slot as u16;
        self.fids[fi].gen = gen;
        self.fids[fi].open = Some(acc);
        self.fids[fi].remove_on_close = mode & ORCLOSE != 0;
        Ok(self.qid(slot))
    }

    fn read(&mut self, fid: u32, offset: u64, out: &mut [u8]) -> R<usize> {
        let fi = self.fid_index(fid)?;
        let i = self.fid_node(fid)?;
        match self.fids[fi].open {
            Some(OREAD) | Some(ORDWR) | Some(OEXEC) => {}
            _ => return Err("fid not open for reading"),
        }
        if !self.nodes[i].dir {
            let len = self.nodes[i].len as u64;
            if offset >= len {
                return Ok(0);
            }
            let start = offset as usize;
            let n = out.len().min(self.nodes[i].len - start);
            out[..n].copy_from_slice(&self.nodes[i].data[start..start + n]);
            return Ok(n);
        }
        if out.is_empty() {
            return Ok(0);
        }
        // A directory reads as the stats of its entries, whole entries only. The offset must be 0 or
        // the end of an entry that an earlier read returned.
        let mut pos: u64 = 0;
        let mut used = 0usize;
        let mut skipping = true;
        for c in 1..NODES {
            let n = &self.nodes[c];
            if !n.used || n.parent as usize != i {
                continue;
            }
            let st = self.stat_of(c);
            let size = st.encoded_len();
            if skipping {
                if pos == offset {
                    skipping = false;
                } else if pos + size as u64 > offset {
                    return Err("bad offset in directory read");
                } else {
                    pos += size as u64;
                    continue;
                }
            }
            if used + size > out.len() {
                if used == 0 {
                    return Err("read count too small");
                }
                break;
            }
            used += st
                .encode(&mut out[used..])
                .map_err(|_| "reply does not fit")?;
            pos += size as u64;
        }
        if skipping && pos != offset {
            return Err("bad offset in directory read");
        }
        Ok(used)
    }

    fn write(&mut self, fid: u32, offset: u64, data: &[u8]) -> R<usize> {
        let fi = self.fid_index(fid)?;
        let i = self.fid_node(fid)?;
        match self.fids[fi].open {
            Some(OWRITE) | Some(ORDWR) => {}
            _ => return Err("fid not open for writing"),
        }
        if self.nodes[i].dir {
            return Err("is a directory");
        }
        let end = usize::try_from(offset)
            .ok()
            .and_then(|o| o.checked_add(data.len()))
            .ok_or("file too big")?;
        if end > FILE {
            return Err("file too big");
        }
        let node = &mut self.nodes[i];
        let start = offset as usize;
        if start > node.len {
            node.data[node.len..start].fill(0);
        }
        node.data[start..end].copy_from_slice(data);
        node.len = node.len.max(end);
        node.version = node.version.wrapping_add(1);
        node.mtime = self.now;
        Ok(data.len())
    }

    fn clunk(&mut self, fid: u32) -> R<()> {
        let fi = self.fid_index(fid)?;
        let f = self.fids[fi];
        self.fids[fi] = Fid::EMPTY;
        if f.remove_on_close {
            let n = &self.nodes[f.node as usize];
            if n.used && n.gen == f.gen {
                // The check was made at open; a failure now (a directory that gained files) leaves the file.
                let _ = self.free_node(f.node as usize);
            }
        }
        Ok(())
    }

    fn free_node(&mut self, i: usize) -> R<()> {
        if i == 0 {
            return Err("permission denied");
        }
        if self.nodes[i].dir
            && (1..NODES).any(|c| self.nodes[c].used && self.nodes[c].parent as usize == i)
        {
            return Err("directory not empty");
        }
        let parent = self.nodes[i].parent as usize;
        let gen = self.nodes[i].gen.wrapping_add(1);
        self.nodes[i] = Node::EMPTY;
        self.nodes[i].gen = gen;
        self.nodes[parent].version = self.nodes[parent].version.wrapping_add(1);
        self.nodes[parent].mtime = self.now;
        Ok(())
    }

    fn remove(&mut self, fid: u32) -> R<()> {
        let fi = self.fid_index(fid)?;
        let f = self.fids[fi];
        // Remove always forgets the fid, whether or not the file could be removed.
        self.fids[fi] = Fid::EMPTY;
        let n = &self.nodes[f.node as usize];
        if !(n.used && n.gen == f.gen) {
            return Err("file removed");
        }
        let i = f.node as usize;
        let user = core::str::from_utf8(&f.user[..f.user_len as usize]).unwrap_or("");
        let parent = self.nodes[i].parent as usize;
        if i == 0 || !self.allowed(parent, user, 2) {
            return Err("permission denied");
        }
        self.free_node(i)
    }

    fn stat_of(&self, i: usize) -> Stat<'_> {
        let n = &self.nodes[i];
        let owner = n.owner();
        Stat {
            typ: 0,
            dev: 0,
            qid: self.qid(i),
            mode: n.perm as u32 | if n.dir { DMDIR } else { 0 },
            atime: n.mtime,
            mtime: n.mtime,
            length: if n.dir { 0 } else { n.len as u64 },
            name: if i == 0 { "/" } else { n.name() },
            uid: owner,
            gid: owner,
            muid: owner,
        }
    }

    fn wstat(&mut self, fid: u32, st: &Stat) -> R<()> {
        let fi = self.fid_index(fid)?;
        let i = self.fid_node(fid)?;
        let user_buf = self.fids[fi].user;
        let user = core::str::from_utf8(&user_buf[..self.fids[fi].user_len as usize]).unwrap_or("");
        let dont = Stat::dont_touch();
        if st.typ != dont.typ || st.dev != dont.dev || st.qid != dont.qid {
            return Err("wstat cannot change type, dev or qid");
        }
        if !st.uid.is_empty() || !st.gid.is_empty() || !st.muid.is_empty() {
            return Err("wstat cannot change owner");
        }
        let owner = self.nodes[i].owner() == user;
        // Check everything first, then change, so a refused wstat changes nothing.
        let node = &self.nodes[i];
        if st.mode != dont.mode {
            if !owner {
                return Err("permission denied");
            }
            if (st.mode & DMDIR != 0) != node.dir {
                return Err("cannot change the directory bit");
            }
            if st.mode & !(DMDIR | 0o777) != 0 {
                return Err("unsupported file type");
            }
        }
        if st.mtime != dont.mtime && !owner {
            return Err("permission denied");
        }
        if st.length != dont.length {
            if node.dir {
                return Err("cannot set the length of a directory");
            }
            if !self.allowed(i, user, 2) {
                return Err("permission denied");
            }
            if st.length > FILE as u64 {
                return Err("file too big");
            }
        }
        if !st.name.is_empty() {
            let parent = node.parent as usize;
            if i == 0 {
                return Err("cannot rename the root");
            }
            if !self.allowed(parent, user, 2) {
                return Err("permission denied");
            }
            if st.name.len() > NAME_MAX
                || st.name == "."
                || st.name == ".."
                || st.name.contains('/')
            {
                return Err("bad character in file name");
            }
            if let Some(c) = self.child(parent, st.name) {
                if c != i {
                    return Err("file exists");
                }
            }
        }
        let now = self.now;
        let node = &mut self.nodes[i];
        if st.mode != dont.mode {
            node.perm = (st.mode & 0o777) as u16;
        }
        if st.mtime != dont.mtime {
            node.mtime = st.mtime;
        }
        if st.length != dont.length {
            let l = st.length as usize;
            if l > node.len {
                node.data[node.len..l].fill(0);
            }
            node.len = l;
            node.mtime = now;
        }
        if !st.name.is_empty() {
            node.name_len = copy_name(&mut node.name, st.name).unwrap_or(node.name_len);
        }
        node.version = node.version.wrapping_add(1);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
