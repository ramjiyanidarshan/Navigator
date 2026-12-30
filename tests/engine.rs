// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Safety tests for the copy engine. Uses only temporary folders, on two different disks.
use navigator::engine::{Action, Ask, Hooks, Job, PART, Progress, State};
use std::collections::BTreeMap;
use std::fs::{self, File, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

/// Everything inside a folder: what each link points to, what each file holds, None for folders.
fn tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn walk(root: &Path, at: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for e in fs::read_dir(at).unwrap().map(Result::unwrap) {
            let (path, kind) = (e.path(), e.file_type().unwrap());
            let holds = if kind.is_symlink() {
                Some(fs::read_link(&path).unwrap().into_os_string().into_encoded_bytes())
            } else if kind.is_dir() {
                walk(root, &path, out);
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            out.insert(path.strip_prefix(root).unwrap().to_owned(), holds);
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn random(n: usize) -> Vec<u8> {
    let mut x = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos() as u64 | 1;
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend(x.to_le_bytes());
    }
    out.truncate(n);
    out
}

fn count(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn say(action: Action, all: bool) -> Ask {
    Box::new(move |_, _| (action, all))
}

struct Disks {
    a: PathBuf,
    b: PathBuf,
    src: PathBuf,
}

impl Disks {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("navigator-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let first = std::env::var_os("DISK_A").map_or_else(|| Path::new(&std::env::var_os("HOME").unwrap()).join(".cache"), PathBuf::from);
        let (a, b) = (first.join(&name), Path::new("/dev/shm").join(&name));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir(&b).unwrap();
        assert_ne!(fs::metadata(&a).unwrap().dev(), fs::metadata(&b).unwrap().dev(), "these tests need two disks");
        let src = a.join("Album");
        fs::create_dir_all(src.join("sub/empty")).unwrap();
        fs::write(src.join("one.txt"), "one").unwrap();
        fs::write(src.join("sub/two.bin"), random(5_000_000)).unwrap();
        fs::write(src.join("zero"), "").unwrap();
        symlink("one.txt", src.join("link")).unwrap();
        symlink("/nowhere", src.join("broken")).unwrap();
        fs::set_permissions(src.join("one.txt"), Permissions::from_mode(0o640)).unwrap();
        File::open(src.join("one.txt")).unwrap().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)).unwrap();
        Disks { a, b, src }
    }

    fn finish(&self, job: &Arc<Job>) -> Progress {
        let thread = job.start();
        let start = Instant::now();
        while !thread.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(30), "the job never ended");
            sleep(Duration::from_millis(5));
        }
        thread.join().unwrap();
        assert!(!job.active());
        for d in [&self.a, &self.b] {
            let left: Vec<_> = tree(d).into_keys().filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(PART)).collect();
            assert!(left.is_empty(), "temporary files left: {left:?}");
        }
        job.progress()
    }

    fn run(&self, src: &Path, to: &Path, moving: bool, ask: Ask) -> Progress {
        self.finish(&Job::new(vec![src.to_owned()], to.to_owned(), moving, ask))
    }
}

impl Drop for Disks {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.a);
        let _ = fs::remove_dir_all(&self.b);
    }
}

#[test]
fn copy() {
    let d = Disks::new();
    let want = tree(&d.src);
    let p = d.run(&d.src, &d.b, false, say(Action::Skip, false));
    assert_eq!((p.state, p.errors), (State::Done, vec![]));
    assert_eq!(tree(&d.b.join("Album")), want);
    assert_eq!(tree(&d.src), want);
    let info = fs::metadata(d.b.join("Album/one.txt")).unwrap();
    assert_eq!((info.mode() & 0o777, info.mtime()), (0o640, 1_000_000_000));
    assert_eq!((p.items_done, p.copied), (p.items, p.total));
}

#[test]
fn move_other_disk() {
    let d = Disks::new();
    let want = tree(&d.src);
    let p = d.run(&d.src, &d.b, true, say(Action::Skip, false));
    assert_eq!((p.state, p.errors), (State::Done, vec![]));
    assert_eq!(tree(&d.b.join("Album")), want);
    assert!(!d.src.exists());
}

