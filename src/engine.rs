// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Copies, moves and unpacks files, reporting real progress. No user interface in here.
//!
//! Safety rules:
//! - A file is written under a temporary name and only then takes its final name,
//!   so cancelling or a full disk never leaves a half-written file behind.
//! - When replacing, the old file stays until the new one is complete.
//! - When moving to another disk, an original is deleted only after its copy is
//!   complete and flushed to the disk. Folders are removed only once empty.
use std::collections::VecDeque;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

mod extract;
mod fetch;
pub use extract::{AskPassword, is_archive};
pub use fetch::{Remote, Thing};

const CHUNK: usize = 2 << 20; // bytes read at a time
const FLUSH: u64 = 32 << 20; // flush to the disk this often, so the speed shown is the disk's own
pub const PART: &str = ".navigator-part-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Preparing,
    Running,
    Paused,
    Done,
    Cancelled,
    Failed,
}

/// What to do when a name is already taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Replace,
    Keep,
    Skip,
    Cancel,
}

/// Why the work stopped early.
enum Halt {
    Cancelled,
    Failed(io::Error),
}

impl From<io::Error> for Halt {
    fn from(e: io::Error) -> Self {
        Halt::Failed(e)
    }
}

/// Returns the answer, and whether it holds for every other clash too.
pub type Ask = Box<dyn Fn(&Path, &Path) -> (Action, bool) + Send + Sync>;

/// The few places tests need to reach into.
pub struct Hooks {
    pub counted: Box<dyn Fn(&Job) + Send + Sync>,
    pub sync: fn(&File) -> io::Result<()>,
    pub free: fn(&Path) -> io::Result<u64>,
    /// Whether files saved in this folder are only uploaded later.
    pub later: fn(&Path) -> bool,
}

impl Default for Hooks {
    fn default() -> Self {
        Hooks { counted: Box::new(|_| ()), sync: File::sync_all, free: free_space, later: uploads_later }
    }
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub state: State,
    pub total: u64,
    pub copied: u64,
    pub items: u64,
    pub items_done: u64,
    pub current: String,
    pub errors: Vec<(String, String)>,
    /// (now, before) for undo; only simple renames.
    pub moved: Vec<(PathBuf, PathBuf)>,
    /// The originals of a move were kept, as the copies are still to be uploaded.
    pub kept: bool,
    /// What came out of archives.
    pub made: Vec<PathBuf>,
    pub speed: f64,
    /// (share done, bytes per second) for the graph.
    pub samples: Vec<(f64, f64)>,
    pub took: Duration,
    stop: bool,
}

impl Progress {
    pub fn active(&self) -> bool {
        matches!(self.state, State::Preparing | State::Running | State::Paused)
    }

    pub fn share(&self) -> f64 {
        if self.state == State::Done {
            1.0
        } else if self.total > 0 {
            (self.copied as f64 / self.total as f64).min(1.0)
        } else if self.items > 0 {
            self.items_done as f64 / self.items as f64
        } else {
            0.0
        }
    }

    pub fn seconds_left(&self) -> Option<f64> {
        let recent = &self.samples[self.samples.len().saturating_sub(20)..];
        let rate = recent.iter().map(|s| s.1).sum::<f64>() / recent.len().max(1) as f64;
        (rate > 0.0).then(|| self.total.saturating_sub(self.copied) as f64 / rate)
    }
}

/// One copy or move, or the unpacking of archives. Runs in its own thread; the window only reads its progress.
pub struct Job {
    pub sources: Vec<PathBuf>,
    pub folder: PathBuf,
    pub moving: bool,
    /// Set when the sources are archives to unpack.
    unpack: Option<AskPassword>,
    /// Set when the sources are not normal files.
    remote: Option<Box<dyn Remote>>,
    ask: Ask,
    hooks: Hooks,
    progress: Mutex<Progress>,
    wake: Condvar,
}

