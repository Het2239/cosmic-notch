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
    /// The open Music tab: the album's colour, kept dark enough for white text.
    Tinted(gdk::RGBA),
}

/// `c` scaled down so its brightness is at most `max` (0–1).
pub fn dim_to(c: gdk::RGBA, max: f32) -> gdk::RGBA {
    let lum = 0.2126 * c.red() + 0.7152 * c.green() + 0.0722 * c.blue();
    let k = if lum > max { max / lum } else { 1.0 };
    gdk::RGBA::new(c.red() * k, c.green() * k, c.blue() * k, 1.0)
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
        /// Glass look: the fill's opacity once fully open (None: solid).
        pub glass: Cell<Option<f32>>,
        pub cache: RefCell<Option<BgCache>>,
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
            let (bx, by, bw, bh) = g.bounds(surface_w);
            // The pill's path and background are kept while nothing about
            // them changes. GTK compares render nodes by identity, so reusing
            // them lets a moving wave or lyric repaint just its own strip
            // instead of the whole glass pill.
            let key = BgKey { geom: Geom { alpha: 1.0, idle_alpha: 0.0, ..g }, surface_w, fill: self.fill.get(), glass: self.glass.get() };
            let cached = self.cache.borrow().as_ref().is_some_and(|c| c.key == key);
            if !cached {
                self.cache.replace(Some(build_cache(key)));
            }
            let cache_ref = self.cache.borrow();
            let cache = cache_ref.as_ref().expect("cache");
            let path = cache.path.clone();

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

            snapshot.append_node(&cache.bg);

            for (child, a) in [(&self.idle, g.idle_alpha), (&self.expanded, g.expanded_alpha)] {
                if a > 0.01
                    && let Some(child) = child.borrow().as_ref() {
                        snapshot.push_opacity(a.clamp(0.0, 1.0) as f64);
                        obj.snapshot_child(child, snapshot);
                        snapshot.pop();
                    }
            }

            snapshot.pop(); // fill clip

            if let Some(edge) = &cache.edge {
                snapshot.append_node(edge);
            }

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

/// What the cached background depends on.
#[derive(Clone, Copy, PartialEq)]
pub struct BgKey {
    geom: Geom,
    surface_w: f32,
    fill: Fill,
    glass: Option<f32>,
}

pub struct BgCache {
    key: BgKey,
    path: gsk::Path,
    /// The fill inside the pill (colour, gradient, glass sheen).
    bg: gsk::RenderNode,
    /// The glass hairline around it.
    edge: Option<gsk::RenderNode>,
}

fn build_cache(key: BgKey) -> BgCache {
    let g = key.geom;
    let surface_w = key.surface_w;
    let path = pill_path(&g, surface_w);
    let (bx, by, bw, bh) = g.bounds(surface_w);
    let bounds = graphene::Rect::new(bx, by, bw, bh);
    let snapshot = gtk::Snapshot::new();
    // Glass: the closed notch stays solid black (it stands in for a
    // camera cut-out); open, it turns to smoked, blurred glass.
    let glass = key.glass.map(|a| (a, g.expanded_alpha.clamp(0.0, 1.0)));
    if let Some((a, open)) = glass {
        snapshot.push_opacity((1.0 - open * (1.0 - a)) as f64);
    }
    let black = match glass {
        Some((_, open)) => {
            let v = 0.085 * open;
            gdk::RGBA::new(v, v, v + 0.01 * open, 1.0)
        }
        None => gdk::RGBA::new(0.0, 0.0, 0.0, 1.0),
    };
    match key.fill {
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
        Fill::Tinted(c) => {
            let top = dim_to(c, 0.34);
            let bottom = gdk::RGBA::new(top.red() * 0.38, top.green() * 0.38, top.blue() * 0.38, 1.0);
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(bx, by),
                &graphene::Point::new(bx + bw * 0.8, by + bh),
                &[gsk::ColorStop::new(0.0, top), gsk::ColorStop::new(1.0, bottom)],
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
    if let Some((_, open)) = glass {
        snapshot.pop();
        // A soft sheen from the top, as light catches glass.
        if open > 0.01 {
            let sheen = graphene::Rect::new(bx, by, bw, bh.min(90.0));
            snapshot.append_linear_gradient(
                &sheen,
                &graphene::Point::new(bx, by),
                &graphene::Point::new(bx, by + sheen.height()),
                &[
                    gsk::ColorStop::new(0.0, gdk::RGBA::new(1.0, 1.0, 1.0, 0.07 * open)),
                    gsk::ColorStop::new(1.0, gdk::RGBA::new(1.0, 1.0, 1.0, 0.0)),
                ],
            );
        }
    }

    let bg = snapshot.to_node().unwrap_or_else(|| gsk::ColorNode::new(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.0), &bounds).upcast());
    let glass = key.glass.map(|a| (a, g.expanded_alpha.clamp(0.0, 1.0)));
    let snapshot = gtk::Snapshot::new();
    // Glass edge: a hairline that catches the light.
    if let Some((_, open)) = glass
        && open > 0.01
    {
        snapshot.push_stroke(&path, &gsk::Stroke::new(1.0));
        snapshot.append_linear_gradient(
            &bounds,
            &graphene::Point::new(bx, by),
            &graphene::Point::new(bx, by + bh),
            &[
                gsk::ColorStop::new(0.0, gdk::RGBA::new(1.0, 1.0, 1.0, 0.20 * open)),
                gsk::ColorStop::new(1.0, gdk::RGBA::new(1.0, 1.0, 1.0, 0.08 * open)),
            ],
        );
        snapshot.pop();
    }

    let edge = snapshot.to_node();
    BgCache { key, path, bg, edge }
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

    /// Glass look: `Some(opacity)` of the open fill; None for solid.
    pub fn set_glass(&self, glass: Option<f32>) {
        if self.imp().glass.replace(glass) != glass {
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

/// The region to blur behind glass, in surface pixels (None: none).
pub fn blur_pill(g: &Geom, surface_w: f32) -> Option<super::blur::Pill> {
    (g.expanded_alpha > 0.01 && g.alpha > 0.01 && g.w >= 1.0).then(|| {
        let max_r = (g.w / 2.0).min(g.h / 2.0);
        let tr = if g.shoulder > 0.0 { 0.0 } else { g.top_r.clamp(0.0, max_r) };
        let x0 = (surface_w - g.w) / 2.0;
        (x0.round() as i32, 0, g.w.round() as i32, g.h.round() as i32, g.bottom_r.clamp(0.0, max_r).round() as i32, tr.round() as i32)
    })
}
