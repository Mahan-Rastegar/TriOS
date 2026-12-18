// SPDX-License-Identifier: GPL-3.0-or-later
//! The whole user-space stack in one process: a namespace (`ns`) walking two RAM file servers (`ramfs`)
//! through encoded 9P messages (`ninep`), the way a process will later do it over kernel IPC. This is the
//! P9.1 to P9.3 exit check: names, mounts, unions and the protocol working together.
use ninep::{Fcall, Msg, Names, Stat, DMDIR, NOFID, ORDWR, OREAD};
use ns::{Error, Namespace, Order, Target, Walker};
use ramfs::Ramfs;

type Fs = Ramfs<16, 128>;

/// A process's view of the world: its connections to servers, and a fid allocator per connection.
struct Net {
    servers: Vec<Fs>,
    next_fid: Vec<u32>,
    /// Count of 9P messages sent, to show what a path lookup costs.
    messages: usize,
}

impl Net {
    fn new(n: usize) -> Net {
        let mut net = Net {
            servers: (0..n).map(|_| Fs::new()).collect(),
            next_fid: vec![1; n],
            messages: 0,
        };
        for c in 0..n {
            net.rpc(
                c as u32,
                Msg::Tversion {
                    msize: 8192,
                    version: "9P2000",
                },
            )
            .unwrap();
        }
        net
    }

    /// One round trip; the reply bytes are decoded again by the caller's match.
    fn rpc(&mut self, channel: u32, msg: Msg) -> Result<Vec<u8>, String> {
        self.messages += 1;
        let mut req = [0u8; 2048];
        let n = Fcall { tag: 1, msg }.encode(&mut req).unwrap();
        let mut resp = vec![0u8; 2048];
        let m = self.servers[channel as usize].handle(&req[..n], &mut resp);
        resp.truncate(m);
        match Fcall::decode(&resp).unwrap().msg {
            Msg::Rerror { ename } => Err(ename.to_string()),
            _ => Ok(resp),
        }
    }

    fn fid(&mut self, channel: u32) -> u32 {
        let f = self.next_fid[channel as usize];
        self.next_fid[channel as usize] += 1;
        f
    }

    /// Attach to a server as `user`; the result is the target for its root.
    fn attach(&mut self, channel: u32, user: &str) -> Target {
        let fid = self.fid(channel);
        self.rpc(
            channel,
            Msg::Tattach {
                fid,
                afid: NOFID,
                uname: user,
                aname: "",
            },
        )
        .unwrap();
        Target {
            channel,
            node: fid as u64,
        }
    }

    fn walk_to(&mut self, from: Target, names: &[&str]) -> Result<Target, String> {
        let newfid = self.fid(from.channel);
        self.rpc(
            from.channel,
            Msg::Twalk {
                fid: from.node as u32,
                newfid,
                names: Names::List(names),
            },
        )
        .and_then(|r| match Fcall::decode(&r).unwrap().msg {
            Msg::Rwalk { qids } if qids.len() == names.len() => Ok(Target {
                channel: from.channel,
                node: newfid as u64,
            }),
            Msg::Rwalk { .. } => Err("file does not exist".to_string()),
            m => panic!("{m:?}"),
        })
    }

    fn open(&mut self, t: Target, mode: u8) -> Result<(), String> {
        self.rpc(
            t.channel,
            Msg::Topen {
                fid: t.node as u32,
                mode,
            },
        )
        .map(|_| ())
    }

    fn create(&mut self, dir: Target, name: &str, perm: u32) -> Result<Target, String> {
        // Create works on the fid it is given, so clone the directory fid first.
        let d = self.walk_to(dir, &[])?;
        self.rpc(
            d.channel,
            Msg::Tcreate {
                fid: d.node as u32,
                name,
                perm,
                mode: if perm & DMDIR != 0 { OREAD } else { ORDWR },
            },
        )?;
        Ok(d)
    }

