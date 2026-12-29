// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! Icon, list and column views.
use crate::engine::human;
use crate::model::{Folder, Item, Order, SortBy, is_trash};
use crate::thumbs::Picture;
use crate::window::Window;
use gtk::{gdk, gio, glib, pango, prelude::*, subclass::prelude::*};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// A date the way people say it.
pub fn when(seconds: i64) -> String {
    let Some(d) = (seconds != 0).then(|| glib::DateTime::from_unix_local(seconds).ok()).flatten() else { return "–".into() };
    let day = |d: &glib::DateTime| d.ymd();
    let format = match glib::DateTime::now_local() {
        Ok(now) if day(&now) == day(&d) => "Today at %H:%M",
        Ok(now) if now.add_days(-1).is_ok_and(|y| day(&y) == day(&d)) => "Yesterday at %H:%M",
        _ => "%-d %b %Y at %H:%M",
    };
    d.format(format).map(Into::into).unwrap_or_default()
}

fn copy_or_move() -> gdk::DragAction {
    gdk::DragAction::COPY | gdk::DragAction::MOVE
}

/// Whether files could move into a folder without being copied.
pub fn same_disk(paths: &[PathBuf], folder: &Path) -> bool {
    fs::metadata(folder).is_ok_and(|to| paths.iter().all(|p| fs::symlink_metadata(p).is_ok_and(|i| i.dev() == to.dev())))
}

