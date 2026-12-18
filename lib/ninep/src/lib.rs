// SPDX-License-Identifier: GPL-3.0-or-later
//! 9P2000 wire codec (ADR-0013, tasks P9.1).
//!
//! Decoding borrows from the input buffer, encoding writes into a caller-supplied buffer: there is no
//! heap, no `unsafe` and no panic on any input. Every length read from the wire is checked against the
//! bytes that remain before it is used. The format is described in `docs/userspace/9p-subset.md`.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// Tag that means "no tag" (used by `Tversion`).
pub const NOTAG: u16 = 0xFFFF;
/// Fid that means "no fid" (used as `afid` when there is no authentication).
pub const NOFID: u32 = 0xFFFF_FFFF;
/// Most names in one walk.
pub const MAX_WALK: usize = 16;
/// Size of `size[4] type[1] tag[2]`.
pub const HEADER: usize = 7;
/// Bytes of a `Tread`/`Rwrite`-style message that are not data: `iounit` is at most `msize - IOHDRSZ`.
pub const IOHDRSZ: u32 = 24;
/// Size of a qid on the wire.
pub const QID_LEN: usize = 13;
/// The protocol version string this crate speaks.
pub const VERSION: &str = "9P2000";

pub const QTDIR: u8 = 0x80;
pub const QTAPPEND: u8 = 0x40;
pub const QTEXCL: u8 = 0x20;
pub const QTAUTH: u8 = 0x08;
pub const QTTMP: u8 = 0x04;
pub const QTFILE: u8 = 0x00;

pub const OREAD: u8 = 0;
pub const OWRITE: u8 = 1;
pub const ORDWR: u8 = 2;
pub const OEXEC: u8 = 3;
pub const OTRUNC: u8 = 0x10;
pub const ORCLOSE: u8 = 0x40;

pub const DMDIR: u32 = 0x8000_0000;
pub const DMAPPEND: u32 = 0x4000_0000;
pub const DMEXCL: u32 = 0x2000_0000;
pub const DMAUTH: u32 = 0x0800_0000;
pub const DMTMP: u32 = 0x0400_0000;

/// What can go wrong when decoding or encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The buffer ends before the message does.
    Short,
    /// The size field disagrees with the buffer, or a stat size disagrees with its contents.
    Size,
    /// Unknown message type (including 106, which no message uses).
    Type(u8),
    /// A string is not valid UTF-8.
    Utf8,
    /// Bytes remain after the message body.
    Trailing,
    /// More than `MAX_WALK` names in a walk.
    TooMany,
    /// The output buffer is too small, or a field is too long for its length prefix.
    TooLong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Qid {
    pub ty: u8,
    pub version: u32,
    pub path: u64,
}

impl Qid {
    pub fn is_dir(&self) -> bool {
        self.ty & QTDIR != 0
    }
}

/// The directory entry / file metadata structure of 9P2000.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat<'a> {
    pub typ: u16,
    pub dev: u32,
    pub qid: Qid,
    pub mode: u32,
    pub atime: u32,
    pub mtime: u32,
    pub length: u64,
    pub name: &'a str,
    pub uid: &'a str,
    pub gid: &'a str,
    pub muid: &'a str,
}

