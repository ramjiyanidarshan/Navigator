// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Safety tests for copying from a place that is not a normal folder, such as Google Drive. A stand-in plays the drive.
use navigator::engine::{Hooks, Job, Progress, Remote, State, Thing};
use navigator::gdrive;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, SystemTime};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct World(PathBuf);

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl World {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("navigator-fetch-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        fs::create_dir_all(folder.join("out")).unwrap();
        World(folder)
    }

    fn job(&self, remote: impl Remote + 'static, sources: &[&str], hooks: Hooks) -> Arc<Job> {
        Job::fetch(sources.iter().map(PathBuf::from).collect(), self.0.join("out"), Box::new(remote), hooks)
    }

    fn fetch(&self, remote: impl Remote + 'static, sources: &[&str]) -> Progress {
        run(&self.job(remote, sources, Hooks::default()))
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join("out").join(name)).unwrap()
    }

    /// Hidden names too, so leftovers show up.
    fn names(&self, folder: &str) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(self.0.join("out").join(folder)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }
}

fn run(job: &Arc<Job>) -> Progress {
    job.start().join().unwrap();
    job.progress()
}

fn date() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000)
}

/// Paths are codes here. Each has a name, and either text or the codes in the folder.
#[derive(Default)]
struct Fake(HashMap<&'static str, (Thing, String, Vec<&'static str>)>);

impl Fake {
    fn file(mut self, code: &'static str, name: &str, text: &str) -> Self {
        let thing = Thing { name: name.into(), is_dir: false, size: Some(text.len() as u64), time: Some(date()) };
        self.0.insert(code, (thing, text.into(), vec![]));
        self
    }

    fn folder(mut self, code: &'static str, name: &str, inside: &[&'static str]) -> Self {
        let thing = Thing { name: name.into(), is_dir: true, size: None, time: Some(date()) };
        self.0.insert(code, (thing, String::new(), inside.to_vec()));
        self
    }

    fn size(mut self, code: &'static str, size: Option<u64>) -> Self {
        self.0.get_mut(code).unwrap().0.size = size;
        self
    }

    fn get(&self, path: &Path) -> io::Result<&(Thing, String, Vec<&'static str>)> {
        self.0.get(path.to_str().unwrap()).ok_or_else(|| io::Error::other("offline"))
    }
}

impl Remote for Fake {
    fn look(&self, path: &Path) -> io::Result<Thing> {
        Ok(self.get(path)?.0.clone())
    }

    fn list(&self, folder: &Path) -> io::Result<Vec<(PathBuf, Thing)>> {
        self.get(folder)?.2.iter().map(|c| Ok((PathBuf::from(c), self.0[c].0.clone()))).collect()
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn Read>> {
        let (_, text, _) = self.get(path)?;
        if text == "broken" {
            return Err(io::Error::other("offline"));
        }
        Ok(Box::new(io::Cursor::new(text.clone().into_bytes())))
    }
}

#[test]
fn copies_a_folder_under_its_real_names() {
    let w = World::new();
    let drive = Fake::default().folder("id1", "Trip", &["id2", "id3", "id4"]).file("id2", "a.txt", "hello").folder("id3", "Empty", &[]).file("id4", "Plan.docx", "made up").size("id4", None);
    let p = w.fetch(drive, &["id1"]);
    assert_eq!((p.state, p.errors.len()), (State::Done, 0));
    assert_eq!(w.names(""), ["Trip"]);
    assert_eq!(w.names("Trip"), ["Empty", "Plan.docx", "a.txt"]);
    assert_eq!((w.read("Trip/a.txt"), w.read("Trip/Plan.docx")), ("hello".into(), "made up".into()));
    for name in ["Trip", "Trip/a.txt"] {
        assert_eq!(fs::metadata(w.0.join("out").join(name)).unwrap().modified().unwrap(), date(), "{name}");
    }
    assert_eq!(p.made, [w.0.join("out/Trip")]);
}

#[test]
fn never_replaces_a_file() {
    let w = World::new();
    fs::write(w.0.join("out/a.txt"), "mine").unwrap();
    let p = w.fetch(Fake::default().file("id", "a.txt", "theirs"), &["id"]);
    assert_eq!(p.state, State::Done);
    assert_eq!((w.names("").len(), w.read("a.txt")), (2, "mine".into()));
    assert_eq!(fs::read_to_string(&p.made[0]).unwrap(), "theirs");
}

#[test]
fn an_incomplete_file_is_reported_and_not_kept() {
    let w = World::new();
    let drive = Fake::default().folder("d", "Set", &["a", "b", "c"]).file("a", "cut.txt", "half").size("a", Some(8)).file("b", "gone.txt", "broken").file("c", "good.txt", "good");
    let p = w.fetch(drive, &["d"]);
    assert_eq!(p.errors.len(), 2, "{:?}", p.errors);
    assert_eq!((w.names(""), w.names("Set")), (vec!["Set".into()], vec!["good.txt".to_string()]));

    let p = w.fetch(Fake::default().file("a", "cut.txt", "half").size("a", Some(8)), &["a"]);
    assert_eq!(p.state, State::Failed);
    assert_eq!(w.names(""), ["Set"]);
}

#[test]
fn a_nasty_name_stays_out() {
    for name in ["../x", "/x", "..", ".", "", "a/b", "a/"] {
        let w = World::new();
        assert_eq!(w.fetch(Fake::default().file("a", name, "bad"), &["a"]).state, State::Failed, "{name}");
        let p = w.fetch(Fake::default().folder("d", "Set", &["a"]).file("a", name, "bad"), &["d"]);
        assert_eq!((p.errors.len(), w.names("Set").len()), (1, 0), "{name}");
        assert_eq!(fs::read_dir(&w.0).unwrap().count(), 1, "{name}");
    }
}

#[test]
fn a_folder_that_holds_itself_ends() {
    let w = World::new();
    assert_eq!(w.fetch(Fake::default().folder("d", "Loop", &["d"]), &["d"]).state, State::Failed);
    assert!(w.names("").is_empty());
}

#[test]
fn cancel_and_a_full_disk_leave_nothing() {
    let w = World::new();
    let drive = || Fake::default().file("a", "a.txt", "hello");
    let p = run(&w.job(drive(), &["a"], Hooks { counted: Box::new(|job| job.cancel()), ..Hooks::default() }));
    assert_eq!((p.state, w.names("").len()), (State::Cancelled, 0));
    let p = run(&w.job(drive(), &["a"], Hooks { free: |_| Ok(3), ..Hooks::default() }));
    assert_eq!((p.state, w.names("").len()), (State::Failed, 0));
}

/// The real reader, on normal files.
#[test]
fn reads_through_the_system() {
    let w = World::new();
    fs::create_dir_all(w.0.join("Album/Inner")).unwrap();
    fs::write(w.0.join("Album/Inner/ä b.txt"), "x".repeat(300_000)).unwrap();
    let album = w.0.join("Album");
    assert!(gdrive::list(&album).unwrap().iter().any(|f| f.title == "Inner" && f.thing.is_dir));
    let p = w.fetch(gdrive::Drive, &[album.to_str().unwrap()]);
    assert_eq!((p.state, p.errors.len()), (State::Done, 0));
    assert_eq!(w.read("Album/Inner/ä b.txt").len(), 300_000);
    assert!(gdrive::page(&album).is_none());
}
