// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Safety tests for unpacking. The archives are made here, byte by byte, so that they can also be nasty.
use navigator::engine::{Hooks, Job, Progress, State};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct World(PathBuf);

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl World {
    /// A folder "out" to unpack in, with something precious beside it.
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("navigator-extract-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        fs::create_dir_all(folder.join("out")).unwrap();
        fs::write(folder.join("precious"), "safe").unwrap();
        World(folder)
    }

    fn save(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, data).unwrap();
        path
    }

    fn job(&self, archive: &Path, passwords: &'static [&'static str], hooks: Hooks) -> Arc<Job> {
        let asked = AtomicU32::new(0);
        let ask = move |_: &Path, again: bool| {
            let n = asked.fetch_add(1, Relaxed) as usize;
            assert_eq!(again, n > 0);
            passwords.get(n).map(|p| p.to_string())
        };
        Job::extract(vec![archive.to_owned()], self.0.join("out"), Box::new(ask), hooks)
    }

    fn unpack(&self, archive: &Path, passwords: &'static [&'static str]) -> Progress {
        let job = self.job(archive, passwords, Hooks::default());
        job.start().join().unwrap();
        job.progress()
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join("out").join(name)).unwrap()
    }

    /// The names in "out", hidden ones too, so leftovers show up.
    fn names(&self) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(self.0.join("out")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    fn safe(&self) {
        assert_eq!(fs::read_to_string(self.0.join("precious")).unwrap(), "safe");
        assert_eq!(fs::symlink_metadata(self.0.join("precious")).unwrap().nlink(), 1);
    }
}

fn crc(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |c, b| step(c, *b))
}

fn step(c: u32, b: u8) -> u32 {
    (0..8).fold(c ^ u32::from(b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 })
}

/// The old zip protection, which most programs still use.
fn protect(password: &str, sum: u32, data: &[u8]) -> Vec<u8> {
    let mut k = [0x1234_5678u32, 0x2345_6789, 0x3456_7890];
    let update = |k: &mut [u32; 3], b: u8| {
        k[0] = step(k[0], b);
        k[1] = (k[1].wrapping_add(k[0] & 0xff)).wrapping_mul(134_775_813).wrapping_add(1);
        k[2] = step(k[2], (k[1] >> 24) as u8);
    };
    password.bytes().for_each(|b| update(&mut k, b));
    let mut start = vec![7u8; 11];
    start.push((sum >> 24) as u8);
    start.iter().chain(data).map(|b| {
        let t = (k[2] | 2) & 0xffff;
        let hidden = b ^ (t.wrapping_mul(t ^ 1) >> 8) as u8;
        update(&mut k, *b);
        hidden
    }).collect()
}

