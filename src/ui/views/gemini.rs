//! The AI tab (plan.md 2.2), powered by Google Gemini: API key setup on
//! first use, then a chat with streamed, lightly formatted answers, quick
//! actions on copied text, and a one-time fallback model when the limit is
//! hit. Answers carry a gradient ✦ and the notch glows while it works.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::config::GeminiConfig;
use crate::gemini::text::{self, Error, Event, Request, Turn};
use crate::gemini::{self, Context, QuickAction};
use crate::ui::markdown;
use crate::ui::views::gradient_label::GradientLabel;
use crate::{runtime, secrets};

/// Most height the message list takes before it scrolls.
const MAX_THREAD_H: i32 = 250;

pub struct GeminiView {
    pub root: gtk::Stack,
    cfg: RefCell<GeminiConfig>,
    key: RefCell<Option<String>>,
    context: Box<dyn Fn() -> Context>,
    on_resize: Box<dyn Fn()>,
    /// Told when the AI starts or stops working (for the notch glow).
    on_busy: Box<dyn Fn(bool)>,
    was_busy: Cell<bool>,

    // setup page
    key_entry: gtk::PasswordEntry,
    setup_note: gtk::Label,
    setup_cancel: gtk::Button,
    setup_remove: gtk::Button,

    // chat page
    scroller: gtk::ScrolledWindow,
    /// Keep the view pinned to the newest message (off while the user has
    /// scrolled up to read; back on when they return to the bottom).
    stick: Rc<Cell<bool>>,
    thread: gtk::Box,
    /// Greeting shown on an empty chat.
    welcome: gtk::Box,
    chips: gtk::Box,
    entry: gtk::Entry,
    send: gtk::Button,
    status: gtk::Label,
    model_label: gtk::Label,

    history: RefCell<Vec<Turn>>,
    /// The answer streaming in: its label, text so far, and the task.
    current: RefCell<Option<Stream>>,
    /// Bumped per request so late events from a stopped one are ignored.
    request_id: Cell<u64>,
}

struct Stream {
    /// The answer's row (sparkle + text) and its text label.
    row: gtk::Box,
    label: gtk::Label,
    text: String,
    task: tokio::task::JoinHandle<()>,
}

