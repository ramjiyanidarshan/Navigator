// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! The window that adds a cloud drive, or signs in to one again.
use crate::cloud::{Cloud, SERVICES, Service, Stop, cancelled};
use crate::gdrive;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};

const GET: &str = "https://rclone.org/downloads/";
const OWN_ID: &str = "https://rclone.org/drive/#making-your-own-client-id";

enum Event {
    /// A question, and where its answer goes.
    Ask(String, mpsc::Sender<Option<String>>),
    Done(Result<String, String>),
}

/// Which drive to sign in to.
enum Goal {
    New(Service, Vec<(&'static str, String)>),
    Again(String),
}

struct Connect {
    window: Window,
    dialog: adw::Dialog,
    page: gtk::Box,
    stop: RefCell<Arc<Stop>>,
}

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).css_classes([class]).build()
}

fn button(text: &str, main: bool) -> gtk::Button {
    let b = gtk::Button::builder().label(text).halign(gtk::Align::Center).css_classes(["pill-button"]).build();
    if main {
        b.add_css_class("suggested-action");
    }
    b
}

fn open_dialog(window: &Window) -> Rc<Connect> {
    let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(14).width_request(372).margin_start(24).margin_end(24).margin_bottom(24).build();
    let scroll = gtk::ScrolledWindow::builder().child(&page).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    let dialog = adw::Dialog::builder().title("Cloud Drives").follows_content_size(true).child(&view).build();
    let me = Rc::new(Connect { window: window.clone(), dialog, page, stop: RefCell::default() });
    let held = me.clone(); // lives as long as the dialog is open
    me.dialog.connect_closed(move |_| held.stop.borrow().stop());
    me
}

/// Offers the services to choose from.
pub fn add(window: &Window) {
    let me = open_dialog(window);
    me.choose();
    me.dialog.present(Some(window)); // now that it has a size
}

pub fn again(window: &Window, name: &str) {
    let me = open_dialog(window);
    me.sign_in(Goal::Again(name.to_owned()));
    me.dialog.present(Some(window));
}

impl Connect {
    fn show(&self, icon: &str, title: &str, text: &str) {
        while let Some(old) = self.page.first_child() {
            self.page.remove(&old);
        }
        self.page.append(&gtk::Image::builder().icon_name(icon).pixel_size(56).css_classes(["cloud-icon"]).build());
        self.page.append(&label(title, "title-2"));
        self.page.append(&label(text, "about-line"));
    }

    fn link(self: &Rc<Self>, text: &str, address: &'static str, main: bool) {
        let b = button(text, main);
        let window = self.window.clone();
        b.connect_clicked(move |_| gtk::UriLauncher::new(address).launch(Some(&window), gio::Cancellable::NONE, |_| ()));
        self.page.append(&b);
    }

    fn choose(self: &Rc<Self>) {
        self.show("folder-remote-symbolic", "Add a Cloud Drive", "It appears in the sidebar and on your desktop, and connects by itself when you log in.");
        let grid = gtk::Grid::builder().column_homogeneous(true).row_spacing(8).column_spacing(8).build();
        for (i, service) in SERVICES.into_iter().enumerate() {
            let b = gtk::Button::builder().child(&label(service.name, "about-link")).css_classes(["glass-tile", "cloud-service"]).build();
            b.connect_clicked(clone!(
                #[strong(rename_to = me)]
                self,
                move |_| me.chosen(service)
            ));
            grid.attach(&b, i as i32 % 2, i as i32 / 2, if i + 1 == SERVICES.len() { 2 - i as i32 % 2 } else { 1 }, 1);
        }
        self.page.append(&grid);
    }

    fn chosen(self: &Rc<Self>, service: Service) {
        if let Some(why) = Cloud::new().missing(service) {
            self.show("dialog-information-symbolic", "rclone Is Needed", &why);
            self.link("Get rclone…", GET, true);
            return;
        }
        match service.kind {
            "drive" => self.form(
                service,
                "Your browser opens for the sign-in. Google is ending the shared ID that this uses. If the sign-in is refused or the drive is slow, make your own free ID and enter it here.",
                &[("client_id", "Client ID (optional)", false), ("client_secret", "Client secret (optional)", true)],
            ),
            "iclouddrive" if Cloud::new().shared(service).is_some() => self.sign_in(Goal::New(service, vec![])),
            "iclouddrive" => self.form(
                service,
                "Use your normal Apple password, not an app password. It is kept on this computer in a file that only your account can read, and it is not encrypted. Apple asks for a new sign-in about every 30 days.",
                &[("apple_id", "Apple Account email", false), ("password", "Password", true)],
            ),
            _ => self.sign_in(Goal::New(service, vec![])),
        }
    }

