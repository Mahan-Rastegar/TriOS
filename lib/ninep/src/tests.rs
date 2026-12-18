// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn q(ty: u8, v: u32, p: u64) -> Qid {
    Qid {
        ty,
        version: v,
        path: p,
    }
}

fn stat() -> Stat<'static> {
    Stat {
        typ: 1,
        dev: 2,
        qid: q(QTDIR, 3, 4),
        mode: DMDIR | 0o755,
        atime: 5,
        mtime: 6,
        length: 7,
        name: "name",
        uid: "uid",
        gid: "gid",
        muid: "muid",
    }
}

/// One of every message, built from the given storage.
fn all<'a>(names: &'a [&'a str], qids: &'a [Qid]) -> [Fcall<'a>; 27] {
    let st = stat();
    let m = [
        Msg::Tversion {
            msize: 8192,
            version: "9P2000",
        },
        Msg::Rversion {
            msize: 4096,
            version: "9P2000",
        },
        Msg::Tauth {
            afid: 1,
            uname: "glenda",
            aname: "",
        },
        Msg::Rauth {
            aqid: q(QTAUTH, 0, 9),
        },
        Msg::Tattach {
            fid: 2,
            afid: NOFID,
            uname: "glenda",
            aname: "main",
        },
        Msg::Rattach {
            qid: q(QTDIR, 1, 2),
        },
        Msg::Rerror {
            ename: "no such file",
        },
        Msg::Tflush { oldtag: 77 },
        Msg::Rflush,
        Msg::Twalk {
            fid: 3,
            newfid: 4,
            names: Names::List(names),
        },
        Msg::Rwalk {
            qids: Qids::List(qids),
        },
        Msg::Topen {
            fid: 5,
            mode: ORDWR | OTRUNC,
        },
        Msg::Ropen {
            qid: q(0, 8, 9),
            iounit: 8168,
        },
        Msg::Tcreate {
            fid: 6,
            name: "new",
            perm: 0o644,
            mode: OWRITE,
        },
        Msg::Rcreate {
            qid: q(0, 0, 10),
            iounit: 0,
        },
        Msg::Tread {
            fid: 7,
            offset: 1 << 40,
            count: 512,
        },
        Msg::Rread { data: b"hello" },
        Msg::Twrite {
            fid: 8,
            offset: 3,
            data: b"world!",
        },
        Msg::Rwrite { count: 6 },
        Msg::Tclunk { fid: 9 },
        Msg::Rclunk,
        Msg::Tremove { fid: 10 },
        Msg::Rremove,
        Msg::Tstat { fid: 11 },
        Msg::Rstat { stat: st },
        Msg::Twstat {
            fid: 12,
            stat: Stat::dont_touch(),
        },
        Msg::Rwstat,
    ];
    let mut i = 0;
    m.map(|msg| {
        i += 1;
        Fcall {
            tag: i as u16 * 3,
            msg,
        }
    })
}

fn names() -> [&'static str; 3] {
    ["usr", "glenda", "lib"]
}
fn qids() -> [Qid; 2] {
    [q(QTDIR, 1, 2), q(0, 3, 4)]
}

/// Compare a decoded message with the original, treating `List` and `Wire` forms as equal.
fn same(a: &Fcall, b: &Fcall) -> bool {
    if a.tag != b.tag || a.msg.type_byte() != b.msg.type_byte() {
        return false;
    }
    match (&a.msg, &b.msg) {
        (
            Msg::Twalk {
                fid: f1,
                newfid: n1,
                names: x,
            },
            Msg::Twalk {
                fid: f2,
                newfid: n2,
                names: y,
            },
        ) => f1 == f2 && n1 == n2 && x.iter().eq(y.iter()),
        (Msg::Rwalk { qids: x }, Msg::Rwalk { qids: y }) => {
            x.len() == y.len() && (0..x.len()).all(|i| x.get(i) == y.get(i))
        }
        (x, y) => x == y,
    }
}

#[test]
fn every_message_survives_a_round_trip() {
    let (n, qs) = (names(), qids());
    for fc in all(&n, &qs) {
        let mut buf = [0u8; 256];
        let len = fc.encode(&mut buf).unwrap();
        let back = Fcall::decode(&buf[..len]).unwrap();
        assert!(same(&fc, &back), "{fc:?} != {back:?}");
        // The size field is the length, and re-encoding gives the same bytes.
        assert_eq!(
            u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize,
            len
        );
        let mut again = [0u8; 256];
        let len2 = back.encode(&mut again).unwrap();
        assert_eq!(&buf[..len], &again[..len2]);
    }
}

