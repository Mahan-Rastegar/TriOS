// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn t(channel: u32, node: u64) -> Target {
    Target { channel, node }
}

/// A fake set of servers: a list of edges `(parent, name) -> child`, and a log of every walk.
struct Fake {
    edges: Vec<(Target, &'static str, Target)>,
    log: Vec<(Target, String)>,
    broken: Option<u32>,
}

impl Fake {
    fn new(edges: &[(Target, &'static str, Target)]) -> Fake {
        Fake {
            edges: edges.to_vec(),
            log: vec![],
            broken: None,
        }
    }
}

impl Walker for Fake {
    fn walk(&mut self, from: Target, name: &str) -> Result<Target, Error> {
        self.log.push((from, name.to_string()));
        if self.broken == Some(from.channel) {
            return Err(Error::Walk);
        }
        self.edges
            .iter()
            .find(|(p, n, _)| *p == from && *n == name)
            .map(|e| e.2)
            .ok_or(Error::NotFound)
    }
}

// Server 1: the root file system. Server 2: /tmp. Server 3: a second `bin`.
const ROOT1: Target = Target {
    channel: 1,
    node: 0,
};
const BIN1: Target = Target {
    channel: 1,
    node: 1,
};
const LS1: Target = Target {
    channel: 1,
    node: 2,
};
const TMP1: Target = Target {
    channel: 1,
    node: 3,
};
const ROOT2: Target = Target {
    channel: 2,
    node: 0,
};
const X2: Target = Target {
    channel: 2,
    node: 1,
};
const ROOT3: Target = Target {
    channel: 3,
    node: 0,
};
const LS3: Target = Target {
    channel: 3,
    node: 1,
};
const GREP3: Target = Target {
    channel: 3,
    node: 2,
};

fn world() -> Fake {
    Fake::new(&[
        (ROOT1, "bin", BIN1),
        (BIN1, "ls", LS1),
        (ROOT1, "tmp", TMP1),
        (ROOT2, "x", X2),
        (ROOT3, "ls", LS3),
        (ROOT3, "grep", GREP3),
    ])
}

fn ns_with_root() -> Namespace {
    let mut ns = Namespace::new();
    ns.mount("/", ROOT1, Order::Replace, false).unwrap();
    ns
}

#[test]
fn paths_are_cleaned_lexically_and_cannot_escape_the_root() {
    let cases = [
        ("/", "/"),
        ("//", "/"),
        ("/a/b", "/a/b"),
        ("/a//b/", "/a/b"),
        ("/a/./b", "/a/b"),
        ("/a/b/..", "/a"),
        ("/a/b/../../..", "/"),
        ("/../../x", "/x"),
        ("/a/../b", "/b"),
        ("/..", "/"),
    ];
    for (i, want) in cases {
        assert_eq!(Path::parse(i).unwrap().as_str(), want, "{i}");
    }
    assert_eq!(Path::parse("a/b").unwrap_err(), Error::NotAbsolute);
    assert_eq!(Path::parse("").unwrap_err(), Error::NotAbsolute);
    assert_eq!(Path::parse("/a\0b").unwrap_err(), Error::BadName);
    let long = format!("/{}", "x".repeat(MAX_PATH));
    assert_eq!(Path::parse(&long).unwrap_err(), Error::TooLong);
    let exact = format!("/{}", "x".repeat(MAX_PATH - 1));
    assert!(Path::parse(&exact).is_ok());
    assert!(Path::parse("/a/b").unwrap().elements().eq(["a", "b"]));
    assert!(Path::parse("/").unwrap().is_root());
}

#[test]
fn parsing_random_strings_never_panics_and_always_gives_a_clean_path() {
    let mut x: u64 = 88172645463325252;
    let alphabet = ["/", ".", "..", "a", "bb", "ccc", "/./", "//"];
    for _ in 0..20_000 {
        let mut s = String::from("/");
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let n = x % 12;
        for k in 0..n {
            s.push_str(alphabet[((x >> (k * 3)) % 8) as usize]);
        }
        if let Ok(p) = Path::parse(&s) {
            let c = p.as_str();
            assert!(c.starts_with('/'));
            assert!(c == "/" || !c.ends_with('/'));
            assert!(!c.contains("//"));
            assert!(p.elements().all(|e| e != "." && e != ".." && !e.is_empty()));
        }
    }
}

#[test]
fn no_root_means_no_resolution() {
    let ns = Namespace::new();
    assert_eq!(ns.resolve("/", &mut world()).unwrap_err(), Error::NoRoot);
}

#[test]
fn plain_walk_through_one_server() {
    let ns = ns_with_root();
    let mut w = world();
    assert_eq!(ns.resolve("/", &mut w).unwrap().first(), Some(ROOT1));
    assert_eq!(ns.resolve("/bin/ls", &mut w).unwrap().first(), Some(LS1));
    assert_eq!(
        ns.resolve("//bin/./ls/", &mut w).unwrap().first(),
        Some(LS1)
    );
    assert_eq!(
        ns.resolve("/bin/nope", &mut w).unwrap_err(),
        Error::NotFound
    );
    assert_eq!(
        ns.resolve("/bin/ls/..", &mut w).unwrap().first(),
        Some(BIN1)
    );
}

#[test]
fn a_mount_hides_what_is_under_it_and_the_walker_is_not_asked_about_it() {
    let mut ns = ns_with_root();
    ns.mount("/tmp", ROOT2, Order::Replace, false).unwrap();
    let mut w = world();
    assert_eq!(ns.resolve("/tmp", &mut w).unwrap().first(), Some(ROOT2));
    assert_eq!(ns.resolve("/tmp/x", &mut w).unwrap().first(), Some(X2));
    // Walking to /tmp asked the root server for "tmp" (it must, to know whether something is under it)
    // but nothing was ever walked inside TMP1.
    assert!(w.log.iter().all(|(from, _)| *from != TMP1));
}

#[test]
fn mounting_where_the_server_has_no_such_directory_still_works() {
    let mut ns = ns_with_root();
    ns.mount("/srv", ROOT2, Order::Replace, false).unwrap();
    let mut w = world();
    assert_eq!(ns.resolve("/srv/x", &mut w).unwrap().first(), Some(X2));
    // But a path that no mount covers and no server has is not found.
    assert_eq!(ns.resolve("/other", &mut w).unwrap_err(), Error::NotFound);
}

#[test]
fn union_before_and_after_decide_who_wins() {
    let mut w = world();
    // /bin = server 3's root BEFORE the underlying /bin.
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    let u = ns.resolve("/bin", &mut w).unwrap();
    assert_eq!(
        u.entries().iter().map(|e| e.target).collect::<Vec<_>>(),
        vec![ROOT3, BIN1]
    );
    assert!(u.is_union());
    assert_eq!(
        ns.resolve("/bin/ls", &mut w).unwrap().first(),
        Some(LS3),
        "before wins"
    );
    assert_eq!(
        ns.resolve("/bin/grep", &mut w).unwrap().first(),
        Some(GREP3)
    );
    // AFTER: the underlying wins for names in both.
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT3, Order::After, false).unwrap();
    assert_eq!(
        ns.resolve("/bin/ls", &mut w).unwrap().first(),
        Some(LS1),
        "after loses"
    );
    assert_eq!(
        ns.resolve("/bin/grep", &mut w).unwrap().first(),
        Some(GREP3)
    );
    // REPLACE: only the new one.
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT3, Order::Replace, false).unwrap();
    let u = ns.resolve("/bin", &mut w).unwrap();
    assert_eq!(u.entries().len(), 1);
    assert_eq!(ns.resolve("/bin/ls", &mut w).unwrap().first(), Some(LS3));
}

#[test]
fn several_mounts_stack_in_order() {
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT2, Order::Before, false).unwrap();
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    ns.mount("/bin", t(9, 9), Order::After, false).unwrap();
    let (_, items) = ns.point(1).unwrap();
    let ch: Vec<_> = items
        .iter()
        .map(|i| match i {
            Item::Underlying => 0,
            Item::Mounted { target, .. } => target.channel,
        })
        .collect();
    assert_eq!(ch, vec![3, 2, 0, 9]);
}

