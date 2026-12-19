//! The little "waveform" in the closed notch while media plays: four bars
//! drawn with GSK (GPU). They animate only while playing, at ~30 fps;
//! paused, they sit still and use no CPU (plan.md 4.2: real audio levels
//! are a stretch goal).

use std::cell::Cell;

use gtk::prelude::*;

/// Animation frame length (30 fps); the wave seek bar uses the same slots.
pub const FRAME_US: i64 = 33_333;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

const BARS: usize = 4;
const BAR_W: f32 = 3.0;
const GAP: f32 = 2.5;
const SIZE: (i32, i32) = (20, 16);

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Bars {
        pub playing: Cell<bool>,
        pub color: Cell<Option<gdk::RGBA>>,
        pub tick: Cell<Option<gtk::TickCallbackId>>,
        pub t: Cell<f64>,
        pub last_draw: Cell<i64>,
    }

    // `TickCallbackId` isn't Copy; Cell<Option<_>> works with take/replace.

    #[glib::object_subclass]
    impl ObjectSubclass for Bars {
        const NAME: &'static str = "CosmicNotchBars";
        type Type = super::Bars;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Bars {
        fn dispose(&self) {
            if let Some(id) = self.tick.take() {
                id.remove();
            }
        }
    }

    impl WidgetImpl for Bars {
        fn measure(&self, o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            let v = if o == gtk::Orientation::Horizontal { SIZE.0 } else { SIZE.1 };
            (v, v, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let color = self.color.get().unwrap_or(gdk::RGBA::new(1.0, 1.0, 1.0, 0.9));
            let total = BARS as f32 * BAR_W + (BARS - 1) as f32 * GAP;
            let x0 = (w - total) / 2.0;
            let t = self.t.get();
            for i in 0..BARS {
                let level = if self.playing.get() {
                    // Two sines per bar at different speeds look less mechanical.
                    let a = (t * (5.1 + i as f64 * 1.7) + i as f64 * 1.3).sin().abs();
                    let b = (t * (2.3 + i as f64 * 0.9) + i as f64 * 0.7).sin().abs();
                    0.25 + 0.75 * (0.6 * a + 0.4 * b)
                } else {
                    0.25
                } as f32;
                let bh = (h * level).max(BAR_W);
                let rect = graphene::Rect::new(x0 + i as f32 * (BAR_W + GAP), (h - bh) / 2.0, BAR_W, bh);
                let r = graphene::Size::new(BAR_W / 2.0, BAR_W / 2.0);
                let rounded = gsk::RoundedRect::new(rect, r, r, r, r);
                snapshot.push_rounded_clip(&rounded);
                snapshot.append_color(&color, &rect);
                snapshot.pop();
            }
        }
    }
}

glib::wrapper! {
    pub struct Bars(ObjectSubclass<imp::Bars>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Bars {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn set_color(&self, c: Option<gdk::RGBA>) {
        self.imp().color.set(c);
        self.queue_draw();
    }

    pub fn set_playing(&self, playing: bool) {
        let imp = self.imp();
        if imp.playing.replace(playing) == playing {
            return;
        }
        if let Some(id) = imp.tick.take() {
            id.remove();
        }
        if playing {
            let id = self.add_tick_callback(|bars, clock| {
                let imp = bars.imp();
                let now = clock.frame_time();
                // Whole 30 fps slots of the frame clock, shared with the wave.
                let slot = now / FRAME_US;
                if imp.last_draw.replace(slot) != slot {
                    imp.t.set(now as f64 / 1e6);
                    bars.queue_draw();
                }
                glib::ControlFlow::Continue
            });
            imp.tick.set(Some(id));
        }
        self.queue_draw();
    }
}
