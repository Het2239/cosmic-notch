//! The Music tab's seek bar: layered, softly moving waves up to the
//! playhead, a knob, and a thin line for what's left. Click or drag to seek.
//!
//! The waves aren't the song's real waveform (the notch doesn't decode the
//! audio): their outline is drawn from the song's title, so each song keeps
//! its own shape, and they sway while it plays and settle when paused.

use std::cell::{Cell, RefCell};
use std::f64::consts::TAU;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

/// Peaks across the whole width.
const PEAKS: usize = 28;
const HEIGHT: i32 = 30;
const KNOB: f64 = 6.5;

#[derive(Default)]
struct State {
    fraction: Cell<f64>,
    /// While dragging: where the knob is held.
    held: Cell<Option<f64>>,
    playing: Cell<bool>,
    /// 0 (flat, paused) … 1 (full, playing), eased.
    energy: Cell<f64>,
    phase: Cell<f64>,
    color: Cell<Option<gdk::RGBA>>,
    peaks: RefCell<Vec<f64>>,
    last_frame: Cell<Option<i64>>,
    drawn_slot: Cell<i64>,
    ticking: Cell<bool>,
}

#[derive(Clone)]
pub struct WaveSeek {
    pub root: SnapArea,
    st: Rc<State>,
}

impl WaveSeek {
    /// `on_seek(fraction)` when the user lets go of the bar.
    pub fn new(on_seek: impl Fn(f64) + 'static) -> Self {
        let root: SnapArea = glib::Object::new();
        root.imp().height.set(HEIGHT);
        root.set_hexpand(true);
        root.add_css_class("wave-seek");
        root.set_cursor_from_name(Some("pointer"));
        let st = Rc::new(State::default());
        st.peaks.replace(peaks_for(""));
        st.energy.set(0.6);

        let s = st.clone();
        root.imp().draw.replace(Some(Box::new(move |w, snap| draw(&s, w, snap))));

        let on_seek: Rc<dyn Fn(f64)> = Rc::new(on_seek);
        let drag = gtk::GestureDrag::new();
        let (s, w) = (st.clone(), root.clone());
        drag.connect_drag_begin(move |_, x, _| {
            if w.is_sensitive() {
                s.held.set(Some(frac_at(&w, x)));
                w.queue_draw();
            }
        });
        let (s, w) = (st.clone(), root.clone());
        drag.connect_drag_update(move |g, dx, _| {
            if let (Some((x, _)), Some(_)) = (g.start_point(), s.held.get()) {
                s.held.set(Some(frac_at(&w, x + dx)));
                w.queue_draw();
            }
        });
        let (s, w) = (st.clone(), root.clone());
        drag.connect_drag_end(move |_, _, _| {
            if let Some(f) = s.held.take() {
                s.fraction.set(f);
                on_seek(f);
                w.queue_draw();
            }
        });
        root.add_controller(drag);
        WaveSeek { root, st }
    }

    /// Where the song is (0–1). Ignored while the knob is held.
    pub fn set_fraction(&self, f: f64) {
        if self.st.held.get().is_none() {
            let f = f.clamp(0.0, 1.0);
            if (self.st.fraction.replace(f) - f).abs() > 1e-4 {
                self.root.queue_draw();
            }
        }
    }

    pub fn set_playing(&self, on: bool) {
        self.st.playing.set(on);
        self.start();
    }

    pub fn set_color(&self, c: Option<gdk::RGBA>) {
        self.st.color.set(c);
        self.root.queue_draw();
    }

    /// A new song: its own outline.
    pub fn set_song(&self, key: &str) {
        self.st.peaks.replace(peaks_for(key));
        self.root.queue_draw();
    }

