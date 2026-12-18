//! `NotchShape`: fills the whole fixed-size surface, draws the pill at the
//! top centre, and clips its two content views to the pill.
//!
//! All drawing goes through GSK render nodes (path fill, gradients,
//! opacity), so GTK's GPU renderer does the work. Content is laid out once
//! at its final size; only the clip and opacity change per frame, so no
//! relayout happens during animations.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

/// The animated geometry of the pill, in surface pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geom {
    pub w: f32,
    pub h: f32,
    /// Bottom corner radius.
    pub bottom_r: f32,
    /// Top corner radius (floating style).
    pub top_r: f32,
    /// Concave "shoulders" joining the top edge (hanging style).
    pub shoulder: f32,
    /// Opacity of the whole notch.
    pub alpha: f32,
    pub idle_alpha: f32,
    pub expanded_alpha: f32,
}

impl Geom {
    /// The pill's bounding box (shoulders included), for the input region.
    pub fn bounds(&self, surface_w: f32) -> (f32, f32, f32, f32) {
        let x0 = (surface_w - self.w) / 2.0 - self.shoulder;
        (x0, 0.0, self.w + 2.0 * self.shoulder, self.h)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Fill {
    #[default]
    Black,
    AccentSoft(gdk::RGBA),
    AccentFull(gdk::RGBA),
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct NotchShape {
        pub idle: RefCell<Option<gtk::Widget>>,
        pub expanded: RefCell<Option<gtk::Widget>>,
        /// Final sizes the two views are laid out at.
        pub idle_size: Cell<(i32, i32)>,
        pub expanded_size: Cell<(i32, i32)>,
        pub geom: Cell<Geom>,
        pub fill: Cell<Fill>,
        /// AI glow: intensity 0..1 and gradient rotation in degrees.
        pub glow: Cell<(f32, f32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NotchShape {
        const NAME: &'static str = "CosmicNotchShape";
        type Type = super::NotchShape;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for NotchShape {
        fn dispose(&self) {
            for c in [self.idle.take(), self.expanded.take()].into_iter().flatten() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for NotchShape {
        fn measure(&self, _o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            // The window's default size decides ours; the views are clipped.
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            let place = |child: &Option<gtk::Widget>, (tw, th): (i32, i32)| {
                let Some(child) = child else { return };
                let (min_w, ..) = child.measure(gtk::Orientation::Horizontal, -1);
                let w = tw.max(min_w);
                let (min_h, ..) = child.measure(gtk::Orientation::Vertical, w);
                let h = th.max(min_h);
                let x = ((width - w) / 2) as f32;
                child.allocate(w, h, -1, Some(gsk::Transform::new().translate(&graphene::Point::new(x, 0.0))));
            };
            place(&self.idle.borrow(), self.idle_size.get());
            place(&self.expanded.borrow(), self.expanded_size.get());
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let g = self.geom.get();
            if g.alpha <= 0.01 || g.w < 1.0 || g.h < 1.0 {
                return;
            }
            let surface_w = obj.width() as f32;
            let path = pill_path(&g, surface_w);
            let (bx, by, bw, bh) = g.bounds(surface_w);
            let bounds = graphene::Rect::new(bx, by, bw, bh);

            snapshot.push_opacity(g.alpha.clamp(0.0, 1.0) as f64);

            // The AI glow: a soft, blurred gradient ring behind the pill.
            let (glow, phase) = self.glow.get();
            let ring = (glow > 0.01).then(|| {
                let m = 24.0;
                let area = graphene::Rect::new(bx - m, by - m, bw + 2.0 * m, bh + 2.0 * m);
                let centre = graphene::Point::new(surface_w / 2.0, by + bh / 2.0);
                (area, centre)
            });
            if let Some((area, centre)) = &ring {
                snapshot.push_opacity((glow * 0.85) as f64);
                snapshot.push_blur(9.0);
                snapshot.push_stroke(&path, &gsk::Stroke::new(5.0));
                snapshot.append_conic_gradient(area, centre, phase, &ai_stops(1.0));
                snapshot.pop();
                snapshot.pop();
                snapshot.pop();
            }

            snapshot.push_fill(&path, gsk::FillRule::Winding);

            let black = gdk::RGBA::new(0.0, 0.0, 0.0, 1.0);
            match self.fill.get() {
                Fill::Black => snapshot.append_color(&black, &bounds),
                Fill::AccentSoft(c) => {
                    snapshot.append_color(&black, &bounds);
                    let glow = gdk::RGBA::new(c.red(), c.green(), c.blue(), 0.42);
                    let clear = gdk::RGBA::new(c.red(), c.green(), c.blue(), 0.0);
                    snapshot.append_radial_gradient(
                        &bounds,
                        &graphene::Point::new(surface_w / 2.0, by + bh),
                        (bw * 0.55).max(1.0),
                        (bh * 1.1).max(1.0),
                        0.0,
                        1.0,
                        &[gsk::ColorStop::new(0.0, glow), gsk::ColorStop::new(1.0, clear)],
                    );
                }
                Fill::AccentFull(c) => {
                    let dark = gdk::RGBA::new(c.red() * 0.35, c.green() * 0.35, c.blue() * 0.35, 1.0);
                    snapshot.append_linear_gradient(
                        &bounds,
                        &graphene::Point::new(bx, by),
                        &graphene::Point::new(bx + bw, by + bh),
                        &[gsk::ColorStop::new(0.0, c), gsk::ColorStop::new(1.0, dark)],
                    );
                }
            }

            for (child, a) in [(&self.idle, g.idle_alpha), (&self.expanded, g.expanded_alpha)] {
                if a > 0.01
                    && let Some(child) = child.borrow().as_ref() {
                        snapshot.push_opacity(a.clamp(0.0, 1.0) as f64);
                        obj.snapshot_child(child, snapshot);
                        snapshot.pop();
                    }
            }

            snapshot.pop(); // fill clip

            // A crisp gradient edge on top of the glow.
            if let Some((area, centre)) = &ring {
                snapshot.push_stroke(&path, &gsk::Stroke::new(1.5));
                snapshot.append_conic_gradient(area, centre, phase, &ai_stops(glow));
                snapshot.pop();
            }
            snapshot.pop(); // opacity
        }
    }
}

glib::wrapper! {
    pub struct NotchShape(ObjectSubclass<imp::NotchShape>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl NotchShape {
    pub fn new(idle: &impl IsA<gtk::Widget>, expanded: &impl IsA<gtk::Widget>) -> Self {
        let obj: Self = glib::Object::new();
        idle.set_parent(&obj);
        expanded.set_parent(&obj);
        obj.imp().idle.replace(Some(idle.clone().upcast()));
        obj.imp().expanded.replace(Some(expanded.clone().upcast()));
        obj
    }

    pub fn geom(&self) -> Geom {
        self.imp().geom.get()
    }

    pub fn set_geom(&self, g: Geom) {
        if self.imp().geom.replace(g) != g {
            self.queue_draw();
        }
    }

    pub fn set_fill(&self, f: Fill) {
        if self.imp().fill.replace(f) != f {
            self.queue_draw();
        }
    }

    /// Sets the AI glow (0 hides it) and its rotation in degrees.
    pub fn set_glow(&self, intensity: f32, phase: f32) {
        let v = (intensity.clamp(0.0, 1.0), phase);
        let old = self.imp().glow.replace(v);
        if old != v && (old.0 > 0.01 || v.0 > 0.01) {
            self.queue_draw();
        }
    }

    pub fn set_view_sizes(&self, idle: (i32, i32), expanded: (i32, i32)) {
        let imp = self.imp();
        if imp.idle_size.replace(idle) != idle || imp.expanded_size.replace(expanded) != expanded {
            self.queue_allocate();
        }
    }
}

/// The AI colours (blue, purple, pink) around a full turn.
pub const AI_BLUE: (f32, f32, f32) = (0x42 as f32 / 255.0, 0x85 as f32 / 255.0, 0xF4 as f32 / 255.0);
pub const AI_PURPLE: (f32, f32, f32) = (0x9B as f32 / 255.0, 0x72 as f32 / 255.0, 0xCB as f32 / 255.0);
pub const AI_PINK: (f32, f32, f32) = (0xD9 as f32 / 255.0, 0x65 as f32 / 255.0, 0x70 as f32 / 255.0);

pub fn ai_stops(alpha: f32) -> [gsk::ColorStop; 4] {
    let c = |(r, g, b): (f32, f32, f32)| gdk::RGBA::new(r, g, b, alpha);
    [
        gsk::ColorStop::new(0.0, c(AI_BLUE)),
        gsk::ColorStop::new(0.35, c(AI_PURPLE)),
        gsk::ColorStop::new(0.7, c(AI_PINK)),
        gsk::ColorStop::new(1.0, c(AI_BLUE)),
    ]
}

/// One outline for both styles. With `shoulder > 0` the top edge runs past
/// the sides and curves down into them (hanging); with `top_r > 0` the top
/// corners are rounded (floating).
fn pill_path(g: &Geom, surface_w: f32) -> gsk::Path {
    let x0 = (surface_w - g.w) / 2.0;
    let x1 = x0 + g.w;
    let (y0, y1) = (0.0, g.h);
    let max_r = (g.w / 2.0).min(g.h / 2.0);
    let br = g.bottom_r.clamp(0.0, max_r);
    let s = g.shoulder.clamp(0.0, g.h / 2.0);
    let tr = if s > 0.0 { 0.0 } else { g.top_r.clamp(0.0, max_r) };

    let p = gsk::PathBuilder::new();
    if s > 0.0 {
        p.move_to(x0 - s, y0);
        p.line_to(x1 + s, y0);
        p.arc_to(x1, y0, x1, y0 + s);
    } else {
        p.move_to(x0 + tr, y0);
        p.line_to(x1 - tr, y0);
        p.arc_to(x1, y0, x1, y0 + tr);
    }
    p.line_to(x1, y1 - br);
    p.arc_to(x1, y1, x1 - br, y1);
    p.line_to(x0 + br, y1);
    p.arc_to(x0, y1, x0, y1 - br);
    if s > 0.0 {
        p.line_to(x0, y0 + s);
        p.arc_to(x0, y0, x0 - s, y0);
    } else {
        p.line_to(x0, y0 + tr);
        p.arc_to(x0, y0, x0 + tr, y0);
    }
    p.close();
    p.to_path()
}
