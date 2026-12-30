// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Small previews. Reuses the ones Files has already made.
use crate::model::Item;
use gtk::{gdk, glib, prelude::*};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, mpsc};

const LIMIT: usize = 300;

/// A file as it was at one moment: its path and the time it was last changed.
type Key = (PathBuf, (i64, i64));

/// An icon that turns into a thumbnail once there is one.
#[derive(Clone)]
pub struct Picture {
    pub image: gtk::Image,
    wants: Rc<RefCell<Option<Key>>>,
}

impl Picture {
    pub fn new(size: i32) -> Self {
        Picture { image: gtk::Image::builder().pixel_size(size).build(), wants: Rc::default() }
    }

    pub fn set_item(&self, item: &Item) {
        self.clear();
        let mime = &item.kind().mime;
        let can = !item.is_dir && ["image/", "video/", "application/pdf"].iter().any(|m| mime.starts_with(m));
        // A preview needs the whole file, which would download every picture in a cloud folder.
        // Photos are there to be seen, so those on screen do get one.
        let photos = crate::cloud::root().join(crate::cloud::SERVICES[4].name);
        let far = |p: &std::path::Path| crate::gdrive::is(p) || p.starts_with(crate::cloud::root()) && !(p.starts_with(&photos) && mime.starts_with("image/"));
        if let Some(path) = item.path.clone().filter(|p| can && !far(p)) {
            let key = (path, item.mtime);
            self.wants.replace(Some(key.clone()));
            if let Some(ready) = THUMBS.with_borrow_mut(|t| t.get(key, item, self)) {
                self.show(&ready);
                return;
            }
        }
        self.image.set_from_gicon(&item.kind().icon);
    }

    fn show(&self, picture: &gdk::Texture) {
        self.image.set_paintable(Some(picture));
        self.image.add_css_class("thumb");
    }

    pub fn clear(&self) {
        if let Some(key) = self.wants.take() {
            THUMBS.with_borrow_mut(|t| t.forget(&key, self));
        }
        self.image.remove_css_class("thumb");
    }
}

struct Request {
    key: Key,
    uri: String,
    mime: String,
}

struct Thumbs {
    /// None for files that have no preview.
    have: HashMap<Key, Option<gdk::Texture>>,
    order: VecDeque<Key>,
    waiting: HashMap<Key, (Request, Vec<Picture>)>,
    worker: mpsc::Sender<Request>,
}

thread_local!(static THUMBS: RefCell<Thumbs> = RefCell::new(Thumbs::new()));
/// What is still on screen, so the worker can skip pictures already scrolled past.
static WANTED: Mutex<Option<HashSet<Key>>> = Mutex::new(None);