impl<'a> Stat<'a> {
    /// A stat whose every field means "do not change" in a `Twstat`.
    pub const fn dont_touch() -> Stat<'static> {
        Stat {
            typ: 0xFFFF,
            dev: 0xFFFF_FFFF,
            qid: Qid {
                ty: 0xFF,
                version: 0xFFFF_FFFF,
                path: u64::MAX,
            },
            mode: 0xFFFF_FFFF,
            atime: 0xFFFF_FFFF,
            mtime: 0xFFFF_FFFF,
            length: u64::MAX,
            name: "",
            uid: "",
            gid: "",
            muid: "",
        }
    }

    /// Bytes this stat takes on the wire, including its own two-byte size field.
    pub fn encoded_len(&self) -> usize {
        2 + 2
            + 4
            + QID_LEN
            + 4
            + 4
            + 4
            + 8
            + 4 * 2
            + self.name.len()
            + self.uid.len()
            + self.gid.len()
            + self.muid.len()
    }

    /// Write the stat (with its size field) at the start of `out`; returns the bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        let mut w = Writer { b: out, pos: 0 };
        self.put(&mut w)?;
        Ok(w.pos)
    }

    /// Read one stat from the start of `buf`; returns it and the bytes it took.
    pub fn decode(buf: &'a [u8]) -> Result<(Stat<'a>, usize), Error> {
        let mut r = Reader { b: buf, pos: 0 };
        let s = Self::get(&mut r)?;
        Ok((s, r.pos))
    }

    fn put(&self, w: &mut Writer) -> Result<(), Error> {
        let total = self.encoded_len();
        if total - 2 > u16::MAX as usize {
            return Err(Error::TooLong);
        }
        w.u16((total - 2) as u16)?;
        w.u16(self.typ)?;
        w.u32(self.dev)?;
        w.qid(&self.qid)?;
        w.u32(self.mode)?;
        w.u32(self.atime)?;
        w.u32(self.mtime)?;
        w.u64(self.length)?;
        w.str(self.name)?;
        w.str(self.uid)?;
        w.str(self.gid)?;
        w.str(self.muid)
    }

    fn get(r: &mut Reader<'a>) -> Result<Stat<'a>, Error> {
        let size = r.u16()? as usize;
        let body = r.bytes(size)?;
        let mut s = Reader { b: body, pos: 0 };
        let st = Stat {
            typ: s.u16()?,
            dev: s.u32()?,
            qid: s.qid()?,
            mode: s.u32()?,
            atime: s.u32()?,
            mtime: s.u32()?,
            length: s.u64()?,
            name: s.str()?,
            uid: s.str()?,
            gid: s.str()?,
            muid: s.str()?,
        };
        if s.pos != body.len() {
            return Err(Error::Size);
        }
        Ok(st)
    }
}

/// The names of a walk: either as read from the wire, or a list the caller supplies for encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Names<'a> {
    Wire { count: u16, bytes: &'a [u8] },
    List(&'a [&'a str]),
}

impl<'a> Names<'a> {
    pub fn len(&self) -> usize {
        match self {
            Names::Wire { count, .. } => *count as usize,
            Names::List(l) => l.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> NameIter<'a> {
        match *self {
            Names::Wire { count, bytes } => NameIter::Wire {
                left: count,
                r: Reader { b: bytes, pos: 0 },
            },
            Names::List(l) => NameIter::List(l.iter()),
        }
    }
}

pub enum NameIter<'a> {
    Wire { left: u16, r: Reader<'a> },
    List(core::slice::Iter<'a, &'a str>),
}

impl<'a> Iterator for NameIter<'a> {
    type Item = &'a str;
    fn next(&mut self) -> Option<&'a str> {
        match self {
            NameIter::Wire { left, r } => {
                if *left == 0 {
                    return None;
                }
                *left -= 1;
                // The bytes were validated when the message was decoded.
                r.str().ok()
            }
            NameIter::List(it) => it.next().copied(),
        }
    }
}

