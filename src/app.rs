// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! The application: settings, running transfers, and what all windows share.
use crate::engine::{Action, Hooks, Job, human, is_archive};
use crate::gdrive;
use crate::model::{SortBy, TRASH};
use crate::transfers::TransferWindow;
use crate::update::Kind;
use crate::updater::Updater;
use crate::views::when;
use crate::window::{Mode, Window};
use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, mpsc};

pub const APP_ID: &str = "io.github.ramjiyanidarshan.Navigator";

/// What is remembered between runs.
#[derive(Clone, Debug)]
pub struct Settings {
    pub view: Mode,
    pub sort: SortBy,
    pub reverse: bool,
    pub hidden: bool,
    pub folders_first: bool,
    pub width: i32,
    pub height: i32,
    pub auto_update: bool,
    /// When GitHub was last asked for a new version, in seconds since 1970.
    pub checked: i64,
}

impl Settings {
    fn file() -> PathBuf {
        glib::user_config_dir().join("navigator/state.json")
    }

    fn load() -> Self {
        let saved = fs::read(Self::file()).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or(serde_json::Value::Null);
        let yes = |key: &str, or: bool| saved[key].as_bool().unwrap_or(or);
        let size = |key: &str, or: i32| saved[key].as_i64().and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 0).unwrap_or(or);
        Settings {
            view: saved["view"].as_str().and_then(Mode::from_key).unwrap_or(Mode::Icons),
            sort: saved["sort"].as_str().and_then(SortBy::from_key).unwrap_or(SortBy::Name),
            reverse: yes("reverse", false),
            hidden: yes("hidden", false),
            folders_first: yes("folders_first", true),
            width: size("width", 1000),
            height: size("height", 640),
            auto_update: yes("auto_update", true),
            checked: saved["checked"].as_i64().unwrap_or(0),
        }
    }

    fn save(&self) {
        let all = serde_json::json!({
            "view": self.view.key(), "sort": self.sort.key(), "reverse": self.reverse, "hidden": self.hidden,
            "folders_first": self.folders_first, "width": self.width, "height": self.height,
            "auto_update": self.auto_update, "checked": self.checked,
        });
        let file = Self::file();
        let saved = file.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&file, format!("{all:#}\n")));
        if let Err(e) = saved {
            eprintln!("Could not save the window settings: {e}");
        }
    }
}

mod imp {
    use super::*;

    pub struct App {
        pub settings: RefCell<Settings>,
        pub jobs: RefCell<Vec<Arc<Job>>>,
        /// Renames that can be taken back: (now, before).
        pub undo: RefCell<Vec<Vec<(PathBuf, PathBuf)>>>,
        pub cut: RefCell<HashSet<PathBuf>>,
        pub transfers: OnceCell<Rc<TransferWindow>>,
        /// Tests use this to slow copies down.
        pub hooks: Cell<fn() -> Hooks>,
        pub updater: OnceCell<Rc<Updater>>,
        /// The program and folders to open once this one has closed.
        pub restart: RefCell<Option<(PathBuf, Vec<PathBuf>)>>,
    }

    impl Default for App {
        fn default() -> Self {
            App {
                settings: RefCell::new(Settings::load()),
                jobs: RefCell::default(),
                undo: RefCell::default(),
                cut: RefCell::default(),
                transfers: OnceCell::new(),
                hooks: Cell::new(Hooks::default),
                updater: OnceCell::new(),
                restart: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for App {
        const NAME: &'static str = "NavigatorApp";
        type Type = super::App;
        type ParentType = adw::Application;
    }

    impl ObjectImpl for App {}

    impl ApplicationImpl for App {
        fn startup(&self) {
            self.parent_startup();
            let css = gtk::CssProvider::new();
            css.load_from_string(include_str!("style.css"));
            if let Some(display) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
            }
            let show = gio::SimpleAction::new("transfers", None);
            let app = self.obj().downgrade();
            show.connect_activate(move |_, _| {
                if let Some(app) = app.upgrade() {
                    app.transfers().window.present();
                }
            });
            self.obj().add_action(&show);
            let restart = gio::SimpleAction::new("restart", None);
            let app = self.obj().downgrade();
            restart.connect_activate(move |_, _| {
                if let Some(app) = app.upgrade() {
                    app.restart();
                }
            });
            self.obj().add_action(&restart);
            self.obj().updater().start(&self.obj());
        }

        fn activate(&self) {
            Window::new(&self.obj(), Some(&glib::home_dir()), HashSet::new()).present();
        }

        fn open(&self, files: &[gio::File], _hint: &str) {
            for f in files {
                let path = if f.has_uri_scheme("trash") { PathBuf::from(TRASH) } else { f.path().unwrap_or_else(glib::home_dir) };
                let window = match path.parent() {
                    Some(folder) if !f.has_uri_scheme("trash") && !path.is_dir() => Window::new(&self.obj(), Some(folder), HashSet::from([path.clone()])),
                    _ => Window::new(&self.obj(), Some(&path), HashSet::new()),
                };
                window.present();
                // Opened from another app, such as a browser's list of downloads.
                if !path.is_dir() && path.file_name().is_some_and(|n| is_archive(&n.to_string_lossy())) {
                    window.extract(vec![path.clone()], path.parent().unwrap_or(&path));
                }
            }
        }
    }

    impl GtkApplicationImpl for App {}
    impl AdwApplicationImpl for App {}
}

glib::wrapper! {
    pub struct App(ObjectSubclass<imp::App>)
        @extends adw::Application, gtk::Application, gio::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        glib::set_prgname(Some(APP_ID));
        glib::set_application_name("Navigator");
        glib::Object::builder().property("application-id", APP_ID).property("flags", gio::ApplicationFlags::HANDLES_OPEN).build()
    }

