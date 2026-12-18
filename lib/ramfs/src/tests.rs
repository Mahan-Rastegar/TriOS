// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use ninep::{DMDIR, NOFID, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE};

type Fs = Ramfs<8, 64>;

/// Send one request, return the raw reply or the `Rerror` text.
fn rpc(fs: &mut Fs, msg: Msg) -> Result<Vec<u8>, String> {
    let mut req = [0u8; 1024];
    let n = Fcall { tag: 1, msg }.encode(&mut req).unwrap();
    let mut resp = vec![0u8; 1024];
    let m = fs.handle(&req[..n], &mut resp);
    assert!(m >= HEADER, "no reply");
    resp.truncate(m);
    let f = Fcall::decode(&resp).expect("reply must decode");
    assert_eq!(f.tag, 1);
    match f.msg {
        Msg::Rerror { ename } => Err(ename.to_string()),
        _ => Ok(resp),
    }
}

fn reply(resp: &[u8]) -> Fcall<'_> {
    Fcall::decode(resp).unwrap()
}

fn start() -> Fs {
    let mut fs = Fs::new();
    rpc(
        &mut fs,
        Msg::Tversion {
            msize: 4096,
            version: "9P2000",
        },
    )
    .unwrap();
    attach(&mut fs, 0, "glenda").unwrap();
    fs
}

fn attach(fs: &mut Fs, fid: u32, user: &str) -> Result<Qid, String> {
    let r = rpc(
        fs,
        Msg::Tattach {
            fid,
            afid: NOFID,
            uname: user,
            aname: "",
        },
    )?;
    match reply(&r).msg {
        Msg::Rattach { qid } => Ok(qid),
        m => panic!("{m:?}"),
    }
}

fn walk(fs: &mut Fs, fid: u32, newfid: u32, names: &[&str]) -> Result<Vec<Qid>, String> {
    let r = rpc(
        fs,
        Msg::Twalk {
            fid,
            newfid,
            names: Names::List(names),
        },
    )?;
    match reply(&r).msg {
        Msg::Rwalk { qids } => Ok((0..qids.len()).map(|i| qids.get(i).unwrap()).collect()),
        m => panic!("{m:?}"),
    }
}

fn open(fs: &mut Fs, fid: u32, mode: u8) -> Result<(), String> {
    rpc(fs, Msg::Topen { fid, mode }).map(|_| ())
}

fn create(fs: &mut Fs, fid: u32, name: &str, perm: u32, mode: u8) -> Result<Qid, String> {
    let r = rpc(
        fs,
        Msg::Tcreate {
            fid,
            name,
            perm,
            mode,
        },
    )?;
    match reply(&r).msg {
        Msg::Rcreate { qid, .. } => Ok(qid),
        m => panic!("{m:?}"),
    }
}

fn read(fs: &mut Fs, fid: u32, offset: u64, count: u32) -> Result<Vec<u8>, String> {
    let r = rpc(fs, Msg::Tread { fid, offset, count })?;
    match reply(&r).msg {
        Msg::Rread { data } => Ok(data.to_vec()),
        m => panic!("{m:?}"),
    }
}

fn write(fs: &mut Fs, fid: u32, offset: u64, data: &[u8]) -> Result<u32, String> {
    let r = rpc(fs, Msg::Twrite { fid, offset, data })?;
    match reply(&r).msg {
        Msg::Rwrite { count } => Ok(count),
        m => panic!("{m:?}"),
    }
}

fn clunk(fs: &mut Fs, fid: u32) -> Result<(), String> {
    rpc(fs, Msg::Tclunk { fid }).map(|_| ())
}

fn remove(fs: &mut Fs, fid: u32) -> Result<(), String> {
    rpc(fs, Msg::Tremove { fid }).map(|_| ())
}

#[derive(Debug, PartialEq)]
struct S {
    name: String,
    mode: u32,
    length: u64,
    uid: String,
    qid: Qid,
}

fn stat(fs: &mut Fs, fid: u32) -> Result<S, String> {
    let r = rpc(fs, Msg::Tstat { fid })?;
    match reply(&r).msg {
        Msg::Rstat { stat } => Ok(S {
            name: stat.name.to_string(),
            mode: stat.mode,
            length: stat.length,
            uid: stat.uid.to_string(),
            qid: stat.qid,
        }),
        m => panic!("{m:?}"),
    }
}

