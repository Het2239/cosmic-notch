//! `VSlider`: a tall rounded slider (control center brightness and volume).
//! A dim pill with a white fill rising from the bottom and an icon at the
//! bottom that turns dark once the fill covers it. Drag, tap or scroll to
//! change it. Drawn with GSK (rounded clip + colour nodes).

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

const W: i32 = 64;
/// Matches two rows of control center tiles (72 + 10 + 72).
const H: i32 = 154;
const RADIUS: f32 = 22.0;

type OnChange = Box<dyn Fn(f64)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct VSlider {
        pub icon: RefCell<Option<gtk::Image>>,
        pub value: Cell<f64>,
        pub on_change: RefCell<Option<OnChange>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for VSlider {
        const NAME: &'static str = "CosmicNotchVSlider";
        type Type = super::VSlider;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("vslider");
        }
    }

    impl ObjectImpl for VSlider {
        fn dispose(&self) {
            if let Some(i) = self.icon.take() {
                i.unparent();
            }
        }
    }

    impl WidgetImpl for VSlider {
        fn measure(&self, o: gtk::Orientation, _for: i32) -> (i32, i32, i32, i32) {
            let s = if o == gtk::Orientation::Horizontal { W } else { H };
            (s, s, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            if let Some(icon) = self.icon.borrow().as_ref() {
                let (_, nat, ..) = icon.measure(gtk::Orientation::Vertical, -1);
                let y = height - nat - 18;
                let t = gsk::Transform::new().translate(&graphene::Point::new(0.0, y as f32));
                icon.allocate(width, nat, -1, Some(t));
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            let rect = graphene::Rect::new(0.0, 0.0, w, h);
            let r = graphene::Size::new(RADIUS, RADIUS);
            snapshot.push_rounded_clip(&gsk::RoundedRect::new(rect, r, r, r, r));
            snapshot.append_color(&gdk::RGBA::new(1.0, 1.0, 1.0, 0.14), &rect);
            let fill_h = (h as f64 * self.value.get().clamp(0.0, 1.0)) as f32;
            snapshot.append_color(&gdk::RGBA::new(0.97, 0.97, 0.97, 1.0), &graphene::Rect::new(0.0, h - fill_h, w, fill_h));
            snapshot.pop();
            if let Some(icon) = self.icon.borrow().as_ref() {
                obj.snapshot_child(icon, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct VSlider(ObjectSubclass<imp::VSlider>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl VSlider {
    pub fn new(icon_name: &str, tooltip: &str) -> Self {
        let obj: Self = glib::Object::new();
        obj.set_tooltip_text(Some(tooltip));
        obj.set_cursor_from_name(Some("pointer"));
        let icon = gtk::Image::from_icon_name(icon_name);
        icon.set_pixel_size(20);
        icon.add_css_class("vslider-icon");
        icon.set_parent(&obj);
        obj.imp().icon.replace(Some(icon));

        // Press or drag: the value follows the pointer.
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(|g, _x, y| {
            if let Some(s) = g.widget().and_downcast::<VSlider>() {
                s.set_from_y(y);
            }
        });
        drag.connect_drag_update(|g, _dx, dy| {
            if let (Some(s), Some((_, y0))) = (g.widget().and_downcast::<VSlider>(), g.start_point()) {
                s.set_from_y(y0 + dy);
            }
        });
        obj.add_controller(drag);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.connect_scroll(|c, _dx, dy| {
            if let Some(s) = c.widget().and_downcast::<VSlider>() {
                s.user_set(s.value() - dy * 0.05);
            }
            glib::Propagation::Stop
        });
        obj.add_controller(scroll);
        obj
    }

    pub fn value(&self) -> f64 {
        self.imp().value.get()
    }

    /// Sets the value without calling `on_change` (state from the system).
    pub fn set_value(&self, v: f64) {
        let v = v.clamp(0.0, 1.0);
        if (self.imp().value.replace(v) - v).abs() > f64::EPSILON {
            self.update_icon();
            self.queue_draw();
        }
    }

    pub fn set_icon(&self, name: &str) {
        if let Some(i) = self.imp().icon.borrow().as_ref() {
            i.set_icon_name(Some(name));
        }
    }

    pub fn connect_changed(&self, f: impl Fn(f64) + 'static) {
        self.imp().on_change.replace(Some(Box::new(f)));
    }

    fn set_from_y(&self, y: f64) {
        let h = self.height().max(1) as f64;
        self.user_set(1.0 - y / h);
    }

    fn user_set(&self, v: f64) {
        let v = v.clamp(0.0, 1.0);
        self.set_value(v);
        if let Some(f) = self.imp().on_change.borrow().as_ref() {
            f(v);
        }
    }

    /// Dark icon on the white fill, light icon on the dim track.
    fn update_icon(&self) {
        let Some(icon) = self.imp().icon.borrow().clone() else { return };
        let covered = self.value() * H as f64 > 32.0;
        if covered {
            icon.add_css_class("covered");
        } else {
            icon.remove_css_class("covered");
        }
    }
}
