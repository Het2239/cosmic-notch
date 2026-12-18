//! `VoiceOrb`: the voice indicator (plan.md 2.2). A ball in the AI colours
//! that turns slowly, breathes while connecting, and swells with your voice
//! while listening and with the AI's while it speaks. Drawn with GSK nodes
//! (path fill, conic gradient, blur), so the GPU does the work; it only
//! animates while a session runs.

use std::cell::{Cell, RefCell};
use std::sync::Arc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use crate::audio::Levels;
use crate::gemini::live::State;
use crate::ui::shape::ai_stops;

mod imp {
    use super::*;

    pub struct VoiceOrb {
        pub size: Cell<i32>,
        pub levels: RefCell<Option<Arc<Levels>>>,
        pub state: Cell<Option<State>>,
        /// Smoothed loudness 0..1, rotation (degrees), time (s).
        pub level: Cell<f32>,
        pub phase: Cell<f32>,
        pub time: Cell<f32>,
        pub ticking: Cell<Option<gtk::TickCallbackId>>,
    }

    impl Default for VoiceOrb {
        fn default() -> Self {
            Self {
                size: Cell::new(40),
                levels: RefCell::new(None),
                state: Cell::new(None),
                level: Cell::new(0.0),
                phase: Cell::new(0.0),
                time: Cell::new(0.0),
                ticking: Cell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for VoiceOrb {
        const NAME: &'static str = "CosmicNotchVoiceOrb";
        type Type = super::VoiceOrb;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for VoiceOrb {}

    impl WidgetImpl for VoiceOrb {
        fn measure(&self, _o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            let s = self.size.get();
            (s, s, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let c = graphene::Point::new(w / 2.0, h / 2.0);
            let base = w.min(h) * 0.30;
            let active = self.state.get().is_some();
            let lvl = self.level.get();
            let breathe = if self.state.get() == Some(State::Connecting) {
                0.08 * (self.time.get() * 4.0).sin()
            } else {
                0.0
            };
            let r = base * (1.0 + 0.45 * lvl + breathe);
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            let alpha = if active { 1.0 } else { 0.55 };

            // Soft halo behind, bigger when loud.
            let halo = circle(&c, r * (1.15 + 0.35 * lvl));
            snapshot.push_opacity((0.35 + 0.45 * lvl) as f64 * alpha as f64);
            snapshot.push_blur(6.0 + 6.0 * lvl as f64);
            snapshot.push_fill(&halo, gsk::FillRule::Winding);
            snapshot.append_conic_gradient(&bounds, &c, self.phase.get(), &ai_stops(1.0));
            snapshot.pop();
            snapshot.pop();
            snapshot.pop();

            // The ball, with a light sheen at the top left.
            let ball = circle(&c, r);
            snapshot.push_fill(&ball, gsk::FillRule::Winding);
            snapshot.append_conic_gradient(&bounds, &c, self.phase.get(), &ai_stops(alpha));
            let sheen = graphene::Point::new(c.x() - r * 0.35, c.y() - r * 0.4);
            snapshot.append_radial_gradient(
                &bounds,
                &sheen,
                r,
                r,
                0.0,
                1.0,
                &[
                    gsk::ColorStop::new(0.0, gdk::RGBA::new(1.0, 1.0, 1.0, 0.45 * alpha)),
                    gsk::ColorStop::new(1.0, gdk::RGBA::new(1.0, 1.0, 1.0, 0.0)),
                ],
            );
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct VoiceOrb(ObjectSubclass<imp::VoiceOrb>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl VoiceOrb {
    pub fn new(size: i32) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().size.set(size);
        obj
    }

    pub fn set_levels(&self, levels: Option<Arc<Levels>>) {
        self.imp().levels.replace(levels);
    }

    /// `None` when no session runs: the orb rests, dimmed.
    pub fn set_state(&self, state: Option<State>) {
        let imp = self.imp();
        imp.state.set(state);
        if state.is_some() {
            self.start();
        } else {
            if let Some(id) = imp.ticking.take() {
                id.remove();
            }
            imp.level.set(0.0);
            self.queue_draw();
        }
    }

    fn start(&self) {
        let imp = self.imp();
        if let Some(id) = imp.ticking.take() {
            imp.ticking.set(Some(id));
            return;
        }
        let last = Cell::new(None::<i64>);
        let id = self.add_tick_callback(move |orb, clock| {
            let now = clock.frame_time();
            let dt = last.replace(Some(now)).map_or(1.0 / 60.0, |t| (now - t) as f32 / 1e6).min(0.1);
            orb.step(dt);
            glib::ControlFlow::Continue
        });
        imp.ticking.set(Some(id));
    }

    fn step(&self, dt: f32) {
        let imp = self.imp();
        let state = imp.state.get();
        let raw = match (state, imp.levels.borrow().as_ref()) {
            (Some(State::Speaking), Some(l)) => l.out(),
            (Some(State::Listening), Some(l)) => l.mic(),
            _ => 0.0,
        };
        // Quick to rise, slower to fall, like a VU meter.
        let cur = imp.level.get();
        let k = if raw > cur { 18.0 } else { 6.0 };
        imp.level.set(cur + (raw - cur) * (k * dt).min(1.0));
        let speed = match state {
            Some(State::Speaking) => 160.0,
            Some(State::Listening) => 70.0 + 120.0 * imp.level.get(),
            _ => 90.0,
        };
        imp.phase.set((imp.phase.get() + speed * dt) % 360.0);
        imp.time.set(imp.time.get() + dt);
        self.queue_draw();
    }
}

fn circle(c: &graphene::Point, r: f32) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    b.add_circle(c, r.max(0.5));
    b.to_path()
}
