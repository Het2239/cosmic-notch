//! The Shelf tab (plan.md 11.3): files dropped on the notch, to drag out
//! again later, and the clipboard history (kept in memory only).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use tokio::sync::mpsc::UnboundedSender;

use crate::localsend::Item;
use crate::system::clipboard::{Command, Content};
use super::phone::PhonePanel;

/// Clipboard items kept, not counting pinned ones.
const MAX_CLIPS: usize = 50;
/// Images are big: fewer of them.
const MAX_IMAGES: usize = 10;
const MAX_LIST_H: i32 = 260;

/// Sends files to Google Drive.
type Uploader = Box<dyn Fn(Vec<PathBuf>)>;

struct Clip {
    content: Content,
    time: i64,
    pinned: bool,
    /// Images, decoded once.
    texture: Option<gdk::Texture>,
}

pub struct ShelfView {
    pub root: gtk::Box,
    clip_cmd: UnboundedSender<Command>,
    /// Nearby devices and transfers.
    pub phone: Rc<PhonePanel>,
    on_resize: Rc<dyn Fn()>,
    /// An item was copied back onto the clipboard.
    on_copied: Box<dyn Fn()>,
    military: Cell<bool>,

    files: RefCell<Vec<PathBuf>>,
    file_box: gtk::Box,
    file_list: gtk::Box,
    drop_hint: gtk::Label,
    /// A file is being dragged out of the shelf.
    dragging: Cell<bool>,

    clips: RefCell<Vec<Clip>>,
    clip_list: gtk::Box,
    search: gtk::Entry,
    /// Itself, for the rows' handlers.
    me: RefCell<std::rc::Weak<ShelfView>>,
    /// Uploads files to Google Drive.
    on_drive: RefCell<Option<Uploader>>,
    /// `[google] drive`: shows the upload button on files.
    drive_on: Cell<bool>,
}