    pub fn settings(&self) -> Settings {
        self.imp().settings.borrow().clone()
    }

    pub fn remember(&self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.imp().settings.borrow_mut());
    }

    pub fn save(&self) {
        self.settings().save();
    }

    pub fn jobs(&self) -> Vec<Arc<Job>> {
        self.imp().jobs.borrow().clone()
    }

    pub fn cut(&self) -> HashSet<PathBuf> {
        self.imp().cut.borrow().clone()
    }

    pub fn set_cut(&self, paths: HashSet<PathBuf>) {
        self.imp().cut.replace(paths);
        let cut = self.cut();
        for tab in self.windows().iter().filter_map(|w| w.downcast_ref::<Window>()).flat_map(Window::all_tabs) {
            if let Some(view) = tab.view() {
                view.fade_cut(&cut);
            }
        }
    }

    pub fn remember_undo(&self, moved: Vec<(PathBuf, PathBuf)>) {
        self.imp().undo.borrow_mut().push(moved);
    }

    pub fn take_undo(&self) -> Option<Vec<(PathBuf, PathBuf)>> {
        self.imp().undo.borrow_mut().pop()
    }

    pub fn updater(&self) -> Rc<Updater> {
        self.imp().updater.get_or_init(Rc::default).clone()
    }

    fn front(&self) -> Option<Window> {
        self.active_window().and_downcast().or_else(|| self.windows().into_iter().find_map(|w| w.downcast().ok()))
    }

    /// Says something in the window in front, with a button.
    pub fn tell(&self, text: &str, button: &str, action: &str) {
        if let Some(window) = self.front() {
            window.tell(text, button, action);
        }
    }

    /// Closes Navigator and opens the version that was just installed, with the same folders.
    fn restart(&self) {
        if !self.jobs().is_empty() {
            return self.tell("Files are still being copied or moved", "Show", "app.transfers");
        }
        let program = match &self.updater().kind {
            Kind::Own(program) => program.clone(),
            Kind::Deb => "/usr/bin/navigator".into(),
            _ => return,
        };
        let windows: Vec<Window> = self.windows().into_iter().filter_map(|w| w.downcast().ok()).collect();
        self.imp().restart.replace(Some((program, windows.iter().map(Window::path).collect())));
        windows.iter().for_each(|w| w.close());
        self.quit();
    }

    pub fn restart_with(&self) -> Option<(PathBuf, Vec<PathBuf>)> {
        self.imp().restart.take()
    }

    pub fn transfers(&self) -> Rc<TransferWindow> {
        self.imp().transfers.get_or_init(|| TransferWindow::new(self)).clone()
    }

    pub fn transfer(&self, paths: Vec<PathBuf>, folder: &Path, moving: bool, finished: impl FnOnce(&Arc<Job>) + 'static) -> Arc<Job> {
        self.run(Job::with_hooks(paths, folder.to_owned(), moving, Box::new(ask), self.imp().hooks.get()()), finished)
    }

    /// Copies from a Google Drive that GNOME connects.
    pub fn fetch(&self, paths: Vec<PathBuf>, folder: &Path) -> Arc<Job> {
        self.run(Job::fetch(paths, folder.to_owned(), Box::new(gdrive::Drive), self.imp().hooks.get()()), |_| ())
    }