    /// Animates while playing (and while settling after a pause).
    fn start(&self) {
        if self.st.ticking.replace(true) {
            return;
        }
        self.st.last_frame.set(None);
        let st = self.st.clone();
        self.root.add_tick_callback(move |w, clock| {
            let now = clock.frame_time();
            let dt = st.last_frame.replace(Some(now)).map_or(0.0, |t| (now - t) as f64 / 1e6).min(0.1);
            let target = if st.playing.get() { 1.0 } else { 0.55 };
            let e = st.energy.get() + (target - st.energy.get()) * (dt * 4.0).min(1.0);
            st.energy.set(e);
            if st.playing.get() {
                st.phase.set((st.phase.get() + dt * 1.8) % (TAU * 100.0));
            }
            // 30 frames a second, on the same slots as the level bars, so
            // the two share each repaint.
            let slot = now / super::bars::FRAME_US;
            if st.drawn_slot.replace(slot) != slot {
                w.queue_draw();
            }
            let settled = !st.playing.get() && (e - target).abs() < 0.005;
            if settled || !w.is_mapped() {
                st.ticking.set(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
}

fn frac_at(w: &SnapArea, x: f64) -> f64 {
    let width = f64::from(w.width()).max(1.0);
    ((x - KNOB) / (width - 2.0 * KNOB)).clamp(0.0, 1.0)
}

/// A song's outline: smooth-ish peak heights (0.25–1) from its name.
fn peaks_for(key: &str) -> Vec<f64> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    let mut next = || {
        h ^= h << 13;
        h ^= h >> 7;
        h ^= h << 17;
        (h % 1000) as f64 / 1000.0
    };
    let raw: Vec<f64> = (0..PEAKS).map(|_| 0.25 + 0.75 * next()).collect();
    // A light blur, so neighbours belong together like phrases in a song.
    (0..PEAKS)
        .map(|i| {
            let a = raw[i.saturating_sub(1)];
            let c = raw[(i + 1).min(PEAKS - 1)];
            (a + 2.0 * raw[i] + c) / 4.0
        })
        .collect()
}

/// Height (0–1) of the outline at `t` (0–1), between peaks.
fn outline(peaks: &[f64], t: f64) -> f64 {
    let x = t.clamp(0.0, 1.0) * (peaks.len() - 1) as f64;
    let i = x.floor() as usize;
    let j = (i + 1).min(peaks.len() - 1);
    let f = x - i as f64;
    let s = (1.0 - (f * std::f64::consts::PI).cos()) / 2.0; // smoothstep-ish
    peaks[i] * (1.0 - s) + peaks[j] * s
}

fn draw(st: &State, w: &SnapArea, snap: &gtk::Snapshot) {
    let (width, height) = (f64::from(w.width()), f64::from(w.height()));
    let bounds = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let c = st.color.get().unwrap_or_else(|| w.color());
    let rgba = |a: f64| gdk::RGBA::new(c.red(), c.green(), c.blue(), a as f32);
    let white = |a: f64| gdk::RGBA::new(1.0, 1.0, 1.0, a as f32);
    let enabled = w.is_sensitive();
    let base = height - KNOB - 1.0; // the line sits low; waves rise above it
    let x0 = KNOB;
    let x1 = width - KNOB;
    let frac = st.held.get().unwrap_or(st.fraction.get());
    let xp = x0 + (x1 - x0) * frac;
    let peaks = st.peaks.borrow();
    let energy = st.energy.get();
    let phase = st.phase.get();
    let amp = base - 2.0;
    let pt = |x: f64, y: f64| (x as f32, y as f32);
    let line = |a: f64, b: f64, color: gdk::RGBA| {
        let p = gsk::PathBuilder::new();
        let (ax, ay) = pt(a, base);
        let (bx, by) = pt(b, base);
        p.move_to(ax, ay);
        p.line_to(bx, by);
        snap.push_stroke(&p.to_path(), &gsk::Stroke::new(2.0));
        snap.append_color(&color, &bounds);
        snap.pop();
    };

    // The rest of the song: a thin line.
    line(xp, x1, white(if enabled { 0.22 } else { 0.1 }));

    if xp > x0 + 1.0 {
        // Three layers, each its own sway, back to front.
        for (layer, (alpha, speed, freq, scale)) in [(0.28, 0.7, 2.3, 1.0), (0.42, -1.1, 3.7, 0.78), (0.75, 1.6, 5.9, 0.55)].into_iter().enumerate() {
            let p = gsk::PathBuilder::new();
            let (sx, sy) = pt(x0, base);
            p.move_to(sx, sy);
            let steps = ((xp - x0) / 3.0).ceil().max(2.0) as usize;
            for k in 0..=steps {
                let x = x0 + (xp - x0) * k as f64 / steps as f64;
                let t = (x - x0) / (x1 - x0);
                let sway = 0.5 + 0.5 * (t * TAU * freq + phase * speed + layer as f64).sin();
                // Fades to nothing at the very start and at the playhead.
                let edge = ((x - x0) / 14.0).min((xp - x) / 10.0).clamp(0.0, 1.0);
                let h = amp * scale * outline(&peaks, t) * (0.35 + 0.65 * sway) * energy * edge;
                let (lx, ly) = pt(x, base - h);
                p.line_to(lx, ly);
            }
            let (ex, ey) = pt(xp, base);
            p.line_to(ex, ey);
            p.close();
            snap.push_fill(&p.to_path(), gsk::FillRule::Winding);
            snap.append_color(&rgba(alpha), &bounds);
            snap.pop();
        }
        // What's been played: a solid line.
        line(x0, xp, rgba(0.95));
    }

    // The knob.
    if enabled {
        let grow = if st.held.get().is_some() { 1.5 } else { 0.0 };
        let p = gsk::PathBuilder::new();
        p.add_circle(&graphene::Point::new(xp as f32, base as f32), (KNOB + grow) as f32);
        snap.push_fill(&p.to_path(), gsk::FillRule::Winding);
        snap.append_color(&white(1.0), &bounds);
        snap.pop();
    }
}

/// A widget drawn by a closure into GTK's render nodes (on the GPU), not
/// with Cairo: the waves redraw every frame while music plays.
mod imp {
    use super::*;

    type Draw = Box<dyn Fn(&super::SnapArea, &gtk::Snapshot)>;

    #[derive(Default)]
    pub struct SnapArea {
        pub draw: RefCell<Option<Draw>>,
        pub height: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SnapArea {
        const NAME: &'static str = "CosmicNotchSnapArea";
        type Type = super::SnapArea;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for SnapArea {}

    impl WidgetImpl for SnapArea {
        fn measure(&self, o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            let h = self.height.get();
            if o == gtk::Orientation::Vertical { (h, h, -1, -1) } else { (0, 0, -1, -1) }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(f) = self.draw.borrow().as_ref() {
                f(&self.obj(), snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct SnapArea(ObjectSubclass<imp::SnapArea>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_are_stable_and_bounded() {
        let a = peaks_for("Billie Eilish|What Was I Made For?");
        assert_eq!(a, peaks_for("Billie Eilish|What Was I Made For?"));
        assert_ne!(a, peaks_for("Lana Del Rey|Young and Beautiful"));
        assert!(a.iter().all(|p| (0.25..=1.0).contains(p)));
        for i in 0..=100 {
            let h = outline(&a, i as f64 / 100.0);
            assert!((0.25..=1.0).contains(&h));
        }
        assert!((outline(&a, 0.0) - a[0]).abs() < 1e-9);
    }
}
