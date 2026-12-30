// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Reads folders in the background and keeps them up to date.
use crate::engine::{PART, describe};
use crate::gdrive;
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const TRASH: &str = "trash:///";

pub fn is_trash(path: &Path) -> bool {
    path.as_os_str() == TRASH
}

/// What a kind of file is called and looks like.
pub struct Kind {
    pub mime: glib::GString,
    pub icon: gio::Icon,
    pub label: glib::GString,
}

fn kind_of(name: &str, is_dir: bool) -> Rc<Kind> {
    thread_local!(static KINDS: RefCell<HashMap<String, Rc<Kind>>> = RefCell::default());
    let ext = Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
    let key = if is_dir { "/".into() } else { ext.unwrap_or_else(|| name.to_owned()) };
    KINDS.with_borrow_mut(|kinds| {
        kinds
            .entry(key)
            .or_insert_with(|| {
                let mime = if is_dir { "inode/directory".into() } else { gio::content_type_guess(Some(name), None::<&[u8]>).0 };
                let label = if is_dir { "Folder".into() } else { gio::content_type_get_description(&mime) };
                Rc::new(Kind { icon: gio::content_type_get_icon(&mime), mime, label })
            })
            .clone()
    })
}

/// What was read about one file. Plain data, so any thread can make it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// None for things in the Trash, which have a `uri` and an `origin` instead.
    pub path: Option<PathBuf>,
    pub name: String,
    pub size: u64,
    /// Seconds and nanoseconds.
    pub mtime: (i64, i64),
    pub is_dir: bool,
    pub uri: Option<String>,
    pub origin: Option<PathBuf>,
}

impl Row {
    fn new(path: PathBuf, info: &Metadata) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Row { path: Some(path), name, size: info.len(), mtime: (info.mtime(), info.mtime_nsec()), is_dir: info.is_dir(), uri: None, origin: None }
    }
}

