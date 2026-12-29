// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Keeps Navigator up to date: when to look, what to tell the user, and restarting.
use crate::app::App;
use crate::update::{self, Kind, Release, Source};
use gtk::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const DAY: i64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Checking,
    Latest,
    Found(Release),
    /// How much is downloaded, from 0 to 1.
    Installing(f64),
    /// The new version is in place and starts next time.
    Ready(String),
    Failed(String),
}

type Watcher = Rc<dyn Fn(&State)>;

pub struct Updater {
    pub kind: Kind,
    source: Source,
    state: RefCell<State>,
    watchers: RefCell<Vec<(u32, Watcher)>>,
    next: Cell<u32>,
}

impl Default for Updater {
    fn default() -> Self {
        Updater { kind: Kind::detect(), source: Source::default(), state: RefCell::new(State::Idle), watchers: RefCell::default(), next: Cell::new(0) }
    }
}

impl Updater {
    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    /// Calls `watcher` now and at every change, until `unwatch` gets the number this returns.
    pub fn watch(&self, watcher: impl Fn(&State) + 'static) -> u32 {
        watcher(&self.state());
        let id = self.next.replace(self.next.get() + 1);
        self.watchers.borrow_mut().push((id, Rc::new(watcher)));
        id
    }

    pub fn unwatch(&self, id: u32) {
        self.watchers.borrow_mut().retain(|w| w.0 != id);
    }

    fn set(&self, state: State) {
        self.state.replace(state.clone());
        let watchers = self.watchers.borrow().clone();
        watchers.iter().for_each(|w| w.1(&state));
    }

    /// Looks once a day while Navigator is open, starting a little after it opens.
    pub fn start(self: &Rc<Self>, app: &App) {
        if self.kind == Kind::Never {
            return;
        }
        let look = glib::clone!(
            #[strong(rename_to = me)]
            self,
            #[weak]
            app,
            move || {
                let (s, now) = (app.settings(), glib::real_time() / 1_000_000);
                // A clock that was wrong before must not stop the checks.
                if s.auto_update && !(0..DAY).contains(&(now - s.checked)) {
                    me.check(&app, true);
                }
            }
        );
        glib::timeout_add_seconds_local_once(6, look.clone());
        glib::timeout_add_seconds_local(60 * 60, move || {
            look();
            glib::ControlFlow::Continue
        });
    }

    /// Asks GitHub. `quiet` is for the daily look: it installs what it can, and keeps failures to itself.
    pub fn check(self: &Rc<Self>, app: &App, quiet: bool) {
        if matches!(self.state(), State::Checking | State::Installing(_) | State::Ready(_)) {
            return;
        }
        self.set(State::Checking);
        let (me, app) = (self.clone(), app.clone());
        glib::spawn_future_local(async move {
            let (source, kind) = (me.source.clone(), me.kind.clone());
            let found = gio::spawn_blocking(move || update::check(&source, &kind, update::VERSION)).await;
            match found.unwrap_or_else(|_| Err("The check for updates failed".into())) {
                Ok(found) => {
                    app.remember(|s| s.checked = glib::real_time() / 1_000_000);
                    app.save();
                    let Some(release) = found else { return me.set(State::Latest) };
                    let itself = quiet && release.asset.is_some() && matches!(me.kind, Kind::Own(_));
                    let version = release.version.clone();
                    me.set(State::Found(release));
                    if itself {
                        me.install(&app, true);
                    } else if quiet {
                        app.tell(&format!("Navigator {version} is available"), "View", "win.about");
                    }
                }
                Err(_) if quiet => me.set(State::Idle),
                Err(e) => me.set(State::Failed(e)),
            }
        });
    }

    /// Downloads and installs what `check` found.
    pub fn install(self: &Rc<Self>, app: &App, quiet: bool) {
        let State::Found(release) = self.state() else { return };
        let Some(size) = release.asset.as_ref().map(|a| a.size) else { return };
        self.set(State::Installing(0.0));
        if let Some(part) = update::part(&self.kind) {
            let me = self.clone();
            glib::timeout_add_local(Duration::from_millis(150), move || {
                let State::Installing(before) = me.state() else { return glib::ControlFlow::Break };
                let share = std::fs::metadata(&part).map_or(before, |m| m.len() as f64 / size as f64).clamp(before, 1.0);
                if share > before {
                    me.set(State::Installing(share));
                }
                glib::ControlFlow::Continue
            });
        }
        let hold = app.hold(); // finish even if every window is closed
        let (me, app) = (self.clone(), app.clone());
        glib::spawn_future_local(async move {
            let (source, kind, wanted) = (me.source.clone(), me.kind.clone(), release.clone());
            let done = gio::spawn_blocking(move || update::install(&source, &kind, &wanted)).await;
            match done.unwrap_or_else(|_| Err("The update failed".into())) {
                Ok(()) => {
                    me.set(State::Ready(release.version.clone()));
                    if quiet {
                        app.tell(&format!("Navigator {} is installed", release.version), "Restart", "app.restart");
                    }
                }
                Err(_) if quiet => me.set(State::Idle),
                Err(e) => me.set(State::Failed(e)),
            }
            drop(hold);
        });
    }
}
