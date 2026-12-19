//! Synced lyrics as a column that glides: the line being sung sits in the
//! middle, bright; the lines around it fade with distance; when the song
//! moves on, the column eases up to the next line (plan.md 11.8).
//! Plain (unsynced) lyrics show the same way, scrolled by hand.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

/// How long a move to the next line takes.
const GLIDE_US: f64 = 450_000.0;

#[derive(Default)]
struct Glide {
    from: Cell<f64>,
    start: Cell<Option<i64>>,
    running: Cell<bool>,
}

pub struct LyricScroll {
    /// The scroller inside a bin that fades its edges.
    pub widget: fade::FadeBin,
    root: gtk::ScrolledWindow,
    column: gtk::Box,
    lines: Rc<RefCell<Vec<gtk::Label>>>,
    current: Rc<Cell<Option<usize>>>,
    message: gtk::Label,
    glide: Rc<Glide>,
    /// Lines follow the song (synced) or sit still (plain).
    synced: Cell<bool>,
}

impl LyricScroll {
    pub fn new(height: i32) -> Self {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 6);
        column.add_css_class("ly-column");
        let message = gtk::Label::new(None);
        message.add_css_class("ly-message");
        message.set_wrap(true);
        message.set_xalign(0.0);
        let root = gtk::ScrolledWindow::new();
        root.set_policy(gtk::PolicyType::Never, gtk::PolicyType::External);
        root.set_min_content_height(height);
        root.set_max_content_height(height);
        root.set_hexpand(true);
        root.set_child(Some(&column));
        root.add_css_class("ly-scroll");
        let widget = fade::FadeBin::new(&root);
        widget.set_hexpand(true);
        let v = LyricScroll {
            widget,
            root,
            column,
            lines: Rc::default(),
            current: Rc::default(),
            message,
            glide: Rc::default(),
            synced: Cell::new(false),
        };
        v.show_message("♪");
        v
    }

    fn clear(&self) {
        while let Some(c) = self.column.first_child() {
            self.column.remove(&c);
        }
        self.lines.borrow_mut().clear();
        self.current.set(None);
        self.root.vadjustment().set_value(0.0);
    }

    /// One dim line in the middle ("♪", "No lyrics for this song").
    pub fn show_message(&self, text: &str) {
        self.clear();
        self.synced.set(false);
        self.message.set_label(text);
        self.message.set_vexpand(true);
        self.message.set_valign(gtk::Align::Center);
        self.column.append(&self.message);
    }

    /// New lyrics. `synced`: they follow the song with `set_current`.
    pub fn set_lines<S: AsRef<str>>(&self, lines: &[S], synced: bool) {
        self.clear();
        self.synced.set(synced);
        // Room above the first line and below the last, so either can sit in the middle.
        let pad = |_: ()| {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
            if synced {
                b.set_size_request(-1, self.root.min_content_height() / 2);
            }
            b
        };
        self.column.append(&pad(()));
        let mut list = Vec::new();
        for l in lines {
            let text = l.as_ref().trim();
            let label = gtk::Label::new(Some(if text.is_empty() { "♪" } else { text }));
            label.add_css_class("ly-line");
            if !synced {
                label.add_css_class("ly-plain");
            }
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            label.set_max_width_chars(1);
            label.set_hexpand(true);
            self.column.append(&label);
            list.push(label);
        }
        self.column.append(&pad(()));
        self.lines.replace(list);
        if synced {
            self.style_around(None);
        }
    }

    /// The line being sung (None: before the first). Glides to it.
    pub fn set_current(&self, idx: Option<usize>, animate: bool) {
        if !self.synced.get() {
            return;
        }
        if self.current.get() == idx && !self.lines.borrow().is_empty() {
            self.follow(false);
            return;
        }
        self.current.set(idx);
        self.style_around(idx);
        self.follow(animate);
    }

    fn style_around(&self, idx: Option<usize>) {
        for (i, l) in self.lines.borrow().iter().enumerate() {
            let d = match idx {
                Some(c) => (i as i64 - c as i64).unsigned_abs(),
                None => i as u64 + 1,
            };
            for (class, on) in [("ly-current", d == 0), ("ly-near", d == 1), ("ly-far", d >= 3)] {
                if on {
                    l.add_css_class(class);
                } else {
                    l.remove_css_class(class);
                }
            }
        }
    }

    /// Scrolls so the current line is in the middle: gliding, or (when
    /// it's just gone out of place, e.g. after a resize) at once.
    fn follow(&self, animate: bool) {
        let Some(target) = self.target() else { return };
        let adj = self.root.vadjustment();
        if !animate {
            if !self.glide.running.get() && (adj.value() - target).abs() > 1.0 {
                adj.set_value(target);
            }
            return;
        }
        self.glide.from.set(adj.value());
        self.glide.start.set(None);
        if self.glide.running.replace(true) {
            return; // the running glide picks up the new target
        }
        let (glide, current, lines, root, column) =
            (self.glide.clone(), self.current.clone(), self.lines.clone(), self.root.clone(), self.column.clone());
        self.root.add_tick_callback(move |_, clock| {
            let now = clock.frame_time();
            let start = *glide.start.get().get_or_insert(now);
            glide.start.set(Some(start));
            let t = ((now - start) as f64 / GLIDE_US).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            let target = current.get().and_then(|i| lines.borrow().get(i).cloned()).and_then(|l| centre_of(&root, &column, &l)).unwrap_or(0.0);
            let from = glide.from.get();
            root.vadjustment().set_value(from + (target - from) * ease);
            if t >= 1.0 {
                glide.running.set(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    fn target(&self) -> Option<f64> {
        let lines = self.lines.borrow();
        match self.current.get() {
            Some(i) => lines.get(i).and_then(|l| centre_of(&self.root, &self.column, l)),
            None => Some(0.0),
        }
    }
}

/// Scroll value that puts `line` in the middle of the view. Measured in
/// the column itself (GTK wraps it in a viewport that moves as it scrolls).
fn centre_of(root: &gtk::ScrolledWindow, column: &gtk::Box, line: &gtk::Label) -> Option<f64> {
    let p = line.compute_point(column, &gtk::graphene::Point::new(0.0, 0.0))?;
    let h = f64::from(line.height());
    if h <= 0.0 {
        return None; // not laid out yet
    }
    let view = f64::from(root.height().max(root.min_content_height()));
    Some((f64::from(p.y()) + h / 2.0 - view / 2.0).max(0.0))
}

/// Holds one child and fades its top and bottom edges to nothing, so lines
/// slip in and out softly instead of being cut.
mod fade {
    use std::cell::RefCell;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{gdk, glib, graphene, gsk};

    /// How much of the height fades, at each end.
    const EDGE: f32 = 0.24;

    #[derive(Default)]
    pub struct FadeBinImp {
        pub child: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FadeBinImp {
        const NAME: &'static str = "CosmicNotchFadeBin";
        type Type = FadeBin;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for FadeBinImp {
        fn dispose(&self) {
            if let Some(c) = self.child.take() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for FadeBinImp {
        fn measure(&self, o: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            match self.child.borrow().as_ref() {
                Some(c) => c.measure(o, for_size),
                None => (0, 0, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(c) = self.child.borrow().as_ref() {
                c.allocate(width, height, baseline, None);
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(child) = self.child.borrow().clone() else { return };
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            let clear = gdk::RGBA::new(0.0, 0.0, 0.0, 0.0);
            let solid = gdk::RGBA::new(0.0, 0.0, 0.0, 1.0);
            // The mask first, then what it masks.
            snapshot.push_mask(gsk::MaskMode::Alpha);
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(0.0, h),
                &[
                    gsk::ColorStop::new(0.0, clear),
                    gsk::ColorStop::new(EDGE, solid),
                    gsk::ColorStop::new(1.0 - EDGE, solid),
                    gsk::ColorStop::new(1.0, clear),
                ],
            );
            snapshot.pop();
            obj.snapshot_child(&child, snapshot);
            snapshot.pop();
        }
    }

    glib::wrapper! {
        pub struct FadeBin(ObjectSubclass<FadeBinImp>)
            @extends gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl FadeBin {
        pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
            let bin: FadeBin = glib::Object::new();
            child.set_parent(&bin);
            bin.imp().child.replace(Some(child.clone().upcast()));
            bin
        }
    }
}
