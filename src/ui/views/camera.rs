//! The Control tab's camera page: a live mirror and a shutter button
//! (plan.md 11.10). The camera runs only while this page shows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::camera::{self, Update, H, W};

pub struct CameraPage {
    pub root: gtk::Box,
    pub back: gtk::Button,
    picture: gtk::Picture,
    placeholder: gtk::Label,
    status: gtk::Label,
    shutter: gtk::Button,
    preview: RefCell<Option<camera::Preview>>,
    /// Bumped on every start and stop, so a stale stream's frames are ignored.
    generation: Cell<u64>,
    /// The page shows (a photo in progress restarts the preview after).
    wanted: Cell<bool>,
    shooting: Cell<bool>,
    /// Another app using the camera, from the privacy watcher.
    in_use_by: RefCell<Option<String>>,
}

impl CameraPage {
    pub fn new(back: gtk::Button) -> Rc<Self> {
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Cover);
        picture.set_size_request(W * 2 / 3, H * 2 / 3);
        picture.set_can_shrink(true);
        let placeholder = gtk::Label::new(Some("Starting the camera…"));
        placeholder.add_css_class("cc-tile-sub");
        let frame = gtk::Overlay::new();
        frame.add_css_class("cc-mirror");
        frame.set_overflow(gtk::Overflow::Hidden);
        frame.set_valign(gtk::Align::Center);
        frame.set_child(Some(&picture));
        frame.add_overlay(&placeholder);

        let title = gtk::Label::new(Some("Camera"));
        title.add_css_class("cc-tile-title");
        title.set_xalign(0.0);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        head.append(&back);
        head.append(&title);
        let status = gtk::Label::new(Some("Mirror · only you see this"));
        status.add_css_class("cc-tile-sub");
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.set_max_width_chars(22);
        status.set_vexpand(true);
        status.set_valign(gtk::Align::Start);

        let shutter = gtk::Button::new();
        shutter.add_css_class("cc-shutter");
        shutter.set_tooltip_text(Some("Take a photo (saved to Pictures/Camera)"));
        shutter.set_focus_on_click(false);
        shutter.set_child(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0))); // the inner disc
        let photos = gtk::Button::with_label("Photos");
        photos.add_css_class("notch-link");
        photos.set_tooltip_text(Some("Open Pictures/Camera"));
        photos.set_valign(gtk::Align::Center);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        row.append(&shutter);
        row.append(&photos);

        let side = gtk::Box::new(gtk::Orientation::Vertical, 6);
        side.set_hexpand(true);
        side.append(&head);
        side.append(&status);
        side.append(&row);

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        root.append(&frame);
        root.append(&side);

        let page = Rc::new(CameraPage {
            root,
            back,
            picture,
            placeholder,
            status,
            shutter,
            preview: RefCell::new(None),
            generation: Cell::new(0),
            wanted: Cell::new(false),
            shooting: Cell::new(false),
            in_use_by: RefCell::new(None),
        });
        let weak = Rc::downgrade(&page);
        page.shutter.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.take_photo();
            }
        });
        photos.connect_clicked(|_| {
            let dir = glib::user_special_dir(glib::UserDirectory::Pictures)
                .unwrap_or_else(|| glib::home_dir().join("Pictures"))
                .join("Camera");
            let _ = std::fs::create_dir_all(&dir);
            crate::ui::launch(&["xdg-open", &dir.to_string_lossy()]);
        });
        page
    }

    /// The page shows: turn the camera on.
    pub fn start(self: &Rc<Self>) {
        self.wanted.set(true);
        if self.preview.borrow().is_some() || self.shooting.get() {
            return;
        }
        if let Some(app) = self.in_use_by.borrow().clone() {
            self.show_problem(&format!("{app} is using the camera"));
            return;
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.placeholder.set_label("Starting the camera…");
        self.placeholder.set_visible(true);
        self.shutter.set_sensitive(true);
        match camera::start() {
            Err(e) => self.show_problem(&e),
            Ok((preview, rx)) => {
                self.preview.replace(Some(preview));
                self.status.set_label("Mirror · only you see this");
                let weak = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    while let Ok(u) = rx.recv().await {
                        let Some(p) = weak.upgrade() else { return };
                        if p.generation.get() != generation {
                            return; // stopped since
                        }
                        match u {
                            Update::Frame(bytes) => {
                                let tex = gdk::MemoryTexture::new(W, H, gdk::MemoryFormat::R8g8b8x8, &bytes, (W * 4) as usize);
                                p.picture.set_paintable(Some(&tex));
                                p.placeholder.set_visible(false);
                            }
                            Update::Stopped(err) => {
                                p.preview.replace(None);
                                p.show_problem(&err.unwrap_or_else(|| "The camera stopped".into()));
                                return;
                            }
                        }
                    }
                });
            }
        }
    }

    /// The page went away (or the notch closed): camera off.
    pub fn stop(&self) {
        self.wanted.set(false);
        self.halt();
        self.picture.set_paintable(None::<&gdk::Paintable>);
    }

    fn halt(&self) {
        self.generation.set(self.generation.get() + 1);
        self.preview.replace(None); // kills the pipeline
    }

    /// Another app has the camera (None: free again).
    pub fn set_in_use_by(self: &Rc<Self>, app: Option<String>) {
        let was = self.in_use_by.replace(app.clone());
        if was == app {
            return;
        }
        if app.is_none() && self.wanted.get() && self.preview.borrow().is_none() {
            self.start(); // free now: try again
        }
    }

    fn show_problem(&self, text: &str) {
        self.picture.set_paintable(None::<&gdk::Paintable>);
        self.placeholder.set_label(text);
        self.placeholder.set_visible(true);
        self.shutter.set_sensitive(false);
        self.status.set_label("The mirror comes back when the camera is free.");
    }

    fn take_photo(self: &Rc<Self>) {
        if self.shooting.replace(true) {
            return;
        }
        // The preview holds the camera; the photo needs it at full size.
        self.halt();
        self.shutter.set_sensitive(false);
        self.status.set_label("Hold still…");
        self.root.add_css_class("flash");
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gtk::gio::spawn_blocking(camera::photo).await.unwrap_or_else(|_| Err("The photo failed".into()));
            let Some(p) = weak.upgrade() else { return };
            p.shooting.set(false);
            p.root.remove_css_class("flash");
            let text = match &result {
                Ok(path) => format!("Saved {}", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
                Err(e) => e.clone(),
            };
            if p.wanted.get() {
                p.start();
            }
            p.status.set_label(&text);
        });
    }
}