#[test]
fn known_bytes_tversion() {
    // msize 8192, "9P2000": 7 header bytes + 4 + 2 + 6 = 19.
    let want: [u8; 19] = [
        19, 0, 0, 0, 100, 0xFF, 0xFF, 0x00, 0x20, 0, 0, 6, 0, b'9', b'P', b'2', b'0', b'0', b'0',
    ];
    let f = Fcall {
        tag: NOTAG,
        msg: Msg::Tversion {
            msize: 8192,
            version: "9P2000",
        },
    };
    let mut buf = [0u8; 64];
    let n = f.encode(&mut buf).unwrap();
    assert_eq!(&buf[..n], &want);
    assert_eq!(Fcall::decode(&want).unwrap(), f);
}

#[test]
fn known_bytes_twalk_and_rwalk() {
    let names = ["a", "bc"];
    let f = Fcall {
        tag: 1,
        msg: Msg::Twalk {
            fid: 2,
            newfid: 3,
            names: Names::List(&names),
        },
    };
    let mut buf = [0u8; 64];
    let n = f.encode(&mut buf).unwrap();
    // size 7+4+4+2 + (2+1) + (2+2) = 24
    let want: [u8; 24] = [
        24, 0, 0, 0, 110, 1, 0, 2, 0, 0, 0, 3, 0, 0, 0, 2, 0, 1, 0, b'a', 2, 0, b'b', b'c',
    ];
    assert_eq!(&buf[..n], &want);
}

#[test]
fn known_bytes_rerror_and_qid_layout() {
    let f = Fcall {
        tag: 5,
        msg: Msg::Rattach {
            qid: q(0x80, 0x0403_0201, 0x0807_0605_0403_0201),
        },
    };
    let mut buf = [0u8; 64];
    let n = f.encode(&mut buf).unwrap();
    assert_eq!(n, 7 + 13);
    assert_eq!(
        &buf[7..20],
        &[0x80, 1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8],
        "qid is type, version (LE), path (LE)"
    );
    let n = encode_error(9, "boom", &mut buf).unwrap();
    assert_eq!(
        &buf[..n],
        &[13, 0, 0, 0, 107, 9, 0, 4, 0, b'b', b'o', b'o', b'm']
    );
}

#[test]
fn stat_layout_and_sizes() {
    let s = stat();
    let mut buf = [0u8; 128];
    let n = s.encode(&mut buf).unwrap();
    assert_eq!(n, s.encoded_len());
    assert_eq!(n, 49 + 4 + 3 + 3 + 4);
    assert_eq!(u16::from_le_bytes([buf[0], buf[1]]) as usize, n - 2);
    let (back, used) = Stat::decode(&buf[..n]).unwrap();
    assert_eq!((back, used), (s, n));
    // Rstat: n[2] = stat size + 2, then the stat.
    let f = Fcall {
        tag: 1,
        msg: Msg::Rstat { stat: s },
    };
    let mut m = [0u8; 128];
    let len = f.encode(&mut m).unwrap();
    assert_eq!(len, 7 + 2 + n);
    assert_eq!(u16::from_le_bytes([m[7], m[8]]) as usize, n);
}

#[test]
fn rstat_with_a_wrong_inner_size_is_refused() {
    let f = Fcall {
        tag: 1,
        msg: Msg::Rstat { stat: stat() },
    };
    let mut m = [0u8; 128];
    let len = f.encode(&mut m).unwrap();
    for delta in [1i32, -1, 5, -5] {
        let mut bad = m;
        let n = u16::from_le_bytes([bad[7], bad[8]]) as i32 + delta;
        bad[7..9].copy_from_slice(&(n as u16).to_le_bytes());
        assert!(Fcall::decode(&bad[..len]).is_err(), "delta {delta}");
    }
    // The stat's own size field is wrong.
    let mut bad = m;
    bad[9] = bad[9].wrapping_add(1);
    assert!(Fcall::decode(&bad[..len]).is_err());
}

