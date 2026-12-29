// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! The About window, which also shows updates.
use crate::app::{APP_ID, App};
use crate::update::{Kind, PAGE, VERSION};
use crate::updater::State;
use crate::window::Window;
use adw::prelude::*;
use gtk::glib::clone;
use gtk::{gio, glib};

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().label(text).wrap(true).justify(gtk::Justification::Center).css_classes(classes.to_vec()).build()
}

fn open(window: &Window, address: &str) {
    gtk::UriLauncher::new(address).launch(Some(window), gio::Cancellable::NONE, |_| ());
}

pub fn show(app: &App, window: &Window) {
    let all = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_start(24).margin_end(24).margin_bottom(24).build();
    all.append(&gtk::Image::builder().icon_name(APP_ID).pixel_size(112).css_classes(["about-icon"]).build());
    all.append(&label("Navigator", &["about-name"]));
    all.append(&gtk::Label::builder().label(format!("Version {VERSION}")).halign(gtk::Align::Center).css_classes(["pill-label"]).build());
    all.append(&label("Your files as icons, lists or columns, with every copy on a live graph.", &["about-line"]));
    all.append(&updates(app, window));

    let links = gtk::Box::builder().spacing(8).homogeneous(true).margin_top(6).build();
    for (icon, text, address) in [("web-browser-symbolic", "Website", ""), ("document-open-recent-symbolic", "What’s New", "/releases"), ("dialog-warning-symbolic", "Report a Problem", "/issues/new/choose")] {
        let inside = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        inside.append(&gtk::Image::from_icon_name(icon));
        inside.append(&label(text, &["about-link"]));
        let button = gtk::Button::builder().child(&inside).css_classes(["glass-tile"]).build();
        button.connect_clicked(clone!(
            #[weak]
            window,
            move |_| open(&window, &format!("{PAGE}{address}"))
        ));
        links.append(&button);
    }
    all.append(&links);
    let credits = label("", &["about-credits"]);
    credits.set_markup(&format!("Made by Darshan Ramjiyani and Dwaidh Labs\nwith Rust, GTK 4 and libadwaita\n© 2026 · <a href=\"{PAGE}/blob/main/LICENSE\">Apache License 2.0</a>"));
    all.append(&credits);

    let scroll = gtk::ScrolledWindow::builder().child(&all).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
    let view = adw::ToolbarView::builder().content(&scroll).build();
    view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    let dialog = adw::Dialog::builder().title("About Navigator").content_width(400).child(&view).css_classes(["about-navigator"]).build();
    let watching = app.updater().watch(state_shown(&all));
    dialog.connect_closed(clone!(
        #[weak]
        app,
        move |_| app.updater().unwatch(watching)
    ));
    dialog.present(Some(window));
}

/// The card with the state of updates. `state_shown` finds its parts by name.
fn updates(app: &App, window: &Window) -> gtk::Box {
    let card = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_top(12).css_classes(["glass-card"]).build();
    let line = gtk::Box::builder().spacing(10).build();
    line.append(&gtk::Label::builder().name("update-text").wrap(true).xalign(0.0).hexpand(true).build());
    let button = gtk::Button::builder().name("update-button").valign(gtk::Align::Center).css_classes(["pill-button"]).build();
    button.connect_clicked(clone!(
        #[weak]
        app,
        #[weak]
        window,
        move |_| {
            let updater = app.updater();
            match updater.state() {
                State::Found(release) if release.asset.is_none() => open(&window, &format!("{PAGE}/releases/latest")),
                State::Found(_) => updater.install(&app, false),
                State::Ready(_) => app.activate_action("restart", None),
                _ => updater.check(&app, false),
            }
        }
    ));
    line.append(&button);
    card.append(&line);
    card.append(&gtk::ProgressBar::builder().name("update-progress").visible(false).build());
    if app.updater().kind == Kind::Never {
        button.set_visible(false);
        return card;
    }
    let auto = gtk::Box::builder().spacing(10).build();
    let itself = matches!(app.updater().kind, Kind::Own(_));
    auto.append(&gtk::Label::builder().label(if itself { "Update automatically" } else { "Look for updates every day" }).xalign(0.0).hexpand(true).css_classes(["dim-label"]).build());
    let switch = gtk::Switch::builder().active(app.settings().auto_update).valign(gtk::Align::Center).build();
    switch.update_property(&[gtk::accessible::Property::Label("Update automatically")]);
    switch.connect_active_notify(clone!(
        #[weak]
        app,
        move |s| {
            app.remember(|settings| settings.auto_update = s.is_active());
            app.save();
        }
    ));
    auto.append(&switch);
    card.append(&auto);
    card
}

fn named<T: IsA<gtk::Widget>>(root: &gtk::Widget, name: &str) -> Option<T> {
    if root.widget_name() == name {
        return root.clone().downcast().ok();
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(found) = named(&c, name) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn state_shown(root: &gtk::Box) -> impl Fn(&State) + 'static {
    let root = root.upcast_ref::<gtk::Widget>();
    let text: gtk::Label = named(root, "update-text").expect("part of the card");
    let button: gtk::Button = named(root, "update-button").expect("part of the card");
    let bar: gtk::ProgressBar = named(root, "update-progress").expect("part of the card");
    let store = !button.is_visible();
    move |state| {
        let (words, action) = match state {
            State::Idle if store => ("Updates come from where you got Navigator".into(), ""),
            State::Idle => ("Updates come from GitHub".into(), "Check Now"),
            State::Checking => ("Checking for updates…".into(), ""),
            State::Latest => ("Navigator is up to date".into(), "Check Again"),
            State::Found(r) if r.asset.is_none() => (format!("Navigator {} is available", r.version), "Download…"),
            State::Found(r) => (format!("Navigator {} is available", r.version), "Update"),
            State::Installing(share) if *share < 1.0 => (format!("Downloading… {:.0}%", share * 100.0), ""),
            State::Installing(_) => ("Installing…".into(), ""),
            State::Ready(version) => (format!("Navigator {version} is installed"), "Restart"),
            State::Failed(why) => (why.clone(), "Try Again"),
        };
        text.set_label(&words);
        button.set_label(action);
        button.set_visible(!action.is_empty());
        if matches!(state, State::Found(_) | State::Ready(_)) {
            button.add_css_class("suggested-action");
        } else {
            button.remove_css_class("suggested-action");
        }
        bar.set_visible(matches!(state, State::Installing(_)));
        if let State::Installing(share) = state {
            bar.set_fraction(*share);
        }
    }
}
