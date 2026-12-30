// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Copies files from a place that is not a normal folder, such as Google Drive. It only reads there.
//!
//! As with archives, everything gets its real name only once it is complete, and nothing is replaced.
use super::extract::rename_free;
use super::*;
use std::fs::FileTimes;
use std::path::Component;
use std::time::SystemTime;

/// One file or folder in the other place.
#[derive(Clone, Debug)]
pub struct Thing {
    /// The name it should have here.
    pub name: OsString,
    pub is_dir: bool,
    /// None if this is only known at the end, as for documents that are converted.
    pub size: Option<u64>,
    pub time: Option<SystemTime>,
}

pub trait Remote: Send + Sync {
    fn look(&self, path: &Path) -> io::Result<Thing>;
    fn list(&self, folder: &Path) -> io::Result<Vec<(PathBuf, Thing)>>;
    fn open(&self, path: &Path) -> io::Result<Box<dyn Read>>;
}

/// A shortcut to a folder above it would go on for ever.
const DEEPEST: usize = 40;
const MOST: usize = 500_000;

struct Step {
    src: PathBuf,
    /// Where it goes, seen from the folder it is collected in.
    to: PathBuf,
    thing: Thing,
}

/// A name must be one plain name, so that nothing ends up in another folder.
fn plain(name: &OsStr) -> io::Result<&OsStr> {
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(one)), None) if one == name => Ok(one),
        _ => Err(io::Error::other("Its name cannot be used here")),
    }
}

impl Worker<'_> {
    pub(super) fn fetch(&mut self, remote: &dyn Remote) -> Result<(), Halt> {
        let job = self.job;
        if !job.folder.is_dir() {
            return Err(io::Error::other("The destination folder no longer exists").into());
        }
        let mut all = vec![];
        for src in &job.sources {
            let thing = remote.look(src)?;
            let to = PathBuf::from(plain(&thing.name)?);
            let mut steps = vec![];
            self.explore(remote, Step { src: src.clone(), to, thing }, 0, &mut steps)?;
            all.push(steps);
        }
        let needed = job.lock().total;
        let free = (job.hooks.free)(&job.folder)?;
        if needed > free {
            return Err(io::Error::other(format!("Not enough space: {} needed, {} free", human(needed as f64), human(free as f64))).into());
        }
        job.lock().state = State::Running;
        for steps in all {
            let part = job.folder.join(format!("{PART}{:08x}", random()));
            fs::DirBuilder::new().mode(0o700).create(&part)?;
            let done = self.collect(remote, &steps, &part);
            let first = part.join(&steps[0].to);
            // What could not be copied was reported. The rest of a folder is still useful.
            let done = done.and_then(|()| if fs::symlink_metadata(&first).is_ok() { Ok(Some(rename_free(&first, &job.folder.join(&steps[0].to))?)) } else { Ok(None) });
            let _ = fs::remove_dir_all(&part);
            if let Some(made) = done? {
                job.lock().made.push(made);
            }
        }
        if job.lock().made.is_empty() {
            return Err(Halt::Failed(io::Error::other("Nothing was copied")));
        }
        Ok(())
    }

    fn explore(&mut self, remote: &dyn Remote, step: Step, depth: usize, steps: &mut Vec<Step>) -> Result<(), Halt> {
        self.check()?;
        {
            let mut p = self.job.lock();
            p.items += 1;
            p.total += step.thing.size.unwrap_or(0);
            p.current = step.thing.name.to_string_lossy().into_owned();
        }
        let (src, to, is_dir) = (step.src.clone(), step.to.clone(), step.thing.is_dir);
        steps.push(step);
        if !is_dir {
            return Ok(());
        }
        if depth >= DEEPEST || steps.len() >= MOST {
            return Err(io::Error::other("This folder is too deep or too large. It may hold a shortcut to itself").into());
        }
        match remote.list(&src) {
            Err(e) => self.error(&src, &e),
            Ok(inside) => {
                for (src, thing) in inside {
                    match plain(&thing.name).map(|n| to.join(n)) {
                        Ok(to) => self.explore(remote, Step { src, to, thing }, depth + 1, steps)?,
                        Err(e) => self.error(&src, &e),
                    }
                }
            }
        }
        Ok(())
    }

    fn collect(&mut self, remote: &dyn Remote, steps: &[Step], part: &Path) -> Result<(), Halt> {
        for step in steps {
            self.check()?;
            self.job.lock().current = step.thing.name.to_string_lossy().into_owned();
            let to = part.join(&step.to);
            let before = self.job.lock().copied;
            let made = if step.thing.is_dir { fs::create_dir(&to).map_err(Halt::from) } else { self.receive(remote, step, &to) };
            match made {
                Ok(()) => self.job.lock().items_done += 1,
                Err(Halt::Failed(e)) if e.raw_os_error() != Some(libc::ENOSPC) => {
                    let _ = fs::remove_file(&to);
                    self.error(&step.src, &e);
                    let mut p = self.job.lock();
                    p.items_done += 1;
                    p.copied = before + step.thing.size.unwrap_or(0);
                }
                Err(halt) => return Err(halt),
            }
        }
        // Last, as filling a folder changes its date.
        for step in steps.iter().rev().filter(|s| s.thing.is_dir) {
            if let (Some(time), Ok(folder)) = (step.thing.time, File::open(part.join(&step.to))) {
                let _ = folder.set_times(FileTimes::new().set_modified(time));
            }
        }
        Ok(())
    }

    fn receive(&mut self, remote: &dyn Remote, step: &Step, to: &Path) -> Result<(), Halt> {
        let mut from = remote.open(&step.src)?;
        let mut file = OpenOptions::new().write(true).create_new(true).open(to)?;
        let mut buffer = vec![0; CHUNK];
        let (mut done, mut flushed) = (0u64, 0);
        loop {
            self.check()?;
            let n = match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            file.write_all(&buffer[..n])?;
            done += n as u64;
            if done - flushed >= FLUSH {
                file.sync_data()?;
                flushed = done;
            }
            self.count(if step.thing.size.is_some() { n as u64 } else { 0 });
        }
        // A lost connection can look like the end of the file.
        if step.thing.size.is_some_and(|size| size != done) {
            return Err(io::Error::other("It did not arrive completely").into());
        }
        if let Some(time) = step.thing.time {
            let _ = file.set_times(FileTimes::new().set_modified(time));
        }
        Ok(())
    }
}
