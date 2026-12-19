//! The AI tab (plan.md 2.2), powered by Google Gemini: API key setup on
//! first use, then a chat with streamed, lightly formatted answers, quick
//! actions on copied text, and a one-time fallback model when the limit is
//! hit. Answers carry a gradient ✦ and the notch glows while it works.
//!
//! Voice (plan.md 4.5): the mic button swaps the input for a voice bar
//! (orb, status, stop); what you say and what the AI answers land in the
//! chat as messages, so typing and talking share one conversation.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::config::{GeminiConfig, MicMode};
use crate::gemini::{live, voices};
use crate::gemini::text::{self, Error, Event, Request, Turn};
use crate::gemini::{self, Context, QuickAction};
use crate::tools::{self, Tools};
use crate::ui::markdown;
use crate::ui::views::gradient_label::GradientLabel;
use crate::ui::views::voice_orb::VoiceOrb;
use crate::{runtime, secrets};

/// Most height the message list takes before it scrolls.
const MAX_THREAD_H: i32 = 250;

pub struct GeminiView {
    pub root: gtk::Stack,
    cfg: RefCell<GeminiConfig>,
    key: RefCell<Option<String>>,
    context: Box<dyn Fn() -> Context>,
    /// Functions the AI can call (music, volume, Wi-Fi …).
    tools: Tools,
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
    input_row: gtk::Box,
    voice_bar: gtk::Box,
    orb: VoiceOrb,
    voice_status: gtk::Label,
    /// The running voice session, if any.
    voice: RefCell<Option<Voice>>,
    /// Bumped per voice session so late events from an old one are ignored.
    voice_id: Cell<u64>,
    /// The voice and accent page, and a sample playing from it.
    voice_settings: Rc<super::voice_settings::VoiceSettings>,
    sample: RefCell<Option<tokio::sync::mpsc::UnboundedSender<live::Command>>>,

    history: RefCell<Vec<Turn>>,
    /// The answer streaming in: its label, text so far, and the task.
    current: RefCell<Option<Stream>>,
    /// Bumped per request so late events from a stopped one are ignored.
    request_id: Cell<u64>,
}

struct Voice {
    cmd: tokio::sync::mpsc::UnboundedSender<live::Command>,
    half_duplex: bool,
    /// What the user is saying (bubble + text) and what the AI is saying.
    heard: Option<(gtk::Label, String)>,
    said: Option<(gtk::Box, gtk::Label, String)>,
}

struct Stream {
    /// The answer's row (sparkle + text) and its text label.
    row: gtk::Box,
    label: gtk::Label,
    text: String,
    /// What the AI did on the way ("Set volume to 30%").
    notes: Vec<tools::Done>,
    task: tokio::task::JoinHandle<()>,
}

impl Stream {
    /// Notes above the answer, small and dim.
    fn render(&self) {
        let mut m = String::new();
        for n in &self.notes {
            let mark = if n.ok { "⚙" } else { "⚠" };
            m.push_str(&format!(
                "<span size=\"small\" alpha=\"65%\">{mark} {}</span>\n",
                glib::markup_escape_text(&n.note)
            ));
        }
        m.push_str(&markdown::to_pango(&self.text));
        self.label.set_markup(m.trim_end());
    }
}