#[test]
fn a_directory_that_exists_only_in_the_later_entry_is_still_found() {
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    let mut w = world();
    // "grep" is only in server 3; "ls" is in both; the underlying never answers for "grep".
    assert_eq!(
        ns.resolve("/bin/grep", &mut w).unwrap().first(),
        Some(GREP3)
    );
}

#[test]
fn create_flag_picks_where_new_files_go() {
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    ns.mount("/bin", ROOT2, Order::After, true).unwrap();
    let u = ns.resolve("/bin", &mut world()).unwrap();
    assert_eq!(u.create_target(), Some(ROOT2));
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    let u = ns.resolve("/bin", &mut world()).unwrap();
    assert_eq!(u.create_target(), Some(ROOT3), "no flag: the first entry");
}

#[test]
fn bind_copies_what_a_path_names_to_another_path() {
    let mut ns = ns_with_root();
    let mut w = world();
    ns.bind("/bin", "/tmp", Order::Replace, false, &mut w)
        .unwrap();
    assert_eq!(ns.resolve("/tmp/ls", &mut w).unwrap().first(), Some(LS1));
    // Binding a union binds all of it.
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    ns.bind("/bin", "/other", Order::Replace, false, &mut w)
        .unwrap();
    let u = ns.resolve("/other", &mut w).unwrap();
    assert_eq!(u.entries().len(), 2);
    // Binding something that does not exist fails and changes nothing.
    let before = ns.len();
    assert_eq!(
        ns.bind("/nope", "/z", Order::Replace, false, &mut w)
            .unwrap_err(),
        Error::NotFound
    );
    assert_eq!(ns.len(), before);
}

