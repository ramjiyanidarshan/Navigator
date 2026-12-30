// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Google Drive as GNOME connects it, through Online Accounts and GVfs.
//!
//! Navigator only reads there. GVfs shows one of several files with the same name, so deleting or replacing
//! something could hit files that nobody saw.
use crate::engine::{Remote, Thing};
use gtk::gio::{self, prelude::*};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const READ_ONLY: &str = "Navigator cannot change files on this Google Drive yet";
const WANTED: &str = "standard::name,standard::display-name,standard::copy-name,standard::type,standard::size,time::modified";

/// The folder of the whole drive that this is on.
pub fn root(path: &Path) -> Option<&Path> {
    let named = |p: &Path, is: fn(&str) -> bool| p.file_name().and_then(|n| n.to_str()).is_some_and(is);
    path.ancestors().find(|p| named(p, |n| n.starts_with("google-drive:")) && p.parent().is_some_and(|up| named(up, |n| n == "gvfs" || n == ".gvfs")))
}

pub fn is(path: &Path) -> bool {
    root(path).is_some()
}

/// GVfs writes a slash in a name as %2F.
pub fn title(name: &str) -> String {
    let parts: Vec<_> = name.split("%25").map(|p| p.replace("%2F", "/").replace("%2E", ".")).collect();
    parts.join("%")
}

fn plain(e: gtk::glib::Error) -> io::Error {
    io::Error::other(e.message().to_owned())
}

pub struct Found {
    pub path: PathBuf,
    /// As Google shows it. The name to copy it under is in `thing`.
    pub title: String,
    pub thing: Thing,
}

fn found(path: PathBuf, info: &gio::FileInfo) -> Found {
    let kind = info.file_type();
    let seconds = info.attribute_uint64("time::modified");
    let name = info.attribute_as_string("standard::copy-name").map_or_else(|| info.name(), |n| PathBuf::from(n.as_str()));
    let thing = Thing {
        name: name.into_os_string(),
        is_dir: kind == gio::FileType::Directory,
        // Google's own documents are converted while they are read.
        size: (kind == gio::FileType::Regular && info.has_attribute("standard::size")).then(|| info.size().max(0) as u64),
        time: (seconds > 0).then(|| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
    };
    Found { path, title: info.display_name().into(), thing }
}

pub fn list(folder: &Path) -> io::Result<Vec<Found>> {
    let files = gio::File::for_path(folder).enumerate_children(WANTED, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).map_err(plain)?;
    let mut out = vec![];
    while let Some(info) = files.next_file(gio::Cancellable::NONE).map_err(plain)? {
        out.push(found(folder.join(info.name()), &info));
    }
    Ok(out)
}

/// The web page of a Google document. None for other files.
pub fn page(path: &Path) -> Option<String> {
    let wanted = "standard::type,standard::target-uri";
    let info = gio::File::for_path(path).query_info(wanted, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).ok()?;
    let page = info.attribute_as_string("standard::target-uri")?;
    (info.file_type() == gio::FileType::Shortcut && page.starts_with("https://")).then(|| page.into())
}

/// Whether this computer has GNOME's connector.
pub fn available() -> bool {
    Path::new("/usr/share/gvfs/mounts/google.mount").exists()
}

pub struct Drive;

impl Remote for Drive {
    fn look(&self, path: &Path) -> io::Result<Thing> {
        let info = gio::File::for_path(path).query_info(WANTED, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).map_err(plain)?;
        Ok(found(path.to_owned(), &info).thing)
    }

    fn list(&self, folder: &Path) -> io::Result<Vec<(PathBuf, Thing)>> {
        Ok(list(folder)?.into_iter().map(|f| (f.path, f.thing)).collect())
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn Read>> {
        let stream = gio::File::for_path(path).read(gio::Cancellable::NONE).map_err(plain)?;
        Ok(Box::new(stream.into_read()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_is_known_by_its_folder() {
        let drive = "/run/user/1000/gvfs/google-drive:host=gmail.com,user=me";
        assert_eq!(root(Path::new(&format!("{drive}/My Drive/a"))), Some(Path::new(drive)));
        assert!(is(Path::new(drive)));
        for other in ["/home/me/google-drive:x/a", "/run/user/1000/gvfs/sftp:host=x/google-drive:y", "/"] {
            assert!(!is(Path::new(other)), "{other}");
        }
        assert_eq!(title("50%25 a%2Fb"), "50% a/b");
        assert_eq!(title("a%252F"), "a%2F");
    }
}