impl GeminiView {
    pub fn new(
        cfg: GeminiConfig,
        tools: Tools,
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
        let voice_btn = small_button("preferences-system-symbolic", "Voice and accent");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        header.append(&badge);
        header.append(&model_label);
        header.append(&new_chat);
        header.append(&voice_btn);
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
        let mic = small_button("audio-input-microphone-symbolic", "Talk (cosmic-notch voice)");
        mic.add_css_class("notch-mic");
        let input = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        input.append(&entry);
        input.append(&mic);
        input.append(&send);

        // Voice bar: replaces the input while talking.
        let orb = VoiceOrb::new(40);
        orb.set_tooltip_text(Some("Tap to stop the answer"));
        let voice_status = gtk::Label::new(None);
        voice_status.add_css_class("notch-voice-status");
        voice_status.set_xalign(0.0);
        voice_status.set_hexpand(true);
        let voice_stop = small_button("window-close-symbolic", "End voice");
        voice_stop.add_css_class("notch-voice-stop");
        let voice_bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        voice_bar.append(&orb);
        voice_bar.append(&voice_status);
        voice_bar.append(&voice_stop);
        voice_bar.set_visible(false);

        let chat = gtk::Box::new(gtk::Orientation::Vertical, 8);
        chat.append(&header);
        chat.append(&scroller);
        chat.append(&status);
        chat.append(&chips);
        chat.append(&input);
        chat.append(&voice_bar);
        root.add_named(&chat, Some("chat"));
        let voice_settings = super::voice_settings::VoiceSettings::new();
        root.add_named(&voice_settings.root, Some("voice"));
        root.set_visible_child_name("loading");

        let view = Rc::new(Self {
            root,
            cfg: RefCell::new(cfg),
            key: RefCell::new(None),
            context: Box::new(context),
            tools,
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
            input_row: input,
            voice_bar,
            orb,
            voice_status,
            voice: RefCell::new(None),
            voice_id: Cell::new(0),
            voice_settings,
            sample: RefCell::new(None),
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
        voice_btn.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.show_voice_settings();
            }
        });
        let weak = Rc::downgrade(&view);
        view.voice_settings.back.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.show_chat();
            }
        });
        let weak = Rc::downgrade(&view);
        view.voice_settings.connect_voice(move |name| {
            if let Some(v) = weak.upgrade() {
                v.cfg.borrow_mut().voice = name.to_owned();
                v.save_option("voice", name);
            }
        });
        let weak = Rc::downgrade(&view);
        view.voice_settings.connect_accent(move |id| {
            if let Some(v) = weak.upgrade() {
                v.cfg.borrow_mut().accent = id.to_owned();
                v.save_option("accent", id);
            }
        });
        let weak = Rc::downgrade(&view);
        view.voice_settings.connect_sample(move || {
            if let Some(v) = weak.upgrade() {
                v.play_sample();
            }
        });
        let weak = Rc::downgrade(&view);
        mic.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.toggle_voice();
            }
        });
        let weak = Rc::downgrade(&view);
        voice_stop.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.stop_voice();
            }
        });
        let tap = gtk::GestureClick::new();
        let weak = Rc::downgrade(&view);
        tap.connect_released(move |_, _, _, _| {
            if let Some(v) = weak.upgrade()
                && let Some(voice) = v.voice.borrow().as_ref()
            {
                let _ = voice.cmd.send(live::Command::Hush);
            }
        });
        view.orb.add_controller(tap);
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
                    Turn::User(s) => {
                        view.add_user_bubble(s);
                    }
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
        let cfg = self.cfg.borrow();
        self.model_label.set_label(&cfg.model);
        self.voice_settings.set_selection(&cfg.voice, &cfg.accent);
    }

    // ---- voice settings -----------------------------------------------------

    pub fn show_voice_settings(&self) {
        self.voice_settings.set_note(None);
        self.root.set_visible_child_name("voice");
        (self.on_resize)();
    }

    /// Writes `[gemini] key = "value"` (the file watcher then applies it).
    fn save_option(&self, key: &str, value: &str) {
        let r = crate::config::set("gemini", key, &format!("\"{value}\""));
        self.voice_settings.set_note(r.err().as_deref());
    }

    /// Says one line in the chosen voice and accent.
    fn play_sample(self: &Rc<Self>) {
        let Some(key) = self.key.borrow().clone() else {
            self.voice_settings.set_note(Some("Add your API key first."));
            return;
        };
        if self.voice.borrow().is_some() {
            self.voice_settings.set_note(Some("End the voice chat to hear a sample."));
            return;
        }
        if let Some(old) = self.sample.take() {
            let _ = old.send(live::Command::Stop);
        }
        let cfg = self.cfg.borrow().clone();
        let accent = voices::accent(&cfg.accent);
        let setup = live::Setup {
            model: cfg.live_model.clone(),
            voice: cfg.voice.clone(),
            language: accent.language.into(),
            system: format!("You read short lines aloud, exactly as given. {}", accent.instruction),
            half_duplex: true,
            tools: None,
            sample: Some(voices::sample_line(&cfg.voice, accent)),
        };
        let (tx, rx) = async_channel::unbounded();
        self.sample.replace(Some(live::start(key, setup, tx)));
        self.voice_settings.set_note(None);
        self.voice_settings.set_sampling(true);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                if let live::Event::Ended(err) = ev {
                    if let Some(v) = weak.upgrade() {
                        v.sample.replace(None);
                        v.voice_settings.set_sampling(false);
                        v.voice_settings.set_note(err.as_deref());
                    }
                    break;
                }
            }
        });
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

    /// Asks the AI something from elsewhere in the notch ("Summarise").
    pub fn prompt(self: &Rc<Self>, text: &str) {
        if self.current.borrow().is_some() || self.voice.borrow().is_some() {
            return; // busy; the user can ask again
        }
        self.ask(text, text);
    }

    /// "Add to your calendar?" with Add / Cancel, in the conversation.
    pub fn confirm(&self, c: tools::Confirm) {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        card.add_css_class("gc-confirm");
        let q = gtk::Label::new(Some(&c.question));
        q.add_css_class("gc-title");
        q.set_xalign(0.0);
        let d = gtk::Label::new(Some(&c.detail));
        d.add_css_class("gc-sub");
        d.set_xalign(0.0);
        d.set_wrap(true);
        d.set_max_width_chars(1);
        d.set_hexpand(true);
        let yes = gtk::Button::with_label(&c.action);
        yes.add_css_class("notch-pill-button");
        yes.add_css_class("gc-primary");
        let no = gtk::Button::with_label("Cancel");
        no.add_css_class("notch-chip");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_margin_top(4);
        buttons.append(&yes);
        buttons.append(&no);
        card.append(&q);
        card.append(&d);
        card.append(&buttons);
        let answer = Rc::new(RefCell::new(Some(c.answer)));
        for (b, ok) in [(&yes, true), (&no, false)] {
            let (answer, buttons, done) = (answer.clone(), buttons.clone(), c.action.clone());
            b.connect_clicked(move |_| {
                let Some(tx) = answer.borrow_mut().take() else { return };
                let sent = tx.send(ok).is_ok();
                let note = match (sent, ok) {
                    (false, _) => "Too late: nothing was changed.".to_owned(),
                    (true, true) => format!("{done}ing…"),
                    (true, false) => "Cancelled".to_owned(),
                };
                while let Some(w) = buttons.first_child() {
                    buttons.remove(&w);
                }
                let l = gtk::Label::new(Some(&note));
                l.add_css_class("gc-sub");
                buttons.append(&l);
            });
        }
        self.welcome.set_visible(false);
        self.chips.set_visible(false);
        self.thread.append(&card);
        self.scroll_to_end();
        (self.on_resize)();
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
        let req = Request { model: model.clone(), system: gemini::system_prompt(&(self.context)()), history: self.history.borrow().clone(), tools: Some(self.tools.clone()) };
        let id = self.request_id.get() + 1;
        self.request_id.set(id);

        let (tx, rx) = async_channel::unbounded();
        let task = runtime::handle().spawn(async move {
            text::stream(&key, &req, &tx).await;
        });
        self.current.replace(Some(Stream { row, label, text: String::new(), notes: Vec::new(), task }));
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
                    Event::Tool(done) => v.on_tool(done),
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
            s.render();
        }
        // No forced scroll here: the `changed` handler follows the growing
        // answer unless the user has scrolled up to read.
        (self.on_resize)();
    }

    fn on_tool(&self, done: tools::Done) {
        if let Some(s) = self.current.borrow_mut().as_mut() {
            s.label.remove_css_class("notch-thinking");
            s.notes.push(done);
            s.render();
        }
        (self.on_resize)();
    }

    /// The answer is complete (or was stopped): keep it in the history.
    fn finish(&self) {
        let Some(s) = self.current.take() else { return };
        // What was done counts as the answer when the AI said nothing else.
        let text = if s.text.trim().is_empty() {
            s.notes.iter().map(|n| n.note.as_str()).collect::<Vec<_>>().join(". ")
        } else {
            s.text.clone()
        };
        if text.trim().is_empty() {
            self.thread.remove(&s.row);
        } else {
            self.history.borrow_mut().push(Turn::Model(text));
            if self.cfg.borrow().save_history {
                gemini::save_history(&self.history.borrow());
            }
        }
        self.update_idle_ui();
        (self.on_resize)();
    }

    fn on_error(self: &Rc<Self>, e: Error, model: &str, is_fallback: bool) {
        // Something was already done: keep that, and don't ask again
        // (another model would do it twice).
        let acted = self.current.borrow().as_ref().is_some_and(|s| !s.notes.is_empty());
        if acted {
            self.finish();
            self.show_status(&e.to_string());
            return;
        }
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
        self.stop_voice();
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

    // ---- voice -----------------------------------------------------------------

    /// Starts talking, or stops if already talking (`cosmic-notch voice`).
    pub fn toggle_voice(self: &Rc<Self>) {
        if self.voice.borrow().is_some() {
            self.stop_voice();
        } else {
            self.start_voice();
        }
    }

    pub fn voice_active(&self) -> bool {
        self.voice.borrow().is_some()
    }

    fn start_voice(self: &Rc<Self>) {
        let Some(key) = self.key.borrow().clone() else {
            self.show_setup(Some("Add your API key to start talking."));
            return;
        };
        if self.root.visible_child_name().as_deref() != Some("chat") {
            self.show_chat();
        }
        self.stop(); // a typed answer still streaming
        self.status.set_visible(false);

        let cfg = self.cfg.borrow().clone();
        let half_duplex = match cfg.mic_mode {
            MicMode::Full => false,
            MicMode::Half => true,
            MicMode::Auto => !crate::audio::echo_safe(),
        };
        let accent = voices::accent(&cfg.accent);
        let setup = live::Setup {
            model: cfg.live_model.clone(),
            voice: cfg.voice.clone(),
            language: accent.language.into(),
            system: gemini::voice_prompt(&(self.context)(), &self.history.borrow(), accent),
            half_duplex,
            tools: Some(self.tools.clone()),
            sample: None,
        };
        let id = self.voice_id.get() + 1;
        self.voice_id.set(id);
        let (tx, rx) = async_channel::unbounded();
        let cmd = live::start(key, setup, tx);
        self.voice.replace(Some(Voice { cmd, half_duplex, heard: None, said: None }));
        self.orb.set_state(Some(live::State::Connecting));
        self.voice_status.set_label("Connecting…");
        self.update_idle_ui();
        (self.on_resize)();

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                let Some(v) = weak.upgrade() else { return };
                if v.voice_id.get() != id {
                    return; // stopped from here; the session is closing
                }
                if v.on_voice_event(ev) {
                    return;
                }
            }
        });
    }

    /// Ends the voice session (stop button, shortcut, new chat).
    pub fn stop_voice(&self) {
        let Some(voice) = self.voice.borrow().as_ref().map(|v| v.cmd.clone()) else { return };
        let _ = voice.send(live::Command::Stop);
        self.voice_id.set(self.voice_id.get() + 1);
        self.end_voice_ui();
    }

    /// Handles one session event; true once the session is over.
    fn on_voice_event(&self, ev: live::Event) -> bool {
        match ev {
            live::Event::Started(levels) => self.orb.set_levels(Some(levels)),
            live::Event::State(s) => {
                self.orb.set_state(Some(s));
                let half = self.voice.borrow().as_ref().is_some_and(|v| v.half_duplex);
                self.voice_status.set_label(match s {
                    live::State::Connecting => "Connecting…",
                    live::State::Listening => "Listening…",
                    live::State::Speaking if half => "Speaking · tap the orb to cut in",
                    live::State::Speaking => "Speaking · talk to interrupt",
                });
            }
            live::Event::Heard(t) => {
                // A new question: the previous answer is complete.
                self.close_said();
                let mut guard = self.voice.borrow_mut();
                let Some(voice) = guard.as_mut() else { return false };
                let (label, text) = voice.heard.get_or_insert_with(|| (self.add_user_bubble(""), String::new()));
                text.push_str(&t);
                label.set_label(text.trim());
                drop(guard);
                (self.on_resize)();
            }
            live::Event::Said(t) => {
                self.close_heard();
                let mut guard = self.voice.borrow_mut();
                let Some(voice) = guard.as_mut() else { return false };
                let (_, label, text) = voice.said.get_or_insert_with(|| {
                    let (row, label) = self.add_model_row();
                    (row, label, String::new())
                });
                text.push_str(&t);
                label.set_label(text.trim());
                drop(guard);
                (self.on_resize)();
            }
            live::Event::Tool(done) => {
                // A small note in the conversation, where it happened.
                self.close_heard();
                let (_, label) = self.add_model_row();
                let mark = if done.ok { "⚙" } else { "⚠" };
                label.set_markup(&format!(
                    "<span size=\"small\" alpha=\"65%\">{mark} {}</span>",
                    glib::markup_escape_text(&done.note)
                ));
                (self.on_resize)();
            }
            live::Event::Interrupted | live::Event::TurnDone => {
                self.close_heard();
                self.close_said();
            }
            live::Event::Ended(err) => {
                self.voice_id.set(self.voice_id.get() + 1);
                self.end_voice_ui();
                if let Some(e) = err {
                    if e.contains("API key") {
                        self.key.replace(None);
                        self.show_setup(Some(&e));
                    } else {
                        self.show_status(&format!("Voice ended: {e}"));
                    }
                }
                return true;
            }
        }
        false
    }

    /// The user's spoken turn is complete: keep it in the history.
    fn close_heard(&self) {
        let heard = self.voice.borrow_mut().as_mut().and_then(|v| v.heard.take());
        if let Some((label, text)) = heard {
            let text = text.trim().to_owned();
            if text.is_empty() {
                self.thread.remove(&label);
            } else {
                self.history.borrow_mut().push(Turn::User(text));
                self.save_if_enabled();
            }
        }
    }

    /// The AI's spoken answer is complete (or cut short).
    fn close_said(&self) {
        let said = self.voice.borrow_mut().as_mut().and_then(|v| v.said.take());
        if let Some((row, _, text)) = said {
            let text = text.trim().to_owned();
            if text.is_empty() {
                self.thread.remove(&row);
            } else {
                self.history.borrow_mut().push(Turn::Model(text));
                self.save_if_enabled();
            }
        }
    }

    fn end_voice_ui(&self) {
        self.close_heard();
        self.close_said();
        self.voice.replace(None);
        self.orb.set_state(None);
        self.orb.set_levels(None);
        self.update_idle_ui();
        (self.on_resize)();
    }

    fn save_if_enabled(&self) {
        if self.cfg.borrow().save_history {
            gemini::save_history(&self.history.borrow());
        }
    }

    fn show_status(&self, msg: &str) {
        self.status.set_label(msg);
        self.status.set_visible(true);
        (self.on_resize)();
    }

    /// Send ↔ Stop, chips only on an empty chat.
    fn update_idle_ui(&self) {
        let talking = self.voice.borrow().is_some();
        let busy = self.current.borrow().is_some() || talking;
        self.input_row.set_visible(!talking);
        self.voice_bar.set_visible(talking);
        let cfg = self.cfg.borrow();
        self.model_label.set_label(if talking { &cfg.live_model } else { &cfg.model });
        drop(cfg);
        self.send.set_icon_name(if busy { "media-playback-stop-symbolic" } else { "go-up-symbolic" });
        self.send.set_tooltip_text(Some(if busy { "Stop" } else { "Send" }));
        let empty = self.history.borrow().is_empty();
        self.chips.set_visible(empty && !busy);
        self.welcome.set_visible(empty && !busy);
        if self.was_busy.replace(busy) != busy {
            (self.on_busy)(busy);
        }
    }

    fn add_user_bubble(&self, text: &str) -> gtk::Label {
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
        l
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