/// A place where files can be dropped. `folder` says where they go, if anywhere.
pub fn drop_target(window: &glib::WeakRef<Window>, folder: impl Fn() -> Option<PathBuf> + Clone + 'static) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(gdk::FileList::static_type(), copy_or_move());
    let takes = folder.clone();
    target.connect_accept(move |_, drop| drop.formats().contains_type(gdk::FileList::static_type()) && takes().is_some());
    // Says while hovering whether a drop would move or copy. Without this, GTK always picks "copy".
    target.set_preload(true);
    let known: Rc<std::cell::Cell<Option<bool>>> = Rc::default();
    let forget = known.clone();
    target.connect_leave(move |_| forget.set(None));
    let over = folder.clone();
    let hover = move |target: &gtk::DropTarget, _: f64, _: f64| {
        if known.get().is_none()
            && let (Some(folder), Some(files)) = (over(), target.value().and_then(|v| v.get::<gdk::FileList>().ok()))
        {
            known.set(Some(same_disk(&files.files().iter().filter_map(|f| f.path()).collect::<Vec<_>>(), &folder)));
        }
        if known.get() == Some(false) { gdk::DragAction::COPY } else { gdk::DragAction::MOVE }
    };
    target.connect_enter(hover.clone());
    target.connect_motion(hover);
    let window = window.clone();
    target.connect_drop(move |target, value, _, _| match (window.upgrade(), folder(), value.get::<gdk::FileList>()) {
        (Some(window), Some(folder), Ok(files)) => {
            // Holding Ctrl leaves only "copy" allowed.
            let may_move = target.current_drop().is_none_or(|d| d.actions().contains(gdk::DragAction::MOVE));
            window.dropped(&files, &folder, may_move)
        }
        _ => false,
    });
    target
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Cell {
        pub pane: OnceCell<Weak<Pane>>,
        pub picture: OnceCell<Picture>,
        pub label: OnceCell<gtk::Label>,
        pub item: RefCell<Option<Item>>,
        pub at: glib::WeakRef<gtk::ListItem>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Cell {
        const NAME: &'static str = "NavigatorCell";
        type Type = super::Cell;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for Cell {}
    impl WidgetImpl for Cell {}
    impl BoxImpl for Cell {}
}

glib::wrapper! {
    /// One item: icon and name. Handles right-click, dragging out and dropping in.
    pub struct Cell(ObjectSubclass<imp::Cell>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Cell {
    fn new(pane: &Weak<Pane>, window: &glib::WeakRef<Window>, size: i32, vertical: bool) -> Self {
        let cell: Self = glib::Object::new();
        cell.set_orientation(if vertical { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
        cell.set_spacing(if vertical { 4 } else { 7 });
        cell.set_css_classes(if vertical { &["cell", "tile"] } else { &["cell"] });
        let picture = Picture::new(size);
        picture.image.set_halign(gtk::Align::Center);
        let label = gtk::Label::builder().ellipsize(pango::EllipsizeMode::Middle).css_classes(["name"]).build();
        if vertical {
            label.set_wrap(true);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            label.set_lines(2);
            label.set_justify(gtk::Justification::Center);
            label.set_halign(gtk::Align::Center);
            label.set_width_chars(13);
            label.set_max_width_chars(13);
        } else {
            label.set_xalign(0.0);
            label.set_hexpand(true);
        }
        cell.append(&picture.image);
        cell.append(&label);
        let own = cell.imp();
        let _ = own.pane.set(pane.clone());
        let _ = own.picture.set(picture);
        let _ = own.label.set(label);

        let menu = gtk::GestureClick::builder().button(3).build();
        let weak = cell.downgrade();
        menu.connect_pressed(move |gesture, _, x, y| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(cell) = weak.upgrade()
                && let Some(window) = cell.choose().and_then(|p| p.window.upgrade())
            {
                window.context_menu(&cell, x, y, true);
            }
        });
        cell.add_controller(menu);

        let middle = gtk::GestureClick::builder().button(2).build();
        let weak = cell.downgrade();
        let w = window.clone();
        middle.connect_released(move |_, _, _, _| {
            if let (Some(window), Some(path)) = (w.upgrade(), weak.upgrade().and_then(|c| c.folder())) {
                window.add_tab(&path, HashSet::new(), false);
            }
        });
        cell.add_controller(middle);

        let drag = gtk::DragSource::builder().actions(copy_or_move()).build();
        let weak = cell.downgrade();
        drag.connect_prepare(move |source, _, _| {
            let cell = weak.upgrade()?;
            let files: Vec<_> = cell.choose()?.selected().iter().filter_map(|i| i.path.as_ref().map(gio::File::for_path)).collect();
            if files.is_empty() {
                return None;
            }
            let image = &cell.imp().picture.get()?.image;
            let icon = image.paintable().unwrap_or_else(|| gtk::WidgetPaintable::new(Some(image)).upcast());
            source.set_icon(Some(&icon), 16, 16);
            Some(gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
        });
        cell.add_controller(drag);

        let weak = cell.downgrade();
        cell.add_controller(drop_target(window, move || weak.upgrade()?.folder()));
        cell
    }

    /// The folder this cell stands for, if it is one.
    fn folder(&self) -> Option<PathBuf> {
        self.imp().item.borrow().as_ref().filter(|i| i.is_dir)?.path.clone()
    }

    fn bind(&self, item: &Item, at: &gtk::ListItem) {
        let own = self.imp();
        own.item.replace(Some(item.clone()));
        own.at.set(Some(at));
        if let (Some(picture), Some(label)) = (own.picture.get(), own.label.get()) {
            picture.set_item(item);
            label.set_label(&item.name);
        }
        self.set_tooltip_text((item.name.chars().count() > 22).then_some(item.name.as_str()));
        if let Some(pane) = own.pane.get().and_then(Weak::upgrade) {
            pane.cells.borrow_mut().insert(self.clone());
            if let Some(window) = pane.window.upgrade() {
                self.fade(&window.app().cut());
            }
        }
    }

    fn unbind(&self) {
        let own = self.imp();
        if let Some(picture) = own.picture.get() {
            picture.clear();
        }
        own.item.take();
        if let Some(pane) = own.pane.get().and_then(Weak::upgrade) {
            pane.cells.borrow_mut().remove(self);
        }
    }

    fn fade(&self, cut: &HashSet<PathBuf>) {
        let faded = self.imp().item.borrow().as_ref().and_then(|i| i.path.as_ref()).is_some_and(|p| cut.contains(p));
        self.set_opacity(if faded { 0.45 } else { 1.0 });
    }

    /// Selects this item, unless it is already part of the selection.
    fn choose(&self) -> Option<Rc<Pane>> {
        let pane = self.imp().pane.get()?.upgrade()?;
        pane.activate();
        let at = self.imp().at.upgrade()?.position();
        if !pane.selection.is_selected(at) {
            pane.selection.select_item(at, true);
        }
        Some(pane)
    }
}

/// One list of files. The column view has several.
pub struct Pane {
    pub folder: Rc<Folder>,
    pub selection: gtk::MultiSelection,
    /// The part that takes the keyboard.
    pub focus: gtk::Widget,
    pub widget: gtk::ScrolledWindow,
    pub cells: RefCell<HashSet<Cell>>,
    window: glib::WeakRef<Window>,
    /// Folders opened inside a list.
    inner: Rc<RefCell<HashMap<PathBuf, Rc<Folder>>>>,
    owner: Option<Weak<Columns>>,
}

fn factory(make: impl Fn() -> gtk::Widget + 'static, bind: impl Fn(&gtk::Widget, &gtk::ListItem) + 'static, unbind: impl Fn(&gtk::Widget) + 'static) -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    let item = |o: &glib::Object| o.downcast_ref::<gtk::ListItem>().expect("lists hold list items").clone();
    f.connect_setup(move |_, o| item(o).set_child(Some(&make())));
    f.connect_bind(move |_, o| {
        let li = item(o);
        if let Some(child) = li.child() {
            bind(&child, &li);
        }
    });
    f.connect_unbind(move |_, o| {
        if let Some(child) = item(o).child() {
            unbind(&child);
        }
    });
    f
}

/// The file in a list position, whether the list is flat or a tree.
fn item_of(object: Option<glib::Object>) -> Option<Item> {
    let object = object?;
    match object.downcast::<gtk::TreeListRow>() {
        Ok(row) => row.item()?.downcast().ok(),
        Err(object) => object.downcast().ok(),
    }
}

fn cell_in(widget: &gtk::Widget) -> Option<Cell> {
    if let Some(expander) = widget.downcast_ref::<gtk::TreeExpander>() {
        return expander.child().and_downcast();
    }
    widget.clone().downcast().ok().or_else(|| widget.first_child().and_downcast())
}

fn unbind_cell(widget: &gtk::Widget) {
    if let Some(expander) = widget.downcast_ref::<gtk::TreeExpander>() {
        expander.set_list_row(None);
    }
    if let Some(cell) = cell_in(widget) {
        cell.unbind();
    }
}

impl Pane {
    pub fn icons(window: &Window, folder: Rc<Folder>) -> Rc<Self> {
        let selection = gtk::MultiSelection::new(Some(folder.store.clone()));
        let grid = gtk::GridView::builder().model(&selection).enable_rubberband(true).max_columns(30).min_columns(2).css_classes(["icons"]).build();
        let widget = gtk::ScrolledWindow::builder().child(&grid).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let pane = Self::finish(window, folder, selection, grid.clone().upcast(), widget, Rc::default(), None);
        let (weak, w) = (Rc::downgrade(&pane), window.downgrade());
        let make = move || Cell::new(&weak, &w, 64, true).upcast();
        grid.set_factory(Some(&factory(make, Self::bind_plain, unbind_cell)));
        let weak = Rc::downgrade(&pane);
        grid.connect_activate(move |_, at| Self::opened(&weak, at, false));
        pane
    }

    pub fn list(window: &Window, folder: Rc<Folder>, order: &Rc<Order>, tree: bool) -> Rc<Self> {
        let inner: Rc<RefCell<HashMap<PathBuf, Rc<Folder>>>> = Rc::default();
        let (open, sorted) = (inner.clone(), order.clone());
        let rows = gtk::TreeListModel::new(folder.store.clone(), false, false, move |object| {
            let item = object.downcast_ref::<Item>().filter(|i| tree && i.is_dir)?;
            let path = item.path.as_ref()?;
            let folder = open.borrow_mut().entry(path.clone()).or_insert_with(|| Folder::new(path, &sorted, None)).clone();
            Some(folder.store.clone().upcast())
        });
        let selection = gtk::MultiSelection::new(Some(rows));
        let table = gtk::ColumnView::builder().model(&selection).enable_rubberband(true).css_classes(["files"]).reorderable(false).build();
        let widget = gtk::ScrolledWindow::builder().child(&table).vexpand(true).build();
        let trash = is_trash(&folder.path);
        let pane = Self::finish(window, folder, selection, table.clone().upcast(), widget, inner, None);
        for (by, title, width) in [(SortBy::Name, "Name", 0), (SortBy::Date, "Date Modified", 165), (SortBy::Size, "Size", 85), (SortBy::Kind, "Kind", 150)] {
            let f = if by == SortBy::Name {
                let (weak, w) = (Rc::downgrade(&pane), window.downgrade());
                let make = move || gtk::TreeExpander::builder().child(&Cell::new(&weak, &w, 18, false)).indent_for_icon(true).build().upcast();
                let bind = |widget: &gtk::Widget, li: &gtk::ListItem| {
                    if let Some(expander) = widget.downcast_ref::<gtk::TreeExpander>() {
                        expander.set_list_row(li.item().and_downcast_ref::<gtk::TreeListRow>());
                    }
                    Self::bind_plain(widget, li);
                };
                factory(make, bind, unbind_cell)
            } else {
                let make = move || {
                    let label = gtk::Label::builder().xalign(if by == SortBy::Size { 1.0 } else { 0.0 });
                    label.ellipsize(pango::EllipsizeMode::End).css_classes(["info", "numeric"]).build().upcast()
                };
                let bind = move |widget: &gtk::Widget, li: &gtk::ListItem| {
                    if let (Some(label), Some(item)) = (widget.downcast_ref::<gtk::Label>(), item_of(li.item())) {
                        label.set_label(&match by {
                            SortBy::Date => when(item.mtime.0),
                            SortBy::Size if item.is_dir => "–".into(),
                            SortBy::Size => human(item.size as f64),
                            _ => item.kind().label.to_string(),
                        });
                    }
                };
                factory(make, bind, |_| ())
            };
            let title = if trash && by == SortBy::Date { "Date Deleted" } else { title };
            let column = gtk::ColumnViewColumn::builder().id(by.key()).title(title).factory(&f).expand(by == SortBy::Name).resizable(true);
            let column = column.sorter(&gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal)).build();
            if width > 0 {
                column.set_fixed_width(width);
            }
            table.append_column(&column);
            if by == order.by.get() {
                table.sort_by_column(Some(&column), if order.reverse.get() { gtk::SortType::Descending } else { gtk::SortType::Ascending });
            }
        }
        if let Some(sorter) = table.sorter().and_downcast::<gtk::ColumnViewSorter>() {
            let w = window.downgrade();
            sorter.connect_changed(move |sorter, _| {
                let by = sorter.primary_sort_column().and_then(|c| SortBy::from_key(&c.id()?));
                if let (Some(window), Some(by)) = (w.upgrade(), by) {
                    window.set_order(by, sorter.primary_sort_order() == gtk::SortType::Descending);
                }
            });
        }
        let weak = Rc::downgrade(&pane);
        table.connect_activate(move |_, at| Self::opened(&weak, at, false));
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = Rc::downgrade(&pane);
        keys.connect_key_pressed(move |_, key, _, state| match weak.upgrade() {
            Some(pane) => pane.expand_key(key, state),
            None => glib::Propagation::Proceed,
        });
        table.add_controller(keys);
        pane
    }

    fn column(owner: &Rc<Columns>, path: &Path) -> Option<Rc<Self>> {
        let window = owner.window.upgrade()?;
        let w = owner.window.clone();
        let loaded = move |f: &Rc<Folder>| {
            if let Some(window) = w.upgrade() {
                window.loaded(f);
            }
        };
        let folder = Folder::new(path, &owner.order, Some(Box::new(loaded)));
        let selection = gtk::MultiSelection::new(Some(folder.store.clone()));
        let list = gtk::ListView::builder().model(&selection).css_classes(["column"]).build();
        let widget = gtk::ScrolledWindow::builder().child(&list).width_request(225).hscrollbar_policy(gtk::PolicyType::Never).css_classes(["columnpane"]).build();
        let pane = Self::finish(&window, folder, selection, list.clone().upcast(), widget, Rc::default(), Some(Rc::downgrade(owner)));
        let (weak, w) = (Rc::downgrade(&pane), window.downgrade());
        let make = move || {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            row.append(&Cell::new(&weak, &w, 18, false));
            row.append(&gtk::Image::builder().icon_name("go-next-symbolic").pixel_size(12).css_classes(["more"]).build());
            row.upcast()
        };
        let bind = |widget: &gtk::Widget, li: &gtk::ListItem| {
            Self::bind_plain(widget, li);
            if let (Some(arrow), Some(item)) = (widget.last_child(), item_of(li.item())) {
                arrow.set_visible(item.is_dir);
            }
        };
        list.set_factory(Some(&factory(make, bind, unbind_cell)));
        let weak = Rc::downgrade(&pane);
        list.connect_activate(move |_, at| Self::opened(&weak, at, true));
        Some(pane)
    }

    fn bind_plain(widget: &gtk::Widget, li: &gtk::ListItem) {
        if let (Some(cell), Some(item)) = (cell_in(widget), item_of(li.item())) {
            cell.bind(&item, li);
        }
    }

    fn opened(pane: &Weak<Self>, at: u32, from_column: bool) {
        if let Some(pane) = pane.upgrade()
            && let (Some(window), Some(item)) = (pane.window.upgrade(), pane.item_at(at))
        {
            window.open_item(&item, from_column);
        }
    }

    /// What every kind of list has in common.
    fn finish(
        window: &Window,
        folder: Rc<Folder>,
        selection: gtk::MultiSelection,
        focus: gtk::Widget,
        widget: gtk::ScrolledWindow,
        inner: Rc<RefCell<HashMap<PathBuf, Rc<Folder>>>>,
        owner: Option<Weak<Columns>>,
    ) -> Rc<Self> {
        let pane = Rc::new(Pane { folder, selection, focus, widget, cells: RefCell::default(), window: window.downgrade(), inner, owner });
        let weak = Rc::downgrade(&pane);
        pane.selection.connect_selection_changed(move |_, _, _| {
            let Some(pane) = weak.upgrade() else { return };
            match pane.owner.as_ref().and_then(Weak::upgrade) {
                Some(owner) => owner.picked(&pane),
                None => {
                    if let Some(window) = pane.window.upgrade() {
                        window.update_status();
                    }
                }
            }
        });
        let click = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(&pane);
        click.connect_pressed(move |gesture, _, x, y| {
            let Some(pane) = weak.upgrade() else { return };
            pane.activate();
            if gesture.current_button() == 3 {
                pane.selection.unselect_all();
                if let Some(window) = pane.window.upgrade() {
                    window.context_menu(&pane.focus, x, y, false);
                }
            }
        });
        pane.focus.add_controller(click);
        // A selection rectangle may start beside the files, but not on one: that would get in the way of dragging it.
        let press = gtk::GestureClick::builder().button(1).propagation_phase(gtk::PropagationPhase::Capture).build();
        press.connect_pressed(|gesture, _, x, y| {
            let Some(list) = gesture.widget() else { return };
            let on_file = list.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|w| w.is::<Cell>() || w.ancestor(Cell::static_type()).is_some());
            if list.find_property("enable-rubberband").is_some() {
                list.set_property("enable-rubberband", !on_file);
            }
        });
        pane.focus.add_controller(press);
        let path = pane.folder.path.clone();
        pane.focus.add_controller(drop_target(&pane.window, move || Some(path.clone())));
        pane
    }

    fn expand_key(&self, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        let sideways = matches!(key, gdk::Key::Right | gdk::Key::Left);
        if !sideways || state.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        let chosen = self.selection.selection();
        if chosen.size() == 1
            && let Some(row) = self.selection.item(chosen.nth(0)).and_downcast::<gtk::TreeListRow>()
            && row.is_expandable()
        {
            row.set_expanded(key == gdk::Key::Right);
        }
        glib::Propagation::Stop
    }

    fn item_at(&self, at: u32) -> Option<Item> {
        item_of(self.selection.item(at))
    }

    pub fn selected(&self) -> Vec<Item> {
        let chosen = self.selection.selection();
        (0..chosen.size() as u32).filter_map(|i| self.item_at(chosen.nth(i))).collect()
    }

    pub fn select_paths(&self, paths: &HashSet<PathBuf>) {
        let mut first = None;
        for i in 0..self.selection.n_items() {
            if self.item_at(i).is_some_and(|item| item.path.as_ref().is_some_and(|p| paths.contains(p))) {
                self.selection.select_item(i, first.is_none());
                first = first.or(Some(i));
            }
        }
        if let Some(first) = first {
            self.scroll(first);
        }
    }

    fn scroll(&self, at: u32) {
        let flags = gtk::ListScrollFlags::FOCUS;
        if let Some(grid) = self.focus.downcast_ref::<gtk::GridView>() {
            grid.scroll_to(at, flags, None);
        } else if let Some(table) = self.focus.downcast_ref::<gtk::ColumnView>() {
            table.scroll_to(at, None, flags, None);
        } else if let Some(list) = self.focus.downcast_ref::<gtk::ListView>() {
            list.scroll_to(at, flags, None);
        }
    }

    fn activate(self: &Rc<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(Weak::upgrade) {
            owner.activate(self);
        }
    }

    fn fade_cut(&self, cut: &HashSet<PathBuf>) {
        self.cells.borrow().iter().for_each(|c| c.fade(cut));
    }

    fn close(&self) {
        self.folder.close();
        self.inner.borrow().values().for_each(|f| f.close());
    }
}

/// Finder's column view: each folder opens beside the last, with a preview at the end.
pub struct Columns {
    pub columns: RefCell<Vec<Rc<Pane>>>,
    pub preview: RefCell<Option<gtk::Box>>,
    pub widget: gtk::ScrolledWindow,
    window: glib::WeakRef<Window>,
    order: Rc<Order>,
    active: RefCell<Option<Rc<Pane>>>,
    row: gtk::Box,
}

impl Columns {
    pub fn new(window: &Window, path: &Path, order: &Rc<Order>) -> Rc<Self> {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let widget = gtk::ScrolledWindow::builder().child(&row).vexpand(true).vscrollbar_policy(gtk::PolicyType::Never).build();
        let new = Rc::new(Columns {
            columns: RefCell::default(),
            preview: RefCell::default(),
            widget,
            window: window.downgrade(),
            order: order.clone(),
            active: RefCell::default(),
            row,
        });
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = Rc::downgrade(&new);
        keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
            Some(columns) => columns.key(key),
            None => glib::Propagation::Proceed,
        });
        new.widget.add_controller(keys);
        new.add(path);
        let first = new.columns.borrow().first().cloned();
        new.active.replace(first);
        new
    }

    /// The column the keyboard is in.
    pub fn active(&self) -> Rc<Pane> {
        self.active.borrow().clone().expect("there is always a first column")
    }

    fn position(&self, pane: &Rc<Pane>) -> Option<usize> {
        self.columns.borrow().iter().position(|c| Rc::ptr_eq(c, pane))
    }

    fn at(&self, i: usize) -> Option<Rc<Pane>> {
        self.columns.borrow().get(i).cloned()
    }

    fn changed(&self) {
        if let Some(window) = self.window.upgrade() {
            window.folder_changed();
        }
    }

    pub fn activate(&self, column: &Rc<Pane>) {
        if !Rc::ptr_eq(&self.active(), column) {
            self.active.replace(Some(column.clone()));
            self.changed();
        }
    }

    fn add(self: &Rc<Self>, path: &Path) {
        if let Some(column) = Pane::column(self, path) {
            self.row.append(&column.widget);
            self.columns.borrow_mut().push(column);
            self.show_end();
        }
    }

    fn show_end(&self) {
        let widget = self.widget.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            if let Some(widget) = widget.upgrade() {
                let a = widget.hadjustment();
                a.set_value(a.upper());
            }
        });
    }

    fn picked(self: &Rc<Self>, column: &Rc<Pane>) {
        let Some(at) = self.position(column).map(|i| i + 1) else { return };
        self.active.replace(Some(column.clone()));
        let chosen = column.selected();
        let one = if let [one] = chosen.as_slice() { Some(one) } else { None };
        let folder = one.filter(|i| i.is_dir).and_then(|i| i.path.as_ref());
        if folder.is_some() && self.at(at).map(|c| c.folder.path.clone()).as_ref() == folder {
            self.changed();
            return;
        }
        let extra = self.columns.borrow_mut().split_off(at);
        for c in extra {
            self.row.remove(&c.widget);
            c.close();
        }
        if let Some(preview) = self.preview.take() {
            self.row.remove(&preview);
        }
        if let Some(folder) = folder {
            self.add(folder);
        } else if let Some(one) = one {
            let box_ = preview(one);
            self.row.append(&box_);
            self.preview.replace(Some(box_));
            self.show_end();
        }
        self.changed();
    }

    fn key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        let at = self.position(&self.active()).unwrap_or(0);
        if key == gdk::Key::Right
            && let Some(next) = self.at(at + 1)
        {
            self.activate(&next);
            if next.selection.n_items() > 0 {
                if next.selected().is_empty() {
                    next.selection.select_item(0, true);
                }
                next.scroll(next.selection.selection().nth(0));
            }
            next.focus.grab_focus();
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Left
            && let Some(before) = at.checked_sub(1).and_then(|i| self.at(i))
        {
            self.activate(&before);
            before.focus.grab_focus();
            self.picked(&before);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }
}

fn preview(item: &Item) -> gtk::Box {
    let all = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).width_request(260).css_classes(["preview"]).build();
    let picture = Picture::new(200);
    picture.set_item(item);
    picture.image.set_vexpand(true);
    all.append(&picture.image);
    let line = |text: &str, class: &str| gtk::Label::builder().label(text).xalign(0.0).wrap(true).css_classes([class]).build();
    let name = line(&item.name, "heading");
    name.set_wrap_mode(pango::WrapMode::WordChar);
    all.append(&name);
    all.append(&line(&format!("{}, {}", item.kind().label, human(item.size as f64)), "info"));
    all.append(&line(&format!("Modified {}", when(item.mtime.0)), "info"));
    all
}