#[test]
fn every_truncation_and_extension_of_every_message_is_an_error() {
    let (n, qs) = (names(), qids());
    for fc in all(&n, &qs) {
        let mut buf = [0u8; 256];
        let len = fc.encode(&mut buf).unwrap();
        for cut in 0..len {
            assert!(Fcall::decode(&buf[..cut]).is_err(), "{fc:?} cut at {cut}");
        }
        // One extra byte: the size field no longer matches.
        assert_eq!(Fcall::decode(&buf[..len + 1]), Err(Error::Size));
        // Correct the size field to cover the extra byte: now the body has trailing bytes.
        let mut longer = buf;
        longer[..4].copy_from_slice(&((len + 1) as u32).to_le_bytes());
        assert!(
            matches!(
                Fcall::decode(&longer[..len + 1]),
                Err(Error::Trailing) | Err(Error::Size) | Err(Error::Short)
            ) || matches!(fc.msg, Msg::Rread { .. } | Msg::Twrite { .. }),
            "{fc:?}"
        );
    }
}

#[test]
fn cutting_a_message_short_and_fixing_its_size_is_still_an_error() {
    // This is the attack that a size check alone does not stop: a header that agrees with a body that
    // is too short for what the body says.
    let (n, qs) = (names(), qids());
    for fc in all(&n, &qs) {
        let mut buf = [0u8; 256];
        let len = fc.encode(&mut buf).unwrap();
        for cut in HEADER..len {
            let mut short = buf;
            short[..4].copy_from_slice(&(cut as u32).to_le_bytes());
            let r = Fcall::decode(&short[..cut]);
            // A message whose body can legitimately be shorter (for example a shorter read) is allowed
            // to decode; it must then re-encode to exactly the same bytes.
            if let Ok(d) = r {
                let mut again = [0u8; 256];
                let l2 = d.encode(&mut again).unwrap();
                assert_eq!(&again[..l2], &short[..cut]);
            }
        }
    }
}

#[test]
fn no_input_makes_the_decoder_panic() {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for round in 0..20_000 {
        let mut buf = [0u8; 80];
        let len = (next() % 81) as usize;
        for b in buf.iter_mut() {
            *b = next() as u8;
        }
        // Half the time make the size field and the type plausible, so parsing goes deep.
        if round % 2 == 0 && len >= HEADER {
            buf[..4].copy_from_slice(&(len as u32).to_le_bytes());
            buf[4] = 100 + (next() % 28) as u8;
        }
        let _ = Fcall::decode(&buf[..len]);
    }
}

#[test]
fn flipping_any_byte_of_a_valid_message_never_panics() {
    let (n, qs) = (names(), qids());
    for fc in all(&n, &qs) {
        let mut buf = [0u8; 256];
        let len = fc.encode(&mut buf).unwrap();
        for i in 0..len {
            for v in [0u8, 1, 0x7F, 0x80, 0xFF] {
                let mut m = buf;
                m[i] = v;
                let _ = Fcall::decode(&m[..len]);
            }
        }
    }
}

#[test]
fn encoding_into_a_buffer_that_is_too_small_fails_cleanly() {
    let (n, qs) = (names(), qids());
    for fc in all(&n, &qs) {
        let mut big = [0u8; 256];
        let len = fc.encode(&mut big).unwrap();
        for room in 0..len {
            let mut small = [0xEEu8; 256];
            assert_eq!(
                fc.encode(&mut small[..room]),
                Err(Error::TooLong),
                "{fc:?} with room {room}"
            );
            assert!(
                small[room..].iter().all(|&b| b == 0xEE),
                "wrote past the end"
            );
        }
    }
}

#[test]
fn walks_longer_than_sixteen_are_refused_both_ways() {
    let many = ["x"; 17];
    let f = Fcall {
        tag: 1,
        msg: Msg::Twalk {
            fid: 1,
            newfid: 2,
            names: Names::List(&many),
        },
    };
    let mut buf = [0u8; 256];
    assert_eq!(f.encode(&mut buf), Err(Error::TooMany));
    // Sixteen are fine.
    let ok = [&"x"; 16].map(|s| *s);
    let f = Fcall {
        tag: 1,
        msg: Msg::Twalk {
            fid: 1,
            newfid: 2,
            names: Names::List(&ok),
        },
    };
    let n = f.encode(&mut buf).unwrap();
    assert!(Fcall::decode(&buf[..n]).is_ok());
    // A wire walk that claims 17.
    let mut w = [0u8; 64];
    w[..4].copy_from_slice(&(7u32 + 4 + 4 + 2).to_le_bytes());
    w[4] = 110;
    w[15] = 17;
    assert_eq!(Fcall::decode(&w[..17]), Err(Error::TooMany));
}