/// The qids of an `Rwalk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Qids<'a> {
    Wire { count: u16, bytes: &'a [u8] },
    List(&'a [Qid]),
}

impl<'a> Qids<'a> {
    pub fn len(&self) -> usize {
        match self {
            Qids::Wire { count, .. } => *count as usize,
            Qids::List(l) => l.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> Option<Qid> {
        match self {
            Qids::Wire { count, bytes } => {
                if i >= *count as usize {
                    return None;
                }
                let mut r = Reader {
                    b: bytes,
                    pos: i * QID_LEN,
                };
                r.qid().ok()
            }
            Qids::List(l) => l.get(i).copied(),
        }
    }
}

/// A 9P message body. The tag travels separately in [`Fcall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg<'a> {
    Tversion {
        msize: u32,
        version: &'a str,
    },
    Rversion {
        msize: u32,
        version: &'a str,
    },
    Tauth {
        afid: u32,
        uname: &'a str,
        aname: &'a str,
    },
    Rauth {
        aqid: Qid,
    },
    Tattach {
        fid: u32,
        afid: u32,
        uname: &'a str,
        aname: &'a str,
    },
    Rattach {
        qid: Qid,
    },
    Rerror {
        ename: &'a str,
    },
    Tflush {
        oldtag: u16,
    },
    Rflush,
    Twalk {
        fid: u32,
        newfid: u32,
        names: Names<'a>,
    },
    Rwalk {
        qids: Qids<'a>,
    },
    Topen {
        fid: u32,
        mode: u8,
    },
    Ropen {
        qid: Qid,
        iounit: u32,
    },
    Tcreate {
        fid: u32,
        name: &'a str,
        perm: u32,
        mode: u8,
    },
    Rcreate {
        qid: Qid,
        iounit: u32,
    },
    Tread {
        fid: u32,
        offset: u64,
        count: u32,
    },
    Rread {
        data: &'a [u8],
    },
    Twrite {
        fid: u32,
        offset: u64,
        data: &'a [u8],
    },
    Rwrite {
        count: u32,
    },
    Tclunk {
        fid: u32,
    },
    Rclunk,
    Tremove {
        fid: u32,
    },
    Rremove,
    Tstat {
        fid: u32,
    },
    Rstat {
        stat: Stat<'a>,
    },
    Twstat {
        fid: u32,
        stat: Stat<'a>,
    },
    Rwstat,
}

/// A message with its tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fcall<'a> {
    pub tag: u16,
    pub msg: Msg<'a>,
}

impl Msg<'_> {
    /// The message type number on the wire.
    pub fn type_byte(&self) -> u8 {
        match self {
            Msg::Tversion { .. } => 100,
            Msg::Rversion { .. } => 101,
            Msg::Tauth { .. } => 102,
            Msg::Rauth { .. } => 103,
            Msg::Tattach { .. } => 104,
            Msg::Rattach { .. } => 105,
            Msg::Rerror { .. } => 107,
            Msg::Tflush { .. } => 108,
            Msg::Rflush => 109,
            Msg::Twalk { .. } => 110,
            Msg::Rwalk { .. } => 111,
            Msg::Topen { .. } => 112,
            Msg::Ropen { .. } => 113,
            Msg::Tcreate { .. } => 114,
            Msg::Rcreate { .. } => 115,
            Msg::Tread { .. } => 116,
            Msg::Rread { .. } => 117,
            Msg::Twrite { .. } => 118,
            Msg::Rwrite { .. } => 119,
            Msg::Tclunk { .. } => 120,
            Msg::Rclunk => 121,
            Msg::Tremove { .. } => 122,
            Msg::Rremove => 123,
            Msg::Tstat { .. } => 124,
            Msg::Rstat { .. } => 125,
            Msg::Twstat { .. } => 126,
            Msg::Rwstat => 127,
        }
    }
}

/// How many bytes the message at the start of `prefix` takes, if `prefix` holds its size field and the
/// size is at least a header. Use it to cut a byte stream into messages.
pub fn frame_len(prefix: &[u8]) -> Option<usize> {
    let b: [u8; 4] = prefix.get(..4)?.try_into().ok()?;
    let n = u32::from_le_bytes(b) as usize;
    if n < HEADER {
        None
    } else {
        Some(n)
    }
}