#[test]
fn unmount_brings_back_what_was_underneath() {
    let mut ns = ns_with_root();
    let mut w = world();
    ns.mount("/bin", ROOT3, Order::Replace, false).unwrap();
    assert_eq!(ns.resolve("/bin/ls", &mut w).unwrap().first(), Some(LS3));
    ns.unmount("/bin", None).unwrap();
    assert_eq!(ns.resolve("/bin/ls", &mut w).unwrap().first(), Some(LS1));
    assert_eq!(ns.len(), 1, "the empty mount point is gone");
    assert_eq!(ns.unmount("/bin", None).unwrap_err(), Error::NotMounted);
    // Unmounting one of two leaves the other.
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    ns.mount("/bin", ROOT2, Order::Before, false).unwrap();
    ns.unmount("/bin", Some(ROOT3)).unwrap();
    let u = ns.resolve("/bin", &mut w).unwrap();
    assert_eq!(
        u.entries().iter().map(|e| e.target).collect::<Vec<_>>(),
        vec![ROOT2, BIN1]
    );
    assert_eq!(
        ns.unmount("/bin", Some(t(7, 7))).unwrap_err(),
        Error::NotMounted
    );
}

#[test]
fn a_clone_is_independent_of_the_original() {
    let mut parent = ns_with_root();
    parent.mount("/tmp", ROOT2, Order::Replace, false).unwrap();
    let mut child = parent.clone();
    child.mount("/bin", ROOT3, Order::Replace, false).unwrap();
    child.unmount("/tmp", None).unwrap();
    let mut w = world();
    assert_eq!(parent.resolve("/tmp/x", &mut w).unwrap().first(), Some(X2));
    assert_eq!(
        parent.resolve("/bin/ls", &mut w).unwrap().first(),
        Some(LS1)
    );
    assert_eq!(child.resolve("/bin/ls", &mut w).unwrap().first(), Some(LS3));
    assert_eq!(
        child.resolve("/tmp/x", &mut w).unwrap_err(),
        Error::NotFound
    );
}