    fn write(&mut self, t: Target, off: u64, data: &[u8]) {
        self.rpc(
            t.channel,
            Msg::Twrite {
                fid: t.node as u32,
                offset: off,
                data,
            },
        )
        .unwrap();
    }

    fn read_all(&mut self, t: Target) -> Vec<u8> {
        let r = self
            .rpc(
                t.channel,
                Msg::Tread {
                    fid: t.node as u32,
                    offset: 0,
                    count: 4000,
                },
            )
            .unwrap();
        match Fcall::decode(&r).unwrap().msg {
            Msg::Rread { data } => data.to_vec(),
            m => panic!("{m:?}"),
        }
    }

    fn list(&mut self, t: Target) -> Vec<String> {
        let d = self.walk_to(t, &[]).unwrap();
        self.open(d, OREAD).unwrap();
        let data = self.read_all(d);
        let mut names = vec![];
        let mut p = 0;
        while p < data.len() {
            let (s, used) = Stat::decode(&data[p..]).unwrap();
            names.push(s.name.to_string());
            p += used;
        }
        names
    }
}

/// The namespace asks the network to walk one element.
impl Walker for Net {
    fn walk(&mut self, from: Target, name: &str) -> Result<Target, Error> {
        match self.walk_to(from, &[name]) {
            Ok(t) => Ok(t),
            Err(e) if e == "file does not exist" || e == "not a directory" => Err(Error::NotFound),
            Err(_) => Err(Error::Walk),
        }
    }
}

/// Make a file with content in the directory `dir` (a target on some server).
fn put(net: &mut Net, dir: Target, name: &str, data: &[u8]) {
    let f = net.create(dir, name, 0o644).unwrap();
    net.write(f, 0, data);
}

fn mkdir(net: &mut Net, dir: Target, name: &str) -> Target {
    let d = net.create(dir, name, DMDIR | 0o755).unwrap();
    // The fid is now the new directory, opened.
    d
}

#[test]
fn a_process_builds_a_namespace_from_two_servers_and_uses_it() {
    let mut net = Net::new(2);
    let root0 = net.attach(0, "glenda");
    let root1 = net.attach(1, "glenda");

    // Server 0 is the system image: /bin/hello. Server 1 is scratch space: /note.
    let bin = mkdir(&mut net, root0, "bin");
    let _ = bin;
    let bin = net.walk_to(root0, &["bin"]).unwrap();
    put(&mut net, bin, "hello", b"#!hello");
    put(&mut net, root1, "note", b"remember the milk");

    let mut ns = Namespace::new();
    ns.mount("/", root0, Order::Replace, false).unwrap();
    ns.mount("/tmp", root1, Order::Replace, false).unwrap();

    // Resolve, open, read: what a libc `open` and `read` become.
    let hello = ns.resolve("/bin/hello", &mut net).unwrap().first().unwrap();
    net.open(hello, OREAD).unwrap();
    assert_eq!(net.read_all(hello), b"#!hello");
    let note = ns.resolve("/tmp/note", &mut net).unwrap().first().unwrap();
    assert_eq!(note.channel, 1, "/tmp is served by the other server");
    net.open(note, OREAD).unwrap();
    assert_eq!(net.read_all(note), b"remember the milk");

    // A path that does not exist.
    assert_eq!(
        ns.resolve("/tmp/missing", &mut net).unwrap_err(),
        Error::NotFound
    );
    // ".." cannot climb out of /tmp into server 0's files by accident: it goes to "/" of the namespace.
    let up = ns
        .resolve("/tmp/../bin/hello", &mut net)
        .unwrap()
        .first()
        .unwrap();
    assert_eq!(up.channel, 0);
}

