// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Unpacks archives. The system's libarchive reads them; everything is written here.
//!
//! Safety rules, besides those of copying:
//! - Everything goes into a new hidden folder first, and gets its real name only once all of it is there.
//! - Nothing in an archive can be written outside that folder. Links are made last, so no file can go through one.
use super::*;
use std::collections::HashSet;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::FileTimes;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::FileExt;
use std::path::Component;
use std::sync::OnceLock;
use std::time::SystemTime;

/// Asks for the password of an archive. The second value tells whether the last one was wrong.
pub type AskPassword = Box<dyn Fn(&Path, bool) -> Option<String> + Send + Sync>;

/// Stop unpacking when the disk has less than this left, as the full size is not always known beforehand.
const SPARE: u64 = 50 << 20;
/// One compressed file rather than an archive, unless there is a tar inside.
const SINGLE: [&str; 7] = ["gz", "bz2", "xz", "zst", "lz4", "lz", "lzma"];
/// These say at once how much is inside.
const SIZED: [&str; 3] = ["zip", "7z", "rar"];
const OTHERS: [&str; 9] = ["tar", "tgz", "tbz", "tbz2", "txz", "tzst", "cab", "lha", "lzh"];

fn ending(name: &str) -> String {
    name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, e)| e.to_lowercase()).unwrap_or_default()
}

/// Whether Navigator can unpack a file with this name.
pub fn is_archive(name: &str) -> bool {
    let e = ending(name);
    [&SINGLE[..], &SIZED, &OTHERS].iter().any(|all| all.contains(&e.as_str()))
}

/// "Photos.tar.gz" becomes "Photos".
fn stem(name: &str) -> &str {
    let short = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    match short.rsplit_once('.') {
        Some((stem, "tar" | "TAR")) if !stem.is_empty() => stem,
        _ => short,
    }
}

// ---- libarchive ----
type Archive = *mut c_void;
type Entry = *mut c_void;
const EOF: c_int = 1;
const WARN: c_int = -20;
const RAW: c_int = 0x90000;

macro_rules! library {
    ($($name:ident: fn($($arg:ty),*) $(-> $out:ty)?;)*) => {
        /// The functions used here. Loaded when first needed, so Navigator also starts without the library.
        struct Library { $($name: unsafe extern "C" fn($($arg),*) $(-> $out)?,)* }

        impl Library {
            fn load() -> Option<Self> {
                // SAFETY: the names and types below are those of archive.h and archive_entry.h, version 3.
                unsafe {
                    let lib = libc::dlopen(c"libarchive.so.13".as_ptr(), libc::RTLD_NOW);
                    if lib.is_null() {
                        return None;
                    }
                    Some(Library { $($name: {
                        let found = libc::dlsym(lib, concat!(stringify!($name), "\0").as_ptr().cast());
                        if found.is_null() {
                            return None;
                        }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $out)?>(found)
                    },)* })
                }
            }
        }
    };
}

library! {
    archive_read_new: fn() -> Archive;
    archive_read_free: fn(Archive) -> c_int;
    archive_read_support_filter_gzip: fn(Archive) -> c_int;
    archive_read_support_filter_bzip2: fn(Archive) -> c_int;
    archive_read_support_filter_xz: fn(Archive) -> c_int;
    archive_read_support_filter_lzma: fn(Archive) -> c_int;
    archive_read_support_filter_zstd: fn(Archive) -> c_int;
    archive_read_support_filter_lz4: fn(Archive) -> c_int;
    archive_read_support_filter_lzip: fn(Archive) -> c_int;
    archive_read_support_format_tar: fn(Archive) -> c_int;
    archive_read_support_format_gnutar: fn(Archive) -> c_int;
    archive_read_support_format_zip: fn(Archive) -> c_int;
    archive_read_support_format_7zip: fn(Archive) -> c_int;
    archive_read_support_format_rar: fn(Archive) -> c_int;
    archive_read_support_format_rar5: fn(Archive) -> c_int;
    archive_read_support_format_cab: fn(Archive) -> c_int;
    archive_read_support_format_lha: fn(Archive) -> c_int;
    archive_read_support_format_raw: fn(Archive) -> c_int;
    archive_read_add_passphrase: fn(Archive, *const c_char) -> c_int;
    archive_read_open_filename: fn(Archive, *const c_char, usize) -> c_int;
    archive_read_next_header: fn(Archive, *mut Entry) -> c_int;
    archive_read_data_block: fn(Archive, *mut *const c_void, *mut usize, *mut i64) -> c_int;
    archive_format: fn(Archive) -> c_int;
    archive_filter_bytes: fn(Archive, c_int) -> i64;
    archive_error_string: fn(Archive) -> *const c_char;
    archive_errno: fn(Archive) -> c_int;
    archive_entry_pathname: fn(Entry) -> *const c_char;
    archive_entry_pathname_utf8: fn(Entry) -> *const c_char;
    archive_entry_symlink: fn(Entry) -> *const c_char;
    archive_entry_symlink_utf8: fn(Entry) -> *const c_char;
    archive_entry_hardlink: fn(Entry) -> *const c_char;
    archive_entry_hardlink_utf8: fn(Entry) -> *const c_char;
    archive_entry_filetype: fn(Entry) -> libc::mode_t;
    archive_entry_perm: fn(Entry) -> libc::mode_t;
    archive_entry_size: fn(Entry) -> i64;
    archive_entry_mtime: fn(Entry) -> libc::time_t;
    archive_entry_mtime_is_set: fn(Entry) -> c_int;
}