impl Job {
    pub fn new(sources: Vec<PathBuf>, folder: PathBuf, moving: bool, ask: Ask) -> Arc<Self> {
        Self::with_hooks(sources, folder, moving, ask, Hooks::default())
    }

    pub fn with_hooks(sources: Vec<PathBuf>, folder: PathBuf, moving: bool, ask: Ask, hooks: Hooks) -> Arc<Self> {
        Self::make(sources, folder, moving, None, None, ask, hooks)
    }

    /// Unpacks archives into a folder. Names that are taken get a number, so nothing is ever replaced.
    pub fn extract(sources: Vec<PathBuf>, folder: PathBuf, password: AskPassword, hooks: Hooks) -> Arc<Self> {
        Self::make(sources, folder, false, Some(password), None, Box::new(|_, _| (Action::Keep, true)), hooks)
    }

    /// Copies from a place that is not a normal folder. Never replaces anything, and never changes the originals.
    pub fn fetch(sources: Vec<PathBuf>, folder: PathBuf, remote: Box<dyn Remote>, hooks: Hooks) -> Arc<Self> {
        Self::make(sources, folder, false, None, Some(remote), Box::new(|_, _| (Action::Keep, true)), hooks)
    }

    fn make(sources: Vec<PathBuf>, folder: PathBuf, moving: bool, unpack: Option<AskPassword>, remote: Option<Box<dyn Remote>>, ask: Ask, hooks: Hooks) -> Arc<Self> {
        let progress = Progress {
            state: State::Preparing,
            total: 0,
            copied: 0,
            items: 0,
            items_done: 0,
            current: String::new(),
            errors: vec![],
            moved: vec![],
            kept: false,
            made: vec![],
            speed: 0.0,
            samples: vec![],
            took: Duration::ZERO,
            stop: false,
        };
        Arc::new(Job { sources, folder, moving, unpack, remote, ask, hooks, progress: Mutex::new(progress), wake: Condvar::new() })
    }

    // ---- called from the window ----
    pub fn start(self: &Arc<Self>) -> JoinHandle<()> {
        let job = self.clone();
        std::thread::Builder::new().name("transfer".into()).spawn(move || Worker::new(&job).run()).expect("no thread for the transfer")
    }

    pub fn extracting(&self) -> bool {
        self.unpack.is_some()
    }

    /// How far it is, as it was at this moment.
    pub fn progress(&self) -> Progress {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn active(&self) -> bool {
        self.lock().active()
    }

    pub fn pause(&self) {
        let mut p = self.lock();
        if p.state == State::Running {
            p.state = State::Paused;
            p.speed = 0.0;
        }
    }

    pub fn resume(&self) {
        let mut p = self.lock();
        if p.state == State::Paused {
            p.state = State::Running;
            self.wake.notify_all();
        }
    }

    pub fn cancel(&self) {
        self.lock().stop = true;
        self.wake.notify_all();
    }
}

/// The part that lives in the copying thread.
struct Worker<'a> {
    job: &'a Job,
    plan: Vec<(PathBuf, PathBuf)>,
    answer: Option<Action>,
    recent: VecDeque<(Instant, u64)>,
    sampled: Instant,
    buffer: Vec<u8>,
    /// Copies made here are only uploaded later, so no original may be deleted.
    later: bool,
}

impl<'a> Worker<'a> {
    fn new(job: &'a Job) -> Self {
        Worker { job, plan: vec![], answer: None, recent: VecDeque::new(), sampled: Instant::now(), buffer: vec![], later: false }
    }

    fn run(mut self) {
        let started = Instant::now();
        let end = self.work();
        let mut p = self.job.lock();
        p.state = match end {
            Ok(()) => State::Done,
            Err(Halt::Cancelled) => State::Cancelled,
            Err(Halt::Failed(e)) => {
                let current = p.current.clone();
                p.errors.push((current, describe(&e)));
                State::Failed
            }
        };
        p.speed = 0.0;
        p.took = started.elapsed();
    }