impl GeminiView {
    pub fn new(
        cfg: GeminiConfig,
        context: impl Fn() -> Context + 'static,
        on_resize: impl Fn() + 'static,
        on_busy: impl Fn(bool) + 'static,
    ) -> Rc<Self> {
        let root = gtk::Stack::new();
        root.set_vhomogeneous(false);
        // Size to the visible page only: measuring the hidden setup page's
        // wrapping text width-for-height made the stack 700+ px wide.
        root.set_hhomogeneous(false);
        root.set_transition_type(gtk::StackTransitionType::Crossfade);
        root.set_transition_duration(160);

        let loading = gtk::Label::new(Some("Opening the keyring…"));
        loading.add_css_class("notch-placeholder");
        loading.set_margin_top(24);
        loading.set_margin_bottom(24);
        root.add_named(&loading, Some("loading"));

        // ---- setup page
        let title = GradientLabel::new("✦ Set up AI");
        title.label().add_css_class("notch-greeting-small");
        title.set_halign(gtk::Align::Center);
        let body = gtk::Label::new(Some(
            "The AI runs on Google Gemini. Paste a free API key from Google AI Studio; \
             it's kept in your system keyring, never in a file.",
        ));
        body.add_css_class("notch-artist");
        body.set_wrap(true);
        body.set_justify(gtk::Justification::Center);
        body.set_max_width_chars(60);
        let key_entry = gtk::PasswordEntry::new();
        key_entry.set_show_peek_icon(true);
        key_entry.set_hexpand(true);
        key_entry.add_css_class("notch-entry");
        key_entry.set_property("placeholder-text", "API key");
        let save = gtk::Button::with_label("Save");
        save.add_css_class("notch-pill-button");
        let setup_cancel = gtk::Button::with_label("Cancel");
        setup_cancel.add_css_class("notch-pill-button");
        setup_cancel.set_visible(false);
        let setup_remove = gtk::Button::with_label("Remove key");
        setup_remove.add_css_class("notch-link");
        setup_remove.set_tooltip_text(Some("Delete the saved key from the keyring"));
        setup_remove.set_visible(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&key_entry);
        row.append(&setup_cancel);
        row.append(&save);
        let get_key = gtk::LinkButton::with_label("https://aistudio.google.com/app/apikey", "Get a free key at aistudio.google.com");
        get_key.add_css_class("notch-link");
        let setup_note = gtk::Label::new(None);
        setup_note.add_css_class("notch-error");
        setup_note.set_wrap(true);
        setup_note.set_visible(false);
        let setup = gtk::Box::new(gtk::Orientation::Vertical, 8);
        setup.set_margin_top(6);
        setup.set_margin_bottom(4);
        let links = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        links.set_halign(gtk::Align::Center);
        links.append(&get_key);
        links.append(&setup_remove);
        for w in [title.upcast_ref::<gtk::Widget>(), body.upcast_ref(), row.upcast_ref(), setup_note.upcast_ref(), links.upcast_ref()] {
            setup.append(w);
        }
        root.add_named(&setup, Some("setup"));

        // ---- chat page
        let model_label = gtk::Label::new(None);
        model_label.add_css_class("notch-model");
        model_label.set_xalign(0.0);
        model_label.set_hexpand(true);
        let badge = GradientLabel::new("✦ AI");
        badge.label().add_css_class("notch-ai-badge");
        let new_chat = small_button("list-add-symbolic", "New chat");
        let change_key = small_button("dialog-password-symbolic", "Change API key");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        header.append(&badge);
        header.append(&model_label);
        header.append(&new_chat);
        header.append(&change_key);

        let thread = gtk::Box::new(gtk::Orientation::Vertical, 10);
        thread.set_margin_end(6);
        let greeting = GradientLabel::new("Hi, how can I help?");
        greeting.label().add_css_class("notch-greeting");
        greeting.set_halign(gtk::Align::Center);
        let sub = gtk::Label::new(Some("Ask anything, or pick an action for text you've copied."));
        sub.add_css_class("notch-placeholder");
        let welcome = gtk::Box::new(gtk::Orientation::Vertical, 2);
        welcome.set_margin_top(10);
        welcome.set_margin_bottom(4);
        welcome.append(&greeting);
        welcome.append(&sub);
        thread.append(&welcome);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(MAX_THREAD_H);
        scroller.set_child(Some(&thread));

        // Auto-scroll: whenever the content (or the visible area) changes
        // size, follow the bottom if we're pinned to it. Doing it on the
        // adjustment's `changed` signal means it runs after GTK has measured
        // the new text, so it lands at the real bottom.
        let stick = Rc::new(Cell::new(true));
        let adj = scroller.vadjustment();
        // `changed` fires in the middle of GTK's layout pass, where a new
        // scroll value is dropped until the next layout; so scroll right
        // after the pass instead (once per pass, however often it fires).
        let st = stick.clone();
        let queued = Rc::new(Cell::new(false));
        adj.connect_changed(move |a| {
            if !st.get() || queued.replace(true) {
                return;
            }
            let (a, st, queued) = (a.clone(), st.clone(), queued.clone());
            glib::idle_add_local_once(move || {
                queued.set(false);
                if st.get() {
                    a.set_value(a.upper() - a.page_size());
                }
            });
        });
        // Unpin only when the user scrolls up (wheel, touchpad or scrollbar
        // drag); re-pin when they get back to the bottom. Value changes made
        // by GTK while it re-lays out the chat are ignored.
        let st = stick.clone();
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        scroll.connect_scroll(move |_, _, dy| {
            if dy < 0.0 {
                st.set(false);
            }
            glib::Propagation::Proceed
        });
        scroller.add_controller(scroll);
        let st = stick.clone();
        let drag = gtk::GestureDrag::new();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        drag.connect_drag_begin(move |_, _, _| st.set(false));
        scroller.vscrollbar().add_controller(drag);
        let st = stick.clone();
        adj.connect_value_changed(move |a| {
            if a.value() >= a.upper() - a.page_size() - 8.0 {
                st.set(true);
            }
        });

        let status = gtk::Label::new(None);
        status.add_css_class("notch-error");
        status.set_xalign(0.0);
        status.set_wrap(true);
        status.set_visible(false);

        let chips = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        chips.set_halign(gtk::Align::Center);

        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("Ask anything…"));
        entry.set_hexpand(true);
        entry.add_css_class("notch-entry");
        let send = small_button("go-up-symbolic", "Send");
        send.add_css_class("notch-send");
        let input = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        input.append(&entry);
        input.append(&send);

        let chat = gtk::Box::new(gtk::Orientation::Vertical, 8);
        chat.append(&header);
        chat.append(&scroller);
        chat.append(&status);
        chat.append(&chips);
        chat.append(&input);
        root.add_named(&chat, Some("chat"));
        root.set_visible_child_name("loading");