fn library() -> io::Result<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY.get_or_init(Library::load).as_ref().ok_or_else(|| io::Error::other("Install “libarchive” to unpack files"))
}

/// Reads names as UTF-8 in this thread, whatever language the computer is set to.
struct Utf8(libc::locale_t, libc::locale_t);

impl Utf8 {
    fn new() -> Self {
        // SAFETY: the name is a valid C string, and uselocale changes this thread only.
        unsafe {
            let new = libc::newlocale(libc::LC_CTYPE_MASK, c"C.UTF-8".as_ptr(), std::ptr::null_mut());
            Utf8(new, if new.is_null() { new } else { libc::uselocale(new) })
        }
    }
}

impl Drop for Utf8 {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: puts back what was there before, then frees what nothing uses any more.
            unsafe {
                libc::uselocale(self.1);
                libc::freelocale(self.0);
            }
        }
    }
}

enum Stop {
    Password,
    Halt(Halt),
}

impl From<Halt> for Stop {
    fn from(h: Halt) -> Self {
        Stop::Halt(h)
    }
}

impl From<io::Error> for Stop {
    fn from(e: io::Error) -> Self {
        Stop::Halt(Halt::Failed(e))
    }
}

/// What an archive says about one of its items.
struct Found {
    name: OsString,
    kind: libc::mode_t,
    mode: u32,
    size: u64,
    time: Option<SystemTime>,
    symlink: Option<OsString>,
    hardlink: Option<OsString>,
}

/// An open archive.
struct Reader {
    lib: &'static Library,
    archive: Archive,
    password: bool,
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: made by archive_read_new and freed only here.
        unsafe { (self.lib.archive_read_free)(self.archive) };
    }
}

impl Reader {
    fn open(path: &Path, password: Option<&str>) -> Result<Self, Stop> {
        let lib = library()?;
        let file = c_path(path.as_os_str())?;
        // SAFETY: the archive is valid until it is dropped, and the strings live through each call.
        unsafe {
            let reader = Reader { lib, archive: (lib.archive_read_new)(), password: password.is_some() };
            let a = reader.archive;
            if a.is_null() {
                return Err(io::Error::from_raw_os_error(libc::ENOMEM).into());
            }
            // Only what is needed: some of the library's other formats run programs or read other files.
            for support in [
                lib.archive_read_support_filter_gzip,
                lib.archive_read_support_filter_bzip2,
                lib.archive_read_support_filter_xz,
                lib.archive_read_support_filter_lzma,
                lib.archive_read_support_filter_zstd,
                lib.archive_read_support_filter_lz4,
                lib.archive_read_support_filter_lzip,
                lib.archive_read_support_format_tar,
                lib.archive_read_support_format_gnutar,
                lib.archive_read_support_format_zip,
                lib.archive_read_support_format_7zip,
                lib.archive_read_support_format_rar,
                lib.archive_read_support_format_rar5,
                lib.archive_read_support_format_cab,
                lib.archive_read_support_format_lha,
            ] {
                support(a);
            }
            if SINGLE.contains(&ending(&path.to_string_lossy()).as_str()) {
                (lib.archive_read_support_format_raw)(a);
            }
            if let Some(word) = password.and_then(|p| CString::new(p).ok()).filter(|p| !p.is_empty()) {
                (lib.archive_read_add_passphrase)(a, word.as_ptr());
            }
            reader.good((lib.archive_read_open_filename)(a, file.as_ptr(), 1 << 18))?;
            Ok(reader)
        }
    }