impl Row {
    fn from_drive(f: gdrive::Found) -> Self {
        let time = f.thing.time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
        Row { path: Some(f.path), name: f.title, size: f.thing.size.unwrap_or(0), mtime: (time, 0), is_dir: f.thing.is_dir, uri: None, origin: None }
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Item {
        pub row: OnceCell<Row>,
        pub kind: OnceCell<Rc<Kind>>,
        pub key: OnceCell<glib::FilenameCollationKey>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Item {
        const NAME: &'static str = "NavigatorItem";
        type Type = super::Item;
    }

    impl ObjectImpl for Item {}
}

glib::wrapper! {
    /// One file or folder on show.
    pub struct Item(ObjectSubclass<imp::Item>);
}

impl std::ops::Deref for Item {
    type Target = Row;
    fn deref(&self) -> &Row {
        self.imp().row.get().expect("set when made")
    }
}

impl Item {
    pub fn new(row: Row) -> Self {
        let item: Self = glib::Object::new();
        let _ = item.imp().kind.set(kind_of(&row.name, row.is_dir));
        let _ = item.imp().key.set(glib::FilenameCollationKey::from(row.name.to_lowercase().as_str()));
        let _ = item.imp().row.set(row);
        item
    }

    pub fn kind(&self) -> &Kind {
        self.imp().kind.get().expect("set when made")
    }

    pub fn uri(&self) -> String {
        match (&self.uri, &self.path) {
            (Some(uri), _) => uri.clone(),
            (None, Some(path)) => gio::File::for_path(path).uri().into(),
            _ => String::new(),
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        self.imp().key.get().cmp(&other.imp().key.get())
    }
}

pub fn read(path: &Path, hidden: bool) -> Result<Vec<Row>, String> {
    if is_trash(path) {
        return read_trash().map_err(|e| e.message().to_owned());
    }
    if gdrive::is(path) {
        let all = gdrive::list(path).map_err(|e| describe(&e))?;
        return Ok(all.into_iter().filter(|f| hidden || !f.title.starts_with('.')).map(Row::from_drive).collect());
    }
    let mut out = vec![];
    for e in fs::read_dir(path).map_err(|e| describe(&e))? {
        let e = e.map_err(|e| describe(&e))?;
        let name = e.file_name();
        let name = name.as_encoded_bytes();
        if name.starts_with(PART.as_bytes()) || (!hidden && name.starts_with(b".")) {
            continue;
        }
        // The second look is for broken links.
        if let Ok(info) = fs::metadata(e.path()).or_else(|_| e.metadata()) {
            out.push(Row::new(e.path(), &info));
        }
    }
    Ok(out)
}

fn read_trash() -> Result<Vec<Row>, glib::Error> {
    let wanted = "standard::name,standard::display-name,standard::size,standard::type,trash::orig-path,trash::deletion-date";
    let files = gio::File::for_uri(TRASH).enumerate_children(wanted, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)?;
    let mut out = vec![];
    while let Some(info) = files.next_file(gio::Cancellable::NONE)? {
        out.push(Row {
            path: None,
            name: info.display_name().into(),
            size: info.size().max(0) as u64,
            mtime: (info.deletion_date().map_or(0, |d| d.to_unix()), 0),
            is_dir: info.file_type() == gio::FileType::Directory,
            uri: Some(files.child(&info).uri().into()),
            origin: info.attribute_byte_string("trash::orig-path").map(|p| PathBuf::from(p.as_str())),
        });
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Date,
    Size,
    Kind,
}

impl SortBy {
    pub const ALL: [(SortBy, &'static str); 4] = [(SortBy::Name, "name"), (SortBy::Date, "date"), (SortBy::Size, "size"), (SortBy::Kind, "kind")];

    pub fn key(self) -> &'static str {
        Self::ALL.iter().find(|s| s.0 == self).expect("all are listed").1
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().find(|s| s.1 == key).map(|s| s.0)
    }
}

/// How folders are sorted. Shared by every view of a window.
pub struct Order {
    pub by: Cell<SortBy>,
    pub reverse: Cell<bool>,
    pub folders_first: Cell<bool>,
    pub hidden: Cell<bool>,
}

impl Order {
    fn sort(&self, items: &mut [Item]) {
        let size = |i: &Item| if i.is_dir { None } else { Some(i.size) };
        items.sort_by(|a, b| {
            let first = match self.by.get() {
                SortBy::Name => Ordering::Equal,
                SortBy::Size => size(a).cmp(&size(b)),
                SortBy::Date => a.mtime.cmp(&b.mtime),
                SortBy::Kind => a.kind().label.cmp(&b.kind().label),
            };
            let order = first.then_with(|| a.compare(b));
            let order = if self.reverse.get() { order.reverse() } else { order };
            if self.folders_first.get() { b.is_dir.cmp(&a.is_dir).then(order) } else { order }
        });
    }
}

type Loaded = Box<dyn Fn(&Rc<Folder>)>;

/// The contents of one folder, or what a search has found below it.
pub struct Folder {
    pub path: PathBuf,
    pub store: gio::ListStore,
    pub error: RefCell<Option<String>>,
    order: Rc<Order>,
    loaded: Option<Loaded>,
    watch: Option<gio::FileMonitor>,
    timer: RefCell<Option<glib::SourceId>>,
    closed: Cell<bool>,
    ticket: Cell<u32>,
    last: Cell<Option<Instant>>,
    busy: Cell<u32>,
}

impl Folder {
    fn make(path: &Path, order: &Rc<Order>, loaded: Option<Loaded>, watch: Option<gio::FileMonitor>) -> Rc<Self> {
        Rc::new(Folder {
            path: path.to_owned(),
            store: gio::ListStore::new::<Item>(),
            error: RefCell::default(),
            order: order.clone(),
            loaded,
            watch,
            timer: RefCell::default(),
            closed: Cell::new(false),
            ticket: Cell::new(0),
            last: Cell::new(None),
            busy: Cell::new(0),
        })
    }

    pub fn new(path: &Path, order: &Rc<Order>, loaded: Option<Loaded>) -> Rc<Self> {
        let file = if is_trash(path) { gio::File::for_uri(TRASH) } else { gio::File::for_path(path) };
        let watch = file.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE).ok();
        let folder = Self::make(path, order, loaded, watch);
        if let Some(watch) = &folder.watch {
            let weak = Rc::downgrade(&folder);
            watch.connect_changed(move |_, file, other, _| {
                let ours = file.basename().is_some_and(|n| n.as_os_str().as_encoded_bytes().starts_with(PART.as_bytes()));
                if let Some(folder) = weak.upgrade()
                    && (!ours || other.is_some())
                {
                    folder.changed();
                }
            });
        }
        folder.refresh();
        folder
    }

    /// A folder that is filled by a search.
    pub fn results(path: &Path, order: &Rc<Order>) -> Rc<Self> {
        Self::make(path, order, None, None)
    }

    fn changed(self: &Rc<Self>) {
        if self.timer.borrow().is_some() || self.closed.get() {
            return;
        }
        // Quick at first; folders that keep changing are re-read about once a second.
        let recent = self.last.get().is_some_and(|t| t.elapsed() < Duration::from_millis(1500));
        self.busy.set(if recent { self.busy.get() + 1 } else { 0 });
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(if self.busy.get() < 4 { 150 } else { 1000 }), move || {
            if let Some(folder) = weak.upgrade() {
                folder.timer.take();
                folder.refresh();
            }
        });
        self.timer.replace(Some(id));
    }

    fn refresh(self: &Rc<Self>) {
        let ticket = self.ticket.get() + 1;
        self.ticket.set(ticket);
        let (weak, path, hidden) = (Rc::downgrade(self), self.path.clone(), self.order.hidden.get());
        glib::spawn_future_local(async move {
            let rows = gio::spawn_blocking(move || read(&path, hidden)).await.unwrap_or_else(|_| Err("This folder could not be read".into()));
            if let Some(folder) = weak.upgrade()
                && !folder.closed.get()
                && ticket == folder.ticket.get()
            {
                folder.show(rows);
            }
        });
    }

    fn show(self: &Rc<Self>, rows: Result<Vec<Row>, String>) {
        self.last.set(Some(Instant::now()));
        let (rows, error) = match rows {
            Ok(rows) => (rows, None),
            Err(e) => (vec![], Some(e)),
        };
        let mut old: HashMap<(Option<PathBuf>, Option<String>), Item> = self.items().into_iter().map(|i| ((i.path.clone(), i.uri.clone()), i)).collect();
        let items = rows
            .into_iter()
            .map(|row| match old.remove(&(row.path.clone(), row.uri.clone())) {
                Some(was) if *was == row => was,
                _ => Item::new(row),
            })
            .collect();
        self.error.replace(error);
        self.put(items);
        if let Some(loaded) = &self.loaded {
            loaded(self);
        }
    }

    pub fn items(&self) -> Vec<Item> {
        self.store.iter::<Item>().filter_map(Result::ok).collect()
    }

    /// Adds what a search found, unsorted, so nothing jumps around while it runs.
    pub fn found(&self, rows: Vec<Row>) {
        let items: Vec<_> = rows.into_iter().map(Item::new).collect();
        self.store.extend_from_slice(&items);
    }

    pub fn resort(&self) {
        self.put(self.items());
    }

    /// Replaces only the part that differs, so selection and scrolling stay put.
    fn put(&self, mut new: Vec<Item>) {
        self.order.sort(&mut new);
        let old = self.items();
        let a = old.iter().zip(&new).take_while(|(x, y)| x == y).count();
        let b = old[a..].iter().rev().zip(new[a..].iter().rev()).take_while(|(x, y)| x == y).count();
        if a + b < old.len().max(new.len()) {
            self.store.splice(a as u32, (old.len() - a - b) as u32, &new[a..new.len() - b]);
        }
    }

    pub fn close(&self) {
        self.closed.set(true);
        if let Some(watch) = &self.watch {
            watch.cancel();
        }
        if let Some(timer) = self.timer.take() {
            timer.remove();
        }
    }
}

/// Looks through sub-folders by name. Calls `found(rows, finished)` as it goes.
pub fn search(root: &Path, text: &str, hidden: bool, stop: &Arc<AtomicBool>, found: impl Fn(Vec<Row>, bool)) {
    let text = text.to_lowercase();
    let (mut batch, mut count, mut last) = (vec![], 0, Instant::now());
    let mut waiting = vec![root.to_owned()];
    while let Some(base) = waiting.pop() {
        let mut inside = vec![];
        if gdrive::is(&base) {
            for row in read(&base, hidden).unwrap_or_default() {
                inside.extend(row.path.clone().filter(|_| row.is_dir));
                if row.name.to_lowercase().contains(&text) {
                    batch.push(row);
                    count += 1;
                }
            }
            if stop.load(Relaxed) {
                return;
            }
        }
        let normal = (!gdrive::is(&base)).then_some(&base);
        for e in normal.into_iter().flat_map(fs::read_dir).flatten().flatten() {
            if stop.load(Relaxed) {
                return;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if !hidden && name.starts_with('.') {
                continue;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                inside.push(e.path()); // links are listed but not followed
            }
            if name.to_lowercase().contains(&text)
                && let Ok(info) = fs::metadata(e.path())
            {
                batch.push(Row::new(e.path(), &info));
                count += 1;
            }
        }
        inside.sort_by(|a, b| b.cmp(a));
        waiting.extend(inside);
        if !batch.is_empty() && last.elapsed() > Duration::from_millis(200) {
            found(std::mem::take(&mut batch), false);
            last = Instant::now();
        }
        if count >= 1000 {
            break;
        }
    }
    found(batch, true);
}

/// The size of all files in a folder, and how many there are. None when stopped.
pub fn measure(root: &Path, stop: &AtomicBool) -> Option<(u64, u64)> {
    let (mut size, mut count, mut waiting) = (0, 0, vec![root.to_owned()]);
    while let Some(base) = waiting.pop() {
        if gdrive::is(&base) {
            if stop.load(Relaxed) {
                return None;
            }
            for row in read(&base, true).unwrap_or_default() {
                match row.path.filter(|_| row.is_dir) {
                    Some(folder) => waiting.push(folder),
                    None => (size, count) = (size + row.size, count + 1),
                }
            }
            continue;
        }
        for e in fs::read_dir(&base).into_iter().flatten().flatten() {
            if stop.load(Relaxed) {
                return None;
            }
            match e.metadata() {
                Ok(info) if info.is_dir() => waiting.push(e.path()),
                Ok(info) => {
                    size += info.len();
                    count += 1;
                }
                Err(_) => (),
            }
        }
    }
    Some((size, count))
}

/// The folders bookmarked in Files.
pub fn bookmarks() -> Vec<(String, PathBuf)> {
    let list: io::Result<String> = fs::read_to_string(glib::user_config_dir().join("gtk-3.0/bookmarks"));
    let one = |line: &str| {
        let (uri, name) = line.split_once(' ').unwrap_or((line, ""));
        let path = gio::File::for_uri(uri).path().filter(|p| uri.starts_with("file://") && p.is_dir())?;
        let name = if name.is_empty() { path.file_name()?.to_string_lossy().into_owned() } else { name.to_owned() };
        Some((name, path))
    };
    list.unwrap_or_default().lines().filter_map(one).collect()
}