fn wstat(fs: &mut Fs, fid: u32, f: impl FnOnce(&mut Stat<'static>)) -> Result<(), String> {
    let mut st = Stat::dont_touch();
    f(&mut st);
    rpc(fs, Msg::Twstat { fid, stat: st }).map(|_| ())
}

/// Make /name with content, leave no fids open.
fn put(fs: &mut Fs, name: &str, content: &[u8]) {
    walk(fs, 0, 90, &[]).unwrap();
    create(fs, 90, name, 0o644, OWRITE).unwrap();
    write(fs, 90, 0, content).unwrap();
    clunk(fs, 90).unwrap();
}

fn cat(fs: &mut Fs, name: &str) -> Result<Vec<u8>, String> {
    walk(fs, 0, 91, &[name])?;
    open(fs, 91, OREAD)?;
    let d = read(fs, 91, 0, 1000)?;
    clunk(fs, 91).unwrap();
    Ok(d)
}

fn ls(fs: &mut Fs, path: &[&str]) -> Vec<String> {
    walk(fs, 0, 92, path).unwrap();
    open(fs, 92, OREAD).unwrap();
    let mut names = vec![];
    let mut off = 0u64;
    loop {
        let r = rpc(
            fs,
            Msg::Tread {
                fid: 92,
                offset: off,
                count: 200,
            },
        )
        .unwrap();
        let Msg::Rread { data } = reply(&r).msg else {
            panic!()
        };
        if data.is_empty() {
            break;
        }
        let mut p = 0;
        while p < data.len() {
            let (s, used) = Stat::decode(&data[p..]).unwrap();
            names.push(s.name.to_string());
            p += used;
        }
        off += data.len() as u64;
    }
    clunk(fs, 92).unwrap();
    names
}

#[test]
fn nothing_works_before_version_and_version_negotiates() {
    let mut fs = Fs::new();
    assert_eq!(
        attach(&mut fs, 0, "a").unwrap_err(),
        "version not negotiated"
    );
    let r = rpc(
        &mut fs,
        Msg::Tversion {
            msize: 100_000,
            version: "9P2000",
        },
    )
    .unwrap();
    assert_eq!(
        reply(&r).msg,
        Msg::Rversion {
            msize: MSIZE_MAX,
            version: "9P2000"
        }
    );
    // A client that speaks a suffix variant gets plain 9P2000.
    let r = rpc(
        &mut fs,
        Msg::Tversion {
            msize: 2000,
            version: "9P2000.u",
        },
    )
    .unwrap();
    assert_eq!(
        reply(&r).msg,
        Msg::Rversion {
            msize: 2000,
            version: "9P2000"
        }
    );
    // An unknown protocol is answered "unknown" and the connection stays unusable.
    let r = rpc(
        &mut fs,
        Msg::Tversion {
            msize: 2000,
            version: "9P1999",
        },
    )
    .unwrap();
    assert_eq!(
        reply(&r).msg,
        Msg::Rversion {
            msize: 2000,
            version: "unknown"
        }
    );
    assert!(attach(&mut fs, 0, "a").is_err());
    assert_eq!(
        rpc(
            &mut fs,
            Msg::Tversion {
                msize: 10,
                version: "9P2000"
            }
        )
        .unwrap_err(),
        "msize too small"
    );
}

#[test]
fn a_new_version_message_drops_every_fid() {
    let mut fs = start();
    walk(&mut fs, 0, 1, &[]).unwrap();
    rpc(
        &mut fs,
        Msg::Tversion {
            msize: 4096,
            version: "9P2000",
        },
    )
    .unwrap();
    assert_eq!(stat(&mut fs, 1).unwrap_err(), "unknown fid");
    assert_eq!(stat(&mut fs, 0).unwrap_err(), "unknown fid");
}

#[test]
fn attach_checks_fids_and_authentication() {
    let mut fs = start();
    assert_eq!(attach(&mut fs, 0, "x").unwrap_err(), "fid in use");
    let q = attach(&mut fs, 5, "x").unwrap();
    assert!(q.is_dir());
    assert_eq!(
        rpc(
            &mut fs,
            Msg::Tattach {
                fid: 6,
                afid: 3,
                uname: "x",
                aname: ""
            }
        )
        .unwrap_err(),
        "authentication not required"
    );
    assert_eq!(
        rpc(
            &mut fs,
            Msg::Tauth {
                afid: 7,
                uname: "x",
                aname: ""
            }
        )
        .unwrap_err(),
        "authentication not required"
    );
    assert_eq!(
        attach(&mut fs, 8, "a-user-name-that-is-too-long").unwrap_err(),
        "user name too long"
    );
    assert!(attach(&mut fs, 9, "").is_ok(), "empty user becomes none");
    assert_eq!(stat(&mut fs, 9).unwrap().uid, "none");
}

#[test]
fn create_write_read_back() {
    let mut fs = start();
    put(&mut fs, "hello", b"Hello, Plan 9!");
    assert_eq!(cat(&mut fs, "hello").unwrap(), b"Hello, Plan 9!");
    walk(&mut fs, 0, 1, &["hello"]).unwrap();
    let s = stat(&mut fs, 1).unwrap();
    assert_eq!(s.name, "hello");
    assert_eq!(s.length, 14);
    assert_eq!(s.mode, 0o644);
    assert_eq!(s.uid, "glenda");
    // Partial reads and reads at and past the end.
    open(&mut fs, 1, OREAD).unwrap();
    assert_eq!(read(&mut fs, 1, 7, 100).unwrap(), b"Plan 9!");
    assert_eq!(read(&mut fs, 1, 0, 5).unwrap(), b"Hello");
    assert_eq!(read(&mut fs, 1, 14, 5).unwrap(), b"");
    assert_eq!(read(&mut fs, 1, u64::MAX, 5).unwrap(), b"");
    assert_eq!(read(&mut fs, 1, 3, 0).unwrap(), b"");
}

#[test]
fn writes_extend_zero_fill_overwrite_and_respect_the_size_limit() {
    let mut fs = start();
    walk(&mut fs, 0, 1, &[]).unwrap();
    create(&mut fs, 1, "f", 0o666, ORDWR).unwrap();
    write(&mut fs, 1, 0, b"abc").unwrap();
    write(&mut fs, 1, 6, b"xyz").unwrap();
    assert_eq!(read(&mut fs, 1, 0, 100).unwrap(), b"abc\0\0\0xyz");
    write(&mut fs, 1, 1, b"ZZ").unwrap();
    assert_eq!(read(&mut fs, 1, 0, 100).unwrap(), b"aZZ\0\0\0xyz");
    // The limit is 64: a write that would pass it is refused whole.
    assert_eq!(write(&mut fs, 1, 63, b"ab").unwrap_err(), "file too big");
    assert_eq!(
        write(&mut fs, 1, u64::MAX, b"a").unwrap_err(),
        "file too big"
    );
    assert_eq!(write(&mut fs, 1, 64, b"").unwrap(), 0);
    assert_eq!(write(&mut fs, 1, 62, b"ab").unwrap(), 2);
    assert_eq!(stat(&mut fs, 1).unwrap().length, 64);
    // Truncate then a gap: the old bytes must not show through.
    wstat(&mut fs, 1, |s| s.length = 2).unwrap();
    write(&mut fs, 1, 5, b"Q").unwrap();
    assert_eq!(read(&mut fs, 1, 0, 100).unwrap(), b"aZ\0\0\0Q");
}

#[test]
fn open_modes_and_permissions() {
    let mut fs = start();
    put(&mut fs, "f", b"data");
    // Another user: file is 0644 owned by glenda, so "other" may read but not write.
    attach(&mut fs, 10, "rob").unwrap();
    walk(&mut fs, 10, 11, &["f"]).unwrap();
    assert_eq!(open(&mut fs, 11, OWRITE).unwrap_err(), "permission denied");
    assert_eq!(open(&mut fs, 11, ORDWR).unwrap_err(), "permission denied");
    assert_eq!(
        open(&mut fs, 11, OREAD | OTRUNC).unwrap_err(),
        "permission denied"
    );
    open(&mut fs, 11, OREAD).unwrap();
    assert_eq!(open(&mut fs, 11, OREAD).unwrap_err(), "fid already open");
    assert_eq!(
        write(&mut fs, 11, 0, b"x").unwrap_err(),
        "fid not open for writing"
    );
    // The owner may write.
    walk(&mut fs, 0, 12, &["f"]).unwrap();
    open(&mut fs, 12, OWRITE).unwrap();
    assert_eq!(
        read(&mut fs, 12, 0, 1).unwrap_err(),
        "fid not open for reading"
    );
    // Bad mode bits.
    walk(&mut fs, 0, 13, &["f"]).unwrap();
    assert_eq!(open(&mut fs, 13, 0x80).unwrap_err(), "bad open mode");
    // Directories open for reading only.
    walk(&mut fs, 0, 14, &[]).unwrap();
    assert_eq!(open(&mut fs, 14, OWRITE).unwrap_err(), "is a directory");
    assert_eq!(
        open(&mut fs, 14, OREAD | OTRUNC).unwrap_err(),
        "is a directory"
    );
    open(&mut fs, 14, OREAD).unwrap();
    assert_eq!(
        write(&mut fs, 14, 0, b"x").unwrap_err(),
        "fid not open for writing"
    );
}

#[test]
fn open_with_trunc_empties_the_file_and_bumps_the_version() {
    let mut fs = start();
    put(&mut fs, "f", b"data");
    walk(&mut fs, 0, 1, &["f"]).unwrap();
    let v0 = stat(&mut fs, 1).unwrap().qid.version;
    open(&mut fs, 1, OWRITE | OTRUNC).unwrap();
    let s = stat(&mut fs, 1).unwrap();
    assert_eq!(s.length, 0);
    assert_ne!(s.qid.version, v0);
}

#[test]
fn walk_semantics() {
    let mut fs = start();
    walk(&mut fs, 0, 1, &[]).unwrap();
    create(&mut fs, 1, "d", DMDIR | 0o755, OREAD).unwrap();
    walk(&mut fs, 0, 2, &["d"]).unwrap();
    create(&mut fs, 2, "e", DMDIR | 0o755, OREAD).unwrap();
    put(&mut fs, "top", b"t");
    // Several names at once, and ".." climbs.
    let q = walk(&mut fs, 0, 3, &["d", "e"]).unwrap();
    assert_eq!(q.len(), 2);
    assert!(q.iter().all(Qid::is_dir));
    let q = walk(&mut fs, 3, 4, &["..", "..", "top"]).unwrap();
    assert_eq!(q.len(), 3);
    assert!(!q[2].is_dir());
    // ".." at the root stays at the root.
    let q = walk(&mut fs, 0, 5, &["..", ".."]).unwrap();
    assert_eq!(
        q,
        vec![
            Qid {
                ty: QTDIR,
                version: q[0].version,
                path: 0
            };
            2
        ]
    );
    // newfid == fid moves the fid.
    walk(&mut fs, 0, 6, &[]).unwrap();
    walk(&mut fs, 6, 6, &["d"]).unwrap();
    assert_eq!(stat(&mut fs, 6).unwrap().name, "d");
    // A failure at the first name is an error; later, a short walk that does not set newfid.
    assert_eq!(
        walk(&mut fs, 0, 7, &["nope"]).unwrap_err(),
        "file does not exist"
    );
    let q = walk(&mut fs, 0, 7, &["d", "nope", "x"]).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(stat(&mut fs, 7).unwrap_err(), "unknown fid");
    // Walking into a file fails at the second name.
    let q = walk(&mut fs, 0, 8, &["top", "x"]).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(walk(&mut fs, 4, 9, &["x"]).unwrap_err(), "not a directory");
    // Clone with zero names; fid reuse is refused; open fids cannot walk.
    walk(&mut fs, 0, 10, &[]).unwrap();
    assert_eq!(walk(&mut fs, 0, 10, &[]).unwrap_err(), "fid in use");
    open(&mut fs, 10, OREAD).unwrap();
    assert_eq!(
        walk(&mut fs, 10, 11, &[]).unwrap_err(),
        "cannot walk an open fid"
    );
    assert_eq!(walk(&mut fs, 99, 12, &[]).unwrap_err(), "unknown fid");
}

#[test]
fn search_permission_is_needed_to_walk_through_a_directory() {
    let mut fs = start();
    walk(&mut fs, 0, 1, &[]).unwrap();
    create(&mut fs, 1, "private", DMDIR | 0o700, OREAD).unwrap();
    walk(&mut fs, 0, 2, &["private"]).unwrap();
    create(&mut fs, 2, "x", 0o600, OWRITE).unwrap();
    attach(&mut fs, 10, "rob").unwrap();
    assert_eq!(walk(&mut fs, 10, 11, &["private", "x"]).unwrap().len(), 1);
    assert_eq!(
        walk(&mut fs, 10, 12, &["private", "x"]).unwrap().len(),
        1,
        "private itself is reachable"
    );
    walk(&mut fs, 10, 13, &["private"]).unwrap();
    assert_eq!(
        walk(&mut fs, 13, 14, &["x"]).unwrap_err(),
        "permission denied"
    );
    assert_eq!(open(&mut fs, 13, OREAD).unwrap_err(), "permission denied");
}

#[test]
fn create_rules() {
    let mut fs = start();
    walk(&mut fs, 0, 1, &[]).unwrap();
    create(&mut fs, 1, "a", 0o644, OWRITE).unwrap();
    // fid 1 now is the new open file; make a fresh directory fid.
    walk(&mut fs, 0, 2, &[]).unwrap();
    assert_eq!(
        create(&mut fs, 2, "a", 0o644, OWRITE).unwrap_err(),
        "file exists"
    );
    assert_eq!(
        create(&mut fs, 2, "", 0o644, OWRITE).unwrap_err(),
        "bad character in file name"
    );
    assert_eq!(
        create(&mut fs, 2, ".", 0o644, OWRITE).unwrap_err(),
        "bad character in file name"
    );
    assert_eq!(
        create(&mut fs, 2, "..", 0o644, OWRITE).unwrap_err(),
        "bad character in file name"
    );
    assert_eq!(
        create(&mut fs, 2, "a/b", 0o644, OWRITE).unwrap_err(),
        "bad character in file name"
    );
    assert_eq!(
        create(&mut fs, 2, &"n".repeat(NAME_MAX + 1), 0o644, OWRITE).unwrap_err(),
        "file name too long"
    );
    assert!(create(&mut fs, 2, &"n".repeat(NAME_MAX), 0o644, OWRITE).is_ok());
    walk(&mut fs, 0, 3, &[]).unwrap();
    assert_eq!(
        create(&mut fs, 3, "d", DMDIR | 0o755, OWRITE).unwrap_err(),
        "is a directory"
    );
    assert_eq!(
        create(&mut fs, 3, "d", 0o644 | 0x0400_0000, OWRITE).unwrap_err(),
        "unsupported file type"
    );
    // Create under an open fid and under a file.
    assert_eq!(
        create(&mut fs, 1, "b", 0o644, OWRITE).unwrap_err(),
        "fid already open"
    );
    walk(&mut fs, 0, 4, &["a"]).unwrap();
    assert_eq!(
        create(&mut fs, 4, "b", 0o644, OWRITE).unwrap_err(),
        "not a directory"
    );
    // The new file's mode is limited by the directory's.
    walk(&mut fs, 0, 5, &[]).unwrap();
    create(&mut fs, 5, "d", DMDIR | 0o755, OREAD).unwrap();
    walk(&mut fs, 0, 6, &["d"]).unwrap();
    wstat(&mut fs, 6, |s| s.mode = 0o500 | DMDIR).unwrap();
    assert_eq!(
        create(&mut fs, 6, "x", 0o644, OWRITE).unwrap_err(),
        "permission denied"
    );
    attach(&mut fs, 20, "rob").unwrap();
    walk(&mut fs, 20, 21, &["d"]).unwrap();
    assert_eq!(
        create(&mut fs, 21, "x", 0o644, OWRITE).unwrap_err(),
        "permission denied"
    );
}

#[test]
fn the_node_table_fills_and_frees() {
    let mut fs = start();
    for i in 1..8 {
        walk(&mut fs, 0, 1, &[]).unwrap();
        create(&mut fs, 1, &format!("f{i}"), 0o644, OWRITE).unwrap();
        clunk(&mut fs, 1).unwrap();
    }
    walk(&mut fs, 0, 1, &[]).unwrap();
    assert_eq!(
        create(&mut fs, 1, "extra", 0o644, OWRITE).unwrap_err(),
        "out of nodes"
    );
    walk(&mut fs, 0, 2, &["f3"]).unwrap();
    remove(&mut fs, 2).unwrap();
    assert!(create(&mut fs, 1, "extra", 0o644, OWRITE).is_ok());
}

#[test]
fn the_fid_table_fills() {
    let mut fs = start();
    for i in 1..MAX_FIDS as u32 {
        walk(&mut fs, 0, i, &[]).unwrap();
    }
    assert_eq!(walk(&mut fs, 0, 1000, &[]).unwrap_err(), "too many fids");
    clunk(&mut fs, 5).unwrap();
    walk(&mut fs, 0, 1000, &[]).unwrap();
}

#[test]
fn directory_reads_list_whole_entries_and_check_offsets() {
    let mut fs = start();
    for n in ["alpha", "beta", "gamma"] {
        put(&mut fs, n, n.as_bytes());
    }
    assert_eq!(ls(&mut fs, &[]), ["alpha", "beta", "gamma"]);
    walk(&mut fs, 0, 1, &[]).unwrap();
    open(&mut fs, 1, OREAD).unwrap();
    // An offset in the middle of an entry is refused; so is a count too small for one entry.
    assert_eq!(
        read(&mut fs, 1, 3, 500).unwrap_err(),
        "bad offset in directory read"
    );
    assert_eq!(read(&mut fs, 1, 0, 10).unwrap_err(), "read count too small");
    assert_eq!(read(&mut fs, 1, 0, 0).unwrap(), b"");
    // A big offset past the end reads nothing; an offset that is not a boundary is refused even then.
    let all = read(&mut fs, 1, 0, 1000).unwrap();
    assert_eq!(read(&mut fs, 1, all.len() as u64, 100).unwrap(), b"");
    assert_eq!(
        read(&mut fs, 1, all.len() as u64 + 1, 100).unwrap_err(),
        "bad offset in directory read"
    );
    // Subdirectory listing.
    walk(&mut fs, 0, 2, &[]).unwrap();
    create(&mut fs, 2, "sub", DMDIR | 0o755, OREAD).unwrap();
    walk(&mut fs, 0, 3, &["sub"]).unwrap();
    create(&mut fs, 3, "inner", 0o644, OWRITE).unwrap();
    assert_eq!(ls(&mut fs, &["sub"]), ["inner"]);
    assert_eq!(ls(&mut fs, &[]).len(), 4);
}

#[test]
fn remove_rules_and_stale_fids() {
    let mut fs = start();
    put(&mut fs, "f", b"x");
    walk(&mut fs, 0, 1, &["f"]).unwrap();
    walk(&mut fs, 0, 2, &["f"]).unwrap(); // a second fid on the same file
    remove(&mut fs, 1).unwrap();
    assert_eq!(
        stat(&mut fs, 1).unwrap_err(),
        "unknown fid",
        "remove clunks the fid"
    );
    assert_eq!(stat(&mut fs, 2).unwrap_err(), "file removed");
    assert_eq!(
        walk(&mut fs, 0, 3, &["f"]).unwrap_err(),
        "file does not exist"
    );
    // The slot is reused by a different file; the stale fid must not see it.
    put(&mut fs, "g", b"other");
    assert_eq!(stat(&mut fs, 2).unwrap_err(), "file removed");
    assert_eq!(open(&mut fs, 2, OREAD).unwrap_err(), "file removed");
    // Non-empty directories and the root cannot be removed.
    walk(&mut fs, 0, 4, &[]).unwrap();
    create(&mut fs, 4, "d", DMDIR | 0o755, OREAD).unwrap();
    walk(&mut fs, 0, 5, &["d"]).unwrap();
    create(&mut fs, 5, "in", 0o644, OWRITE).unwrap();
    walk(&mut fs, 0, 6, &["d"]).unwrap();
    assert_eq!(remove(&mut fs, 6).unwrap_err(), "directory not empty");
    assert_eq!(
        stat(&mut fs, 6).unwrap_err(),
        "unknown fid",
        "even a failed remove clunks"
    );
    walk(&mut fs, 0, 7, &[]).unwrap();
    assert_eq!(remove(&mut fs, 7).unwrap_err(), "permission denied");
    // Removal needs write permission on the parent.
    walk(&mut fs, 0, 8, &["d"]).unwrap();
    wstat(&mut fs, 8, |s| s.mode = 0o555 | DMDIR).unwrap();
    attach(&mut fs, 20, "rob").unwrap();
    walk(&mut fs, 20, 21, &["d", "in"]).unwrap();
    assert_eq!(remove(&mut fs, 21).unwrap_err(), "permission denied");
}

#[test]
fn remove_on_close() {
    let mut fs = start();
    walk(&mut fs, 0, 1, &[]).unwrap();
    create(&mut fs, 1, "tmp", 0o644, ORDWR | ORCLOSE).unwrap();
    write(&mut fs, 1, 0, b"x").unwrap();
    assert_eq!(ls(&mut fs, &[]), ["tmp"]);
    clunk(&mut fs, 1).unwrap();
    assert!(ls(&mut fs, &[]).is_empty());
    // Opening an existing file with ORCLOSE needs write permission on its directory.
    put(&mut fs, "f", b"");
    attach(&mut fs, 10, "rob").unwrap();
    walk(&mut fs, 10, 11, &["f"]).unwrap();
    // The root belongs to "none", so only that user may change its mode.
    attach(&mut fs, 13, "none").unwrap();
    wstat(&mut fs, 13, |s| s.mode = 0o755 | DMDIR).unwrap();
    assert_eq!(
        open(&mut fs, 11, OREAD | ORCLOSE).unwrap_err(),
        "permission denied"
    );
}

#[test]
fn wstat_renames_changes_modes_and_refuses_the_rest() {
    let mut fs = start();
    put(&mut fs, "a", b"123456");
    put(&mut fs, "b", b"");
    walk(&mut fs, 0, 1, &["a"]).unwrap();
    wstat(&mut fs, 1, |s| s.name = "renamed").unwrap();
    assert_eq!(stat(&mut fs, 1).unwrap().name, "renamed");
    assert_eq!(
        walk(&mut fs, 0, 2, &["a"]).unwrap_err(),
        "file does not exist"
    );
    assert_eq!(
        wstat(&mut fs, 1, |s| s.name = "b").unwrap_err(),
        "file exists"
    );
    assert_eq!(
        wstat(&mut fs, 1, |s| s.name = "x/y").unwrap_err(),
        "bad character in file name"
    );
    assert_eq!(
        wstat(&mut fs, 1, |s| s.name = "..").unwrap_err(),
        "bad character in file name"
    );
    wstat(&mut fs, 1, |s| s.name = "renamed").unwrap(); // to itself
    wstat(&mut fs, 1, |s| s.mode = 0o600).unwrap();
    assert_eq!(stat(&mut fs, 1).unwrap().mode, 0o600);
    assert_eq!(
        wstat(&mut fs, 1, |s| s.mode = 0o600 | DMDIR).unwrap_err(),
        "cannot change the directory bit"
    );
    assert_eq!(
        wstat(&mut fs, 1, |s| s.length = 65).unwrap_err(),
        "file too big"
    );
    wstat(&mut fs, 1, |s| s.length = 3).unwrap();
    assert_eq!(stat(&mut fs, 1).unwrap().length, 3);
    assert_eq!(
        wstat(&mut fs, 1, |s| s.uid = "rob").unwrap_err(),
        "wstat cannot change owner"
    );
    assert_eq!(
        wstat(&mut fs, 1, |s| s.dev = 3).unwrap_err(),
        "wstat cannot change type, dev or qid"
    );
    wstat(&mut fs, 1, |_| {}).unwrap(); // everything "don't touch": allowed
                                        // A refused wstat changes nothing, not even the fields that were fine.
    let before = stat(&mut fs, 1).unwrap();
    assert!(wstat(&mut fs, 1, |s| {
        s.mode = 0o777;
        s.length = 1000;
    })
    .is_err());
    assert_eq!(stat(&mut fs, 1).unwrap(), before);
    // Directory length and the root.
    walk(&mut fs, 0, 2, &[]).unwrap();
    assert_eq!(
        wstat(&mut fs, 2, |s| s.length = 1).unwrap_err(),
        "cannot set the length of a directory"
    );
    assert_eq!(
        wstat(&mut fs, 2, |s| s.name = "r").unwrap_err(),
        "cannot rename the root"
    );
    // Non-owners cannot change the mode.
    attach(&mut fs, 10, "rob").unwrap();
    walk(&mut fs, 10, 11, &["renamed"]).unwrap();
    assert_eq!(
        wstat(&mut fs, 11, |s| s.mode = 0o666).unwrap_err(),
        "permission denied"
    );
}

#[test]
fn stat_of_the_root_and_of_directories() {
    let mut fs = start();
    walk(&mut fs, 0, 1, &[]).unwrap();
    let s = stat(&mut fs, 1).unwrap();
    assert_eq!(s.name, "/");
    assert_eq!(s.mode, DMDIR | 0o777);
    assert_eq!(s.uid, "none");
    assert!(s.qid.is_dir());
}

#[test]
fn qid_paths_are_unique_and_versions_change_on_writes() {
    let mut fs = start();
    put(&mut fs, "a", b"1");
    put(&mut fs, "b", b"2");
    walk(&mut fs, 0, 1, &["a"]).unwrap();
    walk(&mut fs, 0, 2, &["b"]).unwrap();
    let (a, b) = (stat(&mut fs, 1).unwrap().qid, stat(&mut fs, 2).unwrap().qid);
    assert_ne!(a.path, b.path);
    open(&mut fs, 1, OWRITE).unwrap();
    write(&mut fs, 1, 0, b"x").unwrap();
    assert_ne!(stat(&mut fs, 1).unwrap().qid.version, a.version);
}

#[test]
fn flush_and_non_requests() {
    let mut fs = start();
    let r = rpc(&mut fs, Msg::Tflush { oldtag: 3 }).unwrap();
    assert_eq!(reply(&r).msg, Msg::Rflush);
    assert_eq!(rpc(&mut fs, Msg::Rclunk).unwrap_err(), "not a request");
    assert_eq!(
        rpc(&mut fs, Msg::Rread { data: b"" }).unwrap_err(),
        "not a request"
    );
}

#[test]
fn unknown_fids_are_errors_for_every_message() {
    let mut fs = start();
    assert_eq!(open(&mut fs, 77, OREAD).unwrap_err(), "unknown fid");
    assert_eq!(
        create(&mut fs, 77, "x", 0o644, OREAD).unwrap_err(),
        "unknown fid"
    );
    assert_eq!(read(&mut fs, 77, 0, 1).unwrap_err(), "unknown fid");
    assert_eq!(write(&mut fs, 77, 0, b"x").unwrap_err(), "unknown fid");
    assert_eq!(clunk(&mut fs, 77).unwrap_err(), "unknown fid");
    assert_eq!(remove(&mut fs, 77).unwrap_err(), "unknown fid");
    assert_eq!(stat(&mut fs, 77).unwrap_err(), "unknown fid");
    assert_eq!(wstat(&mut fs, 77, |_| {}).unwrap_err(), "unknown fid");
}

#[test]
fn malformed_requests_get_an_rerror_with_the_right_tag() {
    let mut fs = start();
    let mut resp = [0u8; 128];
    // Garbage with a plausible header: tag 0x1234, type 200.
    let req = [7u8, 0, 0, 0, 200, 0x34, 0x12];
    let n = fs.handle(&req, &mut resp);
    let f = Fcall::decode(&resp[..n]).unwrap();
    assert_eq!(f.tag, 0x1234);
    assert_eq!(
        f.msg,
        Msg::Rerror {
            ename: "unknown message type"
        }
    );
    // Too short even for a header: tag is NOTAG.
    let n = fs.handle(&[1, 2, 3], &mut resp);
    assert_eq!(Fcall::decode(&resp[..n]).unwrap().tag, NOTAG);
    // A reply buffer that cannot hold an error gives length 0 and no panic.
    assert_eq!(fs.handle(&[1, 2, 3], &mut resp[..5]), 0);
    // A read with a reply buffer too small.
    put(&mut fs, "f", b"data");
    walk(&mut fs, 0, 1, &["f"]).unwrap();
    open(&mut fs, 1, OREAD).unwrap();
    let mut req = [0u8; 64];
    let n = Fcall {
        tag: 3,
        msg: Msg::Tread {
            fid: 1,
            offset: 0,
            count: 100,
        },
    }
    .encode(&mut req)
    .unwrap();
    for room in 0..30 {
        let mut small = vec![0u8; room];
        let m = fs.handle(&req[..n], &mut small);
        if m > 0 {
            let f = Fcall::decode(&small[..m]).unwrap();
            assert_eq!(f.tag, 3);
        }
    }
}

#[test]
fn a_read_never_returns_more_than_asked_or_than_iounit() {
    let mut fs = Fs::new();
    rpc(
        &mut fs,
        Msg::Tversion {
            msize: 128,
            version: "9P2000",
        },
    )
    .unwrap();
    attach(&mut fs, 0, "g").unwrap();
    walk(&mut fs, 0, 1, &[]).unwrap();
    create(&mut fs, 1, "f", 0o644, ORDWR).unwrap();
    write(&mut fs, 1, 0, &[7u8; 60]).unwrap();
    let d = read(&mut fs, 1, 0, 60).unwrap();
    assert_eq!(d.len(), 60.min((128 - IOHDRSZ) as usize));
    assert_eq!(read(&mut fs, 1, 0, 10).unwrap().len(), 10);
    // A request longer than msize is refused.
    let big = [1u8; 200];
    assert_eq!(write(&mut fs, 1, 0, &big).unwrap_err(), "message too long");
}

#[test]
fn random_message_streams_never_panic_and_keep_the_tables_sane() {
    let mut x: u64 = 0xDEAD_BEEF_CAFE_F00D;
    let mut rnd = |m: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % m
    };
    let mut fs = start();
    let names = ["a", "b", "c", "..", "d"];
    let mut resp = [0u8; 1024];
    for _ in 0..40_000 {
        let fid = rnd(6) as u32;
        let newfid = rnd(6) as u32;
        let n1 = names[rnd(5) as usize];
        let n2 = names[rnd(5) as usize];
        let nl = [n1, n2];
        let data = [rnd(256) as u8; 9];
        let st = {
            let mut s = Stat::dont_touch();
            if rnd(2) == 0 {
                s.name = n1;
            }
            if rnd(3) == 0 {
                s.length = rnd(100);
            }
            if rnd(3) == 0 {
                s.mode = rnd(0o1000) as u32;
            }
            s
        };
        let msg = match rnd(12) {
            0 => Msg::Twalk {
                fid,
                newfid,
                names: Names::List(&nl[..rnd(3) as usize]),
            },
            1 => Msg::Topen {
                fid,
                mode: rnd(0x80) as u8,
            },
            2 => Msg::Tcreate {
                fid,
                name: n1,
                perm: if rnd(2) == 0 { DMDIR | 0o755 } else { 0o644 },
                mode: rnd(3) as u8,
            },
            3 => Msg::Tread {
                fid,
                offset: rnd(80),
                count: rnd(300) as u32,
            },
            4 => Msg::Twrite {
                fid,
                offset: rnd(80),
                data: &data[..rnd(10) as usize],
            },
            5 => Msg::Tclunk { fid },
            6 => Msg::Tremove { fid },
            7 => Msg::Tstat { fid },
            8 => Msg::Twstat { fid, stat: st },
            9 => Msg::Tattach {
                fid: newfid,
                afid: NOFID,
                uname: if rnd(2) == 0 { "glenda" } else { "rob" },
                aname: "",
            },
            10 => Msg::Tflush { oldtag: 1 },
            _ => Msg::Twalk {
                fid,
                newfid: fid,
                names: Names::List(&nl[..1]),
            },
        };
        let mut req = [0u8; 256];
        let n = Fcall { tag: 1, msg }.encode(&mut req).unwrap();
        let m = fs.handle(&req[..n], &mut resp);
        assert!(m >= HEADER);
        let f = Fcall::decode(&resp[..m]).unwrap();
        assert_eq!(f.tag, 1);
        // Invariants: every used fid names a used node or one that was removed (generation differs);
        // every used node's parent is a used directory.
        for fi in fs.fids.iter().filter(|f| f.used) {
            assert!((fi.node as usize) < 8);
        }
        for i in 1..8 {
            let n = &fs.nodes[i];
            if n.used {
                let p = &fs.nodes[n.parent as usize];
                assert!(p.used && p.dir, "orphan node {i}");
                assert!(n.len <= 64);
                assert!(n.name_len > 0);
            }
        }
        let mut ids: Vec<u32> = fs.fids.iter().filter(|f| f.used).map(|f| f.id).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "duplicate fid");
    }
}

#[test]
fn random_bytes_never_panic_the_server() {
    let mut x: u64 = 77;
    let mut fs = start();
    let mut resp = [0u8; 300];
    for round in 0..30_000 {
        let mut buf = [0u8; 96];
        let len = {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 97) as usize
        };
        for b in buf.iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        if round % 2 == 0 && len >= HEADER {
            buf[..4].copy_from_slice(&(len as u32).to_le_bytes());
            buf[4] = 100 + ((x >> 8) % 28) as u8;
        }
        let m = fs.handle(&buf[..len], &mut resp);
        assert!(m == 0 || m >= HEADER);
    }
}