impl ShelfView {
    pub fn new(clip_cmd: UnboundedSender<Command>, on_resize: impl Fn() + 'static, on_copied: impl Fn() + 'static) -> Rc<Self> {
        let on_resize: Rc<dyn Fn()> = Rc::new(on_resize);
        let phone = PhonePanel::new(on_resize.clone());
        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.append(&phone.card);
        let columns = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        root.append(&columns);

        // ---- left: the shelf ----
        let left = gtk::Box::new(gtk::Orientation::Vertical, 6);
        left.set_hexpand(true);
        left.set_size_request(300, -1);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let h = heading("Shelf");
        h.set_hexpand(true);
        let clear_files = link("Clear");
        head.append(&h);
        head.append(&clear_files);
        left.append(&head);
        let file_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        file_box.add_css_class("shelf-drop");
        file_box.set_vexpand(true);
        let drop_hint = gtk::Label::new(Some("Drop files on the notch to keep them here.\nDrag them out into any app."));
        drop_hint.add_css_class("notch-placeholder");
        drop_hint.set_justify(gtk::Justification::Center);
        drop_hint.set_wrap(true);
        drop_hint.set_vexpand(true);
        drop_hint.set_valign(gtk::Align::Center);
        drop_hint.set_margin_top(28);
        drop_hint.set_margin_bottom(28);
        let file_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        file_box.append(&drop_hint);
        file_box.append(&file_list);
        left.append(&scrolled(&file_box));
        left.append(&phone.root);

        // ---- right: the clipboard ----
        let right = gtk::Box::new(gtk::Orientation::Vertical, 6);
        right.set_size_request(300, -1);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let h = heading("Clipboard");
        h.set_hexpand(true);
        let clear_clips = link("Clear");
        clear_clips.set_tooltip_text(Some("Forget everything but pinned items"));
        head.append(&h);
        head.append(&clear_clips);
        right.append(&head);
        let search = gtk::Entry::new();
        search.add_css_class("notch-entry");
        search.set_placeholder_text(Some("Search · Enter copies the first"));
        search.set_width_chars(12);
        search.set_primary_icon_name(Some("system-search-symbolic"));
        right.append(&search);
        let clip_list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        right.append(&scrolled(&clip_list));

        columns.append(&left);
        columns.append(&right);

        let v = Rc::new(Self {
            root,
            clip_cmd,
            phone,
            on_resize,
            on_copied: Box::new(on_copied),
            military: Cell::new(true),
            files: RefCell::new(crate::shelf::load()),
            file_box,
            file_list,
            drop_hint,
            dragging: Cell::new(false),
            clips: RefCell::default(),
            clip_list,
            search,
            me: RefCell::default(),
            on_drive: RefCell::new(None),
            drive_on: Cell::new(false),
        });
        v.me.replace(Rc::downgrade(&v));

        let weak = Rc::downgrade(&v);
        clear_files.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.files.borrow_mut().clear();
                v.files_changed();
            }
        });
        let weak = Rc::downgrade(&v);
        clear_clips.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.clips.borrow_mut().retain(|c| c.pinned);
                v.render_clips();
            }
        });
        let weak = Rc::downgrade(&v);
        v.search.connect_changed(move |_| {
            if let Some(v) = weak.upgrade() {
                v.render_clips();
            }
        });
        let weak = Rc::downgrade(&v);
        v.search.connect_activate(move |_| {
            let Some(v) = weak.upgrade() else { return };
            let first = v.visible().first().map(|&i| v.clips.borrow()[i].content.clone());
            if let Some(c) = first {
                v.copy(c);
            }
        });
        v.render_files();
        v.render_clips();
        v
    }

    /// The search field has the keyboard.
    pub fn is_typing(&self) -> bool {
        self.search.has_focus()
    }

    /// A file is being dragged out: the notch must stay open.
    pub fn is_dragging(&self) -> bool {
        self.dragging.get() || self.phone.is_dragging()
    }

    pub fn focus_search(&self) {
        self.search.grab_focus();
    }

    pub fn set_military_time(&self, mil: bool) {
        if self.military.replace(mil) != mil {
            self.render_clips();
        }
    }

    /// Files are being dragged over the notch.
    pub fn set_drop_hover(&self, on: bool) {
        if on {
            self.file_box.add_css_class("hover");
        } else {
            self.file_box.remove_css_class("hover");
        }
    }

    pub fn add_files(&self, paths: Vec<PathBuf>) {
        crate::shelf::add(&mut self.files.borrow_mut(), paths);
        self.files_changed();
    }

    fn files_changed(&self) {
        crate::shelf::save(&self.files.borrow());
        self.render_files();
    }

    /// A new clipboard selection. A repeat moves to the top.
    pub fn push_clip(&self, content: Content) {
        if let Content::Text(t) = &content
            && t.trim().is_empty()
        {
            return;
        }
        let mut clips = self.clips.borrow_mut();
        let pinned = match clips.iter().position(|c| c.content == content) {
            Some(i) => clips.remove(i).pinned,
            None => false,
        };
        let texture = match &content {
            Content::Png(b) => gdk::Texture::from_bytes(&glib::Bytes::from(b.as_slice())).ok(),
            Content::Text(_) => None,
        };
        if matches!(content, Content::Png(_)) && texture.is_none() {
            return; // not an image we can show
        }
        clips.insert(0, Clip { content, time: crate::schedule::now(), pinned, texture });
        // Drop the oldest unpinned items over the limits.
        let (mut kept, mut images) = (0, 0);
        clips.retain(|c| {
            if c.pinned {
                return true;
            }
            kept += 1;
            if c.texture.is_some() {
                images += 1;
            }
            kept <= MAX_CLIPS && (c.texture.is_none() || images <= MAX_IMAGES)
        });
        drop(clips);
        self.render_clips();
    }

    /// Debug aid: pins the newest item.
    pub fn toggle_pin_first(&self) {
        if let Some(c) = self.clips.borrow_mut().first_mut() {
            c.pinned = !c.pinned;
        }
        self.render_clips();
    }

    /// Recent copied text, newest first (for the AI).
    pub fn recent_texts(&self, n: usize) -> Vec<String> {
        self.clips
            .borrow()
            .iter()
            .filter_map(|c| match &c.content {
                Content::Text(t) => Some(t.clone()),
                Content::Png(_) => None,
            })
            .take(n)
            .collect()
    }

    pub fn set_on_drive(&self, f: impl Fn(Vec<PathBuf>) + 'static) {
        self.on_drive.replace(Some(Box::new(f)));
    }

    pub fn set_drive_enabled(&self, on: bool) {
        if self.drive_on.replace(on) != on {
            self.render_files();
        }
    }

    /// Puts text on the clipboard (it then shows up in the history).
    pub fn copy_text(&self, text: &str) {
        let _ = self.clip_cmd.send(Command::Set(Content::Text(text.to_owned())));
    }

    fn weak(&self) -> std::rc::Weak<ShelfView> {
        self.me.borrow().clone()
    }

    fn copy(&self, c: Content) {
        let _ = self.clip_cmd.send(Command::Set(c));
        self.search.set_text("");
        (self.on_copied)();
    }

    // ---- files -------------------------------------------------------------

    fn render_files(&self) {
        while let Some(c) = self.file_list.first_child() {
            self.file_list.remove(&c);
        }
        let files = self.files.borrow().clone();
        self.drop_hint.set_visible(files.is_empty());
        for p in files {
            self.file_list.append(&self.file_row(p));
        }
        (self.on_resize)();
    }

    fn file_row(&self, p: PathBuf) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("gc-row");
        row.add_css_class("shelf-row");
        let file = gio::File::for_path(&p);

        let icon = gtk::Image::new();
        icon.set_pixel_size(32);
        match thumbnail(&p) {
            Some(t) => {
                icon.set_paintable(Some(&t));
                icon.add_css_class("shelf-thumb");
            }
            None => icon.set_from_gicon(&file_icon(&p)),
        }
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let name = gtk::Label::new(Some(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())));
        name.add_css_class("gc-subject");
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_max_width_chars(1);
        name.set_hexpand(true);
        let folder = p.parent().map(home_short).unwrap_or_default();
        let sub = gtk::Label::new(Some(&format!("{} · {folder}", crate::shelf::size_text(&p))));
        sub.add_css_class("gc-sub");
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        sub.set_max_width_chars(1);
        text.append(&name);
        text.append(&sub);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        actions.add_css_class("shelf-actions");
        let send = small_button("phone-symbolic", "Send to phone");
        let drive = small_button("folder-remote-symbolic", "Upload to Google Drive");
        let show = small_button("folder-open-symbolic", "Show in folder");
        let copy = small_button("edit-copy-symbolic", "Copy path");
        let remove = small_button("window-close-symbolic", "Remove from shelf");
        actions.append(&send);
        actions.append(&drive);
        actions.append(&show);
        actions.append(&copy);
        actions.append(&remove);

        row.append(&icon);
        row.append(&text);
        row.append(&actions);
        row.set_tooltip_text(Some(&format!("{}\nClick to open, or drag it into an app", p.display())));

        // Click opens; dragging hands the file to another app.
        let click = gtk::GestureClick::new();
        let f = file.clone();
        click.connect_released(move |g, n, _, _| {
            if n == 1 {
                g.set_state(gtk::EventSequenceState::Claimed);
                gtk::FileLauncher::new(Some(&f)).launch(gtk::Window::NONE, gio::Cancellable::NONE, |r| {
                    if let Err(e) = r {
                        eprintln!("[cosmic-notch] open: {e}");
                    }
                });
            }
        });
        row.add_controller(click);

        let drag = gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::COPY);
        let files = gdk::FileList::from_array(std::slice::from_ref(&file));
        drag.set_content(Some(&gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_value(&files.to_value()),
            gdk::ContentProvider::for_value(&p.display().to_string().to_value()),
        ])));
        let ic = icon.clone();
        let weak = self.weak();
        drag.connect_drag_begin(move |src, _| {
            if let Some(v) = weak.upgrade() {
                v.dragging.set(true); // keeps the notch open
            }
            src.set_icon(Some(&gtk::WidgetPaintable::new(Some(&ic))), 16, 16);
        });
        let weak = self.weak();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(v) = weak.upgrade() {
                v.dragging.set(false);
            }
        });
        row.add_controller(drag);

        let (weak, p2) = (self.weak(), p.clone());
        send.connect_clicked(move |b| {
            if let Some(v) = weak.upgrade() {
                v.phone.send(vec![Item::File(p2.clone())], b);
            }
        });
        let (weak, p3) = (self.weak(), p.clone());
        drive.set_visible(self.drive_on.get() && !p.is_dir());
        drive.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade()
                && let Some(f) = v.on_drive.borrow().as_ref()
            {
                f(vec![p3.clone()]);
            }
        });
        let f = file.clone();
        show.connect_clicked(move |_| {
            gtk::FileLauncher::new(Some(&f)).open_containing_folder(gtk::Window::NONE, gio::Cancellable::NONE, |r| {
                if let Err(e) = r {
                    eprintln!("[cosmic-notch] show in folder: {e}");
                }
            });
        });
        let (cmd, path) = (self.clip_cmd.clone(), p.display().to_string());
        copy.connect_clicked(move |b| {
            let _ = cmd.send(Command::Set(Content::Text(path.clone())));
            b.set_icon_name("object-select-symbolic");
        });
        let weak = self.weak();
        remove.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.files.borrow_mut().retain(|x| *x != p);
                v.files_changed();
            }
        });
        row
    }

    // ---- clipboard ---------------------------------------------------------

    /// Indexes of the clips to show: pinned first, then by time, matching the search.
    fn visible(&self) -> Vec<usize> {
        let q = self.search.text().to_lowercase();
        let clips = self.clips.borrow();
        let matches = |c: &Clip| {
            q.is_empty()
                || match &c.content {
                    Content::Text(t) => t.to_lowercase().contains(&q),
                    Content::Png(_) => "image picture screenshot".contains(q.trim()),
                }
        };
        let pinned = (0..clips.len()).filter(|&i| clips[i].pinned && matches(&clips[i]));
        let rest = (0..clips.len()).filter(|&i| !clips[i].pinned && matches(&clips[i]));
        pinned.chain(rest).collect()
    }

    fn render_clips(&self) {
        while let Some(c) = self.clip_list.first_child() {
            self.clip_list.remove(&c);
        }
        let shown = self.visible();
        if shown.is_empty() {
            let empty = self.clips.borrow().is_empty();
            let l = gtk::Label::new(Some(if empty { "What you copy shows up here, until the notch restarts." } else { "Nothing matches." }));
            l.add_css_class("notch-placeholder");
            l.set_wrap(true);
            l.set_max_width_chars(30);
            l.set_margin_top(18);
            self.clip_list.append(&l);
        }
        let now = crate::schedule::now();
        let clips = self.clips.borrow();
        for i in shown {
            let c = &clips[i];
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("gc-row");
            row.add_css_class("clip-row");
            if c.pinned {
                row.add_css_class("pinned");
            }
            match (&c.content, &c.texture) {
                (Content::Png(_), Some(t)) => {
                    let img = gtk::Image::from_paintable(Some(t));
                    img.set_pixel_size(40);
                    img.add_css_class("shelf-thumb");
                    let l = gtk::Label::new(Some(&format!("Image · {}×{}", t.width(), t.height())));
                    l.add_css_class("gc-subject");
                    l.set_xalign(0.0);
                    l.set_hexpand(true);
                    row.append(&img);
                    row.append(&l);
                }
                (Content::Text(t), _) => {
                    let l = gtk::Label::new(Some(&preview(t)));
                    l.add_css_class("gc-subject");
                    l.set_xalign(0.0);
                    l.set_wrap(true);
                    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                    l.set_lines(2);
                    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    l.set_max_width_chars(1);
                    l.set_hexpand(true);
                    row.append(&l);
                }
                _ => continue,
            }
            let when = gtk::Label::new(Some(&ago(c.time, now, self.military.get())));
            when.add_css_class("gc-time-end");
            when.set_valign(gtk::Align::Center);
            row.append(&when);
            if let Content::Text(t) = &c.content {
                let send = small_button("phone-symbolic", "Send to phone");
                send.add_css_class("clip-send");
                let (weak, t) = (self.weak(), t.clone());
                send.connect_clicked(move |b| {
                    if let Some(v) = weak.upgrade() {
                        v.phone.send(vec![Item::Text(t.clone())], b);
                    }
                });
                row.append(&send);
            }
            let pin = small_button(if c.pinned { "starred-symbolic" } else { "non-starred-symbolic" }, if c.pinned { "Unpin" } else { "Pin: keep it" });
            pin.add_css_class("clip-pin");
            row.append(&pin);
            self.clip_list.append(&row);

            let content = c.content.clone();
            let cmd_content = content.clone();
            let click = gtk::GestureClick::new();
            let weak = self.weak();
            click.connect_released(move |g, _, _, _| {
                g.set_state(gtk::EventSequenceState::Claimed);
                if let Some(v) = weak.upgrade() {
                    v.copy(cmd_content.clone());
                }
            });
            row.add_controller(click);
            let weak = self.weak();
            pin.connect_clicked(move |_| {
                let Some(v) = weak.upgrade() else { return };
                if let Some(c) = v.clips.borrow_mut().iter_mut().find(|c| c.content == content) {
                    c.pinned = !c.pinned;
                }
                v.render_clips();
            });
            row.set_tooltip_text(Some("Click to copy"));
        }
        drop(clips);
        (self.on_resize)();
    }
}

