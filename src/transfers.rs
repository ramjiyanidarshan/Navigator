// Copyright 2026 Darshan Ramjiyani and Dwaidh Labs
// SPDX-License-Identifier: Apache-2.0
//! The window that shows copies and moves, with a live speed graph.
use crate::engine::{Job, State, human};
use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango, subclass::prelude::*};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn left(seconds: Option<f64>) -> String {
    match seconds {
        None => "Calculating…".into(),
        Some(s) if s < 5.0 => "A few seconds".into(),
        Some(s) if s < 60.0 => format!("About {:.0} seconds", ((s / 5.0).round() * 5.0).max(5.0)),
        Some(s) if s < 3600.0 => {
            let m = (s / 60.0).round();
            format!("About {m:.0} minute{}", if m == 1.0 { "" } else { "s" })
        }
        Some(s) => format!("About {:.1} hours", s / 3600.0),
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Graph {
        pub job: OnceCell<Arc<Job>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Graph {
        const NAME: &'static str = "NavigatorGraph";
        type Type = super::Graph;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Graph {}

    impl WidgetImpl for Graph {
        fn snapshot(&self, snap: &gtk::Snapshot) {
            let Some(job) = self.job.get() else { return };
            let p = job.progress();
            let (state, share, speed, samples) = (p.state, p.share() as f32, p.speed as f32, p.samples);
            let widget = self.obj();
            let (line, w, h) = (widget.color(), widget.width() as f32, widget.height() as f32);
            let accent = match state {
                State::Failed | State::Cancelled => gdk::RGBA::new(0.85, 0.3, 0.3, 1.0),
                State::Paused => gdk::RGBA::new(0.9, 0.65, 0.1, 1.0),
                _ => adw::StyleManager::default().accent_color_rgba(),
            };
            let block = |color: gdk::RGBA, x: f32, y: f32, width: f32, height: f32| snap.append_color(&color, &graphene::Rect::new(x, y, width, height));
            for i in 1..10 {
                block(line.with_alpha(0.08), (w * i as f32 / 10.0).round(), 0.0, 1.0, h);
            }
            for i in 1..4 {
                block(line.with_alpha(0.08), 0.0, (h * i as f32 / 4.0).round(), w, 1.0);
            }
            let done = w * share;
            block(accent.with_alpha(0.18), 0.0, 0.0, done, h);
            let (Some(first), Some(last)) = (samples.first(), samples.last()) else { return };
            let top = (samples.iter().map(|s| s.1).fold(0.0, f64::max) * 1.25).max(1.0) as f32;
            let y = |speed: f32| h - speed / top * h;
            let mut curve = vec![(0.0, y(first.1 as f32))];
            curve.extend(samples.iter().step_by((samples.len() / 300).max(1)).map(|(x, s)| (*x as f32 * w, y(*s as f32))));
            curve.push((done, y(last.1 as f32)));
            let (area, edge) = (gsk::PathBuilder::new(), gsk::PathBuilder::new());
            area.move_to(0.0, h);
            edge.move_to(curve[0].0, curve[0].1);
            for (x, at) in curve {
                area.line_to(x, at);
                edge.line_to(x, at);
            }
            area.line_to(done, h);
            area.close();
            snap.append_fill(&area.to_path(), gsk::FillRule::Winding, &accent.with_alpha(0.55));
            snap.append_stroke(&edge.to_path(), &gsk::Stroke::new(1.5), &accent);
            if state == State::Running {
                block(line.with_alpha(0.75), 0.0, y(speed).round(), w, 1.0);
            }
        }
    }
}

glib::wrapper! {
    /// Filled from left to right as the job advances; the height is the speed.
    pub struct Graph(ObjectSubclass<imp::Graph>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Graph {
    fn new(job: &Arc<Job>) -> Self {
        let graph: Self = glib::Object::new();
        graph.set_height_request(112);
        graph.set_hexpand(true);
        graph.add_css_class("graph");
        graph.set_overflow(gtk::Overflow::Hidden);
        let _ = graph.imp().job.set(job.clone());
        graph
    }
}

type Finished = Box<dyn FnOnce(&Arc<Job>)>;

/// One transfer in the window.
pub struct Card {
    pub pause: gtk::Button,
    pub stop: gtk::Button,
    job: Arc<Job>,
    root: gtk::Box,
    title: gtk::Label,
    share: gtk::Label,
    graph: Graph,
    speed: gtk::Label,
    name: gtk::Label,
    details: gtk::Label,
    what: String,
    since: Instant,
    shown: Cell<Option<State>>,
    finished: RefCell<Option<Finished>>,
}

impl Card {
    fn new(job: &Arc<Job>, owner: &Weak<TransferWindow>, finished: Finished) -> Rc<Self> {
        let what = match job.sources.as_slice() {
            [one] => format!("“{}”", one.file_name().unwrap_or_default().to_string_lossy()),
            many => format!("{} items", many.len()),
        };
        let to = job.folder.file_name().map_or("Computer".into(), |n| n.to_string_lossy());
        let label = |classes: &[&str]| gtk::Label::builder().xalign(0.0).css_classes(classes.to_vec()).build();
        let button = || gtk::Button::builder().valign(gtk::Align::Center).css_classes(["flat", "circular"]).build();
        let card = Rc::new(Card {
            pause: button(),
            stop: button(),
            job: job.clone(),
            root: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["card", "transfer"]).build(),
            title: label(&["heading"]),
            share: label(&["share", "numeric"]),
            graph: Graph::new(job),
            speed: label(&["speed", "numeric"]),
            name: label(&["details"]),
            details: label(&["numeric", "details"]),
            what: format!("{what} to “{to}”"),
            since: Instant::now(),
            shown: Cell::new(None),
            finished: RefCell::new(Some(finished)),
        });
        card.title.set_hexpand(true);
        card.title.set_ellipsize(pango::EllipsizeMode::Middle);
        card.name.set_ellipsize(pango::EllipsizeMode::Middle);
        card.details.set_wrap(true);
        card.speed.set_halign(gtk::Align::End);
        card.speed.set_valign(gtk::Align::Start);
        card.stop.set_icon_name("window-close-symbolic");
        let j = job.clone();
        card.pause.connect_clicked(move |_| {
            let paused = j.progress().state == State::Paused;
            if paused { j.resume() } else { j.pause() }
        });
        let (j, owner, weak) = (job.clone(), owner.clone(), Rc::downgrade(&card));
        card.stop.connect_clicked(move |_| {
            if j.active() {
                j.cancel();
            } else if let (Some(owner), Some(card)) = (owner.upgrade(), weak.upgrade()) {
                owner.remove(&card);
            }
        });
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        top.append(&card.title);
        top.append(&card.pause);
        top.append(&card.stop);
        let over = gtk::Overlay::builder().child(&card.graph).build();
        over.add_overlay(&card.speed);
        card.root.append(&top);
        card.root.append(&card.share);
        card.root.append(&over);
        card.root.append(&card.name);
        card.root.append(&card.details);
        card.update();
        card
    }

    fn update(&self) {
        let p = self.job.progress();
        if !p.active() && self.shown.get() == Some(p.state) {
            return;
        }
        self.shown.set(Some(p.state));
        let (doing, did) = match (self.job.extracting(), self.job.moving && !p.kept) {
            (true, _) => ("Extracting", "Extracted"),
            (_, true) => ("Moving", "Moved"),
            _ => ("Copying", "Copied"),
        };
        let (what, percent) = (&self.what, format!("{:.0}%", p.share() * 100.0));
        self.title.set_label(&match p.state {
            State::Done => format!("{did} {what}"),
            State::Cancelled => format!("Cancelled: {what}"),
            State::Failed => format!("Could not finish: {what}"),
            _ => format!("{doing} {what}"),
        });
        self.share.set_label(&match p.state {
            State::Preparing => "Preparing…".into(),
            State::Running => format!("{percent} complete"),
            State::Paused => format!("Paused at {percent}"),
            State::Done => "Complete".into(),
            State::Cancelled => "Cancelled".into(),
            State::Failed => "Stopped".to_owned(),
        });
        let paused = p.state == State::Paused;
        self.pause.set_visible(p.active());
        self.pause.set_icon_name(if paused { "media-playback-start-symbolic" } else { "media-playback-pause-symbolic" });
        self.pause.set_tooltip_text(Some(if paused { "Resume" } else { "Pause" }));
        self.stop.set_tooltip_text(Some(if p.active() { "Cancel" } else { "Close" }));
        self.speed.set_visible(p.state == State::Running);
        self.speed.set_label(&format!("Speed: {}/s", human(p.speed)));
        self.name.set_visible(p.active());
        self.name.set_label(&format!("Name: {}", p.current));
        if p.active() {
            let time = if p.state == State::Running { left(p.seconds_left()) } else { "–".into() };
            let bytes = human(p.total.saturating_sub(p.copied) as f64);
            // Some archives do not say how much is inside.
            let items = if self.job.extracting() && p.items == 0 { format!("Items extracted: {}", p.items_done) } else { format!("Items left: {} ({bytes})", p.items.saturating_sub(p.items_done)) };
            self.details.set_label(&format!("Time left: {time}\n{items}"));
        } else {
            let took = p.took.as_secs_f64().max(0.1);
            let mut lines = vec![];
            if p.state == State::Done && p.total > 0 {
                lines.push(format!("{} in {took:.0} s, {}/s on average", human(p.copied as f64), human(p.copied as f64 / took)));
            }
            if p.kept {
                lines.push("The originals were kept, because the upload continues in the background".into());
            }
            lines.extend(p.errors.iter().take(5).map(|(name, why)| if name.is_empty() { why.clone() } else { format!("{name}: {why}") }));
            if p.errors.len() > 5 {
                lines.push(format!("and {} more problems", p.errors.len() - 5));
            }
            self.details.set_label(&lines.join("\n"));
            self.details.set_visible(!lines.is_empty());
        }
        self.graph.queue_draw();
    }
}

pub struct TransferWindow {
    pub window: adw::Window,
    pub cards: RefCell<Vec<Rc<Card>>>,
    list: gtk::Box,
    ticking: Cell<bool>,
    me: Weak<TransferWindow>,
}

impl TransferWindow {
    pub fn new(app: &impl IsA<gtk::Application>) -> Rc<Self> {
        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12);
        let list = list.margin_start(14).margin_end(14).margin_bottom(14).margin_top(4).build();
        let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();
        let view = adw::ToolbarView::builder().content(&scroll).build();
        view.add_top_bar(&adw::HeaderBar::new());
        let window = adw::Window::builder().application(app).title("File Transfers").default_width(540).default_height(480);
        let window = window.hide_on_close(true).content(&view).build();
        crate::window::glass(&window);
        Rc::new_cyclic(|me| TransferWindow { window, cards: RefCell::default(), list, ticking: Cell::new(false), me: me.clone() })
    }

    pub fn add(&self, job: &Arc<Job>, finished: Finished) {
        let card = Card::new(job, &self.me, finished);
        self.list.prepend(&card.root);
        self.cards.borrow_mut().push(card);
        if !self.ticking.replace(true) {
            let me = self.me.clone();
            glib::timeout_add_local(Duration::from_millis(200), move || match me.upgrade() {
                Some(me) if me.tick() => glib::ControlFlow::Continue,
                _ => glib::ControlFlow::Break,
            });
        }
    }

    fn remove(&self, card: &Rc<Card>) {
        let was = self.cards.borrow().len();
        self.cards.borrow_mut().retain(|c| !Rc::ptr_eq(c, card));
        let now = self.cards.borrow().len();
        if now < was {
            self.list.remove(&card.root);
        }
        if now == 0 {
            self.window.set_visible(false);
        }
    }

    fn tick(&self) -> bool {
        let cards = self.cards.borrow().clone();
        for card in &cards {
            card.update();
            if card.job.active() {
                // Quick jobs finish without a window popping up.
                if !self.window.is_visible() && card.since.elapsed() > Duration::from_millis(700) {
                    self.window.present();
                }
                continue;
            }
            let Some(finished) = card.finished.take() else { continue };
            card.update(); // it may have ended since the line above
            finished(&card.job);
            let p = card.job.progress();
            let (failed, cancelled) = (!p.errors.is_empty(), p.state == State::Cancelled);
            if failed {
                self.window.present();
            } else if cancelled || !self.window.is_visible() {
                self.remove(card);
            } else {
                let (me, card) = (self.me.clone(), card.clone());
                glib::timeout_add_seconds_local_once(4, move || {
                    if let Some(me) = me.upgrade() {
                        me.remove(&card);
                    }
                });
            }
        }
        let running = self.cards.borrow().iter().any(|c| c.finished.borrow().is_some());
        self.ticking.set(running);
        running
    }
}
