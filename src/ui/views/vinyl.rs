//! The cover as a turning record (plan.md 11.8): click the cover in the
//! Music tab and it becomes a vinyl disc with the album art as its label,
//! turning at 33⅓ rpm while the music plays and coasting to a stop when it
//! pauses. Drawn with GSK nodes (gradients, clips, a texture), so the GPU
//! does the work; only the rotation changes per frame.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

/// 33⅓ revolutions per minute, in degrees per second.
const SPEED: f32 = 360.0 * 100.0 / 3.0 / 60.0;
/// The label's share of the disc's diameter.
const LABEL: f32 = 0.58;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Vinyl {
        pub texture: RefCell<Option<gdk::Texture>>,
        pub tint: Cell<Option<gdk::RGBA>>,
        pub angle: Cell<f32>,
        /// Degrees per second now (eases toward SPEED or 0).
        pub speed: Cell<f32>,
        pub playing: Cell<bool>,
        pub ticking: Cell<bool>,
        pub last: Cell<Option<i64>>,
        pub drawn_slot: Cell<i64>,
        pub size: Cell<i32>,
        /// The disc drawn once, unrotated, at (side, scale); each frame
        /// only turns this texture.
        pub disc: RefCell<Option<((i32, i32), gdk::Texture)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Vinyl {
        const NAME: &'static str = "CosmicNotchVinyl";
        type Type = super::Vinyl;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Vinyl {}

    impl Vinyl {
        /// The disc without the shadow, sheen or spindle (those stay put).
        fn draw_disc(&self, snapshot: &gtk::Snapshot, c: graphene::Point, r: f32) {
            let square = |radius: f32| graphene::Rect::new(c.x() - radius, c.y() - radius, radius * 2.0, radius * 2.0);
            let circle = |radius: f32| gsk::RoundedRect::from_rect(square(radius), radius);

            // The disc: near-black, with fine grooves.
            snapshot.push_rounded_clip(&circle(r));
            snapshot.append_color(&gdk::RGBA::new(0.05, 0.05, 0.06, 1.0), &square(r));
            let groove = gdk::RGBA::new(1.0, 1.0, 1.0, 0.05);
            let gap = gdk::RGBA::new(0.0, 0.0, 0.0, 0.0);
            snapshot.append_repeating_radial_gradient(
                &square(r),
                &c,
                r,
                r,
                0.0,
                0.035,
                &[gsk::ColorStop::new(0.0, gap), gsk::ColorStop::new(0.5, groove), gsk::ColorStop::new(1.0, gap)],
            );
            // A darker run-out band just outside the label.
            let lr = r * LABEL;
            snapshot.push_rounded_clip(&circle(lr + r * 0.07));
            snapshot.append_color(&gdk::RGBA::new(0.03, 0.03, 0.035, 1.0), &square(lr + r * 0.07));
            snapshot.pop();

            // The label: the album art (or its colour), cut round.
            snapshot.push_rounded_clip(&circle(lr));
            match self.texture.borrow().as_ref() {
                Some(t) => snapshot.append_texture(t, &square(lr)),
                None => {
                    let tint = self.tint.get().unwrap_or(gdk::RGBA::new(0.35, 0.35, 0.4, 1.0));
                    snapshot.append_color(&tint, &square(lr));
                }
            }
            snapshot.pop();
            snapshot.pop(); // disc clip

        }

        /// The disc as a texture at the screen's scale, made when the size or
        /// artwork changes. Turning one texture is far cheaper than redrawing
        /// grooves and round clips under a rotation every frame.
        pub(super) fn disc_texture(&self, side: f32) -> Option<gdk::Texture> {
            let obj = self.obj();
            let scale = obj.scale_factor();
            let key = (side as i32, scale);
            if let Some((k, t)) = self.disc.borrow().as_ref()
                && *k == key
            {
                return Some(t.clone());
            }
            let renderer = obj.native()?.renderer()?;
            let r = side / 2.0;
            let snap = gtk::Snapshot::new();
            snap.scale(scale as f32, scale as f32);
            self.draw_disc(&snap, graphene::Point::new(r, r), r);
            let node = snap.to_node()?;
            let px = side * scale as f32;
            let texture = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, px, px)));
            self.disc.replace(Some((key, texture.clone())));
            Some(texture)
        }
    }

    impl WidgetImpl for Vinyl {
        fn measure(&self, _o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            let s = self.size.get();
            (s, s, -1, -1)
        }

        fn map(&self) {
            self.parent_map();
            self.obj().start();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let side = obj.width().min(obj.height()) as f32;
            if side <= 0.0 {
                return;
            }
            let r = side / 2.0;
            let c = graphene::Point::new(obj.width() as f32 / 2.0, obj.height() as f32 / 2.0);
            let square = |radius: f32| graphene::Rect::new(c.x() - radius, c.y() - radius, radius * 2.0, radius * 2.0);
            let circle = |radius: f32| gsk::RoundedRect::from_rect(square(radius), radius);

            // A soft shadow under the disc.
            snapshot.append_outset_shadow(&circle(r - 1.0), &gdk::RGBA::new(0.0, 0.0, 0.0, 0.45), 0.0, 3.0, 0.0, 8.0);

            match self.disc_texture(side) {
                Some(disc) => {
                    snapshot.save();
                    snapshot.translate(&c);
                    snapshot.rotate(self.angle.get());
                    snapshot.translate(&graphene::Point::new(-r, -r));
                    snapshot.append_texture(&disc, &graphene::Rect::new(0.0, 0.0, side, side));
                    snapshot.restore();
                }
                None => {
                    // Not on screen yet: draw it directly.
                    snapshot.save();
                    snapshot.translate(&c);
                    snapshot.rotate(self.angle.get());
                    snapshot.translate(&graphene::Point::new(-c.x(), -c.y()));
                    self.draw_disc(snapshot, c, r);
                    snapshot.restore();
                }
            }

            // Light that stays put while the disc turns under it.
            snapshot.push_rounded_clip(&circle(r));
            let shine = gdk::RGBA::new(1.0, 1.0, 1.0, 0.10);
            let none = gdk::RGBA::new(1.0, 1.0, 1.0, 0.0);
            snapshot.append_conic_gradient(
                &square(r),
                &c,
                30.0,
                &[
                    gsk::ColorStop::new(0.0, none),
                    gsk::ColorStop::new(0.08, shine),
                    gsk::ColorStop::new(0.18, none),
                    gsk::ColorStop::new(0.5, none),
                    gsk::ColorStop::new(0.58, shine),
                    gsk::ColorStop::new(0.68, none),
                    gsk::ColorStop::new(1.0, none),
                ],
            );
            snapshot.pop();

            // The spindle hole.
            snapshot.push_rounded_clip(&circle(r * 0.045));
            snapshot.append_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.85), &square(r * 0.045));
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct Vinyl(ObjectSubclass<imp::Vinyl>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Vinyl {
    pub fn new(size: i32) -> Self {
        let v: Vinyl = glib::Object::new();
        v.imp().size.set(size);
        v
    }

    pub fn set_art(&self, texture: Option<&gdk::Texture>, tint: Option<gdk::RGBA>) {
        self.imp().texture.replace(texture.cloned());
        self.imp().tint.set(tint);
        self.imp().disc.replace(None); // a new label
        self.queue_draw();
    }

    pub fn set_playing(&self, on: bool) {
        self.imp().playing.set(on);
        self.start();
    }

    /// Turns while playing (and while coasting to a stop), when on screen.
    fn start(&self) {
        let imp = self.imp();
        let moving = imp.playing.get() || imp.speed.get() > 0.5;
        if !moving || !self.is_mapped() || imp.ticking.replace(true) {
            return;
        }
        imp.last.set(None);
        self.add_tick_callback(|v, clock| {
            let imp = v.imp();
            let now = clock.frame_time();
            let dt = imp.last.replace(Some(now)).map_or(0.0, |t| (now - t) as f32 / 1e6).min(0.1);
            // Spins up in about half a second; coasts down a little slower.
            let target = if imp.playing.get() { SPEED } else { 0.0 };
            let rate = if imp.playing.get() { 5.0 } else { 2.5 };
            let speed = imp.speed.get() + (target - imp.speed.get()) * (dt * rate).min(1.0);
            imp.speed.set(speed);
            imp.angle.set((imp.angle.get() + speed * dt) % 360.0);
            // 30 frames a second, on the slots the wave and bars use: each
            // repaint of the notch costs the same whatever moved, so the
            // three share them.
            let slot = now / super::bars::FRAME_US;
            if imp.drawn_slot.replace(slot) != slot {
                v.queue_draw();
            }
            if (!imp.playing.get() && speed < 0.5) || !v.is_mapped() {
                if !imp.playing.get() {
                    imp.speed.set(0.0);
                }
                imp.ticking.set(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
}