    /// Turns the library's complaint into a plain one.
    fn good(&self, result: c_int) -> Result<(), Stop> {
        if result >= WARN {
            return Ok(());
        }
        // SAFETY: the archive is valid, and the text is copied before anything else is called.
        let (text, code) = unsafe {
            let text = (self.lib.archive_error_string)(self.archive);
            let text = if text.is_null() { String::new() } else { CStr::from_ptr(text).to_string_lossy().to_lowercase() };
            (text, (self.lib.archive_errno)(self.archive))
        };
        if text.contains("passphrase") {
            return Err(Stop::Password);
        }
        if text.contains("encrypt") {
            return Err(io::Error::other("Navigator cannot open this kind of password protection").into());
        }
        if [libc::EACCES, libc::ENOENT, libc::EIO, libc::EPERM].contains(&code) {
            return Err(io::Error::from_raw_os_error(code).into());
        }
        // The weak old zip protection lets some wrong passwords through, and then the contents make no sense.
        if self.password {
            return Err(Stop::Password);
        }
        Err(io::Error::other("This file is damaged, or not an archive that Navigator can open").into())
    }

    fn next(&self) -> Result<Option<Found>, Stop> {
        let lib = self.lib;
        let mut e: Entry = std::ptr::null_mut();
        // SAFETY: the entry belongs to the archive and stays valid until the next header; all text is copied here.
        unsafe {
            let result = (lib.archive_read_next_header)(self.archive, &mut e);
            if result == EOF {
                return Ok(None);
            }
            self.good(result)?;
            let text = |utf8: unsafe extern "C" fn(Entry) -> *const c_char, raw: unsafe extern "C" fn(Entry) -> *const c_char| {
                [utf8(e), raw(e)].into_iter().find(|t| !t.is_null()).map(|t| OsString::from_vec(CStr::from_ptr(t).to_bytes().to_vec()))
            };
            let seconds = (lib.archive_entry_mtime)(e);
            let time = u64::try_from(seconds).ok().filter(|_| (lib.archive_entry_mtime_is_set)(e) != 0);
            Ok(Some(Found {
                name: text(lib.archive_entry_pathname_utf8, lib.archive_entry_pathname).unwrap_or_default(),
                kind: (lib.archive_entry_filetype)(e),
                mode: (lib.archive_entry_perm)(e) & 0o777,
                size: (lib.archive_entry_size)(e).try_into().unwrap_or(0),
                time: time.and_then(|s| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(s))),
                symlink: text(lib.archive_entry_symlink_utf8, lib.archive_entry_symlink),
                hardlink: text(lib.archive_entry_hardlink_utf8, lib.archive_entry_hardlink),
            }))
        }
    }

    /// The next piece of the current file, and where in the file it goes.
    fn block(&self) -> Result<Option<(&[u8], u64)>, Stop> {
        let (mut data, mut size, mut offset) = (std::ptr::null(), 0, 0);
        // SAFETY: the library fills in all three, and the piece stays valid until the next call, which the caller waits with.
        unsafe {
            let result = (self.lib.archive_read_data_block)(self.archive, &mut data, &mut size, &mut offset);
            if result == EOF {
                return Ok(None);
            }
            self.good(result)?;
            let piece = if size == 0 { &[][..] } else { std::slice::from_raw_parts(data.cast(), size) };
            Ok(Some((piece, offset.try_into().unwrap_or(0))))
        }
    }

    /// Whether this is one compressed file, without any names.
    fn single(&self) -> bool {
        // SAFETY: the archive is valid.
        unsafe { (self.lib.archive_format)(self.archive) == RAW }
    }

    /// How much of the archive itself has been read.
    fn position(&self) -> u64 {
        // SAFETY: the archive is valid.
        unsafe { (self.lib.archive_filter_bytes)(self.archive, -1) }.try_into().unwrap_or(0)
    }
}

/// Where an item goes inside `root`. None for a name that would leave it.
fn inside(root: &Path, name: &OsStr) -> Option<PathBuf> {
    let mut path = root.to_owned();
    for part in Path::new(name).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::ParentDir => return None,
            _ => (),
        }
    }
    Some(path)
}

/// Renames to `wanted`, or to a name with a number. Never replaces, even when another program is just as quick.
pub(super) fn rename_free(from: &Path, wanted: &Path) -> io::Result<PathBuf> {
    loop {
        let to = free_name(wanted, false);
        let (a, b) = (c_path(from.as_os_str())?, c_path(to.as_os_str())?);
        // SAFETY: both paths are valid C strings.
        let result = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) };
        match check(result.into()).map_err(|e| (e.raw_os_error(), e)) {
            Ok(_) => return Ok(to),
            Err((Some(libc::EEXIST), _)) => (), // taken a moment ago: find the next one
            // Some disks cannot promise this.
            Err((Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP), _)) => return fs::rename(from, &to).map(|()| to),
            Err((_, e)) => return Err(e),
        }
    }
}