    fn form(self: &Rc<Self>, service: Service, text: &str, fields: &'static [(&'static str, &'static str, bool)]) {
        self.show("folder-remote-symbolic", service.name, text);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let rows: Vec<adw::EntryRow> = fields.iter().map(|(_, title, secret)| if *secret { adw::PasswordEntryRow::builder().title(*title).build().upcast() } else { adw::EntryRow::builder().title(*title).build() }).collect();
        rows.iter().for_each(|r| list.append(r));
        self.page.append(&list);
        let next = button("Sign In", true);
        let google = service.kind == "drive";
        // Google needs both or none, Apple needs both.
        let check = {
            let (rows, next) = (rows.clone(), next.downgrade());
            move || {
                let filled = rows.iter().filter(|r| !r.text().trim().is_empty()).count();
                if let Some(next) = next.upgrade() {
                    next.set_sensitive(filled == rows.len() || google && filled == 0);
                }
            }
        };
        check();
        for row in &rows {
            let check = check.clone();
            row.connect_changed(move |_| check());
            let next = next.downgrade();
            row.connect_entry_activated(move |_| {
                if let Some(next) = next.upgrade().filter(|n| n.is_sensitive()) {
                    next.emit_clicked();
                }
            });
        }
        let first = rows[0].clone();
        next.connect_clicked(clone!(
            #[strong(rename_to = me)]
            self,
            move |_| {
                let given = fields.iter().zip(&rows).map(|(f, r)| (f.0, if f.0 == "password" { r.text().to_string() } else { r.text().trim().to_owned() }));
                me.sign_in(Goal::New(service, given.collect()));
            }
        ));
        self.page.append(&next);
        if google {
            self.link("How to Make an ID…", OWN_ID, false);
            if gdrive::available() {
                let gnome = button("Use GNOME Online Accounts…", false);
                let (window, dialog) = (self.window.clone(), self.dialog.clone());
                gnome.connect_clicked(move |_| {
                    let settings = std::ffi::OsStr::new("gnome-control-center");
                    match gio::Subprocess::newv(&[settings, std::ffi::OsStr::new("online-accounts")], gio::SubprocessFlags::NONE) {
                        Ok(_) => drop(dialog.close()),
                        Err(e) => window.say(e.message()),
                    }
                });
                self.page.append(&gnome);
            }
        } else {
            first.grab_focus();
        }
    }

    fn wait(self: &Rc<Self>, text: &str) {
        self.show("folder-remote-symbolic", "Signing In…", text);
        self.page.append(&adw::Spinner::builder().width_request(32).height_request(32).halign(gtk::Align::Center).build());
    }

    fn sign_in(self: &Rc<Self>, goal: Goal) {
        let apple = match &goal {
            Goal::New(service, _) => service.kind == "iclouddrive",
            Goal::Again(name) => name.starts_with("iCloud"),
        };
        self.wait(if apple { "Apple is being asked. This can take a moment." } else { "Finish signing in in your browser, then come back here." });
        let stop = Arc::new(Stop::default());
        self.stop.replace(stop.clone());
        let (events, coming) = async_channel::unbounded();
        std::thread::spawn(move || {
            let ask = |question: &str| {
                let (answer, answered) = mpsc::channel();
                events.send_blocking(Event::Ask(question.to_owned(), answer)).ok()?;
                answered.recv().ok().flatten()
            };
            let cloud = Cloud::new();
            let done = match goal {
                Goal::New(service, fields) => cloud.add(service, &fields.iter().map(|(k, v)| (*k, v.as_str())).collect::<Vec<_>>(), &stop, &ask),
                Goal::Again(name) => cloud.renew(&name, &stop, &ask).map(|()| name),
            };
            let _ = events.send_blocking(Event::Done(done));
        });
        let me = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(event) = coming.recv().await {
                match event {
                    Event::Ask(question, answer) => me.ask(&question, answer),
                    Event::Done(done) => me.done(done),
                }
            }
        });
    }

    fn ask(self: &Rc<Self>, question: &str, answer: mpsc::Sender<Option<String>>) {
        let text = if question.contains("type 'sms'") { "Enter the code that your Apple devices show. If you have none at hand, get it as a text message." } else { question };
        self.show("dialog-password-symbolic", "Enter the Code", text);
        let entry = gtk::Entry::builder().input_purpose(gtk::InputPurpose::Digits).halign(gtk::Align::Center).max_length(8).activates_default(true).build();
        self.page.append(&entry);
        let go = button("Continue", true);
        let send = clone!(
            #[strong(rename_to = me)]
            self,
            move |code: String| {
                if !code.is_empty() && answer.send(Some(code)).is_ok() {
                    me.wait("The code is being checked.");
                }
            }
        );
        go.connect_clicked(clone!(
            #[strong]
            send,
            #[weak]
            entry,
            move |_| send(entry.text().trim().to_owned())
        ));
        self.page.append(&go);
        self.dialog.set_default_widget(Some(&go));
        if question.contains("type 'sms'") {
            let sms = button("Send a Text Message", false);
            sms.connect_clicked(move |_| send("sms".into()));
            self.page.append(&sms);
        }
        entry.grab_focus();
    }

    fn done(self: &Rc<Self>, done: Result<String, String>) {
        self.window.app().cloud_changed();
        match done {
            Ok(name) => {
                self.dialog.close();
                self.window.say(&format!("{name} is connected"));
                self.window.go(&Cloud::new().folder(&name));
            }
            Err(why) if cancelled(&why) => (),
            Err(why) => {
                self.show("dialog-warning-symbolic", "It Did Not Work", &why);
                let back = button("Start Again", true);
                back.connect_clicked(clone!(
                    #[strong(rename_to = me)]
                    self,
                    move |_| me.choose()
                ));
                self.page.append(&back);
            }
        }
    }
}