impl<'a> Fcall<'a> {
    /// Decode exactly one message: `buf` must be the whole message and nothing else.
    pub fn decode(buf: &'a [u8]) -> Result<Fcall<'a>, Error> {
        if buf.len() < HEADER {
            return Err(Error::Short);
        }
        let mut r = Reader { b: buf, pos: 0 };
        let size = r.u32()? as usize;
        if size != buf.len() {
            return Err(Error::Size);
        }
        let ty = r.u8()?;
        let tag = r.u16()?;
        let msg = match ty {
            100 | 101 => {
                let msize = r.u32()?;
                let version = r.str()?;
                if ty == 100 {
                    Msg::Tversion { msize, version }
                } else {
                    Msg::Rversion { msize, version }
                }
            }
            102 => Msg::Tauth {
                afid: r.u32()?,
                uname: r.str()?,
                aname: r.str()?,
            },
            103 => Msg::Rauth { aqid: r.qid()? },
            104 => Msg::Tattach {
                fid: r.u32()?,
                afid: r.u32()?,
                uname: r.str()?,
                aname: r.str()?,
            },
            105 => Msg::Rattach { qid: r.qid()? },
            107 => Msg::Rerror { ename: r.str()? },
            108 => Msg::Tflush { oldtag: r.u16()? },
            109 => Msg::Rflush,
            110 => {
                let fid = r.u32()?;
                let newfid = r.u32()?;
                let count = r.u16()?;
                if count as usize > MAX_WALK {
                    return Err(Error::TooMany);
                }
                let start = r.pos;
                for _ in 0..count {
                    r.str()?;
                }
                Msg::Twalk {
                    fid,
                    newfid,
                    names: Names::Wire {
                        count,
                        bytes: &buf[start..r.pos],
                    },
                }
            }
            111 => {
                let count = r.u16()?;
                if count as usize > MAX_WALK {
                    return Err(Error::TooMany);
                }
                let bytes = r.bytes(count as usize * QID_LEN)?;
                Msg::Rwalk {
                    qids: Qids::Wire { count, bytes },
                }
            }
            112 => Msg::Topen {
                fid: r.u32()?,
                mode: r.u8()?,
            },
            113 => Msg::Ropen {
                qid: r.qid()?,
                iounit: r.u32()?,
            },
            114 => Msg::Tcreate {
                fid: r.u32()?,
                name: r.str()?,
                perm: r.u32()?,
                mode: r.u8()?,
            },
            115 => Msg::Rcreate {
                qid: r.qid()?,
                iounit: r.u32()?,
            },
            116 => Msg::Tread {
                fid: r.u32()?,
                offset: r.u64()?,
                count: r.u32()?,
            },
            117 => {
                let count = r.u32()? as usize;
                Msg::Rread {
                    data: r.bytes(count)?,
                }
            }
            118 => {
                let fid = r.u32()?;
                let offset = r.u64()?;
                let count = r.u32()? as usize;
                Msg::Twrite {
                    fid,
                    offset,
                    data: r.bytes(count)?,
                }
            }
            119 => Msg::Rwrite { count: r.u32()? },
            120 => Msg::Tclunk { fid: r.u32()? },
            121 => Msg::Rclunk,
            122 => Msg::Tremove { fid: r.u32()? },
            123 => Msg::Rremove,
            124 => Msg::Tstat { fid: r.u32()? },
            125 => {
                let n = r.u16()? as usize;
                let stat = Self::stat_of_len(&mut r, n)?;
                Msg::Rstat { stat }
            }
            126 => {
                let fid = r.u32()?;
                let n = r.u16()? as usize;
                let stat = Self::stat_of_len(&mut r, n)?;
                Msg::Twstat { fid, stat }
            }
            127 => Msg::Rwstat,
            other => return Err(Error::Type(other)),
        };
        if r.pos != buf.len() {
            return Err(Error::Trailing);
        }
        Ok(Fcall { tag, msg })
    }

    /// A stat that must fill exactly `n` bytes.
    fn stat_of_len(r: &mut Reader<'a>, n: usize) -> Result<Stat<'a>, Error> {
        let chunk = r.bytes(n)?;
        let mut s = Reader { b: chunk, pos: 0 };
        let st = Stat::get(&mut s)?;
        if s.pos != n {
            return Err(Error::Size);
        }
        Ok(st)
    }

    /// Encode into `out`; returns the length of the message. Writes nothing past `out`.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        let mut w = Writer { b: out, pos: 0 };
        w.u32(0)?; // size, patched at the end
        w.u8(self.msg.type_byte())?;
        w.u16(self.tag)?;
        match &self.msg {
            Msg::Tversion { msize, version } | Msg::Rversion { msize, version } => {
                w.u32(*msize)?;
                w.str(version)?;
            }
            Msg::Tauth { afid, uname, aname } => {
                w.u32(*afid)?;
                w.str(uname)?;
                w.str(aname)?;
            }
            Msg::Rauth { aqid } => w.qid(aqid)?,
            Msg::Tattach {
                fid,
                afid,
                uname,
                aname,
            } => {
                w.u32(*fid)?;
                w.u32(*afid)?;
                w.str(uname)?;
                w.str(aname)?;
            }
            Msg::Rattach { qid } => w.qid(qid)?,
            Msg::Rerror { ename } => w.str(ename)?,
            Msg::Tflush { oldtag } => w.u16(*oldtag)?,
            Msg::Rflush | Msg::Rclunk | Msg::Rremove | Msg::Rwstat => {}
            Msg::Twalk { fid, newfid, names } => {
                if names.len() > MAX_WALK {
                    return Err(Error::TooMany);
                }
                w.u32(*fid)?;
                w.u32(*newfid)?;
                w.u16(names.len() as u16)?;
                for n in names.iter() {
                    w.str(n)?;
                }
            }
            Msg::Rwalk { qids } => {
                if qids.len() > MAX_WALK {
                    return Err(Error::TooMany);
                }
                w.u16(qids.len() as u16)?;
                for i in 0..qids.len() {
                    let q = qids.get(i).ok_or(Error::Short)?;
                    w.qid(&q)?;
                }
            }
            Msg::Topen { fid, mode } => {
                w.u32(*fid)?;
                w.u8(*mode)?;
            }
            Msg::Ropen { qid, iounit } | Msg::Rcreate { qid, iounit } => {
                w.qid(qid)?;
                w.u32(*iounit)?;
            }
            Msg::Tcreate {
                fid,
                name,
                perm,
                mode,
            } => {
                w.u32(*fid)?;
                w.str(name)?;
                w.u32(*perm)?;
                w.u8(*mode)?;
            }
            Msg::Tread { fid, offset, count } => {
                w.u32(*fid)?;
                w.u64(*offset)?;
                w.u32(*count)?;
            }
            Msg::Rread { data } => {
                w.u32(u32::try_from(data.len()).map_err(|_| Error::TooLong)?)?;
                w.raw(data)?;
            }
            Msg::Twrite { fid, offset, data } => {
                w.u32(*fid)?;
                w.u64(*offset)?;
                w.u32(u32::try_from(data.len()).map_err(|_| Error::TooLong)?)?;
                w.raw(data)?;
            }
            Msg::Rwrite { count } => w.u32(*count)?,
            Msg::Tclunk { fid } | Msg::Tremove { fid } | Msg::Tstat { fid } => w.u32(*fid)?,
            Msg::Rstat { stat } => {
                w.u16(u16::try_from(stat.encoded_len()).map_err(|_| Error::TooLong)?)?;
                stat.put(&mut w)?;
            }
            Msg::Twstat { fid, stat } => {
                w.u32(*fid)?;
                w.u16(u16::try_from(stat.encoded_len()).map_err(|_| Error::TooLong)?)?;
                stat.put(&mut w)?;
            }
        }
        let total = w.pos;
        let size = u32::try_from(total).map_err(|_| Error::TooLong)?;
        w.b[..4].copy_from_slice(&size.to_le_bytes());
        Ok(total)
    }
}

/// Encode an `Rerror` with `text` (cut at a character boundary if the buffer is small).
pub fn encode_error(tag: u16, text: &str, out: &mut [u8]) -> Result<usize, Error> {
    let room = out.len().saturating_sub(HEADER + 2);
    let mut n = text.len().min(room).min(u16::MAX as usize);
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    Fcall {
        tag,
        msg: Msg::Rerror { ename: &text[..n] },
    }
    .encode(out)
}

#[derive(Clone, Copy)]
pub struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Short)?;
        let s = self.b.get(self.pos..end).ok_or(Error::Short)?;
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        let b = self.bytes(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }
    fn str(&mut self) -> Result<&'a str, Error> {
        let n = self.u16()? as usize;
        let b = self.bytes(n)?;
        core::str::from_utf8(b).map_err(|_| Error::Utf8)
    }
    fn qid(&mut self) -> Result<Qid, Error> {
        Ok(Qid {
            ty: self.u8()?,
            version: self.u32()?,
            path: self.u64()?,
        })
    }
}