/// The files on show in a tab.
#[derive(Clone)]
pub enum View {
    Single(Rc<Pane>),
    Columns(Rc<Columns>),
}

impl View {
    /// The list the keyboard is in.
    pub fn pane(&self) -> Rc<Pane> {
        match self {
            View::Single(pane) => pane.clone(),
            View::Columns(columns) => columns.active(),
        }
    }

    pub fn panes(&self) -> Vec<Rc<Pane>> {
        match self {
            View::Single(pane) => vec![pane.clone()],
            View::Columns(columns) => columns.columns.borrow().clone(),
        }
    }

    pub fn path(&self) -> PathBuf {
        self.pane().folder.path.clone()
    }

    pub fn widget(&self) -> &gtk::ScrolledWindow {
        match self {
            View::Single(pane) => &pane.widget,
            View::Columns(columns) => &columns.widget,
        }
    }

    pub fn resort(&self) {
        for pane in self.panes() {
            pane.folder.resort();
            let inner: Vec<_> = pane.inner.borrow().values().cloned().collect();
            inner.iter().for_each(|f| f.resort());
        }
    }

    pub fn fade_cut(&self, cut: &HashSet<PathBuf>) {
        self.panes().iter().for_each(|p| p.fade_cut(cut));
    }

    pub fn close(&self) {
        self.panes().iter().for_each(|p| p.close());
    }
}