#[test]
fn full_tables_are_errors_and_leave_the_namespace_usable() {
    let mut ns = ns_with_root();
    for i in 1..MAX_POINTS - 1 {
        ns.mount(&format!("/m{i}"), ROOT2, Order::Replace, false)
            .unwrap();
    }
    for i in 1..MAX_UNION {
        ns.mount("/u", t(5, i as u64), Order::After, false).unwrap();
    }
    // The point has Underlying plus 7 mounts = 8: full.
    assert_eq!(
        ns.mount("/u", t(6, 0), Order::After, false).unwrap_err(),
        Error::UnionFull
    );
    assert_eq!(
        ns.mount("/u", t(6, 0), Order::Before, false).unwrap_err(),
        Error::UnionFull
    );
    assert_eq!(ns.point(MAX_POINTS - 1).unwrap().1.len(), MAX_UNION);
    assert_eq!(
        ns.mount("/one-too-many", ROOT2, Order::Replace, false)
            .unwrap_err(),
        Error::TableFull
    );
    assert_eq!(ns.len(), MAX_POINTS);
    assert!(ns.resolve("/m1", &mut world()).is_ok());
}

#[test]
fn a_failed_add_does_not_leave_an_empty_mount_point() {
    let mut ns = ns_with_root();
    ns.mount("/x", t(1, 1), Order::After, false).unwrap();
    let n = ns.len();
    // A new point whose add fails would be removed; here the failure is union overflow on an existing one.
    for i in 0..10 {
        let _ = ns.mount("/x", t(2, i), Order::After, false);
    }
    assert_eq!(ns.len(), n);
}

#[test]
fn walker_failures_are_passed_up_not_mistaken_for_not_found() {
    let ns = ns_with_root();
    let mut w = world();
    w.broken = Some(1);
    assert_eq!(ns.resolve("/bin", &mut w).unwrap_err(), Error::Walk);
    // In a union, a dead first server is an error, not a silent fall-through to the second.
    let mut ns = ns_with_root();
    ns.mount("/bin", ROOT3, Order::Before, false).unwrap();
    let mut w = world();
    w.broken = Some(3);
    assert_eq!(ns.resolve("/bin/ls", &mut w).unwrap_err(), Error::Walk);
}

#[test]
fn paths_are_cleaned_before_use_everywhere() {
    let mut ns = ns_with_root();
    ns.mount("//tmp/../srv/./", ROOT2, Order::Replace, false)
        .unwrap();
    assert_eq!(ns.point(1).unwrap().0, "/srv");
    ns.unmount("/srv/", None).unwrap();
    assert_eq!(ns.len(), 1);
    assert_eq!(
        ns.mount("rel", ROOT2, Order::Replace, false).unwrap_err(),
        Error::NotAbsolute
    );
}

#[test]
fn random_operations_never_panic_and_keep_the_tables_consistent() {
    let mut x: u64 = 0x1234_5678_9ABC_DEF1;
    let mut rnd = |m: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % m
    };
    let paths = [
        "/",
        "/a",
        "/a/b",
        "/bin",
        "/tmp",
        "/bin/ls",
        "/zz",
        "/a/../bin",
    ];
    let mut ns = ns_with_root();
    let mut w = world();
    for _ in 0..30_000 {
        let p = paths[rnd(paths.len() as u64) as usize];
        let q = paths[rnd(paths.len() as u64) as usize];
        let order = [Order::Replace, Order::Before, Order::After][rnd(3) as usize];
        let tg = t(rnd(4) as u32 + 1, rnd(3));
        match rnd(5) {
            0 => {
                let _ = ns.mount(p, tg, order, rnd(2) == 0);
            }
            1 => {
                let _ = ns.bind(p, q, order, false, &mut w);
            }
            2 => {
                let _ = ns.unmount(p, if rnd(2) == 0 { None } else { Some(tg) });
            }
            3 => {
                let _ = ns.resolve(p, &mut w);
            }
            _ => {
                let _ = ns.clone();
            }
        }
        assert!(ns.len() <= MAX_POINTS);
        for i in 0..ns.len() {
            let (path, items) = ns.point(i).unwrap();
            assert!(!items.is_empty() && items.len() <= MAX_UNION);
            assert!(
                items.iter().any(|it| matches!(it, Item::Mounted { .. })),
                "a mount point with nothing mounted must have been removed: {path} {items:?}"
            );
            for j in 0..i {
                assert_ne!(ns.point(j).unwrap().0, path, "duplicate mount point");
            }
        }
    }
}