#[test]
fn move_same_disk() {
    let d = Disks::new();
    let (want, to) = (tree(&d.src), d.a.join("to"));
    fs::create_dir(&to).unwrap();
    let p = d.run(&d.src, &to, true, say(Action::Skip, false));
    assert_eq!(tree(&to.join("Album")), want);
    assert_eq!(p.moved, [(to.join("Album"), d.src.clone())]);
}

#[test]
fn conflicts() {
    let d = Disks::new();
    let f = d.a.join("x.txt");
    for (action, old, n) in [(Action::Replace, "new", 1), (Action::Skip, "old", 1), (Action::Keep, "old", 2), (Action::Cancel, "old", 1)] {
        for moving in [false, true] {
            fs::write(&f, "new").unwrap();
            let to = d.b.join(format!("{action:?}{moving}"));
            fs::create_dir(&to).unwrap();
            fs::write(to.join("x.txt"), "old").unwrap();
            d.run(&f, &to, moving, say(action, false));
            assert_eq!((text(&to.join("x.txt")).as_str(), count(&to)), (old, n), "{action:?}");
            assert_eq!(f.exists(), !moving || matches!(action, Action::Skip | Action::Cancel), "{action:?}");
        }
    }
}

#[test]
fn merge_keeps_extra_and_skipped() {
    let d = Disks::new();
    let to = d.b.join("Album");
    fs::create_dir(&to).unwrap();
    fs::write(to.join("extra"), "mine").unwrap();
    fs::write(to.join("one.txt"), "old").unwrap();
    d.run(&d.src, &d.b, true, say(Action::Skip, true));
    assert_eq!(text(&to.join("extra")), "mine");
    assert_eq!(text(&to.join("one.txt")), "old");
    assert_eq!(text(&d.src.join("one.txt")), "one", "skipped original must survive");
    assert!(!d.src.join("zero").exists());
}

#[test]
fn file_never_replaces_folder() {
    let d = Disks::new();
    fs::write(d.b.join("Album"), "a file").unwrap();
    let p = d.run(&d.src, &d.b, false, say(Action::Replace, true));
    assert_eq!(text(&d.b.join("Album")), "a file");
    assert!(!p.errors.is_empty());
}

#[test]
fn cancel_mid_file() {
    let d = Disks::new();
    let big = d.a.join("big");
    fs::write(&big, random(60 << 20)).unwrap();
    fs::write(d.b.join("big"), "old").unwrap();
    for moving in [false, true] {
        let counted = Box::new(|j: &Job| {
            if j.progress().copied > 20 << 20 {
                j.cancel();
            }
        });
        let job = Job::with_hooks(vec![big.clone()], d.b.clone(), moving, say(Action::Replace, true), Hooks { counted, ..Hooks::default() });
        assert_eq!(d.finish(&job).state, State::Cancelled);
        assert_eq!(text(&d.b.join("big")), "old");
        assert_eq!(fs::metadata(&big).unwrap().len(), 60 << 20);
        assert_eq!(count(&d.b), 1);
    }
}

#[test]
fn disk_error_midway_keeps_original() {
    let d = Disks::new();
    let two = d.src.join("sub/two.bin");
    let hooks = Hooks { sync: |_| Err(io::Error::from_raw_os_error(libc::ENOSPC)), ..Hooks::default() };
    let p = d.finish(&Job::with_hooks(vec![two.clone()], d.b.clone(), true, say(Action::Skip, false), hooks));
    assert_eq!(p.state, State::Failed);
    assert!(two.exists());
    assert_eq!(count(&d.b), 0);
}