fn set_time(path: &Path, time: Option<SystemTime>) {
    if let (Some(time), Ok(file)) = (time, File::open(path)) {
        let _ = file.set_times(FileTimes::new().set_modified(time)); // not every disk can keep it
    }
}

impl Worker<'_> {
    pub(super) fn extract(&mut self, ask: &AskPassword) -> Result<(), Halt> {
        let job = self.job;
        let _names = Utf8::new();
        if !job.folder.is_dir() {
            return Err(io::Error::other("The destination folder no longer exists").into());
        }
        let mut sizes = vec![];
        for src in &job.sources {
            self.check()?;
            let (size, items) = self.measure(src)?;
            sizes.push(size);
            let mut p = job.lock();
            p.total += size;
            p.items += items;
        }
        let free = (job.hooks.free)(&job.folder)?;
        let needed = job.lock().total;
        if needed > free {
            return Err(io::Error::other(format!("Not enough space: {} needed, {} free", human(needed as f64), human(free as f64))).into());
        }
        job.lock().state = State::Running;
        let mut end = 0;
        for (src, size) in job.sources.iter().zip(sizes) {
            end += size;
            match self.unpack(src, ask) {
                Err(Halt::Failed(e)) if job.sources.len() > 1 && e.raw_os_error() != Some(libc::ENOSPC) => self.error(src, &e),
                other => other?,
            }
            job.lock().copied = end;
        }
        if job.lock().made.is_empty() {
            return Err(io::Error::other("Nothing was extracted").into());
        }
        Ok(())
    }

    /// The bytes to count and the number of items, if the archive tells. If not, its own size is counted instead.
    fn measure(&mut self, src: &Path) -> Result<(u64, u64), Halt> {
        let own = fs::metadata(src)?.len();
        if !SIZED.contains(&ending(&src.to_string_lossy()).as_str()) {
            return Ok((own, 0));
        }
        // Anything wrong with it is reported when it is unpacked.
        let Ok(reader) = Reader::open(src, None) else { return Ok((own, 0)) };
        let (mut size, mut items) = (0u64, 0);
        while let Ok(Some(found)) = reader.next() {
            self.check()?;
            size = size.saturating_add(found.size);
            items += 1;
        }
        Ok((size, items))
    }

    fn unpack(&mut self, src: &Path, ask: &AskPassword) -> Result<(), Halt> {
        let (before, items) = {
            let mut p = self.job.lock();
            p.current = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
            (p.copied, p.items_done)
        };
        let mut password: Option<String> = None;
        loop {
            let part = self.job.folder.join(format!("{PART}{:08x}", random()));
            fs::DirBuilder::new().mode(0o700).create(&part)?;
            let done = self.fill(src, &part, password.as_deref()).and_then(|()| Ok(self.place(src, &part)?));
            if done.is_err() {
                let _ = fs::remove_dir_all(&part);
            }
            match done {
                Ok(made) => {
                    self.job.lock().made.push(made);
                    return Ok(());
                }
                Err(Stop::Halt(halt)) => return Err(halt),
                Err(Stop::Password) => {
                    self.recent.clear();
                    password = Some(ask(src, password.is_some()).ok_or(Halt::Cancelled)?);
                    let mut p = self.job.lock();
                    (p.copied, p.items_done) = (before, items);
                }
            }
        }
    }

    /// Unpacks everything into `root`, which is new and empty.
    fn fill(&mut self, src: &Path, root: &Path, password: Option<&str>) -> Result<(), Stop> {
        let reader = Reader::open(src, password)?;
        let file_name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let sized = SIZED.contains(&ending(&file_name).as_str());
        let (mut links, mut folders, mut position, mut unchecked) = (vec![], vec![], 0, 0);
        let mut problems: HashSet<PathBuf> = HashSet::new();
        while let Some(mut found) = reader.next()? {
            self.check()?;
            let single = reader.single();
            if single {
                found.name = stem(&file_name).into(); // a single file does not carry its name
            }
            let shown = found.name.to_string_lossy().into_owned();
            self.job.lock().current = shown.clone();
            let Some(path) = inside(root, &found.name) else {
                self.error(Path::new(&shown), &io::Error::other("Left out, because it would end up outside this folder"));
                continue;
            };
            if path == root {
                if found.name.is_empty() {
                    self.error(src, &io::Error::other("Something inside has a name that cannot be read"));
                }
                continue;
            }
            let made = (|| {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?; // no links exist yet, so this stays inside
                }
                if let Some(to) = &found.hardlink {
                    let to = inside(root, to).ok_or_else(|| io::Error::other("Left out, because it points outside this folder"))?;
                    return fs::hard_link(to, &path).map(|()| None);
                }
                match found.kind {
                    libc::S_IFDIR => {
                        fs::create_dir_all(&path)?;
                        folders.push((path.clone(), found.mode, found.time));
                        Ok(None)
                    }
                    libc::S_IFLNK => {
                        links.push((path.clone(), found.symlink.clone().unwrap_or_default()));
                        Ok(None)
                    }
                    libc::S_IFREG | 0 => {
                        // The same name twice: the later one counts.
                        if fs::symlink_metadata(&path).is_ok_and(|i| !i.is_dir()) {
                            fs::remove_file(&path)?;
                        }
                        OpenOptions::new().write(true).create_new(true).open(&path).map(Some)
                    }
                    _ => Err(io::Error::other("Left out, because it is a special file")),
                }
            })();
            let file = match made {
                Ok(file) => file,
                Err(e) if e.raw_os_error() == Some(libc::ENOSPC) => return Err(e.into()),
                Err(e) => {
                    self.error(Path::new(&shown), &e);
                    problems.insert(path);
                    continue;
                }
            };
            if let Some(file) = file {
                let (mut end, mut flushed) = (0, 0);
                while let Some((piece, offset)) = reader.block()? {
                    self.check()?;
                    file.write_all_at(piece, offset)?;
                    end = end.max(offset + piece.len() as u64);
                    unchecked += piece.len() as u64;
                    if end - flushed >= FLUSH {
                        file.sync_data()?;
                        flushed = end;
                    }
                    if unchecked >= FLUSH {
                        unchecked = 0;
                        if (self.job.hooks.free)(root)? < SPARE {
                            return Err(io::Error::from_raw_os_error(libc::ENOSPC).into());
                        }
                    }
                    let now = reader.position().max(position);
                    self.count(if sized { piece.len() as u64 } else { now - position });
                    position = now;
                }
                if !single {
                    file.set_len(end.max(found.size))?; // ends in a gap
                    file.set_permissions(fs::Permissions::from_mode(found.mode | 0o600))?;
                }
                if let Some(time) = found.time {
                    let _ = file.set_times(FileTimes::new().set_modified(time));
                }
            }
            self.job.lock().items_done += 1;
        }
        for (path, to) in links {
            if let Err(e) = std::os::unix::fs::symlink(&to, &path) {
                self.error(path.strip_prefix(root).unwrap_or(&path), &e);
            }
        }
        for (path, mode, time) in folders.into_iter().rev().filter(|(p, ..)| !problems.contains(p)) {
            if fs::symlink_metadata(&path).is_ok_and(|i| i.is_dir()) {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(mode | 0o700));
                set_time(&path, time);
            }
        }
        Ok(())
    }

    /// Gives the finished result its real name: the one thing inside, or else a folder named after the archive.
    fn place(&mut self, src: &Path, part: &Path) -> Result<PathBuf, Halt> {
        let names = fs::read_dir(part)?.map(|e| Ok(e?.file_name())).collect::<io::Result<Vec<_>>>()?;
        let folder = &self.job.folder;
        match names.as_slice() {
            [] => Err(io::Error::other("This archive is empty").into()),
            // One hidden item would seem to vanish, so that gets a folder too.
            [one] if !one.as_bytes().starts_with(b".") => {
                let to = rename_free(&part.join(one), &folder.join(one))?;
                fs::remove_dir(part)?;
                Ok(to)
            }
            _ => {
                fs::set_permissions(part, fs::Permissions::from_mode(0o755))?;
                Ok(rename_free(part, &folder.join(stem(&src.file_name().unwrap_or_default().to_string_lossy())))?)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archives_are_known_by_name() {
        for name in ["a.zip", "A.ZIP", "a.tar.gz", "a.7z", "a.rar", "a.tgz", "notes.txt.gz"] {
            assert!(is_archive(name), "{name}");
        }
        for name in ["zip", ".zip", "a.txt", "a.docx", "a.deb", "a.zip.txt", ""] {
            assert!(!is_archive(name), "{name}");
        }
        assert_eq!([stem("a.tar.gz"), stem("a.b.zip"), stem("notes.txt.gz"), stem(".tar.gz")], ["a", "a.b", "notes.txt", ".tar"]);
    }
}