    fn work(&mut self) -> Result<(), Halt> {
        if let Some(password) = &self.job.unpack {
            return self.extract(password);
        }
        if let Some(remote) = &self.job.remote {
            return self.fetch(remote.as_ref());
        }
        self.prepare()?;
        self.job.lock().state = State::Running;
        for (src, dst) in std::mem::take(&mut self.plan) {
            self.transfer(&src, dst, true)?;
        }
        Ok(())
    }

    /// Waits while paused, and stops here once cancelled.
    fn check(&mut self) -> Result<(), Halt> {
        let mut p = self.job.lock();
        while p.state == State::Paused && !p.stop {
            self.recent.clear();
            p = self.job.wake.wait(p).unwrap_or_else(|e| e.into_inner());
        }
        if p.stop { Err(Halt::Cancelled) } else { Ok(()) }
    }

    fn count(&mut self, n: u64) {
        {
            let mut p = self.job.lock();
            p.copied += n;
            let now = Instant::now();
            self.recent.push_back((now, p.copied));
            while self.recent.len() > 2 && now - self.recent[0].0 > Duration::from_secs(1) {
                self.recent.pop_front();
            }
            let (t0, b0) = self.recent[0];
            let passed = (now - t0).as_secs_f64();
            if passed > 0.15 && p.state != State::Paused {
                p.speed = p.copied.saturating_sub(b0) as f64 / passed;
                if p.samples.is_empty() || now - self.sampled > Duration::from_millis(200) {
                    self.sampled = now;
                    let sample = (p.share(), p.speed);
                    p.samples.push(sample);
                }
            }
        }
        (self.job.hooks.counted)(self.job);
    }

    fn error(&self, path: &Path, e: &io::Error) {
        self.job.lock().errors.push((path.to_string_lossy().into_owned(), describe(e)));
    }

    fn prepare(&mut self) -> Result<(), Halt> {
        let job = self.job;
        if !job.folder.is_dir() {
            return Err(io::Error::other("The destination folder no longer exists").into());
        }
        let real = job.folder.canonicalize()?;
        let device = fs::metadata(&real)?.dev();
        self.later = (job.hooks.later)(&real);
        let mut needed = 0;
        for src in &job.sources {
            let info = fs::symlink_metadata(src)?;
            let name = src.file_name().ok_or_else(|| io::Error::other("This cannot be copied"))?;
            if info.is_dir() && real.starts_with(src.canonicalize()?) {
                return Err(io::Error::other(format!("“{}” cannot be put inside itself", name.to_string_lossy())).into());
            }
            let mut dst = job.folder.join(name);
            if src.parent().and_then(|p| p.canonicalize().ok()).as_ref() == Some(&real) {
                if job.moving {
                    continue; // already there
                }
                dst = free_name(&dst, true);
            }
            self.plan.push((src.clone(), dst));
            if job.moving && info.dev() == device && !is_mount(src, &info) {
                job.lock().items += 1;
                continue;
            }
            self.sizes(src, &info, &mut |size| {
                let mut p = job.lock();
                p.items += 1;
                p.total += size;
                needed += size;
            })?;
        }
        let free = (job.hooks.free)(&real)?;
        if needed > free {
            return Err(io::Error::other(format!("Not enough space: {} needed, {} free", human(needed as f64), human(free as f64))).into());
        }
        Ok(())
    }