#[test]
fn a_union_of_two_servers_and_where_new_files_go() {
    let mut net = Net::new(2);
    let root0 = net.attach(0, "glenda");
    let root1 = net.attach(1, "glenda");
    let b0 = mkdir(&mut net, root0, "bin");
    let _ = b0;
    let bin0 = net.walk_to(root0, &["bin"]).unwrap();
    put(&mut net, bin0, "ls", b"system ls");
    put(&mut net, bin0, "cat", b"system cat");
    // Server 1 has a personal /bin with its own ls and a new tool.
    let _ = mkdir(&mut net, root1, "bin");
    let bin1 = net.walk_to(root1, &["bin"]).unwrap();
    put(&mut net, bin1, "ls", b"my ls");
    put(&mut net, bin1, "mytool", b"mine");

    let mut ns = Namespace::new();
    ns.mount("/", root0, Order::Replace, false).unwrap();
    // bind -b /personal/bin /bin: the personal one is searched first, and new files land there.
    ns.mount("/personal", root1, Order::Replace, false).unwrap();
    ns.bind("/personal/bin", "/bin", Order::Before, true, &mut net)
        .unwrap();

    let ls = ns.resolve("/bin/ls", &mut net).unwrap().first().unwrap();
    net.open(ls, OREAD).unwrap();
    assert_eq!(net.read_all(ls), b"my ls", "the earlier entry shadows");
    let cat = ns.resolve("/bin/cat", &mut net).unwrap().first().unwrap();
    net.open(cat, OREAD).unwrap();
    assert_eq!(
        net.read_all(cat),
        b"system cat",
        "falls through to the next entry"
    );
    assert!(ns.resolve("/bin/nothing", &mut net).is_err());

    // The union directory itself lists both, in search order.
    let u = ns.resolve("/bin", &mut net).unwrap();
    assert_eq!(u.entries().len(), 2);
    let mut all = vec![];
    for e in u.entries() {
        all.extend(net.list(e.target));
    }
    assert_eq!(all, ["ls", "mytool", "ls", "cat"]);

    // create goes to the entry marked with the create flag: server 1.
    let target = u.create_target().unwrap();
    assert_eq!(target.channel, 1);
    put(&mut net, target, "fresh", b"new");
    assert!(net.list(bin1).contains(&"fresh".to_string()));
    assert!(!net.list(bin0).contains(&"fresh".to_string()));
}

#[test]
fn a_child_namespace_is_a_copy_and_does_not_disturb_the_parent() {
    let mut net = Net::new(2);
    let root0 = net.attach(0, "glenda");
    let root1 = net.attach(1, "glenda");
    put(&mut net, root1, "secret", b"only for the parent");
    let mut parent = Namespace::new();
    parent.mount("/", root0, Order::Replace, false).unwrap();
    parent.mount("/mnt", root1, Order::Replace, false).unwrap();
    // A sandboxed child: copy, then take away what it must not see.
    let mut child = parent.clone();
    child.unmount("/mnt", None).unwrap();
    assert!(child.resolve("/mnt/secret", &mut net).is_err());
    assert!(parent.resolve("/mnt/secret", &mut net).is_ok());
}

#[test]
fn what_a_lookup_costs_in_messages() {
    // Measured, not guessed: the cost that a Phase 9 benchmark will compare with a direct design.
    let mut net = Net::new(1);
    let root = net.attach(0, "glenda");
    let a = mkdir(&mut net, root, "a");
    let _ = a;
    let a = net.walk_to(root, &["a"]).unwrap();
    let _ = mkdir(&mut net, a, "b");
    let b = net.walk_to(a, &["b"]).unwrap();
    put(&mut net, b, "c", b"x");
    let mut ns = Namespace::new();
    ns.mount("/", root, Order::Replace, false).unwrap();
    let before = net.messages;
    ns.resolve("/a/b/c", &mut net).unwrap();
    // The namespace walks one element at a time, because it has to look for mount points at each step:
    // three walks for three names. A walk of all three names in one message would be one.
    assert_eq!(net.messages - before, 3);
    // And the file opens and reads back through the resolved target.
    let c = ns.resolve("/a/b/c", &mut net).unwrap().first().unwrap();
    net.open(c, OREAD).unwrap();
    assert_eq!(net.read_all(c), b"x");
}