fn wanted<T>(run: impl FnOnce(&mut HashSet<Key>) -> T) -> T {
    run(WANTED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}

impl Thumbs {
    fn new() -> Self {
        let (worker, requests) = mpsc::channel::<Request>();
        // One at a time, to stay light on slow computers.
        let work = move || {
            let factory = Factory::new();
            for r in requests {
                let made = wanted(|w| w.contains(&r.key)).then(|| factory.picture(&r.uri, &r.mime, r.key.1.0));
                glib::idle_add_once(move || done(r.key, made));
            }
        };
        if let Err(e) = std::thread::Builder::new().name("thumbnail".into()).spawn(work) {
            eprintln!("No previews: {e}");
        }
        Thumbs { have: HashMap::new(), order: VecDeque::new(), waiting: HashMap::new(), worker }
    }

    /// Returns a picture now, or None and shows it in `picture` later.
    fn get(&mut self, key: Key, item: &Item, picture: &Picture) -> Option<gdk::Texture> {
        if let Some(have) = self.have.get(&key) {
            self.order.retain(|k| *k != key);
            self.order.push_back(key);
            return have.clone();
        }
        wanted(|w| w.insert(key.clone()));
        if let Some((_, waiting)) = self.waiting.get_mut(&key) {
            waiting.push(picture.clone());
            return None;
        }
        let request = || Request { key: key.clone(), uri: item.uri(), mime: item.kind().mime.to_string() };
        let _ = self.worker.send(request());
        self.waiting.insert(key.clone(), (request(), vec![picture.clone()]));
        None
    }

    fn forget(&mut self, key: &Key, picture: &Picture) {
        if let Some((_, waiting)) = self.waiting.get_mut(key) {
            waiting.retain(|p| p.image != picture.image);
            if waiting.is_empty() {
                wanted(|w| w.remove(key));
            }
        }
    }
}

/// `made` is None when the worker skipped it.
fn done(key: Key, made: Option<Option<gdk::Texture>>) {
    let ready = THUMBS.with_borrow_mut(|t| {
        let (request, waiting) = t.waiting.remove(&key)?;
        let Some(made) = made else {
            if !waiting.is_empty() {
                // It came back on screen just after it was skipped.
                let again = Request { key: key.clone(), uri: request.uri.clone(), mime: request.mime.clone() };
                let _ = t.worker.send(again);
                t.waiting.insert(key, (request, waiting));
            }
            return None;
        };
        wanted(|w| w.remove(&key));
        if t.have.insert(key.clone(), made.clone()).is_none() {
            t.order.push_back(key);
        }
        while t.order.len() > LIMIT {
            let old = t.order.pop_front()?;
            t.have.remove(&old);
        }
        Some((made?, waiting))
    });
    if let Some((picture, waiting)) = ready {
        waiting.iter().for_each(|p| p.show(&picture));
    }
}

/// GNOME's thumbnail maker, which has no ready-made Rust bindings.
struct Factory(*mut c_void);

#[link(name = "gnome-desktop-4")]
unsafe extern "C" {
    fn gnome_desktop_thumbnail_factory_new(size: c_int) -> *mut c_void;
    fn gnome_desktop_thumbnail_factory_lookup(factory: *mut c_void, uri: *const c_char, mtime: libc::time_t) -> *mut c_char;
    fn gnome_desktop_thumbnail_factory_can_thumbnail(factory: *mut c_void, uri: *const c_char, mime: *const c_char, mtime: libc::time_t) -> c_int;
    fn gnome_desktop_thumbnail_factory_generate_thumbnail(factory: *mut c_void, uri: *const c_char, mime: *const c_char, cancellable: *mut c_void, error: *mut *mut c_void) -> *mut c_void;
    fn gnome_desktop_thumbnail_factory_save_thumbnail(factory: *mut c_void, picture: *mut c_void, uri: *const c_char, mtime: libc::time_t, cancellable: *mut c_void, error: *mut *mut c_void) -> c_int;
}

impl Factory {
    const LARGE: c_int = 1;

    fn new() -> Self {
        // SAFETY: takes a size and returns a new object that is ours.
        Factory(unsafe { gnome_desktop_thumbnail_factory_new(Self::LARGE) })
    }

    fn lookup(&self, uri: &CStr, mtime: i64) -> Option<PathBuf> {
        // SAFETY: returns NULL or a new string, freed here once copied.
        unsafe {
            let found = gnome_desktop_thumbnail_factory_lookup(self.0, uri.as_ptr(), mtime);
            if found.is_null() {
                return None;
            }
            let path = Path::new(OsStr::from_bytes(CStr::from_ptr(found).to_bytes())).to_owned();
            glib::ffi::g_free(found.cast());
            Some(path)
        }
    }

    fn picture(&self, uri: &str, mime: &str, mtime: i64) -> Option<gdk::Texture> {
        let (uri, mime) = (CString::new(uri).ok()?, CString::new(mime).ok()?);
        let path = self.lookup(&uri, mtime).or_else(|| {
            let none = std::ptr::null_mut();
            // SAFETY: the strings outlive the calls, NULL errors are allowed, and the picture is released once saved.
            unsafe {
                if gnome_desktop_thumbnail_factory_can_thumbnail(self.0, uri.as_ptr(), mime.as_ptr(), mtime) == 0 {
                    return None;
                }
                let made = gnome_desktop_thumbnail_factory_generate_thumbnail(self.0, uri.as_ptr(), mime.as_ptr(), none, none.cast());
                if made.is_null() {
                    return None;
                }
                gnome_desktop_thumbnail_factory_save_thumbnail(self.0, made, uri.as_ptr(), mtime, none, none.cast());
                glib::gobject_ffi::g_object_unref(made.cast());
            }
            self.lookup(&uri, mtime)
        })?;
        gdk::Texture::from_filename(path).ok()
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        // SAFETY: we own the one reference made in new().
        unsafe { glib::gobject_ffi::g_object_unref(self.0.cast()) }
    }
}