        let view = Rc::new(Self {
            root,
            cfg: RefCell::new(cfg),
            key: RefCell::new(None),
            context: Box::new(context),
            on_resize: Box::new(on_resize),
            on_busy: Box::new(on_busy),
            was_busy: Cell::new(false),
            key_entry,
            setup_note,
            setup_cancel,
            setup_remove,
            scroller,
            stick,
            thread,
            welcome,
            chips,
            entry,
            send,
            status,
            model_label,
            history: RefCell::new(Vec::new()),
            current: RefCell::new(None),
            request_id: Cell::new(0),
        });

        // Quick-action chips.
        for action in QuickAction::ALL {
            let b = gtk::Button::with_label(action.label());
            b.add_css_class("notch-chip");
            b.set_tooltip_text(Some("Uses the text you've copied"));
            b.set_focus_on_click(false);
            let weak = Rc::downgrade(&view);
            b.connect_clicked(move |_| {
                if let Some(v) = weak.upgrade() {
                    v.quick_action(action);
                }
            });
            view.chips.append(&b);
        }

        // Wiring.
        let weak = Rc::downgrade(&view);
        view.entry.connect_activate(move |_| {
            if let Some(v) = weak.upgrade() {
                v.submit();
            }
        });
        let weak = Rc::downgrade(&view);
        view.send.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                if v.current.borrow().is_some() {
                    v.stop();
                } else {
                    v.submit();
                }
            }
        });
        let weak = Rc::downgrade(&view);
        new_chat.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.new_chat();
            }
        });
        let weak = Rc::downgrade(&view);
        change_key.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.show_setup(None);
            }
        });
        let weak = Rc::downgrade(&view);
        save.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.save_key();
            }
        });
        let weak = Rc::downgrade(&view);
        view.key_entry.connect_activate(move |_| {
            if let Some(v) = weak.upgrade() {
                v.save_key();
            }
        });
        let weak = Rc::downgrade(&view);
        view.setup_remove.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.remove_key();
            }
        });
        let weak = Rc::downgrade(&view);
        view.setup_cancel.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.show_chat();
            }
        });

        view.apply_config();
        if view.cfg.borrow().save_history {
            let saved = gemini::load_history();
            for t in &saved {
                match t {
                    Turn::User(s) => view.add_user_bubble(s),
                    Turn::Model(s) => {
                        view.add_model_row().1.set_markup(&markdown::to_pango(s));
                    }
                }
            }
            view.history.replace(saved);
        }
        view.update_idle_ui();
        view.load_key();
        view
    }

    pub fn set_config(&self, cfg: GeminiConfig) {
        let was_saving = self.cfg.borrow().save_history;
        self.cfg.replace(cfg);
        self.apply_config();
        let saving = self.cfg.borrow().save_history;
        if saving && !was_saving {
            gemini::save_history(&self.history.borrow());
        } else if !saving && was_saving {
            gemini::clear_saved_history();
        }
    }

    fn apply_config(&self) {
        self.model_label.set_label(&self.cfg.borrow().model);
    }

    /// Puts the cursor where typing should go.
    pub fn focus(&self) {
        match self.root.visible_child_name().as_deref() {
            Some("setup") => {
                self.key_entry.grab_focus();
            }
            Some("chat") => {
                self.entry.grab_focus();
            }
            _ => {}
        }
    }

    // ---- key -----------------------------------------------------------------

    fn load_key(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let (tx, rx) = async_channel::bounded(1);
        runtime::handle().spawn(async move {
            let _ = tx.send(secrets::get_api_key().await).await;
        });
        glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else { return };
            let Some(v) = weak.upgrade() else { return };
            match res {
                Ok(Some(key)) => {
                    v.key.replace(Some(key));
                    v.show_chat();
                }
                Ok(None) => v.show_setup(None),
                Err(e) => v.show_setup(Some(&e)),
            }
        });
    }

    fn save_key(self: &Rc<Self>) {
        let key = self.key_entry.text().trim().to_owned();
        if key.is_empty() {
            self.note("Paste the key first.");
            return;
        }
        let weak = Rc::downgrade(self);
        let (tx, rx) = async_channel::bounded(1);
        let k = key.clone();
        runtime::handle().spawn(async move {
            let _ = tx.send(secrets::set_api_key(&k).await).await;
        });
        glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else { return };
            let Some(v) = weak.upgrade() else { return };
            match res {
                Ok(()) => {
                    v.key.replace(Some(key));
                    v.key_entry.set_text("");
                    v.show_chat();
                    v.focus();
                }
                Err(e) => v.note(&e),
            }
        });
    }

    fn remove_key(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let (tx, rx) = async_channel::bounded(1);
        runtime::handle().spawn(async move {
            let _ = tx.send(secrets::delete_api_key().await).await;
        });
        glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else { return };
            let Some(v) = weak.upgrade() else { return };
            match res {
                Ok(()) => {
                    v.key.replace(None);
                    v.show_setup(Some("Key removed from the keyring."));
                }
                Err(e) => v.note(&e),
            }
        });
    }

    fn note(&self, msg: &str) {
        self.setup_note.set_label(msg);
        self.setup_note.set_visible(true);
        (self.on_resize)();
    }

    fn show_setup(&self, note: Option<&str>) {
        self.setup_note.set_visible(false);
        if let Some(n) = note {
            self.setup_note.set_label(n);
            self.setup_note.set_visible(true);
        }
        let has_key = self.key.borrow().is_some();
        self.setup_cancel.set_visible(has_key);
        self.setup_remove.set_visible(has_key);
        self.root.set_visible_child_name("setup");
        (self.on_resize)();
        self.focus();
    }

    fn show_chat(&self) {
        self.root.set_visible_child_name("chat");
        (self.on_resize)();
        self.scroll_to_end();
    }

    // ---- chat ------------------------------------------------------------------

    fn submit(self: &Rc<Self>) {
        let text = self.entry.text().trim().to_owned();
        if text.is_empty() || self.current.borrow().is_some() {
            return;
        }
        self.entry.set_text("");
        self.ask(&text, &text);
    }

    fn quick_action(self: &Rc<Self>, action: QuickAction) {
        let Some(display) = gdk::Display::default() else { return };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let text = display.clipboard().read_text_future().await.ok().flatten();
            let Some(v) = weak.upgrade() else { return };
            match text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
                Some(t) => {
                    let preview: String = t.chars().take(70).collect();
                    let more = if t.chars().count() > 70 { "…" } else { "" };
                    v.ask(&format!("{}: “{preview}{more}”", action.label()), &action.prompt(&t));
                }
                None => v.show_status("Copy some text first, then pick an action."),
            }
        });
    }

    /// Shows `shown` as the user's message and sends `prompt`.
    fn ask(self: &Rc<Self>, shown: &str, prompt: &str) {
        self.status.set_visible(false);
        self.add_user_bubble(shown);
        self.history.borrow_mut().push(Turn::User(prompt.to_owned()));
        let model = self.cfg.borrow().model.clone();
        self.request(model, false);
    }

    fn request(self: &Rc<Self>, model: String, is_fallback: bool) {
        let Some(key) = self.key.borrow().clone() else {
            self.show_setup(Some("Add your API key to start."));
            return;
        };
        let (row, label) = self.add_model_row();
        label.set_label("Thinking…");
        label.add_css_class("notch-thinking");
        let req = Request { model: model.clone(), system: gemini::system_prompt(&(self.context)()), history: self.history.borrow().clone() };
        let id = self.request_id.get() + 1;
        self.request_id.set(id);

        let (tx, rx) = async_channel::unbounded();
        let task = runtime::handle().spawn(async move {
            text::stream(&key, &req, &tx).await;
        });
        self.current.replace(Some(Stream { row, label, text: String::new(), task }));
        self.update_idle_ui();
        self.scroll_to_end();

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                let Some(v) = weak.upgrade() else { return };
                if v.request_id.get() != id {
                    return; // stopped or replaced
                }
                match ev {
                    Event::Delta(t) => v.on_delta(&t),
                    Event::Done => {
                        v.finish();
                        return;
                    }
                    Event::Failed(e) => {
                        v.on_error(e, &model, is_fallback);
                        return;
                    }
                }
            }
        });
    }

    fn on_delta(&self, t: &str) {
        if let Some(s) = self.current.borrow_mut().as_mut() {
            if s.text.is_empty() {
                s.label.remove_css_class("notch-thinking");
            }
            s.text.push_str(t);
            s.label.set_markup(&markdown::to_pango(&s.text));
        }
        // No forced scroll here: the `changed` handler follows the growing
        // answer unless the user has scrolled up to read.
        (self.on_resize)();
    }

    /// The answer is complete (or was stopped): keep it in the history.
    fn finish(&self) {
        let Some(s) = self.current.take() else { return };
        if s.text.trim().is_empty() {
            self.thread.remove(&s.row);
        } else {
            self.history.borrow_mut().push(Turn::Model(s.text));
            if self.cfg.borrow().save_history {
                gemini::save_history(&self.history.borrow());
            }
        }
        self.update_idle_ui();
        (self.on_resize)();
    }

    fn on_error(self: &Rc<Self>, e: Error, model: &str, is_fallback: bool) {
        let Some(s) = self.current.take() else { return };
        self.thread.remove(&s.row);
        let fallback = self.cfg.borrow().fallback_model.clone();

        if matches!(e, Error::RateLimited { .. } | Error::Busy(_))
            && !is_fallback && !fallback.is_empty() && fallback != model {
                let why = if matches!(e, Error::Busy(_)) { "is busy" } else { "hit its limit" };
                self.show_status(&format!("{model} {why}; answering with {fallback}."));
                self.request(fallback, true);
                return;
            }
        // Take the question back out so it can be asked again.
        // (Check first, then pop: the borrow in an `if let` lasts the whole block.)
        let asked_last = matches!(self.history.borrow().last(), Some(Turn::User(_)));
        if asked_last {
            self.history.borrow_mut().pop();
        }
        self.update_idle_ui();
        match e {
            Error::BadKey(_) => {
                self.key.replace(None);
                self.show_setup(Some(&e.to_string()));
            }
            other => self.show_status(&other.to_string()),
        }
    }

    fn stop(&self) {
        // Keep what arrived so far as the answer.
        if let Some(s) = self.current.borrow().as_ref() {
            s.task.abort();
        }
        self.request_id.set(self.request_id.get() + 1);
        self.finish();
    }

    fn new_chat(&self) {
        self.stop();
        self.history.borrow_mut().clear();
        while let Some(child) = self.thread.first_child() {
            self.thread.remove(&child);
        }
        self.thread.append(&self.welcome);
        self.status.set_visible(false);
        if self.cfg.borrow().save_history {
            gemini::clear_saved_history();
        }
        self.update_idle_ui();
        (self.on_resize)();
        self.focus();
    }

    fn show_status(&self, msg: &str) {
        self.status.set_label(msg);
        self.status.set_visible(true);
        (self.on_resize)();
    }

    /// Send ↔ Stop, chips only on an empty chat.
    fn update_idle_ui(&self) {
        let busy = self.current.borrow().is_some();
        self.send.set_icon_name(if busy { "media-playback-stop-symbolic" } else { "go-up-symbolic" });
        self.send.set_tooltip_text(Some(if busy { "Stop" } else { "Send" }));
        let empty = self.history.borrow().is_empty();
        self.chips.set_visible(empty && !busy);
        self.welcome.set_visible(empty && !busy);
        if self.was_busy.replace(busy) != busy {
            (self.on_busy)(busy);
        }
    }

    fn add_user_bubble(&self, text: &str) {
        self.welcome.set_visible(false);
        let l = gtk::Label::new(Some(text));
        l.add_css_class("notch-msg-user");
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_xalign(0.0);
        l.set_selectable(true);
        l.set_max_width_chars(46);
        l.set_halign(gtk::Align::End);
        self.thread.append(&l);
    }

    /// An answer row: a gradient sparkle, then the text.
    fn add_model_row(&self) -> (gtk::Box, gtk::Label) {
        let spark = GradientLabel::new("✦");
        spark.label().add_css_class("notch-sparkle");
        spark.set_valign(gtk::Align::Start);
        let l = gtk::Label::new(None);
        l.add_css_class("notch-msg-model");
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_xalign(0.0);
        l.set_selectable(true);
        l.set_halign(gtk::Align::Fill);
        l.set_max_width_chars(1); // fill the width and wrap, don't grow
        l.set_hexpand(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&spark);
        row.append(&l);
        self.thread.append(&row);
        (row, l)
    }

    /// Pins the view to the bottom and goes there now (new message sent,
    /// chat opened); later growth is followed by the `changed` handler.
    fn scroll_to_end(&self) {
        self.stick.set(true);
        let adj = self.scroller.vadjustment();
        adj.set_value(adj.upper() - adj.page_size());
        let stick = self.stick.clone();
        glib::idle_add_local_once(move || {
            if stick.get() {
                adj.set_value(adj.upper() - adj.page_size());
            }
        });
    }
}

fn small_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("notch-icon-button");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b.set_valign(gtk::Align::Center);
    b
}