    /// Unpacks archives into `folder`.
    pub fn extract(&self, archives: Vec<PathBuf>, folder: &Path, finished: impl FnOnce(&Arc<Job>) + 'static) -> Arc<Job> {
        self.run(Job::extract(archives, folder.to_owned(), Box::new(ask_password), self.imp().hooks.get()()), finished)
    }

    /// Shows added, removed and connected cloud drives in every window.
    pub fn cloud_changed(&self) {
        self.windows().into_iter().filter_map(|w| w.downcast::<Window>().ok()).for_each(|w| w.refill_places());
    }

    fn run(&self, job: Arc<Job>, finished: impl FnOnce(&Arc<Job>) + 'static) -> Arc<Job> {
        let hold = self.hold(); // keep working even if every window is closed
        self.imp().jobs.borrow_mut().push(job.clone());
        let app = self.clone();
        self.transfers().add(
            &job,
            Box::new(move |job| {
                app.imp().jobs.borrow_mut().retain(|j| !Arc::ptr_eq(j, job));
                finished(job);
                drop(hold);
            }),
        );
        job.start();
        job
    }
}

/// Runs in the unpacking thread: asks for a password and waits for it.
fn ask_password(archive: &Path, again: bool) -> Option<String> {
    let (answer, answered) = mpsc::channel();
    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    glib::idle_add_once(move || {
        let Some(app) = gio::Application::default().and_downcast::<App>() else { return };
        let window = app.transfers().window.clone();
        window.present();
        let body = if again { "That password did not work. Try again." } else { "It is needed to extract the files." };
        let dialog = adw::AlertDialog::new(Some(&format!("Password for “{name}”")), Some(body));
        let entry = gtk::PasswordEntry::builder().show_peek_icon(true).activates_default(true).build();
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", "Extract")]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("ok", false);
        dialog.set_default_response(Some("ok"));
        dialog.set_close_response("cancel");
        let weak = dialog.downgrade();
        entry.connect_changed(move |entry| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("ok", !entry.text().is_empty());
            }
        });
        let field = entry.downgrade();
        dialog.connect_response(None, move |_, response| {
            let word = field.upgrade().filter(|_| response == "ok").map(|e| e.text().to_string());
            let _ = answer.send(word);
        });
        dialog.present(Some(&window));
        entry.grab_focus();
    });
    answered.recv().ok().flatten()
}

/// Runs in the copying thread: shows a question and waits for the answer.
fn ask(src: &Path, dst: &Path) -> (Action, bool) {
    let (answer, answered) = mpsc::channel();
    let (src, dst) = (src.to_owned(), dst.to_owned());
    glib::idle_add_once(move || question(&src, &dst, answer));
    // No answer at all, because the app is closing, leaves both files alone.
    answered.recv().unwrap_or((Action::Skip, false))
}

fn question(src: &Path, dst: &Path, answer: mpsc::Sender<(Action, bool)>) {
    let Some(app) = gio::Application::default().and_downcast::<App>() else { return };
    let window = app.transfers().window.clone();
    window.present();
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let dialog = adw::AlertDialog::new(Some(&format!("“{}” already exists", name(dst))), None);
    dialog.set_close_response("skip");
    dialog.set_default_response(Some("keep"));
    let about = |p: &Path| {
        let info = fs::symlink_metadata(p).ok()?;
        Some(format!("{}, {}", human(info.len() as f64), when(std::os::unix::fs::MetadataExt::mtime(&info))))
    };
    if let (Some(old), Some(new)) = (about(dst), about(src)) {
        dialog.set_body(&format!("In “{}”: {old}\nReplacing with: {new}", dst.parent().map(name).unwrap_or_default()));
    }
    dialog.add_responses(&[("cancel", "Cancel All"), ("skip", "Skip"), ("keep", "Keep Both")]);
    if src.is_dir() == dst.is_dir() {
        dialog.add_response("replace", "Replace");
        dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    }
    let again = gtk::CheckButton::with_label("Do this for all");
    dialog.set_extra_child(Some(&again));
    // Only the first answer counts: the copying thread reads one and stops listening.
    dialog.connect_response(None, move |_, response| {
        let action = match response {
            "cancel" => Action::Cancel,
            "keep" => Action::Keep,
            "replace" => Action::Replace,
            _ => Action::Skip,
        };
        let _ = answer.send((action, again.is_active()));
    });
    dialog.present(Some(&window));
}