    /// Calls `each` with the size of everything in here, the folders themselves counting as 0.
    fn sizes(&mut self, path: &Path, info: &Metadata, each: &mut dyn FnMut(u64)) -> Result<(), Halt> {
        self.check()?;
        if !info.is_dir() {
            each(if info.is_file() { info.len() } else { 0 });
            return Ok(());
        }
        each(0);
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::PermissionDenied => return Ok(()), // reported when the copy reaches it
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            match entry.metadata() {
                Ok(info) => self.sizes(&entry.path(), &info, each)?,
                Err(e) if e.kind() == ErrorKind::PermissionDenied => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Returns where to write, or None to skip.
    fn decide(&mut self, src: &Path, dst: &Path) -> Result<Option<PathBuf>, Halt> {
        let action = match self.answer {
            Some(action) => action,
            None => {
                self.recent.clear();
                let (action, for_all) = (self.job.ask)(src, dst);
                if for_all && action != Action::Cancel {
                    self.answer = Some(action);
                }
                action
            }
        };
        match action {
            Action::Cancel => Err(Halt::Cancelled),
            Action::Skip => Ok(None),
            Action::Replace => Ok(Some(dst.to_owned())),
            Action::Keep => Ok(Some(free_name(dst, false))),
        }
    }

    /// Returns whether all of it arrived.
    fn transfer(&mut self, src: &Path, mut dst: PathBuf, top: bool) -> Result<bool, Halt> {
        self.check()?;
        self.job.lock().current = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let info = match fs::symlink_metadata(src) {
            Ok(info) => info,
            Err(e) => {
                self.error(src, &e);
                return Ok(false);
            }
        };
        if let Ok(there) = fs::symlink_metadata(&dst) {
            if info.is_dir() && there.is_dir() && (info.dev(), info.ino()) != (there.dev(), there.ino()) {
                return self.folder(src, &dst, &info, true);
            }
            let Some(target) = self.decide(src, &dst)? else {
                self.skip(src, &info)?;
                return Ok(false);
            };
            if target == dst && (info.is_dir() || there.is_dir()) {
                self.error(src, &io::Error::other("A file and a folder have the same name, so it was left alone"));
                self.skip(src, &info)?;
                return Ok(false);
            }
            dst = target;
        }
        if self.job.moving {
            match fs::rename(src, &dst) {
                Ok(()) => {
                    let mut p = self.job.lock();
                    if top {
                        p.moved.push((dst, src.to_owned()));
                    }
                    p.items_done += 1;
                    return Ok(true);
                }
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => (), // another disk: copy, then delete
                Err(e) => {
                    self.error(src, &e);
                    self.skip(src, &info)?;
                    return Ok(false);
                }
            }
        }
        if info.is_dir() {
            return self.folder(src, &dst, &info, false);
        }
        match self.file(src, &dst, &info) {
            Ok(()) => {
                self.job.lock().items_done += 1;
                Ok(true)
            }
            Err(Halt::Failed(e)) if e.raw_os_error() != Some(libc::ENOSPC) => {
                self.error(src, &e);
                Ok(false)
            }
            Err(halt) => Err(halt),
        }
    }

    fn skip(&mut self, src: &Path, info: &Metadata) -> Result<(), Halt> {
        let job = self.job;
        self.sizes(src, info, &mut |size| {
            let mut p = job.lock();
            p.items_done += 1;
            p.copied += size;
        })
    }

    fn folder(&mut self, src: &Path, dst: &Path, info: &Metadata, merge: bool) -> Result<bool, Halt> {
        let listed = (|| {
            if !merge {
                fs::DirBuilder::new().mode(0o700).create(dst)?;
            }
            fs::read_dir(src)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<OsString>>>()
        })();
        let mut names = match listed {
            Ok(names) => names,
            Err(e) => {
                self.error(src, &e);
                return Ok(false);
            }
        };
        names.sort();
        let mut fine = true;
        for name in names {
            fine &= self.transfer(&src.join(&name), dst.join(&name), false)?;
        }
        if !merge && let Err(e) = copy_details(src, dst, info) {
            self.error(src, &e);
        }
        self.job.lock().items_done += 1;
        if self.job.moving
            && !self.later
            && fine
            && let Err(e) = fs::remove_dir(src)
        {
            self.error(src, &e); // refuses if anything is left inside
            fine = false;
        }
        Ok(fine)
    }

    fn file(&mut self, src: &Path, dst: &Path, info: &Metadata) -> Result<(), Halt> {
        let part = dst.with_file_name(format!("{PART}{:08x}", random()));
        let before = self.job.lock().copied;
        let made = self.write(src, &part, info).and_then(|()| Ok(fs::rename(&part, dst)?));
        if let Err(halt) = made {
            let _ = fs::remove_file(&part);
            if matches!(halt, Halt::Failed(_)) {
                self.job.lock().copied = before + info.len();
            }
            return Err(halt);
        }
        if self.job.moving && self.later {
            self.job.lock().kept = true;
        } else if self.job.moving {
            fs::remove_file(src)?;
        }
        Ok(())
    }

    fn write(&mut self, src: &Path, part: &Path, info: &Metadata) -> Result<(), Halt> {
        if info.is_symlink() {
            return Ok(std::os::unix::fs::symlink(fs::read_link(src)?, part)?);
        }
        if !info.is_file() {
            return Err(io::Error::other("This special file cannot be copied").into());
        }
        let mut from = File::open(src)?;
        let mut to = OpenOptions::new().write(true).create_new(true).open(part)?;
        let mut buffer = std::mem::take(&mut self.buffer);
        buffer.resize(CHUNK, 0);
        let copied = self.bytes(&mut from, &mut to, &mut buffer);
        self.buffer = buffer;
        let done = copied?;
        if self.job.moving || done >= FLUSH {
            (self.job.hooks.sync)(&to)?;
        }
        if self.job.moving && done != fs::symlink_metadata(src)?.len() {
            return Err(io::Error::other("The file changed while it was being moved, so the original was kept").into());
        }
        Ok(copy_details(src, part, info)?)
    }

    fn bytes(&mut self, from: &mut File, to: &mut File, buffer: &mut [u8]) -> Result<u64, Halt> {
        let (mut done, mut flushed) = (0, 0);
        loop {
            self.check()?;
            let n = match from.read(buffer) {
                Ok(0) => return Ok(done),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            to.write_all(&buffer[..n])?;
            done += n as u64;
            if done - flushed >= FLUSH {
                to.sync_data()?;
                flushed = done;
            }
            self.count(n as u64);
        }
    }
}

/// A name that is not taken: "Report copy.pdf", or "Report 2.pdf".
pub fn free_name(path: &Path, copy: bool) -> PathBuf {
    let taken = |p: &Path| fs::symlink_metadata(p).is_ok();
    if !copy && !taken(path) {
        return path.to_owned();
    }
    let is_dir = fs::symlink_metadata(path).is_ok_and(|i| i.is_dir());
    let whole = path.file_name().unwrap_or_default();
    let (stem, ext) = match (path.file_stem(), path.extension()) {
        (Some(stem), Some(ext)) if !is_dir && !ext.is_empty() => (stem, Some(ext)),
        _ => (whole, None),
    };
    for n in 1u64.. {
        let mut name = stem.to_owned();
        name.push(match (copy, n) {
            (true, 1) => " copy".into(),
            (true, n) => format!(" copy {n}"),
            (false, n) => format!(" {}", n + 1),
        });
        if let Some(ext) = ext {
            name.push(".");
            name.push(ext);
        }
        let new = path.with_file_name(name);
        if !taken(&new) {
            return new;
        }
    }
    unreachable!()
}

fn random() -> u32 {
    std::hash::RandomState::new().build_hasher().finish() as u32
}

fn is_mount(path: &Path, info: &Metadata) -> bool {
    info.is_dir() && fs::symlink_metadata(path.join("..")).is_ok_and(|up| up.dev() != info.dev() || up.ino() == info.ino())
}

fn c_path(path: &OsStr) -> io::Result<CString> {
    CString::new(path.as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

fn check(result: libc::c_long) -> io::Result<libc::c_long> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

/// Bytes a normal user can still write to the disk holding this path.
pub fn free_space(path: &Path) -> io::Result<u64> {
    let path = c_path(path.as_os_str())?;
    // SAFETY: the path is a valid C string, and statvfs only fills in the struct it is given.
    unsafe {
        let mut disk: libc::statvfs = std::mem::zeroed();
        check(libc::statvfs(path.as_ptr(), &mut disk).into())?;
        Ok(disk.f_bavail as u64 * disk.f_frsize as u64)
    }
}

/// Whether this is on a cloud drive of rclone. It takes files at once but uploads them later, and says nothing if that fails.
fn uploads_later(path: &Path) -> bool {
    let Ok(device) = fs::metadata(path).map(|i| i.dev()) else { return false };
    let device = format!("{}:{}", libc::major(device), libc::minor(device));
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    mounts.lines().any(|l| l.split(' ').nth(2) == Some(&device) && l.contains(" - fuse.rclone "))
}

/// Copies dates, extended attributes and permissions, permissions last as they may forbid the rest.
fn copy_details(src: &Path, dst: &Path, info: &Metadata) -> io::Result<()> {
    let (from, to) = (c_path(src.as_os_str())?, c_path(dst.as_os_str())?);
    let times = [
        libc::timespec { tv_sec: info.atime(), tv_nsec: info.atime_nsec() },
        libc::timespec { tv_sec: info.mtime(), tv_nsec: info.mtime_nsec() },
    ];
    // SAFETY: both paths are valid C strings, and every buffer is passed with its own length.
    unsafe {
        check(libc::utimensat(libc::AT_FDCWD, to.as_ptr(), times.as_ptr(), 0).into())?;
        let size = libc::listxattr(from.as_ptr(), std::ptr::null_mut(), 0);
        let mut names = vec![0u8; size.max(0) as usize];
        let size = libc::listxattr(from.as_ptr(), names.as_mut_ptr().cast(), names.len());
        names.truncate(size.max(0) as usize);
        for name in names.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            let name = CString::new(name).expect("split at every zero");
            let size = libc::getxattr(from.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0);
            let mut value = vec![0u8; size.max(0) as usize];
            let size = libc::getxattr(from.as_ptr(), name.as_ptr(), value.as_mut_ptr().cast(), value.len());
            if size >= 0 && libc::setxattr(to.as_ptr(), name.as_ptr(), value.as_ptr().cast(), size as usize, 0) < 0 {
                let e = io::Error::last_os_error();
                // Many disks cannot keep these, which is no reason to refuse the copy.
                if !matches!(e.raw_os_error(), Some(libc::EPERM | libc::ENOTSUP | libc::ENODATA | libc::EINVAL | libc::EACCES)) {
                    return Err(e);
                }
            }
        }
    }
    fs::set_permissions(dst, fs::Permissions::from_mode(info.mode() & 0o7777))
}

pub fn describe(e: &io::Error) -> String {
    let known = match e.raw_os_error() {
        Some(libc::EACCES) => "You do not have permission",
        Some(libc::EPERM) => "This is not allowed here",
        Some(libc::ENOENT) => "It no longer exists",
        Some(libc::ENOSPC) => "The disk is full",
        Some(libc::EROFS) => "The disk is read-only",
        Some(libc::ENAMETOOLONG) => "The name is too long for this disk",
        Some(libc::EIO) => "The disk reported an error",
        Some(libc::EFBIG) => "The file is too large for this disk",
        _ => {
            let text = e.to_string();
            return text.split(" (os error").next().unwrap_or_default().to_owned();
        }
    };
    known.to_owned()
}

pub fn human(n: f64) -> String {
    if n < 1000.0 {
        let n = n.max(0.0) as u64;
        return if n == 1 { "1 byte".into() } else { format!("{n} bytes") };
    }
    let mut n = n;
    for unit in ["KB", "MB", "GB", "TB"] {
        n /= 1000.0;
        if n < 999.5 || unit == "TB" {
            return if n >= 100.0 || unit == "KB" { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") };
        }
    }
    unreachable!()
}
