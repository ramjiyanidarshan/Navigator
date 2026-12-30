// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! A window laid out like Finder: its tabs, sidebar and actions.
use crate::about;
use crate::app::App;
use crate::cloud::{self, Cloud};
use crate::connect;
use crate::engine::{describe, is_archive, free_name, free_space, human};
use crate::gdrive;
use crate::model::{self, Folder, Item, Order, SortBy, TRASH, is_trash};
use crate::terminal;
use crate::views::{Columns, Pane, View, drop_target, same_disk, when};
use adw::{prelude::*, subclass::prelude::*};
use gtk::glib::clone;
use gtk::{gdk, gio, glib, graphene, pango};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// The format Files uses, so copy and paste works between the two.
const COPIED: &str = "x-special/gnome-copied-files";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Icons,
    List,
    Columns,
}

impl Mode {
    const ALL: [(Mode, &'static str, &'static str, &'static str); 3] = [
        (Mode::Icons, "icons", "view-grid-symbolic", "Icons"),
        (Mode::List, "list", "view-list-symbolic", "List"),
        (Mode::Columns, "columns", "view-dual-symbolic", "Columns"),
    ];

    pub fn key(self) -> &'static str {
        Self::ALL[self as usize].1
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().find(|m| m.1 == key).map(|m| m.0)
    }
}