#[test]
fn bad_utf8_is_refused_and_type_106_is_unknown() {
    let f = Fcall {
        tag: 1,
        msg: Msg::Rerror { ename: "ab" },
    };
    let mut buf = [0u8; 32];
    let n = f.encode(&mut buf).unwrap();
    buf[n - 1] = 0xFF;
    assert_eq!(Fcall::decode(&buf[..n]), Err(Error::Utf8));
    let mut t = [7u8, 0, 0, 0, 106, 0, 0];
    assert_eq!(Fcall::decode(&t), Err(Error::Type(106)));
    t[4] = 99;
    assert_eq!(Fcall::decode(&t), Err(Error::Type(99)));
    t[4] = 128;
    assert_eq!(Fcall::decode(&t), Err(Error::Type(128)));
}

#[test]
fn a_huge_count_cannot_make_the_decoder_read_out_of_bounds() {
    // Rread claiming 4 GiB of data in a 15-byte message.
    let mut m = [0u8; 11];
    m[..4].copy_from_slice(&11u32.to_le_bytes());
    m[4] = 117;
    m[7..11].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Fcall::decode(&m), Err(Error::Short));
    // Rwalk claiming 16 qids with none present.
    let mut w = [0u8; 9];
    w[..4].copy_from_slice(&9u32.to_le_bytes());
    w[4] = 111;
    w[7] = 16;
    assert_eq!(Fcall::decode(&w), Err(Error::Short));
}

#[test]
fn frame_len_cuts_a_stream() {
    let f = Fcall {
        tag: 1,
        msg: Msg::Tclunk { fid: 4 },
    };
    let mut stream = [0u8; 64];
    let a = f.encode(&mut stream).unwrap();
    let b = f.encode(&mut stream[a..]).unwrap();
    assert_eq!(frame_len(&stream), Some(a));
    assert_eq!(frame_len(&stream[a..]), Some(b));
    assert_eq!(frame_len(&stream[..3]), None);
    assert_eq!(frame_len(&[3, 0, 0, 0]), None, "smaller than a header");
}

#[test]
fn encode_error_cuts_long_text_at_a_character_boundary() {
    let mut buf = [0u8; 16];
    let n = encode_error(1, "ééééééééé", &mut buf).unwrap();
    let f = Fcall::decode(&buf[..n]).unwrap();
    match f.msg {
        Msg::Rerror { ename } => assert!(ename.chars().all(|c| c == 'é') && ename.len() <= 7),
        other => panic!("{other:?}"),
    }
    let mut tiny = [0u8; 8];
    assert!(encode_error(1, "x", &mut tiny).is_err() || tiny[4] == 107);
}

#[test]
fn dont_touch_stat_round_trips_and_has_the_all_ones_values() {
    let s = Stat::dont_touch();
    let mut buf = [0u8; 64];
    let n = s.encode(&mut buf).unwrap();
    assert_eq!(n, 49);
    let (back, _) = Stat::decode(&buf[..n]).unwrap();
    assert_eq!(back.length, u64::MAX);
    assert_eq!(back.mode, u32::MAX);
    assert_eq!(back.name, "");
}

#[test]
fn a_stat_whose_size_field_disagrees_with_its_contents_is_refused() {
    let s = stat();
    let mut buf = [0u8; 128];
    let n = s.encode(&mut buf).unwrap();
    // Size claims one byte more than the fields use: the extra byte is inside the stat.
    let mut longer = buf;
    longer[..2].copy_from_slice(&((n - 2 + 1) as u16).to_le_bytes());
    assert_eq!(Stat::decode(&longer[..n + 1]), Err(Error::Size));
    // Size claims fewer bytes than the fields need.
    let mut shorter = buf;
    shorter[..2].copy_from_slice(&((n - 2 - 1) as u16).to_le_bytes());
    assert!(Stat::decode(&shorter[..n]).is_err());
    // Size claims more bytes than the buffer has.
    assert_eq!(Stat::decode(&buf[..n - 1]), Err(Error::Short));
}