fn zip(files: &[(&str, &str)], password: Option<&str>) -> Vec<u8> {
    let (mut out, mut list) = (vec![], vec![]);
    for (name, data) in files {
        let (sum, at) = (crc(data.as_bytes()), out.len() as u32);
        let body = password.map_or(data.as_bytes().to_vec(), |p| protect(p, sum, data.as_bytes()));
        let mut head = vec![];
        for n in [20u16, 0x800 | u16::from(password.is_some()), 0, 0, 0x5a21] {
            head.extend(n.to_le_bytes());
        }
        for n in [sum, body.len() as u32, data.len() as u32] {
            head.extend(n.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.bytes());
        out.extend(body);
        list.extend(b"PK\x01\x02\x14\x00");
        list.extend(head);
        list.extend([0; 10]);
        list.extend(at.to_le_bytes());
        list.extend(name.bytes());
    }
    let (at, n) = (out.len() as u32, files.len() as u16);
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([n.to_le_bytes(), n.to_le_bytes()].concat());
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

/// (name, kind, link, data), where the kind is that of tar: 0 file, 1 hard link, 2 link, 5 folder, 6 pipe.
fn tar(items: &[(&str, char, &str, &str)], mode: u32) -> Vec<u8> {
    let mut out = vec![];
    for (name, kind, link, data) in items {
        let mut h = [0u8; 512];
        let mut put = |at: usize, text: String| h[at..at + text.len()].copy_from_slice(text.as_bytes());
        put(0, name.to_string());
        put(100, format!("{mode:07o}"));
        put(124, format!("{:011o}", data.len()));
        put(136, format!("{:011o}", 1_000_000_000));
        put(148, " ".repeat(8));
        put(156, kind.to_string());
        put(157, link.to_string());
        put(257, "ustar\x0000".into());
        let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        out.extend(h);
        out.extend(data.bytes());
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn several_items_get_a_folder_of_their_own() {
    let w = World::new();
    let p = w.unpack(&w.save("Trip.zip", &zip(&[("a.txt", "one"), ("süb/ß.txt", "two")], None)), &[]);
    assert_eq!((p.state, p.errors.len()), (State::Done, 0), "{:?}", p.errors);
    assert_eq!(w.names(), ["Trip"]);
    assert_eq!((w.read("Trip/a.txt"), w.read("Trip/süb/ß.txt")), ("one".into(), "two".into()));
    assert_eq!(p.made, [w.0.join("out/Trip")]);
}

#[test]
fn a_single_item_stays_as_it_is_and_nothing_is_replaced() {
    let w = World::new();
    let archive = w.save("x.zip", &zip(&[("letter.txt", "new")], None));
    fs::write(w.0.join("out/letter.txt"), "old").unwrap();
    assert_eq!(w.unpack(&archive, &[]).state, State::Done);
    assert_eq!(w.names(), ["letter 2.txt", "letter.txt"]);
    assert_eq!((w.read("letter.txt"), w.read("letter 2.txt")), ("old".into(), "new".into()));
    assert!(archive.exists());
}

#[test]
fn compressed_tar_and_single_files_work() {
    let w = World::new();
    w.save("Docs.tar", &tar(&[("Docs/", '5', "", ""), ("Docs/run.sh", '0', "", "hi"), ("Docs/link", '2', "run.sh", "")], 0o4755));
    w.save("notes.txt", b"just text");
    assert!(Command::new("gzip").args(["Docs.tar", "notes.txt"]).current_dir(&w.0).status().unwrap().success());
    assert_eq!(w.unpack(&w.0.join("Docs.tar.gz"), &[]).state, State::Done);
    assert_eq!(w.unpack(&w.0.join("notes.txt.gz"), &[]).state, State::Done);
    assert_eq!(w.names(), ["Docs", "notes.txt"]);
    assert_eq!((w.read("Docs/link"), w.read("notes.txt")), ("hi".into(), "just text".into()));
    let info = fs::metadata(w.0.join("out/Docs/run.sh")).unwrap();
    assert_eq!((info.permissions().mode() & 0o7777, info.mtime()), (0o755, 1_000_000_000)); // no special rights
}

#[test]
fn nothing_gets_out_of_the_folder() {
    let w = World::new();
    let outside = w.0.to_str().unwrap().to_owned();
    let absolute = format!("{outside}/absolute");
    let p = w.unpack(&w.save("evil.tar", &tar(&[
        ("ok.txt", '0', "", "fine"),
        ("../precious", '0', "", "BAD"),
        ("a/../../precious", '0', "", "BAD"),
        (&absolute, '0', "", "BAD"),
        ("door", '2', &outside, ""),
        ("door/precious", '0', "", "BAD"),
        ("hard", '1', "../precious", ""),
        ("hard2", '1', &format!("{outside}/precious"), ""),
        ("pipe", '6', "", ""),
    ], 0o644)), &[]);
    w.safe();
    assert!(!w.0.join("absolute").exists());
    assert_eq!((p.state, w.names()), (State::Done, vec!["evil".to_owned()]));
    assert_eq!((w.read("evil/ok.txt"), w.read("evil/door/precious")), ("fine".into(), "BAD".into())); // a real folder inside
    assert!(!fs::symlink_metadata(w.0.join("out/evil/door")).unwrap().is_symlink());
    assert!(p.errors.len() >= 5, "{:?}", p.errors);
}

#[test]
fn a_link_that_replaces_a_file_cannot_be_written_through() {
    let w = World::new();
    let target = w.0.join("precious");
    let p = w.unpack(&w.save("evil.tar", &tar(&[("x", '2', target.to_str().unwrap(), ""), ("x", '0', "", "BAD"), ("y", '0', "", "")], 0o644)), &[]);
    w.safe();
    assert_eq!(p.state, State::Done);
}

#[test]
fn a_damaged_archive_leaves_nothing_behind() {
    let w = World::new();
    let mut data = zip(&[("a.txt", "one"), ("b.txt", "two")], None);
    let at = data.windows(3).position(|x| x == b"two").unwrap();
    data[at] = b'X';
    for (name, data) in [("bad.zip", &data[..]), ("text.zip", b"this is not an archive"), ("empty.zip", b""), ("cut.tar", &tar(&[("a", '0', "", "hello")], 0o644)[..514])] {
        let p = w.unpack(&w.save(name, data), &[]);
        assert_eq!((p.state, w.names().len()), (State::Failed, 0), "{name}");
        assert_eq!(p.errors.len(), 1, "{name}");
    }
}

#[test]
fn passwords_are_asked_for_until_right() {
    let w = World::new();
    let archive = w.save("secret.zip", &zip(&[("a.txt", "one"), ("b.txt", "two")], Some("sesame")));
    assert_eq!(w.unpack(&archive, &["wrong", "sesame"]).state, State::Done);
    assert_eq!((w.names(), w.read("secret/b.txt")), (vec!["secret".to_owned()], "two".into()));
    assert_eq!(w.unpack(&archive, &["wrong"]).state, State::Cancelled); // then no answer
    assert_eq!(w.names(), ["secret"]);
}

#[test]
fn cancelling_leaves_nothing_behind() {
    let w = World::new();
    let big = "x".repeat(3 << 20);
    let job = w.job(&w.save("big.zip", &zip(&[("a.txt", &big), ("b.txt", &big)], None)), &[], Hooks { counted: Box::new(|j| j.cancel()), ..Hooks::default() });
    job.start().join().unwrap();
    assert_eq!((job.progress().state, w.names().len()), (State::Cancelled, 0));
}

#[test]
fn a_full_disk_is_noticed_before_it_is_full() {
    let w = World::new();
    let big = "x".repeat(1 << 20);
    let archive = w.save("big.zip", &zip(&[("a.txt", &big), ("b.txt", "")], None));
    let job = w.job(&archive, &[], Hooks { free: |_| Ok(1000), ..Hooks::default() });
    job.start().join().unwrap();
    assert_eq!((job.progress().state, w.names().len()), (State::Failed, 0));
    // A compressed tar does not say how large it becomes, so the space is watched meanwhile.
    let huge = "x".repeat(40 << 20);
    w.save("bomb.tar", &tar(&[("a", '0', "", &huge)], 0o644));
    assert!(Command::new("gzip").args(["-1", "bomb.tar"]).current_dir(&w.0).status().unwrap().success());
    let job = w.job(&w.0.join("bomb.tar.gz"), &[], Hooks { free: |_| Ok(20 << 20), ..Hooks::default() });
    job.start().join().unwrap();
    assert_eq!((job.progress().state, w.names().len()), (State::Failed, 0));
    assert_eq!(job.progress().errors[0].1, "The disk is full");
}