fn label_for(path: &Path) -> String {
    if is_trash(path) {
        return "Trash".into();
    }
    if path == glib::home_dir() {
        return "Home".into();
    }
    if let Some(root) = gdrive::root(path) {
        return if root == path { "Google Drive".into() } else { gdrive::title(&path.file_name().unwrap_or_default().to_string_lossy()) };
    }
    path.file_name().map_or("Computer".into(), |n| n.to_string_lossy().into_owned())
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// Whether ejecting the drive at `drive` would pull `path` away. Compares whole names, so USB does not match USB2.
fn on_drive(drive: Option<&Path>, path: &Path) -> bool {
    drive.is_some_and(|d| path.starts_with(d))
}

/// One row of the sidebar. A drive that is not mounted yet has no path.
#[derive(Clone)]
pub struct Place {
    row: gtk::ListBoxRow,
    path: Option<PathBuf>,
    volume: Option<gio::Volume>,
    /// The name of a cloud drive.
    cloud: Option<String>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Tab {
        pub mode: Cell<Mode>,
        pub view: RefCell<Option<View>>,
        pub back: RefCell<Vec<PathBuf>>,
        pub forward: RefCell<Vec<PathBuf>>,
        /// What to select once it shows up.
        pub want: RefCell<HashSet<PathBuf>>,
        /// The folder being searched, to return to.
        pub searching: RefCell<Option<PathBuf>>,
        pub search: RefCell<Option<Arc<AtomicBool>>>,
        pub stage: gtk::Overlay,
        pub empty: gtk::Label,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tab {
        const NAME: &'static str = "NavigatorTab";
        type Type = super::Tab;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Tab {
        fn constructed(&self) {
            self.parent_constructed();
            self.stage.set_vexpand(true);
            self.stage.set_hexpand(true);
            self.stage.add_css_class("content");
            self.stage.set_overflow(gtk::Overflow::Hidden); // keeps the round corners
            self.empty.set_css_classes(&["dim-label", "title-3"]);
            self.empty.set_can_target(false);
            self.empty.set_visible(false);
            self.stage.add_overlay(&self.empty);
            self.obj().append(&self.stage);
        }
    }

    impl WidgetImpl for Tab {}
    impl BoxImpl for Tab {}

    /// The parts of a window that change.
    pub struct Parts {
        pub places: gtk::ListBox,
        pub title: gtk::Label,
        pub buttons: Vec<gtk::ToggleButton>,
        pub search_button: gtk::ToggleButton,
        pub search: gtk::SearchEntry,
        pub searchbar: gtk::SearchBar,
        pub banner: adw::Banner,
        pub tabs: adw::TabView,
        pub crumbs: gtk::Box,
        pub status: gtk::Label,
        pub toasts: adw::ToastOverlay,
    }

    pub struct Window {
        pub parts: OnceCell<Parts>,
        pub order: Rc<Order>,
        /// The tab in front.
        pub tab: RefCell<super::Tab>,
        pub closed_tabs: RefCell<Vec<PathBuf>>,
        pub places: RefCell<Vec<Place>>,
        pub popover: RefCell<Option<gtk::PopoverMenu>>,
        pub volumes: gio::VolumeMonitor,
        pub signals: RefCell<Vec<glib::SignalHandlerId>>,
    }

    impl Default for Window {
        fn default() -> Self {
            let order = Order { by: Cell::new(SortBy::Name), reverse: Cell::default(), folders_first: Cell::default(), hidden: Cell::default() };
            Window {
                parts: OnceCell::new(),
                order: Rc::new(order),
                tab: RefCell::new(super::Tab::new(Mode::Icons)),
                closed_tabs: RefCell::default(),
                places: RefCell::default(),
                popover: RefCell::default(),
                volumes: gio::VolumeMonitor::get(),
                signals: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Window {
        const NAME: &'static str = "NavigatorWindow";
        type Type = super::Window;
        type ParentType = adw::ApplicationWindow;
    }

    impl ObjectImpl for Window {}
    impl WidgetImpl for Window {}
    impl WindowImpl for Window {
        fn close_request(&self) -> glib::Propagation {
            self.obj().closing();
            self.parent_close_request()
        }
    }
    impl ApplicationWindowImpl for Window {}
    impl AdwApplicationWindowImpl for Window {}
}

glib::wrapper! {
    /// One tab: its folder view, history and search. Moves between windows as a whole.
    pub struct Tab(ObjectSubclass<imp::Tab>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Tab {
    fn new(mode: Mode) -> Self {
        let tab: Self = glib::Object::new();
        tab.imp().mode.set(mode);
        tab
    }

    pub fn view(&self) -> Option<View> {
        self.imp().view.borrow().clone()
    }

    fn set_view(&self, view: View) {
        self.imp().stage.set_child(Some(view.widget()));
        self.imp().view.replace(Some(view));
    }

    fn stop_search(&self) {
        if let Some(stop) = self.imp().search.take() {
            stop.store(true, Relaxed);
        }
    }

    fn close(&self) {
        self.stop_search();
        if let Some(view) = self.view() {
            view.close();
        }
    }

    fn tell(&self, text: Option<&str>) {
        self.imp().empty.set_label(text.unwrap_or_default());
        self.imp().empty.set_visible(text.is_some());
    }
}

glib::wrapper! {
    pub struct Window(ObjectSubclass<imp::Window>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl Window {
    /// Without a path, the window waits for a tab from another window.
    pub fn new(app: &App, path: Option<&Path>, select: HashSet<PathBuf>) -> Self {
        let s = app.settings();
        let window: Self = glib::Object::builder().property("application", app).build();
        window.set_default_size(s.width, s.height);
        window.add_css_class("navigator");
        glass(&window);
        let own = window.imp();
        own.tab.borrow().imp().mode.set(s.view);
        own.order.by.set(s.sort);
        own.order.reverse.set(s.reverse);
        own.order.hidden.set(s.hidden);
        own.order.folders_first.set(s.folders_first);
        window.build();
        window.actions();
        if let Some(path) = path {
            window.add_tab(path, select, true);
        }
        window
    }

    pub fn app(&self) -> App {
        self.application().and_downcast().or_else(|| gio::Application::default().and_downcast()).expect("windows belong to the app")
    }

    pub fn parts(&self) -> &imp::Parts {
        self.imp().parts.get().expect("built when made")
    }

    /// The tab in front.
    pub fn tab(&self) -> Tab {
        self.imp().tab.borrow().clone()
    }

    pub fn view(&self) -> Option<View> {
        self.tab().view()
    }

    pub fn mode(&self) -> Mode {
        self.tab().imp().mode.get()
    }

    /// The folder in front.
    pub fn path(&self) -> PathBuf {
        self.view().map_or_else(glib::home_dir, |v| v.path())
    }

    pub fn selected(&self) -> Vec<Item> {
        self.view().map(|v| v.pane().selected()).unwrap_or_default()
    }

    fn chosen_paths(&self) -> Vec<PathBuf> {
        self.selected().iter().filter_map(|i| i.path.clone()).collect()
    }

    fn want(&self, paths: HashSet<PathBuf>) {
        self.tab().imp().want.replace(paths);
    }

    fn focus_files(&self) {
        if let Some(view) = self.view() {
            view.pane().focus.grab_focus();
        }
    }

    // ---- layout ----
    fn build(&self) {
        let places = gtk::ListBox::builder().css_classes(["sidebar-list"]).selection_mode(gtk::SelectionMode::Single).build();
        places.set_header_func(|row, before| {
            let section = row.widget_name();
            if before.is_some_and(|b| b.widget_name() == section) {
                row.set_header(gtk::Widget::NONE);
            } else {
                row.set_header(Some(&gtk::Label::builder().label(section).xalign(0.0).css_classes(["sidebar-title"]).build()));
            }
        });
        let side = gtk::ScrolledWindow::builder().child(&places).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let sidebar = adw::ToolbarView::builder().content(&side).css_classes(["side"]).build();
        sidebar.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());

        let header = adw::HeaderBar::builder().show_title(false).build();
        let nav = gtk::Box::builder().css_classes(["linked"]).build();
        for (icon, action, tip) in [("go-previous-symbolic", "win.back", "Back"), ("go-next-symbolic", "win.forward", "Forward")] {
            nav.append(&gtk::Button::builder().icon_name(icon).action_name(action).tooltip_text(tip).css_classes(["flat"]).build());
        }
        header.pack_start(&nav);
        let title = gtk::Label::builder().css_classes(["title"]).ellipsize(pango::EllipsizeMode::End).margin_start(6).build();
        header.pack_start(&title);
        let switch = gtk::Box::builder().css_classes(["linked", "viewswitch"]).valign(gtk::Align::Center).build();
        let mut buttons: Vec<gtk::ToggleButton> = vec![];
        for (mode, _, icon, tip) in Mode::ALL {
            let b = gtk::ToggleButton::builder().icon_name(icon).tooltip_text(tip).active(mode == self.mode()).build();
            b.set_group(buttons.first());
            b.connect_toggled(clone!(
                #[weak(rename_to = window)]
                self,
                move |b| {
                    if b.is_active() {
                        window.set_mode(mode);
                    }
                }
            ));
            switch.append(&b);
            buttons.push(b);
        }
        let menu = menu_of(&[
            &[("New Tab", "win.new-tab"), ("New Window", "win.new-window"), ("New Folder", "win.new-folder"), ("Open in Terminal", "win.terminal")],
            &[("Sort by Name", "win.sort::name"), ("Sort by Date", "win.sort::date"), ("Sort by Size", "win.sort::size"), ("Sort by Kind", "win.sort::kind"), ("Reverse Order", "win.reverse")],
            &[("Folders First", "win.folders-first"), ("Show Hidden Files", "win.hidden"), ("File Transfers", "app.transfers")],
            &[("Add Cloud Drive…", "win.cloud-add")],
            &[("About Navigator", "win.about")],
        ]);
        header.pack_end(&gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).tooltip_text("Menu").build());
        let search_button = gtk::ToggleButton::builder().icon_name("edit-find-symbolic").tooltip_text("Search this folder").build();
        header.pack_end(&search_button);
        header.pack_end(&switch);
        let search = gtk::SearchEntry::builder().hexpand(true).placeholder_text("Search by name").build();
        let clamp = adw::Clamp::builder().child(&search).maximum_size(420).build();
        let searchbar = gtk::SearchBar::builder().child(&clamp).build();
        searchbar.connect_entry(&search);
        search_button.bind_property("active", &searchbar, "search-mode-enabled").bidirectional().build();
        let banner = adw::Banner::builder().title("Items here can be restored from the right-click menu").button_label("Empty Trash…").build();

        let tabs = adw::TabView::builder().vexpand(true).build();
        use adw::TabViewShortcuts as Keys;
        tabs.set_shortcuts(Keys::ALL_SHORTCUTS - Keys::CONTROL_HOME - Keys::CONTROL_END - Keys::CONTROL_SHIFT_HOME - Keys::CONTROL_SHIFT_END);
        tabs.set_menu_model(Some(&menu_of(&[
            &[("New Tab", "win.new-tab"), ("Reopen Closed Tab", "win.reopen-tab")],
            &[("Move to New Window", "win.move-tab"), ("Close Tab", "win.close")],
        ])));
        let tabbar = adw::TabBar::builder().view(&tabs).autohide(true).build();
        tabbar.setup_extra_drop_target(gdk::DragAction::COPY | gdk::DragAction::MOVE, &[gdk::FileList::static_type()]);
        let plus = gtk::Button::builder().icon_name("tab-new-symbolic").action_name("win.new-tab").tooltip_text("New Tab").css_classes(["flat"]).build();
        tabbar.set_end_action_widget(Some(&plus));
        let crumbs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let status = gtk::Label::builder().css_classes(["dim-label", "numeric"]).ellipsize(pango::EllipsizeMode::End).build();
        let bottom = gtk::Box::builder().css_classes(["bottombar"]).spacing(12).build();
        let scroll = gtk::ScrolledWindow::builder().child(&crumbs).hexpand(true);
        bottom.append(&scroll.vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).build());
        bottom.append(&status);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&tabs));
        let content = adw::ToolbarView::builder().content(&toasts).build();
        content.add_top_bar(&header);
        content.add_top_bar(&tabbar);
        content.add_top_bar(&searchbar);
        content.add_top_bar(&banner);
        content.add_bottom_bar(&bottom);
        let split = adw::OverlaySplitView::builder().sidebar(&sidebar).content(&content).min_sidebar_width(190.0).max_sidebar_width(230.0).build();
        AdwApplicationWindowExt::set_content(self, Some(&split));

        let parts = imp::Parts { places, title, buttons, search_button, search, searchbar, banner, tabs, crumbs, status, toasts };
        let _ = self.imp().parts.set(parts);
        self.listen(&tabbar);
        self.fill_places();
    }

    fn listen(&self, tabbar: &adw::TabBar) {
        let p = self.parts();
        p.places.connect_row_activated(clone!(
            #[weak(rename_to = window)]
            self,
            move |_, row| {
                let place = window.imp().places.borrow().iter().find(|p| p.row == *row).cloned();
                match place.map(|p| (p.path, p.volume, p.cloud)) {
                    Some((Some(path), ..)) => window.go(&path),
                    Some((None, Some(volume), _)) => window.mount(&volume),
                    Some((None, None, Some(name))) => {
                        window.mark_place();
                        window.connect_cloud(name);
                    }
                    Some(_) => {
                        window.mark_place();
                        connect::add(&window);
                    }
                    None => (),
                }
            }
        ));
        p.search.connect_search_changed(clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.searched()
        ));
        p.search.connect_stop_search(clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.parts().search_button.set_active(false)
        ));
        p.searchbar.connect_search_mode_enabled_notify(clone!(
            #[weak(rename_to = window)]
            self,
            move |bar| {
                if !bar.is_search_mode() {
                    window.end_search();
                }
            }
        ));
        p.banner.connect_button_clicked(clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.empty_trash()
        ));
        p.tabs.connect_page_attached(clone!(
            #[weak(rename_to = window)]
            self,
            move |_, page, _| window.attached(page)
        ));
        p.tabs.connect_page_detached(clone!(
            #[weak(rename_to = window)]
            self,
            move |tabs, _, _| {
                if tabs.n_pages() == 0 && !tabs.is_transferring_page() {
                    window.close();
                } else if tabs.n_pages() == 0 {
                    glib::idle_add_local_once(move || window.close());
                }
            }
        ));
        p.tabs.connect_close_page(clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |tabs, page| {
                window.close_tab(&tab_of(page));
                tabs.close_page_finish(page, true);
                glib::Propagation::Stop
            }
        ));
        p.tabs.connect_selected_page_notify(clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.tab_selected()
        ));
        p.tabs.connect_create_window(clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            None,
            move |_| Some(window.empty_window().parts().tabs.clone())
        ));
        // Right-clicking a tab brings it to the front, so its menu always acts on the tab you see.
        p.tabs.connect_setup_menu(|tabs, page| {
            if let Some(page) = page {
                tabs.set_selected_page(page);
            }
        });
        tabbar.connect_extra_drag_drop(clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            false,
            move |_, page, value| value.get::<gdk::FileList>().is_ok_and(|files| window.dropped_on_tab(page, &files))
        ));
        let own = self.imp();
        for signal in ["mount-added", "mount-removed", "mount-changed", "volume-added", "volume-removed"] {
            let window = self.downgrade();
            let id = own.volumes.connect_local(signal, false, move |_| {
                if let Some(window) = window.upgrade() {
                    window.fill_places();
                }
                None
            });
            own.signals.borrow_mut().push(id);
        }
    }

    fn fill_places(&self) {
        self.parts().places.remove_all();
        self.imp().places.take();
        let home = glib::home_dir();
        let mut known = HashSet::from([home.clone()]);
        self.place("Favourites", "Home", "user-home-symbolic", Some(&home), None, None);
        use glib::UserDirectory as Dir;
        for (dir, icon) in [
            (Dir::Desktop, "user-desktop-symbolic"),
            (Dir::Documents, "folder-documents-symbolic"),
            (Dir::Downloads, "folder-download-symbolic"),
            (Dir::Pictures, "folder-pictures-symbolic"),
            (Dir::Music, "folder-music-symbolic"),
            (Dir::Videos, "folder-videos-symbolic"),
        ] {
            if let Some(path) = glib::user_special_dir(dir).filter(|p| *p != home && p.is_dir()) {
                self.place("Favourites", &label_for(&path), icon, Some(&path), None, None);
                known.insert(path);
            }
        }
        for (name, path) in model::bookmarks() {
            if !known.contains(&path) {
                self.place("Favourites", &name, "folder-symbolic", Some(&path), None, None);
            }
        }
        self.fill_cloud();
        self.place("Locations", "Computer", "drive-harddisk-symbolic", Some(Path::new("/")), None, None);
        let mut seen = HashSet::new();
        for volume in self.imp().volumes.volumes() {
            let mount = volume.get_mount();
            let path = mount.as_ref().and_then(|m| m.root().path());
            self.place("Locations", &volume.name(), "drive-removable-media-symbolic", path.as_deref(), mount, Some(volume));
            seen.extend(path);
        }
        let clouds = cloud::root();
        for mount in self.imp().volumes.mounts() {
            if let Some(path) = mount.root().path().filter(|p| !seen.contains(p) && !p.starts_with(&clouds) && !mount.is_shadowed()) {
                self.place("Locations", &mount.name(), "folder-remote-symbolic", Some(&path), Some(mount), None);
            }
        }
        self.place("Locations", "Trash", "user-trash-symbolic", Some(Path::new(TRASH)), None, None);
        self.mark_place();
    }

    fn fill_cloud(&self) {
        let cloud = Cloud::new();
        for name in cloud.list() {
            let on = cloud.connected(&name);
            self.place("Cloud", &name, "folder-remote-symbolic", on.then(|| cloud.folder(&name)).as_deref(), None, None);
            let mut places = self.imp().places.borrow_mut();
            let place = places.last_mut().expect("just added");
            place.cloud = Some(name.clone());
            let line = place.row.child().and_downcast::<gtk::Box>().expect("made by place");
            if !on {
                line.first_child().inspect(|icon| icon.set_opacity(0.45));
                place.row.set_tooltip_text(Some("Not connected. Click to connect"));
            }
            let menu = menu_of(&[&[("Sign In Again…", &format!("win.cloud-again::{name}")), ("Remove…", &format!("win.cloud-remove::{name}"))]]);
            let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").menu_model(&menu).css_classes(["flat", "circular"]);
            line.append(&more.tooltip_text(format!("Options for {name}")).valign(gtk::Align::Center).build());
        }
        self.place("Cloud", "Add Cloud Drive…", "list-add-symbolic", None, None, None);
    }

    pub fn refill_places(&self) {
        self.fill_places();
    }

    /// Connects a cloud drive that is off, then opens it.
    fn connect_cloud(&self, name: String) {
        self.say(&format!("Connecting to {name}…"));
        glib::spawn_future_local(clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let drive = name.clone();
                let done = gio::spawn_blocking(move || Cloud::new().connect(&drive)).await.unwrap_or_else(|_| Err("This drive did not connect".into()));
                window.app().cloud_changed();
                match done {
                    Ok(()) => window.go(&Cloud::new().folder(&name)),
                    Err(e) => window.say(&e),
                }
            }
        ));
    }

    fn remove_cloud(&self, name: String) {
        let waiting = Cloud::new().waiting(&name);
        let mut body = "Your files stay in the cloud. The sign-in and the copies kept on this computer are deleted.".to_owned();
        if waiting > 0 {
            body = format!("{waiting} file{} not uploaded yet and would be lost. Wait for the upload before you remove this drive.", if waiting == 1 { " is" } else { "s are" });
        }
        let dialog = adw::AlertDialog::new(Some(&format!("Remove “{name}”?")), Some(&body));
        dialog.add_responses(&[("cancel", "Cancel"), ("remove", if waiting > 0 { "Remove and Lose Them" } else { "Remove" })]);
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.connect_response(
            Some("remove"),
            clone!(
                #[weak(rename_to = window)]
                self,
                move |_, _| {
                    let name = name.clone();
                    let folder = Cloud::new().folder(&name);
                    if window.app().windows().into_iter().filter_map(|w| w.downcast::<Window>().ok()).any(|w| !w.leave_drive(Some(&folder))) {
                        return;
                    }
                    glib::spawn_future_local(async move {
                        let drive = name.clone();
                        let done = gio::spawn_blocking(move || Cloud::new().remove(&drive)).await.unwrap_or_else(|_| Err("This drive was not removed".into()));
                        window.app().cloud_changed();
                        window.say(&done.map_or_else(|e| e, |()| format!("“{name}” was removed")));
                    });
                }
            ),
        );
        dialog.present(Some(self));
    }

    fn place(&self, section: &str, name: &str, icon: &str, path: Option<&Path>, mount: Option<gio::Mount>, volume: Option<gio::Volume>) {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&gtk::Image::builder().icon_name(icon).css_classes(["place"]).build());
        line.append(&gtk::Label::builder().label(name).xalign(0.0).hexpand(true).ellipsize(pango::EllipsizeMode::End).build());
        let row = gtk::ListBoxRow::builder().child(&line).css_classes(["sidebar-row"]).name(section).build();
        if let Some(mount) = mount.filter(|m| m.can_eject() || m.can_unmount()) {
            let eject = gtk::Button::builder().icon_name("media-eject-symbolic").css_classes(["flat", "circular"]);
            let eject = eject.tooltip_text("Eject").valign(gtk::Align::Center).build();
            eject.connect_clicked(clone!(
                #[weak(rename_to = window)]
                self,
                move |_| window.eject(&mount)
            ));
            line.append(&eject);
        }
        if let Some(path) = path.filter(|p| !is_trash(p)) {
            let path = path.to_owned();
            row.add_controller(drop_target(&self.downgrade(), move || Some(path.clone())));
        }
        self.imp().places.borrow_mut().push(Place { row: row.clone(), path: path.map(Path::to_owned), volume, cloud: None });
        self.parts().places.append(&row);
    }

    fn mark_place(&self) {
        let (places, path) = (&self.parts().places, self.path());
        let here = self.imp().places.borrow().iter().find(|p| p.path.as_ref() == Some(&path)).map(|p| p.row.clone());
        match here {
            Some(row) => places.select_row(Some(&row)),
            None => places.unselect_all(),
        }
    }

    fn mount(&self, volume: &gio::Volume) {
        let ask = gtk::MountOperation::new(Some(self));
        let v = volume.clone();
        volume.mount(
            gio::MountMountFlags::NONE,
            Some(&ask),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = window)]
                self,
                move |done| match (done, v.get_mount().and_then(|m| m.root().path())) {
                    (Ok(()), Some(path)) => window.go(&path),
                    (Ok(()), None) => window.say("This drive cannot be shown here"),
                    (Err(e), _) => window.say(e.message()),
                }
            ),
        );
    }

    /// Gets ready to remove a drive. Returns false while files are still being copied to or from it.
    pub fn leave_drive(&self, drive: Option<&Path>) -> bool {
        let busy = self.app().jobs().iter().any(|j| j.active() && (on_drive(drive, &j.folder) || j.sources.iter().any(|s| on_drive(drive, s))));
        if busy {
            self.say("Files are still being copied to or from this drive");
            return false;
        }
        for tab in self.all_tabs() {
            if tab.view().is_some_and(|v| on_drive(drive, &v.path())) {
                self.within(&tab, || self.show_folder(&glib::home_dir(), true));
            }
        }
        true
    }

    fn eject(&self, mount: &gio::Mount) {
        if !self.leave_drive(mount.root().path().as_deref()) {
            return;
        }
        let name = mount.name();
        let done = clone!(
            #[weak(rename_to = window)]
            self,
            move |result: Result<(), glib::Error>| match result {
                Ok(()) => window.say(&format!("“{name}” can be removed safely")),
                Err(e) => window.say(e.message()),
            }
        );
        let ask = gtk::MountOperation::new(Some(self));
        if mount.can_eject() {
            mount.eject_with_operation(gio::MountUnmountFlags::NONE, Some(&ask), gio::Cancellable::NONE, done);
        } else {
            mount.unmount_with_operation(gio::MountUnmountFlags::NONE, Some(&ask), gio::Cancellable::NONE, done);
        }
    }

    // ---- tabs ----
    pub fn all_tabs(&self) -> Vec<Tab> {
        let tabs = &self.parts().tabs;
        (0..tabs.n_pages()).map(|i| tab_of(&tabs.nth_page(i))).collect()
    }

    /// Does something in a tab that may be in the background.
    fn within(&self, tab: &Tab, run: impl FnOnce()) {
        let front = self.imp().tab.replace(tab.clone());
        run();
        if front != *tab {
            self.imp().tab.replace(front);
            self.folder_changed();
        }
    }

    pub fn add_tab(&self, path: &Path, select: HashSet<PathBuf>, front: bool) {
        let tab = Tab::new(self.mode());
        tab.imp().want.replace(select);
        let tabs = &self.parts().tabs;
        let page = tabs.insert(&tab, tabs.selected_page().map_or(0, |now| tabs.page_position(&now) + 1));
        if front {
            tabs.set_selected_page(&page);
            self.imp().tab.replace(tab);
            self.show_folder(path, true);
        } else {
            self.within(&tab, || self.show_folder(path, false));
        }
    }

    fn tab_selected(&self) {
        let p = self.parts();
        let Some(tab) = p.tabs.selected_page().map(|page| tab_of(&page)).filter(|t| *t != self.tab()) else { return };
        p.searchbar.set_search_mode(false); // ends the search in the tab being left
        self.imp().tab.replace(tab);
        p.buttons[self.mode() as usize].set_active(true);
        if self.view().is_some() {
            self.folder_changed();
            self.focus_files();
        }
    }

    fn attached(&self, page: &adw::TabPage) {
        let tab = tab_of(page);
        // It came from another window: build its files again for this one.
        if let Some(view) = tab.view() {
            view.close();
            tab.imp().want.replace(view.pane().selected().iter().filter_map(|i| i.path.clone()).collect());
            self.imp().tab.replace(tab.clone());
            self.show_folder(&view.path(), true);
            self.parts().buttons[tab.imp().mode.get() as usize].set_active(true);
        }
    }

    fn close_tab(&self, tab: &Tab) {
        if *tab == self.tab() {
            self.parts().searchbar.set_search_mode(false);
        }
        if let Some(view) = tab.view() {
            self.imp().closed_tabs.borrow_mut().push(view.path());
        }
        tab.close();
    }

    fn reopen_tab(&self) {
        loop {
            let last = self.imp().closed_tabs.borrow_mut().pop();
            let Some(path) = last else { return };
            if is_trash(&path) || path.is_dir() {
                self.add_tab(&path, HashSet::new(), true);
                return;
            }
        }
    }

    fn empty_window(&self) -> Self {
        let window = Self::new(&self.app(), None, HashSet::new());
        window.present();
        window
    }

    fn move_tab(&self) {
        let tabs = &self.parts().tabs;
        if let Some(page) = tabs.selected_page().filter(|_| tabs.n_pages() > 1) {
            tabs.transfer_page(&page, &self.empty_window().parts().tabs, 0);
        }
    }

    fn open_in_tabs(&self) {
        for item in self.selected().iter().take(10).filter(|i| i.is_dir) {
            if let Some(path) = &item.path {
                self.add_tab(path, HashSet::new(), false);
            }
        }
    }

    pub fn dropped_on_tab(&self, page: &adw::TabPage, files: &gdk::FileList) -> bool {
        tab_of(page).view().is_some_and(|v| self.dropped(files, &v.path(), true))
    }

    // ---- going places ----
    pub fn go(&self, path: &Path) {
        self.go_to(path, true, HashSet::new());
    }

    fn go_to(&self, path: &Path, remember: bool, select: HashSet<PathBuf>) {
        if !is_trash(path) && !path.is_dir() {
            self.say("This folder cannot be opened");
            return;
        }
        let tab = self.tab();
        if remember && tab.view().is_some() {
            tab.imp().back.borrow_mut().push(self.path());
            tab.imp().forward.borrow_mut().clear();
        }
        if !select.is_empty() {
            self.want(select);
        }
        self.parts().searchbar.set_search_mode(false);
        self.show_folder(path, true);
    }

    fn show_folder(&self, path: &Path, focus: bool) {
        let tab = self.tab();
        if let Some(view) = tab.view() {
            view.close();
        }
        tab.tell(None);
        let order = &self.imp().order;
        let mode = self.mode();
        let view = if mode == Mode::Columns && !is_trash(path) {
            View::Columns(Columns::new(self, path, order))
        } else {
            let window = self.downgrade();
            let loaded = move |f: &Rc<Folder>| {
                if let Some(window) = window.upgrade() {
                    window.loaded(f);
                }
            };
            let folder = Folder::new(path, order, Some(Box::new(loaded)));
            View::Single(if mode == Mode::Icons { Pane::icons(self, folder) } else { Pane::list(self, folder, order, true) })
        };
        tab.set_view(view);
        self.folder_changed();
        if focus {
            self.focus_files();
        }
    }

    /// A folder was read, for the first time or again.
    pub fn loaded(&self, folder: &Rc<Folder>) {
        let shows = |t: &Tab| t.view().is_some_and(|v| Rc::ptr_eq(&v.pane().folder, folder));
        let Some(tab) = self.all_tabs().into_iter().find(shows) else { return };
        let error = folder.error.borrow().clone();
        let empty = folder.store.n_items() == 0 && tab.imp().mode.get() != Mode::Columns;
        tab.tell(match &error {
            Some(error) => Some(error),
            None if empty && is_trash(&folder.path) => Some("Trash is empty"),
            None if empty => Some("This folder is empty"),
            None => None,
        });
        let want = tab.imp().want.take();
        if let Some(view) = tab.view().filter(|_| !want.is_empty()) {
            view.pane().select_paths(&want);
        }
        if tab == self.tab() {
            self.update_status();
        }
    }

    /// The current folder is a different one: update everything around the files.
    pub fn folder_changed(&self) {
        if self.view().is_none() {
            return;
        }
        let (p, tab, path) = (self.parts(), self.tab(), self.path());
        let name = label_for(&path);
        let page = p.tabs.page(&tab);
        page.set_title(&name);
        page.set_tooltip(&glib::markup_escape_text(&path.to_string_lossy()));
        p.title.set_label(&name);
        self.set_title(Some(&name));
        while let Some(child) = p.crumbs.first_child() {
            p.crumbs.remove(&child);
        }
        let home = glib::home_dir();
        let mut parts: Vec<_> = if is_trash(&path) { vec![path.as_path()] } else { path.ancestors().collect() };
        let top = gdrive::root(&path).unwrap_or(&home);
        if let Some(at) = parts.iter().position(|p| *p == top) {
            parts.truncate(at + 1);
        }
        for (i, part) in parts.into_iter().rev().enumerate() {
            if i > 0 {
                p.crumbs.append(&gtk::Label::builder().label("›").css_classes(["dim-label"]).build());
            }
            let b = gtk::Button::builder().label(label_for(part)).css_classes(["flat", "crumb"]).focusable(false).build();
            let part = part.to_owned();
            b.connect_clicked(clone!(
                #[weak(rename_to = window)]
                self,
                move |_| window.go(&part)
            ));
            p.crumbs.append(&b);
        }
        self.enable("back", !tab.imp().back.borrow().is_empty());
        self.enable("forward", !tab.imp().forward.borrow().is_empty());
        p.banner.set_revealed(is_trash(&path));
        self.mark_place();
        self.update_status();
    }

    fn enable(&self, action: &str, on: bool) {
        if let Some(action) = self.lookup_action(action).and_downcast::<gio::SimpleAction>() {
            action.set_enabled(on);
        }
    }

    fn set_state(&self, action: &str, state: &glib::Variant) {
        if let Some(action) = self.lookup_action(action).and_downcast::<gio::SimpleAction>() {
            action.set_state(state);
        }
    }

    pub fn update_status(&self) {
        let Some(view) = self.view() else { return };
        let pane = view.pane();
        let (chosen, total) = (pane.selected(), pane.folder.store.n_items() as usize);
        let text = if chosen.is_empty() {
            let free = free_space(&pane.folder.path).ok().filter(|_| !is_trash(&pane.folder.path));
            format!("{total} item{}{}", plural(total), free.map(|f| format!(", {} available", human(f as f64))).unwrap_or_default())
        } else {
            let size: u64 = chosen.iter().filter(|i| !i.is_dir).map(|i| i.size).sum();
            let size = if size > 0 { format!(", {}", human(size as f64)) } else { String::new() };
            format!("{} of {total} selected{size}", chosen.len())
        };
        self.parts().status.set_label(&text);
    }

    fn set_mode(&self, mode: Mode) {
        if mode == self.mode() {
            return;
        }
        self.tab().imp().mode.set(mode);
        self.app().remember(|s| s.view = mode);
        self.want(self.chosen_paths().into_iter().collect());
        self.show_folder(&self.path(), true);
    }

    pub fn set_order(&self, by: SortBy, reverse: bool) {
        let o = &self.imp().order;
        if (o.by.get(), o.reverse.get()) == (by, reverse) {
            return;
        }
        o.by.set(by);
        o.reverse.set(reverse);
        self.app().remember(|s| (s.sort, s.reverse) = (by, reverse));
        self.set_state("sort", &by.key().to_variant());
        self.set_state("reverse", &reverse.to_variant());
        self.resort();
    }

    fn resort(&self) {
        self.all_tabs().iter().filter_map(Tab::view).for_each(|v| v.resort());
    }

    // ---- search ----
    fn searched(&self) {
        let tab = self.tab();
        let text = self.parts().search.text().trim().to_owned();
        tab.stop_search();
        if text.is_empty() || is_trash(&self.path()) {
            return;
        }
        let root = tab.imp().searching.borrow().clone().unwrap_or_else(|| self.path());
        tab.imp().searching.replace(Some(root.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        tab.imp().search.replace(Some(stop.clone()));
        let folder = Folder::results(&root, &self.imp().order);
        if let Some(view) = tab.view() {
            view.close();
        }
        tab.set_view(View::Single(Pane::list(self, folder.clone(), &self.imp().order, false)));
        self.parts().title.set_label(&format!("Searching “{}”", label_for(&root)));
        tab.tell(None);

        let (send, receive) = async_channel::unbounded();
        let (stopped, hidden) = (stop.clone(), self.imp().order.hidden.get());
        std::thread::spawn(move || {
            model::search(&root, &text, hidden, &stopped, |rows, finished| {
                let _ = send.send_blocking((rows, finished));
            });
        });
        glib::spawn_future_local(clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                while let Ok((rows, finished)) = receive.recv().await {
                    if stop.load(Relaxed) {
                        return;
                    }
                    folder.found(rows);
                    if finished {
                        folder.resort();
                        tab.tell((folder.store.n_items() == 0).then_some("Nothing found"));
                    }
                    window.update_status();
                }
            }
        ));
    }

    fn end_search(&self) {
        let tab = self.tab();
        tab.stop_search();
        let back_to = tab.imp().searching.take();
        self.parts().search.set_text("");
        if let Some(path) = back_to {
            self.show_folder(&path, true);
        }
    }

    // ---- actions ----
    fn actions(&self) {
        // Plain keys such as Space and Delete work on the file area only. Ctrl and Alt shortcuts also
        // work elsewhere in the window, but only after a text field had its chance to use them.
        let files = gtk::ShortcutController::new();
        files.set_propagation_phase(gtk::PropagationPhase::Capture);
        let everywhere = gtk::ShortcutController::new();
        everywhere.set_propagation_phase(gtk::PropagationPhase::Bubble);
        let shortcut = |key: &str, name: &str| {
            let new = || gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(key), Some(gtk::NamedAction::new(&format!("win.{name}"))));
            files.add_shortcut(new());
            if key.starts_with('<') {
                everywhere.add_shortcut(new());
            }
        };
        let add = |name: &str, keys: &[&str], run: fn(&Window)| {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(clone!(
                #[weak(rename_to = window)]
                self,
                move |_, _| run(&window)
            ));
            self.add_action(&action);
            keys.iter().for_each(|key| shortcut(key, name));
        };
        add("back", &["<Alt>Left", "<Control>bracketleft"], |w| w.step(false));
        add("forward", &["<Alt>Right", "<Control>bracketright"], |w| w.step(true));
        add("up", &["<Alt>Up", "BackSpace", "<Control>Up"], Self::up);
        add("open", &["<Control>o", "<Control>Down"], |w| w.selected().iter().take(10).for_each(|i| w.open_item(i, false)));
        add("open-with", &[], Self::open_with);
        add("preview", &["space"], Self::quick_look);
        add("copy", &["<Control>c"], |w| w.to_clipboard(false));
        add("cut", &["<Control>x"], |w| w.to_clipboard(true));
        add("paste", &["<Control>v"], Self::paste);
        add("duplicate", &["<Control>d"], |w| w.start(w.chosen_paths(), &w.path(), false));
        add("rename", &["F2"], Self::rename);
        add("trash", &["Delete", "<Control>BackSpace"], Self::trash);
        add("restore", &[], Self::restore);
        add("new-folder", &["<Control><Shift>n"], Self::new_folder);
        add("new-window", &["<Control>n"], |w| Window::new(&w.app(), Some(&w.path()), HashSet::new()).present());
        add("info", &["<Control>i"], Self::info);
        add("select-all", &["<Control>a"], |w| {
            if let Some(view) = w.view() {
                view.pane().selection.select_all();
            }
        });
        add("extract", &[], Self::extract_here);
        add("extract-to", &[], Self::extract_to);
        add("terminal", &["F4"], Self::open_terminal);
        add("cloud-add", &[], connect::add);
        add("undo", &["<Control>z"], Self::undo);
        add("copy-path", &[], |w| {
            let paths = w.chosen_paths();
            let paths = if paths.is_empty() { vec![w.path()] } else { paths };
            w.clipboard().set_text(&paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"));
        });
        add("search", &["<Control>f"], |w| w.parts().search_button.set_active(true));
        add("new-tab", &["<Control>t"], |w| w.add_tab(&glib::home_dir(), HashSet::new(), true));
        add("open-tab", &["<Control>Return"], Self::open_in_tabs);
        add("reopen-tab", &["<Control><Shift>t"], Self::reopen_tab);
        add("move-tab", &[], Self::move_tab);
        add("about", &[], Self::about);
        add("close", &["<Control>w"], |w| {
            if let Some(page) = w.parts().tabs.selected_page() {
                w.parts().tabs.close_page(&page);
            }
        });
        add("close-window", &["<Control><Shift>w"], |w| w.close());
        add("view-icons", &["<Control>1"], |w| w.parts().buttons[0].set_active(true));
        add("view-list", &["<Control>2"], |w| w.parts().buttons[1].set_active(true));
        add("view-columns", &["<Control>3"], |w| w.parts().buttons[2].set_active(true));

        for (action, run) in [("cloud-again", (|w, name| connect::again(w, &name)) as fn(&Window, String)), ("cloud-remove", Self::remove_cloud)] {
            let action = gio::SimpleAction::new(action, Some(glib::VariantTy::STRING));
            action.connect_activate(clone!(
                #[weak(rename_to = window)]
                self,
                move |_, name| {
                    if let Some(name) = name.and_then(|v| v.str()) {
                        run(&window, name.to_owned());
                    }
                }
            ));
            self.add_action(&action);
        }
        let order = &self.imp().order;
        let sort = gio::SimpleAction::new_stateful("sort", Some(glib::VariantTy::STRING), &order.by.get().key().to_variant());
        sort.connect_activate(clone!(
            #[weak(rename_to = window)]
            self,
            move |_, by| {
                if let Some(by) = by.and_then(|v| SortBy::from_key(v.str()?)) {
                    window.sort_menu(by, window.imp().order.reverse.get());
                }
            }
        ));
        self.add_action(&sort);
        let toggle = |name: &str, on: bool, run: fn(&Window)| {
            let action = gio::SimpleAction::new_stateful(name, None, &on.to_variant());
            action.connect_activate(clone!(
                #[weak(rename_to = window)]
                self,
                move |_, _| run(&window)
            ));
            self.add_action(&action);
        };
        toggle("reverse", order.reverse.get(), |w| w.sort_menu(w.imp().order.by.get(), !w.imp().order.reverse.get()));
        toggle("folders-first", order.folders_first.get(), |w| {
            let on = !w.imp().order.folders_first.get();
            w.imp().order.folders_first.set(on);
            w.app().remember(|s| s.folders_first = on);
            w.set_state("folders-first", &on.to_variant());
            w.resort();
        });
        toggle("hidden", order.hidden.get(), |w| {
            let on = !w.imp().order.hidden.get();
            w.imp().order.hidden.set(on);
            w.app().remember(|s| s.hidden = on);
            w.set_state("hidden", &on.to_variant());
            for tab in w.all_tabs() {
                w.within(&tab, || w.show_folder(&w.path(), false));
            }
            w.focus_files();
        });
        files.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string("<Control>h"), Some(gtk::NamedAction::new("win.hidden"))));
        self.parts().tabs.add_controller(files);
        self.add_controller(everywhere);
    }

    pub fn sort_menu(&self, by: SortBy, reverse: bool) {
        self.set_order(by, reverse);
        for tab in self.all_tabs().iter().filter(|t| t.imp().mode.get() == Mode::List) {
            self.within(tab, || self.show_folder(&self.path(), false)); // moves the arrow in the column headings
        }
    }

    fn step(&self, forward: bool) {
        let tab = self.tab();
        let (here, there) = (&tab.imp().back, &tab.imp().forward);
        let (here, there) = if forward { (there, here) } else { (here, there) };
        let next = here.borrow_mut().pop();
        if let Some(path) = next {
            there.borrow_mut().push(self.path());
            self.go_to(&path, false, HashSet::new());
        }
    }

    fn up(&self) {
        let path = self.path();
        if let Some(parent) = path.parent().filter(|_| !is_trash(&path)) {
            self.go_to(parent, true, HashSet::from([path.clone()]));
        }
    }

    pub fn open_item(&self, item: &Item, from_column: bool) {
        let Some(path) = &item.path else { return };
        if !item.is_dir && is_archive(&item.name) {
            self.extract(vec![path.clone()], path.parent().unwrap_or(path));
        } else if !item.is_dir {
            self.launch(path, false);
        } else if !from_column {
            self.go(path);
        }
    }

    fn launch(&self, path: &Path, ask: bool) {
        if !ask && gdrive::is(path) {
            let path = path.to_owned();
            glib::spawn_future_local(clone!(
                #[weak(rename_to = window)]
                self,
                async move {
                    let file = path.clone();
                    // Google's own documents open in the browser.
                    match gio::spawn_blocking(move || gdrive::page(&file)).await.ok().flatten() {
                        Some(page) => gtk::UriLauncher::new(&page).launch(Some(&window), gio::Cancellable::NONE, |_| ()),
                        None => window.launch_file(&path, false),
                    }
                }
            ));
            return;
        }
        self.launch_file(path, ask);
    }

    /// Whether this is a place that Navigator only reads. If so, the user is told.
    fn read_only(&self, path: &Path) -> bool {
        let only = gdrive::is(path);
        if only {
            self.say(gdrive::READ_ONLY);
        }
        only
    }

    fn launch_file(&self, path: &Path, ask: bool) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
        launcher.set_always_ask(ask);
        launcher.launch(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = window)]
                self,
                move |done| match done {
                    Err(e) if !e.matches(gtk::DialogError::Dismissed) => window.say(e.message()),
                    _ => (),
                }
            ),
        );
    }

    fn archives(&self) -> Vec<PathBuf> {
        self.selected().iter().filter(|i| !i.is_dir && is_archive(&i.name)).filter_map(|i| i.path.clone()).collect()
    }

    /// Unpacks archives, then selects what came out if its folder is still in front.
    pub fn extract(&self, archives: Vec<PathBuf>, folder: &Path) {
        if archives.is_empty() || self.read_only(folder) {
            return;
        }
        let (window, folder) = (self.downgrade(), folder.to_owned());
        self.app().extract(archives, &folder.clone(), move |job| {
            let made = job.progress().made;
            let Some(window) = window.upgrade().filter(|w| w.is_visible() && !made.is_empty()) else { return };
            let names: Vec<_> = made.iter().map(|p| label_for(p)).collect();
            window.say(&match names.as_slice() {
                [one] => format!("Extracted “{one}”"),
                many => format!("Extracted {} items", many.len()),
            });
            if window.path() == folder && !window.parts().searchbar.is_search_mode() {
                window.want(made.into_iter().collect());
                window.show_folder(&folder, false);
            }
        });
    }

    fn extract_here(&self) {
        let archives = self.archives();
        if let Some(folder) = archives.first().and_then(|a| a.parent()).map(Path::to_owned) {
            self.extract(archives, &folder);
        }
    }

    fn extract_to(&self) {
        let archives = self.archives();
        if archives.is_empty() {
            return;
        }
        let dialog = gtk::FileDialog::builder().title("Extract To").accept_label("Extract").initial_folder(&gio::File::for_path(self.path())).build();
        dialog.select_folder(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = window)]
                self,
                move |chosen| {
                    if let Some(folder) = chosen.ok().and_then(|f| f.path()) {
                        window.extract(archives, &folder);
                    }
                }
            ),
        );
    }

    /// In the selected folder, or else in the one that is open.
    fn open_terminal(&self) {
        let chosen = self.selected();
        let folder = match chosen.as_slice() {
            [one] if one.is_dir => one.path.clone(),
            [one] => one.path.as_ref().and_then(|p| p.parent()).map(Path::to_owned),
            _ => None,
        };
        let folder = folder.unwrap_or_else(|| self.path());
        if is_trash(&folder) {
            return self.say("The Trash cannot be opened in a terminal");
        }
        if let Err(e) = terminal::open(&WidgetExt::display(self), &folder) {
            self.say(&e);
        }
    }

    fn open_with(&self) {
        if let Some(path) = self.chosen_paths().first() {
            self.launch(path, true);
        }
    }

    fn quick_look(&self) {
        let Some(uri) = self.selected().iter().find(|i| i.path.is_some()).map(Item::uri) else { return };
        let missing = "Previews need the Sushi app";
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return self.say(missing) };
        bus.call(
            Some("org.gnome.NautilusPreviewer"),
            "/org/gnome/NautilusPreviewer",
            "org.gnome.NautilusPreviewer2",
            "ShowFile",
            Some(&(uri, "", true).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            8000,
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = window)]
                self,
                move |done| {
                    if done.is_err() {
                        window.say(missing);
                    }
                }
            ),
        );
    }

    fn to_clipboard(&self, cut: bool) {
        let chosen: Vec<_> = self.selected().into_iter().filter(|i| i.path.is_some()).collect();
        if chosen.is_empty() {
            return;
        }
        let paths: Vec<_> = chosen.iter().filter_map(|i| i.path.clone()).collect();
        let files = gdk::FileList::from_array(&paths.iter().map(gio::File::for_path).collect::<Vec<_>>());
        let mut note = String::from(if cut { "cut" } else { "copy" });
        chosen.iter().for_each(|i| note += &format!("\n{}", i.uri()));
        let both = gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_bytes(COPIED, &glib::Bytes::from_owned(note.into_bytes())),
            gdk::ContentProvider::for_value(&files.to_value()),
        ]);
        if self.clipboard().set_content(Some(&both)).is_err() {
            return self.say("These files could not be copied");
        }
        self.app().set_cut(if cut { paths.into_iter().collect() } else { HashSet::new() });
    }

    fn paste(&self) {
        let (clip, folder) = (self.clipboard(), self.path());
        if is_trash(&folder) {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                match read_clipboard(&clip).await {
                    Ok(Some((paths, cut))) => {
                        window.start(paths, &folder, cut);
                        if cut {
                            let _ = clip.set_content(gdk::ContentProvider::NONE);
                            window.app().set_cut(HashSet::new());
                        }
                    }
                    Ok(None) => (),
                    Err(e) => window.say(e.message()),
                }
            }
        ));
    }

    /// Like Finder: moves within a disk, copies between disks. Holding Ctrl always copies.
    pub fn dropped(&self, files: &gdk::FileList, folder: &Path, may_move: bool) -> bool {
        if is_trash(folder) {
            return false;
        }
        let mut paths: Vec<_> = files.files().iter().filter_map(|f| f.path()).collect();
        paths.retain(|p| p.parent() != Some(folder) && p != folder);
        if paths.is_empty() || !folder.is_dir() || paths.iter().any(|p| !exists(p)) {
            return false;
        }
        let moving = may_move && same_disk(&paths, folder);
        self.start(paths, folder, moving);
        true
    }

    pub fn start(&self, paths: Vec<PathBuf>, folder: &Path, moving: bool) {
        if paths.is_empty() {
            self.say("These files are not on this computer");
            return;
        }
        if self.read_only(folder) {
            return;
        }
        if paths.iter().any(|p| gdrive::is(p)) {
            if !paths.iter().all(|p| gdrive::is(p)) {
                return self.say("Copy the files from Google Drive separately");
            }
            if moving {
                self.say("The files are copied, and also stay on Google Drive");
            }
            self.app().fetch(paths, folder);
            return;
        }
        let (app, window) = (self.app(), self.downgrade());
        self.app().transfer(paths, folder, moving, move |job| {
            let moved = job.progress().moved;
            let n = moved.len();
            if n > 0 {
                app.remember_undo(moved);
                if let Some(window) = window.upgrade().filter(|w| w.is_visible()) {
                    window.toast(&format!("Moved {n} item{}", plural(n)), true);
                }
            }
        });
    }

    fn trash(&self) {
        if self.read_only(&self.path()) {
            return;
        }
        let chosen: Vec<_> = self.selected().into_iter().filter(|i| i.path.is_some()).collect();
        let mut done = 0;
        for item in &chosen {
            match gio::File::for_uri(&item.uri()).trash(gio::Cancellable::NONE) {
                Ok(()) => done += 1,
                Err(e) => self.say(&format!("“{}” was not moved to the Trash: {}", item.name, e.message())),
            }
        }
        if done > 0 && done == chosen.len() {
            self.say(&format!("Moved {done} item{} to the Trash", plural(done)));
        }
    }

    fn restore(&self) {
        for item in self.selected() {
            let (Some(uri), Some(origin)) = (&item.uri, &item.origin) else { continue };
            let made = origin.parent().map_or(Ok(()), fs::create_dir_all).map_err(|e| describe(&e));
            let back = made.and_then(|()| {
                let (from, to) = (gio::File::for_uri(uri), gio::File::for_path(origin));
                from.move_(&to, gio::FileCopyFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE, None).map_err(|e| e.message().to_owned())
            });
            self.say(&match back {
                Ok(()) => format!("Restored “{}”", item.name),
                Err(why) => format!("“{}” was not restored: {why}", item.name),
            });
        }
    }

    fn empty_trash(&self) {
        let Some(view) = self.view().filter(|v| is_trash(&v.path())) else { return };
        let uris: Vec<_> = view.pane().folder.items().iter().filter_map(|i| i.uri.clone()).collect();
        let n = uris.len();
        if n == 0 {
            return;
        }
        let dialog = adw::AlertDialog::new(
            Some(&format!("Delete {n} item{} for good?", plural(n))),
            Some("Everything in the Trash will be deleted. This cannot be undone."),
        );
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", "Empty Trash")]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
        dialog.connect_response(
            Some("ok"),
            clone!(
                #[weak(rename_to = window)]
                self,
                move |_, _| {
                    let uris = uris.clone();
                    glib::spawn_future_local(async move {
                        let delete = move || uris.iter().filter(|u| gio::File::for_uri(u).delete(gio::Cancellable::NONE).is_err()).count();
                        let failed = gio::spawn_blocking(delete).await.unwrap_or(n);
                        window.say(&if failed > 0 { format!("{failed} item{} could not be deleted", plural(failed)) } else { "The Trash is empty".into() });
                    });
                }
            ),
        );
        dialog.present(Some(self));
    }

    fn undo(&self) {
        let Some(moved) = self.app().take_undo() else { return };
        let total = moved.len();
        let back = moved.iter().rev().filter(|(now, before)| exists(now) && !exists(before) && fs::rename(now, before).is_ok()).count();
        let failed = total - back;
        self.say(&if failed > 0 { format!("{failed} item{} could not be put back", plural(failed)) } else { format!("Put back {back} item{}", plural(back)) });
    }

    /// Asks for a name. With `stem`, only the part before the extension is selected.
    fn ask_name(&self, heading: &str, text: &str, button: &str, stem: bool, done: impl Fn(&str) + 'static) {
        let entry = gtk::Entry::builder().text(text).activates_default(true).build();
        let dialog = adw::AlertDialog::new(Some(heading), None);
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", button)]);
        dialog.set_default_response(Some("ok"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        let (folder, was, weak) = (self.path(), text.to_owned(), dialog.downgrade());
        let check = move |entry: &gtk::Entry| {
            let Some(dialog) = weak.upgrade() else { return };
            let name = entry.text();
            let allowed = !name.trim().is_empty() && !name.contains('/') && name != "." && name != "..";
            let taken = allowed && name != was && exists(&folder.join(name.as_str()));
            dialog.set_response_enabled("ok", allowed && !taken);
            dialog.set_body(if taken { "This name is already taken" } else { "" });
        };
        check(&entry);
        entry.connect_changed(check);
        let field = entry.downgrade();
        dialog.connect_response(Some("ok"), move |_, _| {
            if let Some(entry) = field.upgrade() {
                done(&entry.text());
            }
        });
        dialog.present(Some(self));
        entry.grab_focus();
        let end = Path::new(text).file_stem().filter(|_| stem).map_or(-1, |s| s.to_string_lossy().chars().count() as i32);
        entry.select_region(0, end);
    }

    fn rename(&self) {
        let chosen = self.selected();
        let [item] = chosen.as_slice() else { return };
        let Some(path) = item.path.clone() else { return };
        if self.read_only(&path) {
            return;
        }
        let window = self.downgrade();
        self.ask_name(&format!("Rename “{}”", item.name), &item.name, "Rename", !item.is_dir, move |name| {
            let (Some(window), new) = (window.upgrade(), path.with_file_name(name)) else { return };
            if new == path {
                return;
            }
            if exists(&new) {
                return window.say("This name is already taken");
            }
            match fs::rename(&path, &new) {
                Ok(()) => {
                    window.app().remember_undo(vec![(new.clone(), path.clone())]);
                    window.want(HashSet::from([new]));
                }
                Err(e) => window.say(&describe(&e)),
            }
        });
    }

    fn new_folder(&self) {
        let folder = self.path();
        if is_trash(&folder) || self.read_only(&folder) {
            return;
        }
        let name = free_name(&folder.join("New Folder"), false);
        let name = name.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let window = self.downgrade();
        self.ask_name("New Folder", &name, "Create", false, move |name| {
            let (Some(window), new) = (window.upgrade(), folder.join(name)) else { return };
            match fs::create_dir(&new) {
                Ok(()) => window.want(HashSet::from([new])),
                Err(e) => window.say(&describe(&e)),
            }
        });
    }

    fn about(&self) {
        about::show(&self.app(), self);
    }

    fn info(&self) {
        let chosen = self.selected();
        let [item] = chosen.as_slice() else { return };
        let Some(path) = item.path.clone() else { return };
        let group = adw::PreferencesGroup::new();
        let row = |title: &str, value: &str| {
            let row = adw::ActionRow::builder().title(title).subtitle(glib::markup_escape_text(value)).subtitle_selectable(true).css_classes(["property"]).build();
            group.add(&row);
            row
        };
        row("Kind", &item.kind().label);
        let size = row("Size", &if item.is_dir { "Calculating…".into() } else { format!("{} ({} bytes)", human(item.size as f64), thousands(item.size)) });
        row("Where", &path.parent().unwrap_or(&path).to_string_lossy());
        row("Modified", &when(item.mtime.0));
        let clamp = adw::Clamp::builder().child(&group).margin_start(14).margin_end(14).margin_bottom(18).build();
        let view = adw::ToolbarView::builder().content(&clamp).build();
        view.add_top_bar(&adw::HeaderBar::new());
        let dialog = adw::Dialog::builder().title(&item.name).content_width(380).child(&view).build();
        dialog.present(Some(self));
        if item.is_dir {
            let stop = Arc::new(AtomicBool::new(false));
            let closed = stop.clone();
            dialog.connect_closed(move |_| closed.store(true, Relaxed));
            glib::spawn_future_local(async move {
                if let Ok(Some((bytes, count))) = gio::spawn_blocking(move || model::measure(&path, &stop)).await {
                    size.set_subtitle(&format!("{}, {} file{}", human(bytes as f64), thousands(count), plural(count as usize)));
                }
            });
        }
    }

    pub fn context_menu(&self, widget: &impl IsA<gtk::Widget>, x: f64, y: f64, on_item: bool) {
        let trash = is_trash(&self.path());
        let chosen = self.selected();
        let one = chosen.len() == 1;
        let mut open = vec![("Open", "win.open")];
        if chosen.iter().any(|i| i.is_dir) {
            open.push(("Open in New Tab", "win.open-tab"));
        }
        let mut about = vec![];
        if one {
            open.extend([("Open With…", "win.open-with"), ("Quick Look", "win.preview")]);
            if chosen[0].is_dir {
                open.push(("Open in Terminal", "win.terminal"));
            }
            about.extend([("Rename…", "win.rename"), ("Get Info", "win.info")]);
        }
        about.push(("Copy Path", "win.copy-path"));
        let unpack: &[_] = if self.archives().is_empty() { &[] } else { &[("Extract Here", "win.extract"), ("Extract To…", "win.extract-to")] };
        let edit = [("Cut", "win.cut"), ("Copy", "win.copy"), ("Paste", "win.paste"), ("Duplicate", "win.duplicate")];
        let menu = match (trash, on_item) {
            (true, false) => return,
            (true, true) => menu_of(&[&[("Restore", "win.restore")]]),
            (false, true) => menu_of(&[&open, unpack, &edit, &about, &[("Move to Trash", "win.trash")]]),
            (false, false) => menu_of(&[&[("New Folder", "win.new-folder"), ("Paste", "win.paste")], &[("Open in Terminal", "win.terminal")], &[("Select All", "win.select-all"), ("Copy Path", "win.copy-path")]]),
        };
        self.drop_popover();
        let tabs = &self.parts().tabs;
        let Some(at) = widget.compute_point(tabs, &graphene::Point::new(x as f32, y as f32)) else { return };
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_parent(tabs);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(at.x() as i32, at.y() as i32, 1, 1)));
        popover.connect_closed(clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.focus_files()
        ));
        // GTK adds the lines between sections a moment later. Shown before that, the menu is too short for its last items.
        let weak = popover.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(popover) = weak.upgrade().filter(|p| p.parent().is_some()) {
                popover.popup();
            }
        });
        self.imp().popover.replace(Some(popover));
    }

    fn drop_popover(&self) {
        if let Some(old) = self.imp().popover.take() {
            old.unparent();
        }
    }

    // ---- messages ----
    pub fn say(&self, text: &str) {
        self.toast(text, false);
    }

    fn toast(&self, text: &str, undo: bool) {
        let toast = adw::Toast::builder().title(glib::markup_escape_text(text)).timeout(4).build();
        if undo {
            toast.set_button_label(Some("Undo"));
            toast.set_action_name(Some("win.undo"));
        }
        self.parts().toasts.add_toast(toast);
    }

    /// Like `say`, with a button, and it stays until it is closed.
    pub fn tell(&self, text: &str, button: &str, action: &str) {
        let toast = adw::Toast::builder().title(glib::markup_escape_text(text)).button_label(button).action_name(action).timeout(0).build();
        self.parts().toasts.add_toast(toast);
    }

    fn closing(&self) {
        let own = self.imp();
        for id in own.signals.take() {
            own.volumes.disconnect(id);
        }
        self.drop_popover();
        self.all_tabs().iter().for_each(Tab::close);
        if !self.is_maximized() {
            self.app().remember(|s| (s.width, s.height) = (self.width(), self.height()));
        }
        self.app().save();
    }
}