/// A cloud drive takes files at once and uploads them later, so a move there must not delete anything.
#[test]
fn moving_to_a_cloud_drive_keeps_the_originals() {
    let d = Disks::new();
    let before = tree(&d.src);
    let job = Job::with_hooks(vec![d.src.clone()], d.b.clone(), true, say(Action::Cancel, false), Hooks { later: |_| true, ..Hooks::default() });
    let p = d.finish(&job);
    assert_eq!((p.state, p.kept, p.moved.len()), (State::Done, true, 0), "{:?}", p.errors);
    assert_eq!(tree(&d.src), before);
    assert_eq!(tree(&d.b.join(d.src.file_name().unwrap())), before);
}

#[test]
fn source_changed_while_moving() {
    let d = Disks::new();
    let f = d.a.join("grow");
    fs::write(&f, vec![b'x'; 5_000_000]).unwrap();
    let grows = f.clone();
    // Grows once the last byte was read, so the copy is one byte short.
    let hooks = Hooks {
        sync: |_| Ok(()),
        counted: Box::new(move |j| {
            if j.progress().copied == 5_000_000 {
                File::options().append(true).open(&grows).unwrap().write_all(b"y").unwrap();
            }
        }),
        ..Hooks::default()
    };
    d.finish(&Job::with_hooks(vec![f.clone()], d.b.clone(), true, say(Action::Skip, false), hooks));
    assert!(f.exists() || fs::metadata(d.b.join("grow")).unwrap().len() >= 5_000_001);
}

#[test]
fn into_itself() {
    let d = Disks::new();
    for to in [d.src.clone(), d.src.join("sub")] {
        for moving in [false, true] {
            assert_eq!(d.run(&d.src, &to, moving, say(Action::Skip, false)).state, State::Failed);
        }
    }
    assert!(d.src.exists());
}

#[test]
fn duplicate_names() {
    let d = Disks::new();
    for name in ["Album copy", "Album copy 2"] {
        d.run(&d.src, &d.a, false, say(Action::Skip, false));
        assert_eq!(tree(&d.a.join(name)), tree(&d.src));
    }
    let want = tree(&d.a);
    d.run(&d.src, &d.a, true, say(Action::Skip, false));
    assert_eq!(tree(&d.a), want);
}

#[test]
fn unreadable() {
    let d = Disks::new();
    let one = d.src.join("one.txt");
    fs::set_permissions(&one, Permissions::from_mode(0)).unwrap();
    // Not finish(): the file that cannot be read stays where it is.
    let job = Job::new(vec![d.src.clone()], d.b.clone(), true, say(Action::Skip, false));
    job.start().join().unwrap();
    fs::set_permissions(&one, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(job.progress().errors.iter().filter(|e| e.1.contains("permission")).count(), 1);
    assert_eq!(text(&one), "one");
    assert!(!d.b.join("Album/one.txt").exists());
}

#[test]
fn not_enough_space() {
    let d = Disks::new();
    let hooks = Hooks { free: |_| Ok(1000), ..Hooks::default() };
    let p = d.finish(&Job::with_hooks(vec![d.src.clone()], d.b.clone(), false, say(Action::Skip, false), hooks));
    assert_eq!(p.state, State::Failed);
    assert!(p.errors[0].1.contains("Not enough space"));
    assert_eq!(count(&d.b), 0);
}

#[test]
fn pause() {
    let d = Disks::new();
    let big = d.a.join("big");
    fs::write(&big, vec![0; 80 << 20]).unwrap();
    let hooks = Hooks { counted: Box::new(|_| sleep(Duration::from_millis(20))), ..Hooks::default() };
    let job = Job::with_hooks(vec![big], d.b.clone(), false, say(Action::Skip, false), hooks);
    let thread = job.start();
    sleep(Duration::from_millis(250));
    job.pause();
    sleep(Duration::from_millis(100));
    let at = job.progress().copied;
    sleep(Duration::from_millis(300));
    assert_eq!((job.progress().state, job.progress().copied), (State::Paused, at));
    job.resume();
    thread.join().unwrap();
    let p = job.progress();
    assert_eq!(p.state, State::Done);
    assert!(!p.samples.is_empty());
}
