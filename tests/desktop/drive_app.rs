// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Drives the real app inside the hidden desktop and checks what happened on disk.
use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib};
use navigator::app::App;
use navigator::engine::{Hooks, Job, State};
use navigator::model::{SortBy, TRASH};
use navigator::views::{Columns, View};
use navigator::window::{Mode, Window};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Debug;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

struct Drive {
    app: App,
    w: Window,
    /// The folder everything happens in.
    h: PathBuf,
    out: PathBuf,
    bad: RefCell<Vec<String>>,
}

async fn wait(seconds: f64) {
    glib::timeout_future(Duration::from_secs_f64(seconds)).await;
}

fn names(folder: &Path) -> Vec<String> {
    let mut all: Vec<_> = fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    all.sort();
    all
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// A copy slow enough for the graph to grow.
fn slowly() -> Hooks {
    let counted = |j: &Job| {
        let copied = j.progress().copied as f64;
        std::thread::sleep(Duration::from_secs_f64(0.022 + 0.014 * (copied / 3e7).sin()));
    };
    Hooks { counted: Box::new(counted), ..Hooks::default() }
}

impl Drive {
    fn ok(&self, name: &str, good: bool, info: impl Debug) {
        if good {
            println!("PASS {name}");
        } else {
            println!("FAIL {name} {info:?}");
            self.bad.borrow_mut().push(name.to_owned());
        }
    }

    /// A busy computer may need longer, so this gives a result up to six seconds to show.
    async fn until(&self, good: impl Fn() -> bool) {
        for i in 0..60 {
            if good() {
                if i > 0 {
                    println!("late by {} ms", i * 100);
                }
                return;
            }
            wait(0.1).await;
        }
    }

    fn act(&self, name: &str) {
        WidgetExt::activate_action(&self.w, &format!("win.{name}"), None).unwrap();
    }

    fn pick(&self, names: &[&str]) {
        let pane = self.w.view().unwrap().pane();
        pane.selection.unselect_all();
        pane.select_paths(&names.iter().map(|n| self.w.path().join(n)).collect());
    }

    fn picked(&self) -> Vec<String> {
        self.w.selected().iter().map(|i| i.name.clone()).collect()
    }

    fn shown(&self) -> Vec<String> {
        self.w.view().unwrap().pane().folder.items().iter().map(|i| i.name.clone()).collect()
    }

    fn mode(&self, mode: Mode) {
        self.w.parts().buttons[mode as usize].set_active(true);
    }

    fn columns(&self) -> Rc<Columns> {
        match self.w.view() {
            Some(View::Columns(columns)) => columns,
            _ => panic!("not the column view"),
        }
    }

    fn dialogs(&self) -> Vec<adw::AlertDialog> {
        let dialog = |w: &gtk::Window| match w.downcast_ref::<adw::ApplicationWindow>() {
            Some(w) => w.visible_dialog(),
            None => w.downcast_ref::<adw::Window>()?.visible_dialog(),
        };
        self.app.windows().iter().filter_map(dialog).filter_map(|d| d.downcast().ok()).collect()
    }

    fn windows(&self) -> Vec<Window> {
        self.app.windows().into_iter().filter_map(|w| w.downcast().ok()).collect()
    }

    /// Answers the open question, typing `text` first. The dialog then closes with its own answer, which must not count.
    fn answer(&self, response: &str, text: Option<&str>) {
        let Some(dialog) = self.dialogs().pop() else { return };
        if let (Some(text), Some(entry)) = (text, dialog.extra_child().and_downcast::<gtk::Entry>()) {
            entry.set_text(text);
        }
        dialog.emit_by_name_with_details::<()>("response", glib::Quark::from_str(response), &[&response]);
        dialog.force_close();
    }

    async fn shoot(&self, name: &str) {
        fs::write(self.out.join("step"), name).unwrap();
        wait(0.9).await;
    }

    fn end(&self) {
        let bad = self.bad.borrow();
        println!("RESULT {} failed {bad:?}", bad.len());
        fs::write(self.out.join("step"), "end").unwrap();
    }

    async fn files(&self) {
        let (w, h) = (&self.w, &self.h);
        let (a, b) = (h.join("A"), h.join("B"));
        for (mode, key) in [(Mode::Icons, "icons"), (Mode::List, "list"), (Mode::Columns, "columns")] {
            self.mode(mode);
            w.go(&a);
            wait(0.5).await;
            self.until(|| self.shown().len() == 4).await;
            self.ok(&format!("{key} shows files"), self.shown().len() == 4, self.shown());
            self.pick(&["two.txt"]);
            wait(0.1).await;
            self.ok(&format!("{key} selects"), self.picked() == ["two.txt"], self.picked());
        }
        self.mode(Mode::List);
        wait(0.4).await;
        self.pick(&["two.txt"]);
        self.act("copy");
        w.go(&b);
        wait(0.4).await;
        self.act("paste");
        wait(0.8).await;
        self.ok("copy and paste", names(&b) == ["one.txt", "two.txt"] && a.join("two.txt").exists(), names(&b));
        self.ok("new file appears by itself", self.shown().len() == 2, self.shown());

        w.go(&a);
        wait(0.4).await;
        self.pick(&["three.txt", "inner"]);
        self.act("cut");
        wait(0.2).await;
        let faded = w.view().unwrap().pane().cells.borrow().iter().filter(|c| c.opacity() < 0.9).count();
        self.ok("cut files look faded", faded == 2, faded);
        w.go(&b);
        wait(0.4).await;
        self.act("paste");
        wait(0.8).await;
        self.ok("cut and paste moves", names(&b) == ["inner", "one.txt", "three.txt", "two.txt"] && names(&a) == ["one.txt", "two.txt"], names(&a));
        self.act("undo");
        wait(0.6).await;
        self.ok("undo move", names(&a) == ["inner", "one.txt", "three.txt", "two.txt"], names(&a));

        w.go(&a);
        wait(0.4).await;
        self.pick(&["one.txt"]);
        self.act("copy");
        w.go(&b);
        wait(0.4).await;
        self.act("paste");
        wait(1.0).await;
        self.ok("clash asks first", self.dialogs().len() == 1 && read(&b.join("one.txt")) == "older", self.dialogs().len());
        self.shoot("clash").await;
        self.answer("keep", None);
        wait(0.8).await;
        self.ok("keep both", names(&b) == ["one 2.txt", "one.txt", "two.txt"] && read(&b.join("one.txt")) == "older", names(&b));
        self.pick(&["two.txt"]);
        self.act("duplicate");
        wait(0.7).await;
        self.ok("duplicate", b.join("two copy.txt").exists(), names(&b));

        self.pick(&["two copy.txt"]);
        self.act("rename");
        wait(0.5).await;
        if let Some(dialog) = self.dialogs().pop() {
            dialog.extra_child().and_downcast::<gtk::Entry>().unwrap().set_text("one.txt");
            self.ok("rename refuses a taken name", !dialog.is_response_enabled("ok"), ());
        }
        self.answer("ok", Some("renamed.txt"));
        wait(0.7).await;
        self.ok("rename", b.join("renamed.txt").exists() && self.picked() == ["renamed.txt"], (names(&b), self.picked()));
        self.act("undo");
        wait(0.5).await;
        self.ok("undo rename", b.join("two copy.txt").exists(), names(&b));
        self.act("new-folder");
        wait(0.4).await;
        self.answer("ok", None);
        wait(0.6).await;
        self.ok("new folder", b.join("New Folder").is_dir(), names(&b));
        self.pick(&["two copy.txt"]);
        self.act("trash");
        wait(0.8).await;
        let trash = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join("Trash/files");
        self.ok("trash", !b.join("two copy.txt").exists() && names(&trash).iter().any(|n| n.contains("two copy")), names(&b));

        w.go(h);
        wait(0.3).await;
        w.parts().search_button.set_active(true);
        w.parts().search.set_text("deep");
        wait(1.2).await;
        self.ok("search sub-folders", self.shown() == ["deep.txt"], self.shown());
        w.parts().search_button.set_active(false);
        wait(0.5).await;
        self.ok("search ends where it began", w.path() == *h, w.path());

        self.mode(Mode::Columns);
        wait(0.4).await;
        self.pick(&["A"]);
        wait(0.4).await;
        let columns = self.columns();
        let column = |i: usize| columns.columns.borrow().get(i).cloned().expect("a column should have opened");
        self.ok("column opens beside", columns.columns.borrow().len() == 2, columns.columns.borrow().len());
        columns.activate(&column(1));
        self.pick(&["inner"]);
        wait(0.5).await;
        columns.activate(&column(2));
        self.pick(&["deep.txt"]);
        wait(0.6).await;
        let three = columns.columns.borrow().len() == 3 && columns.preview.borrow().is_some();
        self.ok("columns and preview", three && w.path() == a.join("inner"), w.path());
        self.shoot("columns").await;
        self.act("up");
        wait(0.4).await;
        self.ok("up", w.path() == a, w.path());
        self.act("back");
        wait(0.4).await;
        self.ok("back", w.path() == a.join("inner"), w.path());

        let big = h.join("Holiday video.mp4");
        fs::write(&big, vec![0; 700 << 20]).unwrap();
        let dest = PathBuf::from(format!("/dev/shm/nav-test-{}", std::process::id()));
        fs::create_dir(&dest).unwrap();
        self.app.imp().hooks.set(slowly);
        w.start(vec![big.clone()], &dest, false);
        wait(2.6).await;
        let (job, transfers) = (self.app.jobs().remove(0), self.app.transfers());
        let copied = || job.progress().copied;
        self.ok("transfer window opened", transfers.window.is_visible(), ());
        let (speed, samples) = (job.progress().speed, job.progress().samples.len());
        self.ok("speed measured", speed > 1e6 && samples > 5, (speed, samples));
        self.shoot("transfer").await;
        let card = transfers.cards.borrow()[0].clone();
        card.pause.emit_clicked();
        wait(0.3).await;
        let at = copied();
        wait(0.5).await;
        self.ok("pause", job.progress().state == State::Paused && copied() == at, (at, copied()));
        self.shoot("paused").await;
        card.pause.emit_clicked();
        wait(0.4).await;
        self.ok("resume", copied() > at, (at, copied()));
        card.stop.emit_clicked();
        wait(0.8).await;
        let state = job.progress().state;
        let clean = names(&dest).is_empty() && big.exists() && self.app.jobs().is_empty();
        self.ok("cancel leaves nothing", state == State::Cancelled && clean, (state, names(&dest)));
        self.app.imp().hooks.set(Hooks::default);
        fs::remove_dir_all(&dest).unwrap();
        fs::remove_file(&big).unwrap();
        self.end();
    }

    /// Archives are unpacked here, not in another app.
    async fn archives(&self) {
        let (w, h, a) = (&self.w, &self.h, self.h.join("A"));
        let packed = h.join("packed");
        fs::create_dir(&packed).unwrap();
        let made = std::process::Command::new("tar").arg("czf").arg(packed.join("Set.tar.gz")).arg("-C").arg(&a).arg("inner").status();
        assert!(made.unwrap().success());
        w.go(&packed);
        self.until(|| self.shown().len() == 1).await;
        self.pick(&["Set.tar.gz"]);
        self.act("open");
        self.until(|| self.picked() == ["inner"]).await;
        self.ok("opening an archive extracts and selects", self.picked() == ["inner"] && names(&packed) == ["Set.tar.gz", "inner"], (self.picked(), names(&packed)));
        self.act("terminal"); // tests/run-all.sh puts a stand-in for the terminal in the path
        let told = || fs::read_to_string(glib::home_dir().join("terminal")).unwrap_or_default();
        self.until(|| told().ends_with('\n')).await;
        self.ok("terminal opens in the selected folder", told() == format!("--dir={} token\n", packed.join("inner").display()), told());
        self.end();
    }

    /// A normal folder, named as GVfs names a Google Drive.
    async fn gdrive(&self) {
        let (w, h) = (&self.w, &self.h);
        let drive = h.join("gvfs/google-drive:host=example.com,user=me/My Drive");
        let here = h.join("here");
        fs::create_dir_all(drive.join("50%25 a%2Fb")).unwrap();
        fs::create_dir(&here).unwrap();
        fs::write(drive.join("letter.txt"), "hello").unwrap();
        w.go(&drive);
        self.until(|| self.shown().len() == 2).await;
        self.ok("a Google Drive is listed", w.title().unwrap() == "My Drive", (self.shown(), w.title()));
        self.shoot("gdrive").await;
        self.pick(&["letter.txt"]);
        for action in ["trash", "rename", "new-folder"] {
            self.act(action);
            wait(0.3).await;
        }
        w.start(vec![h.join("A/two.txt")], &drive, true);
        wait(0.5).await;
        let same = names(&drive) == ["50%25 a%2Fb", "letter.txt"] && h.join("A/two.txt").exists();
        self.ok("nothing on a Google Drive is changed", same && w.visible_dialog().is_none(), names(&drive));
        w.start(vec![drive.join("letter.txt")], &here, true);
        self.until(|| here.join("letter.txt").exists()).await;
        let both = names(&here) == ["letter.txt"] && drive.join("letter.txt").exists();
        self.ok("files are copied out, and stay on the drive", both, (names(&here), names(&drive)));
        w.go(&drive.join("50%25 a%2Fb"));
        wait(0.4).await;
        self.ok("a folder shows its real name", w.title().unwrap() == "50% a/b", w.title());
        self.end();
    }

    async fn tabs(&self) {
        let (w, h) = (&self.w, &self.h);
        let (a, b, inner) = (h.join("A"), h.join("B"), h.join("A/inner"));
        fs::write(b.join("two.txt"), "two").unwrap();
        let tabs = &w.parts().tabs;
        let titles = || (0..tabs.n_pages()).map(|i| tabs.nth_page(i).title().to_string()).collect::<Vec<_>>();
        let paths = || w.all_tabs().iter().map(|t| t.view().unwrap().path()).collect::<Vec<_>>();
        let count = |i: usize| w.all_tabs()[i].view().unwrap().pane().folder.store.n_items();
        self.mode(Mode::List);
        w.go(&a);
        wait(0.4).await;
        self.pick(&["two.txt"]);
        self.act("new-tab");
        wait(0.5).await;
        self.ok("new tab opens Home in front", tabs.n_pages() == 2 && w.path() == glib::home_dir(), w.path());
        w.go(&b);
        self.mode(Mode::Icons);
        wait(0.4).await;
        tabs.set_selected_page(&tabs.nth_page(0));
        wait(0.3).await;
        let kept = w.mode() == Mode::List && w.parts().buttons[1].is_active() && self.picked() == ["two.txt"];
        self.ok("tabs keep folder, view and selection", kept && w.path() == a, (w.path(), w.mode(), self.picked()));
        self.pick(&["inner"]);
        self.act("open-tab");
        wait(0.4).await;
        self.ok("folder opens in a background tab", w.path() == a && titles() == ["A", "inner", "B"], titles());
        self.shoot("tabs").await;
        fs::write(inner.join("later.txt"), "x").unwrap();
        wait(0.6).await;
        self.ok("background tab stays current", count(1) == 2, count(1));
        w.parts().search_button.set_active(true);
        w.parts().search.set_text("deep");
        wait(0.7).await;
        tabs.set_selected_page(&tabs.nth_page(2));
        wait(0.5).await;
        let ended = !w.parts().searchbar.is_search_mode() && w.path() == b;
        self.ok("switching ends the search", ended && paths()[0] == a && count(0) == 4, (paths(), count(0)));
        for _ in 0..2 {
            self.act("hidden");
            wait(0.4).await;
        }
        w.set_order(SortBy::Size, true);
        w.set_order(SortBy::Name, false);
        wait(0.2).await;
        self.ok("options reach every tab, front tab stays", w.path() == b && paths() == [a.clone(), inner.clone(), b.clone()], paths());
        w.sort_menu(SortBy::Name, true);
        wait(0.4).await;
        let sorted = w.all_tabs()[0].view().unwrap().pane().folder.items().iter().map(|i| i.name.clone()).collect::<Vec<_>>();
        self.ok("sorting backwards keeps folders first", sorted == ["inner", "two.txt", "three.txt", "one.txt"], &sorted);
        w.sort_menu(SortBy::Name, false);
        wait(0.4).await;
        let files = gdk::FileList::from_array(&[gio::File::for_path(b.join("two.txt"))]);
        w.dropped_on_tab(&tabs.nth_page(1), &files);
        wait(0.7).await;
        self.ok("drop on a tab", inner.join("two.txt").exists() && !b.join("two.txt").exists(), names(&inner));
        let file = gdk::FileList::from_array(&[gio::File::for_path(b.join("one.txt"))]);
        self.ok("nothing drops into the Trash or its own folder", !w.dropped(&file, Path::new(TRASH), true) && !w.dropped(&file, &b, true), ());

        // Stands in for two drives; a copy to one of them is still running.
        for name in ["USB", "USB2"] {
            fs::create_dir(h.join(name)).unwrap();
        }
        fs::write(h.join("video"), vec![0; 100 << 20]).unwrap();
        self.app.imp().hooks.set(slowly);
        w.start(vec![h.join("video")], &h.join("USB2"), false);
        wait(0.3).await;
        let busy = !w.leave_drive(Some(&h.join("USB2")));
        self.ok("eject waits only for its own drive", busy && w.leave_drive(Some(&h.join("USB"))), busy);
        self.app.jobs().iter().for_each(|j| j.cancel());
        wait(0.5).await;
        self.app.imp().hooks.set(Hooks::default);
        w.add_tab(&h.join("USB2"), HashSet::new(), true);
        wait(0.4).await;
        let left = w.leave_drive(Some(&h.join("USB2")));
        self.ok("eject sends its tabs Home", left && w.path() == glib::home_dir(), w.path());
        self.act("close");
        wait(0.4).await;
        tabs.set_selected_page(&tabs.nth_page(2));
        wait(0.3).await;

        self.act("close");
        wait(0.4).await;
        self.ok("close tab", tabs.n_pages() == 2 && w.is_visible(), tabs.n_pages());
        self.act("reopen-tab");
        wait(0.4).await;
        self.ok("reopen tab", tabs.n_pages() == 3 && w.path() == b, w.path());
        let before = self.windows();
        self.act("move-tab");
        wait(0.8).await;
        let other = self.windows().into_iter().find(|x| !before.contains(x));
        let whole = other.as_ref().is_some_and(|o| o.path() == b && o.view().unwrap().pane().folder.store.n_items() > 0);
        self.ok("tab moves to its own window", whole && tabs.n_pages() == 2, titles());
        if let Some(other) = other {
            other.go(&a);
            wait(0.4).await;
            let n = other.view().unwrap().pane().folder.store.n_items();
            self.ok("moved tab still works", n == 4, n);
            WidgetExt::activate_action(&other, "win.close", None).unwrap();
            wait(0.5).await;
            self.ok("closing the last tab closes the window", !self.windows().contains(&other), ());
        }
        self.act("close");
        wait(0.3).await;
        self.ok("one tab left", tabs.n_pages() == 1 && w.is_visible(), tabs.n_pages());
        self.end();
    }
}

fn main() {
    let out = PathBuf::from(std::env::var_os("SHOT_OUT").expect("run this through tests/run-all.sh"));
    let step = out.join("step");
    std::panic::set_hook(Box::new(move |why| {
        println!("{why}\nRESULT crashed");
        let _ = fs::write(&step, "end");
        std::process::abort();
    }));
    let h = glib::home_dir().join("play");
    let _ = fs::remove_dir_all(&h);
    fs::create_dir_all(h.join("A/inner")).unwrap();
    fs::create_dir(h.join("B")).unwrap();
    for name in ["one.txt", "two.txt", "three.txt"] {
        fs::write(h.join("A").join(name), name).unwrap();
    }
    fs::write(h.join("A/inner/deep.txt"), "deep").unwrap();
    fs::write(h.join("B/one.txt"), "older").unwrap();
    let scenario = std::env::args().nth(1).unwrap_or_default();
    let app = App::new();
    app.connect_activate(move |app| {
        let (app, h, out, scenario) = (app.clone(), h.clone(), out.clone(), scenario.clone());
        glib::spawn_future_local(async move {
            wait(2.1).await;
            let w = app.active_window().and_downcast().expect("no window opened");
            let drive = Drive { app, w, h, out, bad: RefCell::default() };
            match scenario.as_str() {
                "tabs" => drive.tabs().await,
                "archives" => drive.archives().await,
                "gdrive" => drive.gdrive().await,
                _ => drive.files().await,
            }
        });
    });
    app.run_with_args::<&str>(&[]);
}