fn heading(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("gc-day");
    l.set_xalign(0.0);
    l
}

fn link(text: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.add_css_class("notch-link");
    b.set_focus_on_click(false);
    b
}

fn small_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("notch-icon-button");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b.set_valign(gtk::Align::Center);
    b
}

fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let s = gtk::ScrolledWindow::new();
    s.set_hscrollbar_policy(gtk::PolicyType::Never);
    s.set_propagate_natural_height(true);
    s.set_max_content_height(MAX_LIST_H);
    s.set_child(Some(child));
    s
}

/// The file's type icon.
fn file_icon(p: &std::path::Path) -> gio::Icon {
    if p.is_dir() {
        return gio::ThemedIcon::new("folder").upcast();
    }
    let (ct, _) = gio::content_type_guess(Some(p), None::<&[u8]>);
    gio::content_type_get_icon(&ct)
}

/// A small picture of an image file (not of huge ones).
fn thumbnail(p: &std::path::Path) -> Option<gdk::Texture> {
    let (ct, _) = gio::content_type_guess(Some(p), None::<&[u8]>);
    if !ct.starts_with("image/") || std::fs::metadata(p).ok()?.len() > 25 * 1024 * 1024 {
        return None;
    }
    let pb = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(p, 64, 64, true).ok()?;
    #[allow(deprecated)]
    Some(gdk::Texture::for_pixbuf(&pb))
}

/// "~/Downloads" for a folder under home.
fn home_short(dir: &std::path::Path) -> String {
    let home = glib::home_dir();
    match dir.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => dir.display().to_string(),
    }
}

/// Copied text on (at most) two lines: blank lines and runs of spaces squeezed.
fn preview(t: &str) -> String {
    let t: String = t.chars().take(400).collect();
    let lines: Vec<String> = t.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect();
    lines.join(" ⏎ ")
}

/// "now", "5 min", or the time it was copied.
fn ago(t: i64, now: i64, mil: bool) -> String {
    let d = now - t;
    if d < 60 {
        "now".into()
    } else if d < 3600 {
        format!("{} min", d / 60)
    } else {
        glib::DateTime::from_unix_local(t)
            .and_then(|d| d.format(if mil { "%H:%M" } else { "%-I:%M %p" }))
            .map(|s| s.to_string())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_squeeze_whitespace() {
        assert_eq!(preview("  fn main() {\n\n    println!(\"hi\");\n}\n"), "fn main() { ⏎ println!(\"hi\"); ⏎ }");
    }

    #[test]
    fn ages() {
        assert_eq!(ago(100, 130, true), "now");
        assert_eq!(ago(100, 100 + 300, true), "5 min");
    }
}