struct Writer<'a> {
    b: &'a mut [u8],
    pos: usize,
}

impl Writer<'_> {
    fn raw(&mut self, data: &[u8]) -> Result<(), Error> {
        let end = self.pos.checked_add(data.len()).ok_or(Error::TooLong)?;
        self.b
            .get_mut(self.pos..end)
            .ok_or(Error::TooLong)?
            .copy_from_slice(data);
        self.pos = end;
        Ok(())
    }
    fn u8(&mut self, v: u8) -> Result<(), Error> {
        self.raw(&[v])
    }
    fn u16(&mut self, v: u16) -> Result<(), Error> {
        self.raw(&v.to_le_bytes())
    }
    fn u32(&mut self, v: u32) -> Result<(), Error> {
        self.raw(&v.to_le_bytes())
    }
    fn u64(&mut self, v: u64) -> Result<(), Error> {
        self.raw(&v.to_le_bytes())
    }
    fn str(&mut self, s: &str) -> Result<(), Error> {
        self.u16(u16::try_from(s.len()).map_err(|_| Error::TooLong)?)?;
        self.raw(s.as_bytes())
    }
    fn qid(&mut self, q: &Qid) -> Result<(), Error> {
        self.u8(q.ty)?;
        self.u32(q.version)?;
        self.u64(q.path)
    }
}

#[cfg(test)]
mod tests;