/// Frosts a window, except for people who asked their desktop for high contrast.
pub fn glass(window: &impl IsA<gtk::Widget>) {
    let style = adw::StyleManager::default();
    let look = |window: &gtk::Widget, plain: bool| if plain { window.remove_css_class("glass") } else { window.add_css_class("glass") };
    look(window.upcast_ref(), style.is_high_contrast());
    let id = style.connect_high_contrast_notify(clone!(
        #[weak(rename_to = window)]
        window.upcast_ref::<gtk::Widget>(),
        move |style| look(&window, style.is_high_contrast())
    ));
    let id = Cell::new(Some(id));
    window.connect_destroy(move |_| {
        if let Some(id) = id.take() {
            adw::StyleManager::default().disconnect(id);
        }
    });
}

pub fn tab_of(page: &adw::TabPage) -> Tab {
    page.child().downcast().expect("every page holds a tab")
}

fn menu_of(sections: &[&[(&str, &str)]]) -> gio::Menu {
    let menu = gio::Menu::new();
    for items in sections {
        let section = gio::Menu::new();
        items.iter().for_each(|(title, action)| section.append(Some(title), Some(action)));
        menu.append_section(None, &section);
    }
    menu
}

/// The files on the clipboard, and whether they were cut. None when there are none.
async fn read_clipboard(clip: &gdk::Clipboard) -> Result<Option<(Vec<PathBuf>, bool)>, glib::Error> {
    if clip.formats().contain_mime_type(COPIED) {
        let (stream, _) = clip.read_future(&[COPIED], glib::Priority::DEFAULT).await?;
        let out = gio::MemoryOutputStream::new_resizable();
        let close = gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET;
        out.splice_future(&stream, close, glib::Priority::DEFAULT).await?;
        let bytes = out.steal_as_bytes();
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = text.trim_matches('\0').lines();
        let cut = lines.next() == Some("cut");
        return Ok(Some((lines.filter_map(|uri| gio::File::for_uri(uri).path()).collect(), cut)));
    }
    if clip.formats().contains_type(gdk::FileList::static_type()) {
        let value = clip.read_value_future(gdk::FileList::static_type(), glib::Priority::DEFAULT).await?;
        let files = value.get::<gdk::FileList>().map(|l| l.files()).unwrap_or_default();
        return Ok(Some((files.iter().filter_map(|f| f.path()).collect(), false)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_is_not_its_neighbour() {
        let usb = Some(Path::new("/media/me/USB"));
        assert!(on_drive(usb, Path::new("/media/me/USB")));
        assert!(on_drive(usb, Path::new("/media/me/USB/a/b")));
        assert!(!on_drive(usb, Path::new("/media/me/USB2/a")));
        assert!(!on_drive(None, Path::new("/media/me/USB")));
    }

    #[test]
    fn big_numbers_are_readable() {
        assert_eq!([0, 999, 1000, 1234567].map(thousands), ["0", "999", "1,000", "1,234,567"]);
    }
}
