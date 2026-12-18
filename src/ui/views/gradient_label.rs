//! `GradientLabel`: a label painted with the AI gradient (blue → purple →
//! pink) instead of a flat colour. The text is used as an alpha mask over a
//! GPU gradient, so it stays sharp at any size.

use std::cell::RefCell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

use crate::ui::shape::{AI_BLUE, AI_PINK, AI_PURPLE};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct GradientLabel {
        pub label: RefCell<Option<gtk::Label>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GradientLabel {
        const NAME: &'static str = "CosmicNotchGradientLabel";
        type Type = super::GradientLabel;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for GradientLabel {
        fn dispose(&self) {
            if let Some(l) = self.label.take() {
                l.unparent();
            }
        }
    }

    impl WidgetImpl for GradientLabel {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let Some(label) = self.label.borrow().clone() else { return };
            let (w, h) = (obj.width() as f32, obj.height() as f32);
            if w < 1.0 || h < 1.0 {
                return;
            }
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);
            let c = |(r, g, b): (f32, f32, f32)| gtk::gdk::RGBA::new(r, g, b, 1.0);
            // First the mask (the text), then what shows through it.
            snapshot.push_mask(gsk::MaskMode::Alpha);
            obj.snapshot_child(&label, snapshot);
            snapshot.pop();
            snapshot.append_linear_gradient(
                &bounds,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(w, h * 0.5),
                &[
                    gsk::ColorStop::new(0.0, c(AI_BLUE)),
                    gsk::ColorStop::new(0.5, c(AI_PURPLE)),
                    gsk::ColorStop::new(1.0, c(AI_PINK)),
                ],
            );
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct GradientLabel(ObjectSubclass<imp::GradientLabel>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl GradientLabel {
    pub fn new(text: &str) -> Self {
        let obj: Self = glib::Object::new();
        let label = gtk::Label::new(Some(text));
        label.set_parent(&obj);
        obj.imp().label.replace(Some(label));
        obj
    }

    /// The inner label, for CSS classes, wrapping and alignment.
    pub fn label(&self) -> gtk::Label {
        self.imp().label.borrow().clone().expect("label")
    }
}
