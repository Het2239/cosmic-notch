//! The notch window and its behaviour: states, spring animation, hover and
//! click, Esc, input region, styles, live config and theme reload, and the
//! link to the media watcher.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::anim::Spring;
use super::shape::{Fill, Geom, NotchShape};
use super::theme::{self, Theme};
use super::views::expanded::ExpandedView;
use super::views::idle::IdleView;
use super::views::control::ControlView;
use super::views::gemini::GeminiView;
use super::views::google::{self as gviews, GoogleViews};
use super::views::home::{self as hviews, HomeView};
use super::views::idle::{Peek, PeekImage};
use super::views::media::MediaView;
use crate::config::{self, Config, NotchColor, OpenOn, Slot, Style};
use crate::gemini::Context;
use crate::tools::Tools;
use crate::lyrics::Lyrics;
use crate::media::mpris::{self, Event};
use crate::media::{Command, MediaState, Status};

/// The surface never resizes; the pill animates inside it (plan.md 4.1).
const SURFACE_W: i32 = 760;
const SURFACE_H: i32 = 440;

const COLLAPSE_DELAY_MS: u64 = 400;
const SHOULDER: f32 = 10.0;
/// Fallback open height before the content has been measured.
const EXPANDED_MIN_H: f32 = 120.0;
const EXPANDED_RADIUS: f32 = 28.0;
/// Tab title of the AI page (Pango markup: a purple sparkle).
const AI_TAB_TITLE: &str = "<span foreground=\"#9B72CB\">✦</span> AI";
/// How fast the AI glow turns while it works, degrees per second.
const GLOW_SPEED: f32 = 140.0;

/// Spring speed-up for `fast_animations`.
const FAST: f32 = 2.0;
/// How long a peek stays in the closed notch.
const MEETING_PEEK_S: u64 = 8;
const MAIL_PEEK_S: u64 = 6;
/// Reminders stay up this long (they also play a sound).
const REMINDER_PEEK_S: u64 = 20;
const PRAYER_PEEK_S: u64 = 10;
const WATER_PEEK_S: u64 = 8;
/// Peeks waiting their turn; older ones are dropped beyond this.
const PEEK_QUEUE_MAX: usize = 6;
const REMINDER_SOUND: &str = "/usr/share/sounds/freedesktop/stereo/complete.oga";

/// A peek waiting to be shown.
struct Queued {
    peek: Peek,
    tab: &'static str,
    secs: u64,
    sound: bool,
    /// Wait for the notch to close rather than being dropped (reminders).
    keep: bool,
}

impl Queued {
    fn new(peek: Peek, tab: &'static str, secs: u64) -> Self {
        Queued { peek, tab, secs, sound: false, keep: false }
    }
}

/// Opening the Calendar or Mail tab checks again, at most this often.
const TAB_REFRESH: Duration = Duration::from_secs(60);

/// How often the open Music tab updates its seek bar and lyrics.
const MEDIA_TICK_MS: u64 = 250;

/// Album art for a URL, as a GPU texture, and its tint.
type ArtState = (String, Option<gdk::Texture>, Option<gdk::RGBA>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Expanded,
}

struct Springs {
    w: Spring,
    h: Spring,
    radius: Spring,
    alpha: Spring,
}

impl Springs {
    fn new(fast: bool) -> Self {
        let f = if fast { FAST } else { 1.0 };
        Self {
            w: Spring::bouncy(0.0).sped_up(f),
            h: Spring::bouncy(0.0).sped_up(f),
            radius: Spring::bouncy(0.0).sped_up(f),
            alpha: Spring::smooth(0.0).sped_up(f),
        }
    }

    /// Same motion state, new speed.
    fn with_speed(&self, fast: bool) -> Self {
        let mut n = Self::new(fast);
        for (new, old) in [(&mut n.w, &self.w), (&mut n.h, &self.h), (&mut n.radius, &self.radius), (&mut n.alpha, &self.alpha)] {
            new.value = old.value;
            new.velocity = old.velocity;
            new.target = old.target;
        }
        n
    }

    /// Ticks all; true while any is still moving.
    fn tick(&mut self, dt: f32) -> bool {
        let a = self.w.tick(dt);
        let b = self.h.tick(dt);
        let c = self.radius.tick(dt);
        let d = self.alpha.tick(dt);
        a || b || c || d
    }
}

pub struct Notch {
    window: gtk::ApplicationWindow,
    /// An invisible full-width strip that keeps windows below the closed
    /// notch (`reserve_top`), as COSMIC's panel did.
    reserve: gtk::ApplicationWindow,
    shape: NotchShape,
    idle: RefCell<IdleView>,
    expanded: ExpandedView,
    media: MediaView,
    gemini: Rc<GeminiView>,
    control: Rc<ControlView>,
    /// The Calendar and Mail tabs.
    google: Rc<GoogleViews>,
    google_cmd: tokio::sync::mpsc::UnboundedSender<crate::google::Command>,
    /// The peek showing in the closed notch: the tab it belongs to.
    peek_tab: Cell<Option<&'static str>>,
    peek_timer: RefCell<Option<glib::SourceId>>,
    /// Meetings already announced (id and start).
    peeked: RefCell<std::collections::HashSet<String>>,
    /// Unread mail already seen (None until the first check).
    seen_mail: RefCell<Option<std::collections::HashSet<String>>>,
    last_google_refresh: Cell<Option<std::time::Instant>>,
    /// The Home tab: reminders, water, prayer times, notifications.
    home: Rc<HomeView>,
    schedule: crate::schedule::Store,
    peek_queue: RefCell<std::collections::VecDeque<Queued>>,
    last_water_peek: Cell<i64>,
    /// Prayers already announced ("2026-12-19 3").
    prayer_peeked: RefCell<std::collections::HashSet<String>>,
    /// The AI's functions; kept up to date with what the notch sees.
    tools: Tools,
    css: gtk::CssProvider,
    /// Colours taken from the album art (seek bar, play button).
    tint_css: gtk::CssProvider,

    cfg: RefCell<Config>,
    theme: RefCell<Theme>,
    state: Cell<State>,
    /// The style the layer surface is placed for right now.
    placed_style: Cell<Option<Style>>,
    /// A style change waiting for the fade-out to finish.
    pending_style: Cell<Option<Style>>,
    placed_monitor: RefCell<Option<String>>,
    /// All workspace groups; the notch shows its monitor's.
    workspaces: RefCell<crate::system::workspaces::State>,

    springs: RefCell<Springs>,
    /// The AI glow around the pill, and its rotation (degrees).
    glow: RefCell<Spring>,
    glow_phase: Cell<f32>,
    /// The AI is thinking or answering.
    ai_busy: Cell<bool>,
    /// Height of the open notch: its content's natural height.
    expanded_h: Cell<f32>,
    ticking: Cell<bool>,
    open_timer: RefCell<Option<glib::SourceId>>,
    close_timer: RefCell<Option<glib::SourceId>>,
    reload_timer: RefCell<Option<glib::SourceId>>,
    watchers: RefCell<Vec<gio::FileMonitor>>,

    media_cmd: tokio::sync::mpsc::UnboundedSender<Command>,
    media_state: RefCell<MediaState>,
    art: RefCell<Option<ArtState>>,
    /// Lyrics for this song key.
    lyrics: RefCell<Option<(String, Option<Lyrics>)>>,
    media_timer: RefCell<Option<glib::SourceId>>,
}

impl Notch {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        let cfg = config::load().unwrap_or_else(|e| {
            eprintln!("[cosmic-notch] config error, using defaults: {e}");
            Config::default()
        });

        let window = gtk::ApplicationWindow::new(app);
        window.add_css_class("notch-surface");
        window.set_decorated(false);
        window.set_resizable(false);
        window.set_default_size(SURFACE_W, SURFACE_H);
        window.init_layer_shell();
        window.set_namespace(Some("cosmic-notch"));
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Top, true);
        window.set_keyboard_mode(KeyboardMode::None);

        let reserve = gtk::ApplicationWindow::new(app);
        reserve.add_css_class("notch-surface");
        reserve.set_decorated(false);
        reserve.set_default_size(1, 1);
        reserve.set_child(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        reserve.init_layer_shell();
        reserve.set_namespace(Some("cosmic-notch-reserve"));
        reserve.set_layer(Layer::Bottom);
        reserve.set_anchor(Edge::Top, true);
        reserve.set_anchor(Edge::Left, true);
        reserve.set_anchor(Edge::Right, true);
        reserve.set_keyboard_mode(KeyboardMode::None);
        reserve.connect_map(|w| {
            if let Some(s) = w.surface() {
                s.set_input_region(Some(&cairo::Region::create())); // never takes clicks
            }
        });

        let (media_rx, media_cmd) = mpris::start(cfg.media.preferred_player.clone(), cfg.media.lyrics);
        let media = MediaView::new(media_cmd.clone());

        // System backends (Control tab, closed notch, AI tools).
        let (sys_rx, sys_cmd) = crate::system::start();
        let (ws_rx, ws_cmd) = crate::system::workspaces::start();
        let (tray_rx, tray_cmd) = crate::system::tray::start();
        let tools = Tools::new(sys_cmd.clone(), media_cmd.clone(), ws_cmd.clone());
        // Google: Calendar and Mail tabs, peeks, and the AI's calendar and mail tools.
        let google_account = crate::google::Google::default();
        let (google_rx, google_cmd) = crate::google::start(
            google_account.clone(),
            Duration::from_secs(u64::from(cfg.google.calendar_poll_min.max(1)) * 60),
            Duration::from_secs(u64::from(cfg.google.gmail_poll_min.max(1)) * 60),
        );
        let (confirm_tx, confirm_rx) = async_channel::unbounded();
        tools.set_google(google_account, confirm_tx);
        // Reminders and water (Home tab and AI), and other apps' notifications.
        let (schedule, schedule_rx) = crate::schedule::Store::load();
        tools.set_schedule(schedule.clone());
        let notify_rx = crate::notify::start();

        // The Gemini view needs the notch (for context and resizing), which
        // doesn't exist yet: it gets a handle that is filled in below.
        let me: Rc<std::cell::OnceCell<std::rc::Weak<Notch>>> = Rc::default();
        let gemini = {
            let (m1, m2, m3) = (me.clone(), me.clone(), me.clone());
            GeminiView::new(
                cfg.gemini.clone(),
                tools.clone(),
                move || m1.get().and_then(|w| w.upgrade()).map(|n| n.gemini_context()).unwrap_or_default(),
                move || {
                    if let Some(n) = m2.get().and_then(|w| w.upgrade()) {
                        n.retarget();
                    }
                },
                move |busy| {
                    if let Some(n) = m3.get().and_then(|w| w.upgrade()) {
                        n.ai_busy.set(busy);
                        n.update_glow();
                    }
                },
            )
        };

        // Control center: system backends feed the Control tab.
        let control = {
            let (m1, m2) = (me.clone(), me.clone());
            ControlView::new(
                sys_cmd,
                media_cmd.clone(),
                ws_cmd,
                tray_cmd,
                move || {
                    if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                        n.retarget();
                    }
                },
                move || {
                    if let Some(n) = m2.get().and_then(|w| w.upgrade()) {
                        n.collapse();
                    }
                },
            )
        };

        let google = {
            let (m1, m2) = (me.clone(), me.clone());
            GoogleViews::new(
                google_cmd.clone(),
                move || {
                    if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                        n.retarget();
                    }
                },
                move || {
                    if let Some(n) = m2.get().and_then(|w| w.upgrade()) {
                        n.open_gemini();
                        n.gemini.prompt("Summarise my unread email: who it's from and what needs my attention.");
                    }
                },
            )
        };

        let home = {
            let m1 = me.clone();
            HomeView::new(schedule.clone(), move || {
                if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                    n.retarget();
                }
            })
        };

        let idle = IdleView::new();
        let expanded = ExpandedView::new(&[
            ("home", "Home", home.root.clone().upcast()),
            ("music", "Music", media.root.clone().upcast()),
            ("calendar", "Calendar", google.calendar.clone().upcast()),
            ("mail", "Mail", google.mail.clone().upcast()),
            ("control", "Control", control.root.clone().upcast()),
            ("gemini", AI_TAB_TITLE, gemini.root.clone().upcast()),
        ]);
        expanded.root.set_can_target(false);
        let shape = NotchShape::new(&idle.root, &expanded.root);
        window.set_child(Some(&shape));

        let display = gdk::Display::default().expect("no display");
        let css = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let tint_css = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(&display, &tint_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);

        let fast = cfg.notch.fast_animations;
        let n = Rc::new(Self {
            window,
            reserve,
            shape,
            idle: RefCell::new(idle),
            expanded,
            media,
            gemini,
            control,
            google,
            google_cmd,
            peek_tab: Cell::new(None),
            peek_timer: RefCell::new(None),
            peeked: RefCell::default(),
            seen_mail: RefCell::new(None),
            last_google_refresh: Cell::new(None),
            home,
            schedule,
            peek_queue: RefCell::default(),
            last_water_peek: Cell::new(0),
            prayer_peeked: RefCell::default(),
            tools,
            css,
            tint_css,
            cfg: RefCell::new(Config::default()),
            theme: RefCell::new(theme::load()),
            state: Cell::new(State::Idle),
            placed_style: Cell::new(None),
            pending_style: Cell::new(None),
            placed_monitor: RefCell::new(None),
            workspaces: RefCell::default(),
            springs: RefCell::new(Springs::new(fast)),
            glow: RefCell::new(Spring::smooth(0.0)),
            glow_phase: Cell::new(0.0),
            ai_busy: Cell::new(false),
            expanded_h: Cell::new(EXPANDED_MIN_H),
            ticking: Cell::new(false),
            open_timer: RefCell::new(None),
            close_timer: RefCell::new(None),
            reload_timer: RefCell::new(None),
            watchers: RefCell::new(Vec::new()),
            media_cmd,
            media_state: RefCell::new(MediaState::default()),
            art: RefCell::new(None),
            lyrics: RefCell::new(None),
            media_timer: RefCell::new(None),
        });

        let _ = me.set(Rc::downgrade(&n));
        let t = n.theme.borrow().clone(); // release the borrow before apply_theme replaces it
        n.apply_theme(t);
        n.apply_config(cfg);
        n.connect_input();
        n.watch_files();
        n.start_clock();

        let weak = Rc::downgrade(&n);
        n.expanded.connect_tab_changed(move || {
            if let Some(n) = weak.upgrade() {
                n.update_fill();
                n.update_glow();
                n.retarget(); // tabs differ in height
                if n.on_gemini_tab() {
                    n.gemini.focus();
                }
                n.refresh_google_tab();
            }
        });
        // Gemini stays open until Esc or a click elsewhere (focus moves away).
        let weak = Rc::downgrade(&n);
        n.window.connect_is_active_notify(move |win| {
            if let Some(n) = weak.upgrade()
                && !win.is_active() && n.state.get() == State::Expanded && n.on_gemini_tab() {
                    n.collapse();
                }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(u) = sys_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.idle.borrow().apply_status(&u);
                n.tools.update_system(&u);
                n.control.apply(u);
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(u) = tray_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.control.apply_tray(u);
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(st) = ws_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.workspaces.replace(st);
                n.show_workspaces();
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(u) = google_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_google(u);
            }
        });
        // The AI wants to add an event: ask in its tab.
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(c) = confirm_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                if !(n.state.get() == State::Expanded && n.on_gemini_tab()) {
                    n.open_gemini();
                }
                n.gemini.confirm(c);
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while schedule_rx.recv().await.is_ok() {
                let Some(n) = weak.upgrade() else { break };
                n.home.refresh();
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(note) = notify_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_notification(note);
            }
        });
        // Reminders, water and prayer times.
        let weak = Rc::downgrade(&n);
        glib::timeout_add_seconds_local(10, move || {
            let Some(n) = weak.upgrade() else { return glib::ControlFlow::Break };
            n.tick_schedule();
            glib::ControlFlow::Continue
        });
        n.tick_schedule();
        // Meeting peeks and the agenda's "in 5 min" follow the clock.
        let weak = Rc::downgrade(&n);
        glib::timeout_add_seconds_local(30, move || {
            let Some(n) = weak.upgrade() else { return glib::ControlFlow::Break };
            n.check_meeting_peek();
            if n.state.get() == State::Expanded && n.expanded.current_tab().as_deref() == Some("calendar") {
                n.google.render_calendar();
            }
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(ev) = media_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_media(ev);
            }
        });

        let weak = Rc::downgrade(&n);
        n.window.connect_map(move |win| {
            if let Some(n) = weak.upgrade() {
                n.update_input_region();
                n.show_workspaces(); // the monitor is known now
                if let Some(r) = win.renderer() {
                    eprintln!("[cosmic-notch] renderer: {}", r.type_().name());
                }
            }
        });
        n.window.present();

        // Debug aid for screenshots: open the notch shortly after start.
        // COSMIC_NOTCH_DEBUG_EXPAND=<tab> opens that tab (any value: the
        // first); COSMIC_NOTCH_DEBUG_PNG=<file> then renders the notch to a
        // PNG, which works even when the screenshot portal doesn't.
        if let Some(tab) = std::env::var_os("COSMIC_NOTCH_DEBUG_EXPAND") {
            let weak = Rc::downgrade(&n);
            let tab = tab.to_string_lossy().into_owned();
            glib::timeout_add_local_once(Duration::from_millis(1200), move || {
                if let Some(n) = weak.upgrade() && tab != "idle" {
                    n.expand();
                    // "idle" keeps it closed; "control:2" opens the Control tab's second page.
                    let (tab, page) = tab.split_once(':').unwrap_or((&tab, "1"));
                    n.expanded.show_tab(tab);
                    if let Ok(p) = page.parse::<usize>() {
                        n.control.show_page(p.saturating_sub(1));
                    }
                }
            });
            // COSMIC_NOTCH_DEBUG_GOOGLE=1 fills Calendar and Mail with made-up data.
            if std::env::var_os("COSMIC_NOTCH_DEBUG_GOOGLE").is_some() {
                let weak = Rc::downgrade(&n);
                glib::timeout_add_local_once(Duration::from_millis(1000), move || {
                    if let Some(n) = weak.upgrade() {
                        n.google.show_sample();
                    }
                });
            }
            // COSMIC_NOTCH_DEBUG_PEEK=<text> shows a peek instead.
            if let Some(text) = std::env::var_os("COSMIC_NOTCH_DEBUG_PEEK") {
                let weak = Rc::downgrade(&n);
                let text = text.to_string_lossy().into_owned();
                glib::timeout_add_local_once(Duration::from_millis(1200), move || {
                    if let Some(n) = weak.upgrade() {
                        n.peek(Queued::new(Peek::text("x-office-calendar-symbolic", &text), "calendar", 10));
                    }
                });
            }
            if let Some(png) = std::env::var_os("COSMIC_NOTCH_DEBUG_PNG") {
                let weak = Rc::downgrade(&n);
                glib::timeout_add_local_once(Duration::from_millis(3000), move || {
                    if let Some(n) = weak.upgrade() {
                        n.render_png(std::path::Path::new(&png));
                    }
                });
            }
        }
        n
    }

    /// Renders the notch surface (transparent around the pill) to a PNG.
    fn render_png(&self, path: &std::path::Path) {
        let Some(renderer) = self.window.renderer() else {
            eprintln!("[cosmic-notch] render: no renderer");
            return;
        };
        let (w, h) = (self.shape.width(), self.shape.height());
        let snap = gtk::Snapshot::new();
        self.window.snapshot_child(&self.shape, &snap);
        let Some(node) = snap.to_node() else {
            eprintln!("[cosmic-notch] render: nothing drawn (is the screen locked or off?)");
            return;
        };
        let texture = renderer.render_texture(node, Some(&gtk::graphene::Rect::new(0.0, 0.0, w as f32, h as f32)));
        match texture.save_to_png(path) {
            Ok(()) => eprintln!("[cosmic-notch] rendered {}", path.display()),
            Err(e) => eprintln!("[cosmic-notch] render failed: {e}"),
        }
    }

    // ---- config and theme ------------------------------------------------

    fn apply_config(self: &Rc<Self>, new: Config) {
        let old = self.cfg.replace(new.clone());
        self.control.set_config(&new);
        self.home.set_goal(new.water.goal);
        let c = &new.notch;
        let first = self.placed_style.get().is_none();

        if first || old.notch.fast_animations != c.fast_animations {
            let s = self.springs.borrow().with_speed(c.fast_animations);
            self.springs.replace(s);
        }

        {
            let mut idle = self.idle.borrow_mut();
            idle.set_slots(c.idle_left, c.idle_right);
            idle.refresh(self.theme.borrow().military_time);
        }

        if old.gemini != new.gemini {
            self.gemini.set_config(new.gemini.clone());
        }
        if old.media.preferred_player != new.media.preferred_player {
            let _ = self.media_cmd.send(Command::SetPreferred(new.media.preferred_player.clone()));
        }
        if old.media.lyrics != new.media.lyrics {
            let _ = self.media_cmd.send(Command::SetLyrics(new.media.lyrics));
            if !new.media.lyrics {
                self.lyrics.replace(None);
                self.media.set_lyrics(None); // retarget at the end resizes
            }
        }

        // Before placing the notch: floating sits differently without the panel.
        if first || old.desktop.hide_cosmic_panel != new.desktop.hide_cosmic_panel {
            set_cosmic_panel(!new.desktop.hide_cosmic_panel);
            if !first && let Some(style) = self.placed_style.get() {
                self.place_style(style);
            }
        }

        if *self.placed_monitor.borrow() != Some(c.monitor.clone()) {
            self.place_on_monitor(&c.monitor);
            self.show_workspaces();
        }

        if first {
            self.place_style(c.style);
            // Appear: grow in from a smaller pill while fading in.
            let (w, h, r) = self.targets();
            let mut s = self.springs.borrow_mut();
            s.w.snap(w * 0.6);
            s.h.snap(h * 0.6);
            s.radius.snap(r);
            s.alpha.set_target(1.0);
        } else if Some(c.style) != self.placed_style.get() {
            // Fade out, move, then grow back in (see `on_tick`).
            self.pending_style.set(Some(c.style));
            self.springs.borrow_mut().alpha.set_target(0.0);
        } else if c.style == Style::Floating && old.notch.floating_gap != c.floating_gap {
            self.window.set_margin(Edge::Top, c.floating_gap);
        }

        self.update_reserve();
        self.update_fill();
        self.retarget();
    }

    /// Sizes the strip kept free at the top, or drops it.
    fn update_reserve(&self) {
        let cfg = self.cfg.borrow();
        // With COSMIC's panel on, its own zone already does this.
        let wanted = cfg.desktop.reserve_top && !crate::system::panel::is_on();
        if !wanted {
            self.reserve.set_visible(false);
            return;
        }
        let idle_h = cfg.notch.idle_height() as i32;
        let zone = match cfg.notch.style {
            Style::Hanging => idle_h,
            Style::Floating => idle_h + 2 * cfg.notch.floating_gap,
        };
        self.reserve.set_exclusive_zone(zone);
        self.reserve.set_monitor(find_monitor(&cfg.notch.monitor).as_ref());
        if !self.reserve.is_visible() {
            self.reserve.present();
        }
    }

    fn apply_theme(&self, t: Theme) {
        self.css.load_from_string(&theme::css(&t));
        self.idle.borrow_mut().refresh(t.military_time);
        self.google.set_military_time(t.military_time);
        self.home.set_military_time(t.military_time);
        self.theme.replace(t);
        self.update_fill();
    }

    fn update_fill(&self) {
        let accent = self.theme.borrow().accent;
        let color = self.cfg.borrow().notch.color;
        // The open Music tab glows in the album's colour (plan.md 4.2).
        let tint = self.art.borrow().as_ref().and_then(|(_, _, t)| *t);
        let on_music = self.state.get() == State::Expanded
            && self.expanded.current_tab().as_deref() == Some("music")
            && self.media_state.borrow().active.is_some();
        let fill = match (color, tint) {
            (NotchColor::AccentFull, _) => Fill::AccentFull(accent),
            (_, Some(t)) if on_music => Fill::AccentSoft(t),
            (NotchColor::Black, _) => Fill::Black,
            (NotchColor::AccentSoft, _) => Fill::AccentSoft(accent),
        };
        self.shape.set_fill(fill);
    }

    /// Full glow while the AI works (even with the notch closed), a calm
    /// one while its tab is open, none otherwise.
    fn update_glow(self: &Rc<Self>) {
        let target = if self.ai_busy.get() {
            1.0
        } else if self.state.get() == State::Expanded && self.on_gemini_tab() {
            0.55
        } else {
            0.0
        };
        self.glow.borrow_mut().set_target(target);
        self.start_ticking();
    }

    // ---- media ---------------------------------------------------------------

    fn on_media(self: &Rc<Self>, ev: Event) {
        match ev {
            Event::State(st) => {
                let active = st.active.as_ref();
                // Drop art and lyrics that belong to another song.
                let art_url = active.and_then(|t| t.art_url.clone());
                let stale_art = self.art.borrow().as_ref().is_some_and(|(u, ..)| Some(u) != art_url.as_ref());
                if stale_art || art_url.is_none() {
                    self.set_art(None);
                }
                let key = active.map(mpris::song_key);
                let stale_lyrics = self.lyrics.borrow().as_ref().is_some_and(|(k, _)| Some(k) != key.as_ref());
                if stale_lyrics || key.is_none() {
                    self.lyrics.replace(None);
                    self.media.set_lyrics(None); // retarget below picks up the size
                }

                let playing = active.is_some_and(|t| t.status == Status::Playing);
                self.media.set_state(&st);
                self.control.set_media(&st);
                self.tools.update_media(&st);
                self.idle.borrow_mut().set_media(playing);
                self.media_state.replace(st);
                self.update_fill();
                self.retarget();
            }
            Event::Art { url, art } => {
                let current = self.media_state.borrow().active.as_ref().and_then(|t| t.art_url.clone());
                if current.as_deref() != Some(url.as_str()) {
                    return; // the song moved on while it loaded
                }
                let (texture, tint) = match art {
                    Some(a) => {
                        let bytes = glib::Bytes::from_owned(a.rgba);
                        let tex = gdk::MemoryTexture::new(
                            a.width as i32,
                            a.height as i32,
                            gdk::MemoryFormat::R8g8b8a8,
                            &bytes,
                            a.width as usize * 4,
                        );
                        let tint = a.tint.map(|(r, g, b)| gdk::RGBA::new(r, g, b, 1.0));
                        (Some(tex.upcast::<gdk::Texture>()), tint)
                    }
                    None => (None, None),
                };
                self.set_art(Some((url, texture, tint)));
            }
            Event::Lyrics { key, lyrics } => {
                let current = self.media_state.borrow().active.as_ref().map(mpris::song_key);
                if current.as_deref() != Some(key.as_str()) || !self.cfg.borrow().media.lyrics {
                    return;
                }
                let resized = self.media.set_lyrics(lyrics.as_ref());
                self.lyrics.replace(Some((key, lyrics)));
                self.media_tick();
                if resized {
                    self.retarget();
                }
            }
        }
    }

    fn set_art(&self, art: Option<ArtState>) {
        let (texture, tint) = art.as_ref().map_or((None, None), |(_, t, c)| (t.clone(), *c));
        self.idle.borrow().set_art(texture.as_ref(), tint);
        self.media.set_art(texture.as_ref(), tint);
        self.control.set_art(texture.as_ref(), tint);
        let color = tint.map_or_else(|| theme::hex(&self.theme.borrow().accent), |t| theme::hex(&t));
        self.tint_css.load_from_string(&format!(
            ".notch-seek highlight {{ background: {color}; }} .notch-play {{ color: {color}; }}"
        ));
        self.art.replace(art);
        self.update_fill();
    }

    /// Seek bar and lyrics follow the song while the notch is open.
    fn media_tick(&self) {
        let st = self.media_state.borrow();
        let Some(t) = st.active.as_ref() else { return };
        let lyrics = self.lyrics.borrow();
        let ly = lyrics.as_ref().and_then(|(_, l)| l.as_ref());
        self.media.tick(t, ly, self.cfg.borrow().media.lyrics_offset_ms);
    }

    fn start_media_timer(self: &Rc<Self>) {
        cancel(&self.media_timer);
        self.media_tick();
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local(Duration::from_millis(MEDIA_TICK_MS), move || {
            let Some(n) = weak.upgrade() else { return glib::ControlFlow::Break };
            n.media_tick();
            glib::ControlFlow::Continue
        });
        self.media_timer.replace(Some(id));
    }

    /// Reload config and theme shortly after any watched file changes.
    /// Editors often write a file in several steps, hence the debounce.
    fn schedule_reload(self: &Rc<Self>) {
        if let Some(id) = self.reload_timer.take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
            let Some(n) = weak.upgrade() else { return };
            n.reload_timer.replace(None);
            match config::load() {
                Ok(c) => {
                    let changed = c != *n.cfg.borrow();
                    if changed {
                        eprintln!("[cosmic-notch] config reloaded");
                        n.apply_config(c);
                    }
                }
                Err(e) => eprintln!("[cosmic-notch] config not applied: {e}"),
            }
            let t = theme::load();
            if t != *n.theme.borrow() {
                eprintln!("[cosmic-notch] theme changed");
                n.apply_theme(t);
            }
        });
        self.reload_timer.replace(Some(id));
    }

    fn watch_files(self: &Rc<Self>) {
        let mut dirs = vec![config::dir()];
        dirs.extend(theme::watch_dirs());
        for dir in dirs {
            let file = gio::File::for_path(&dir);
            match file.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, None::<&gio::Cancellable>) {
                Ok(m) => {
                    let weak = Rc::downgrade(self);
                    m.connect_changed(move |_, _, _, _| {
                        if let Some(n) = weak.upgrade() {
                            n.schedule_reload();
                        }
                    });
                    self.watchers.borrow_mut().push(m);
                }
                Err(e) => eprintln!("[cosmic-notch] can't watch {}: {e}", dir.display()),
            }
        }
    }

    fn start_clock(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(1, move || {
            let Some(n) = weak.upgrade() else { return glib::ControlFlow::Break };
            let mil = n.theme.borrow().military_time;
            n.idle.borrow_mut().refresh(mil);
            if n.state.get() == State::Expanded {
                n.control.set_military_time(mil);
            }
            glib::ControlFlow::Continue
        });
    }

    // ---- placement ---------------------------------------------------------

    fn place_style(&self, style: Style) {
        match style {
            // -1: ignore the panel's exclusive zone; sit flush with the top edge.
            Style::Hanging => {
                self.window.set_exclusive_zone(-1);
                self.window.set_margin(Edge::Top, 0);
            }
            // 0: COSMIC keeps us clear of the panel by itself. Without the
            // panel: from the top edge, ignoring our own reserved strip.
            Style::Floating => {
                let zone = if crate::system::panel::is_on() { 0 } else { -1 };
                self.window.set_exclusive_zone(zone);
                self.window.set_margin(Edge::Top, self.cfg.borrow().notch.floating_gap);
            }
        }
        self.placed_style.set(Some(style));
    }

    /// The notch's monitor: the configured one, else where COSMIC put it.
    fn connector(&self) -> Option<String> {
        let c = self.cfg.borrow().notch.monitor.clone();
        if !c.is_empty() {
            return Some(c);
        }
        let surface = self.window.surface()?;
        gdk::Display::default()?.monitor_at_surface(&surface)?.connector().map(|c| c.to_string())
    }

    /// Hands this monitor's workspaces to the closed notch and Control tab.
    fn show_workspaces(self: &Rc<Self>) {
        let connector = self.connector();
        let st = self.workspaces.borrow();
        let group = st.group_for(connector.as_deref());
        self.idle.borrow().set_workspaces(group);
        self.control.set_workspaces(group);
        self.tools.update_workspaces(group);
        drop(st);
        let c = self.cfg.borrow();
        let shows_dots = [c.notch.idle_left, c.notch.idle_right].contains(&Slot::Workspaces);
        drop(c);
        if shows_dots {
            self.retarget(); // the closed notch's width follows the count
        }
    }

    fn place_on_monitor(&self, connector: &str) {
        let monitor = if connector.is_empty() { None } else { find_monitor(connector) };
        if !connector.is_empty() && monitor.is_none() {
            eprintln!("[cosmic-notch] monitor {connector:?} not found; letting COSMIC choose");
        }
        self.window.set_monitor(monitor.as_ref());
        self.placed_monitor.replace(Some(connector.to_owned()));
    }

    // ---- state and animation ----------------------------------------------

    /// Width, height and bottom radius for the current state and style.
    fn targets(&self) -> (f32, f32, f32) {
        let cfg = self.cfg.borrow();
        let style = self.placed_style.get().unwrap_or(cfg.notch.style);
        match self.state.get() {
            State::Idle => {
                let h = cfg.notch.idle_height();
                let r = match style {
                    Style::Hanging => (h * 0.33).min(12.0),
                    Style::Floating => h / 2.0,
                };
                (self.idle.borrow().width(), h, r)
            }
            State::Expanded => (self.expanded.width() as f32, self.expanded_h.get(), EXPANDED_RADIUS),
        }
    }

    fn retarget(self: &Rc<Self>) {
        // The open notch is as tall as its content (lyrics, empty page …).
        let eh = (self.expanded.natural_height() as f32).clamp(EXPANDED_MIN_H, SURFACE_H as f32);
        self.expanded_h.set(eh);
        let (w, h, r) = self.targets();
        {
            let mut s = self.springs.borrow_mut();
            s.w.set_target(w);
            s.h.set_target(h);
            s.radius.set_target(r);
        }
        let idle_h = self.cfg.borrow().notch.idle_height() as i32;
        self.shape.set_view_sizes(
            (self.idle.borrow().width() as i32, idle_h),
            (self.expanded.width(), eh as i32),
        );
        self.start_ticking();
    }

    fn start_ticking(self: &Rc<Self>) {
        if self.ticking.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        let last = Cell::new(None::<i64>);
        self.shape.add_tick_callback(move |_, clock| {
            let Some(n) = weak.upgrade() else { return glib::ControlFlow::Break };
            let now = clock.frame_time();
            let dt = last.replace(Some(now)).map_or(1.0 / 60.0, |t| (now - t) as f32 / 1e6);
            if n.on_tick(dt) {
                glib::ControlFlow::Continue
            } else {
                n.ticking.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    /// One animation frame. Returns false once everything has settled.
    fn on_tick(self: &Rc<Self>, dt: f32) -> bool {
        let mut moving = self.springs.borrow_mut().tick(dt);

        // Style change: once faded out, move the surface and grow back in.
        if let Some(style) = self.pending_style.get() {
            if self.springs.borrow().alpha.value < 0.03 {
                self.pending_style.set(None);
                self.place_style(style);
                let (w, h, r) = self.targets();
                let mut s = self.springs.borrow_mut();
                s.w.snap(w * 0.7);
                s.w.set_target(w);
                s.h.snap(h * 0.7);
                s.h.set_target(h);
                s.radius.snap(r);
                s.alpha.set_target(1.0);
            }
            moving = true;
        }

        // The glow turns while the AI works and stops when it's done.
        let glow_moving = self.glow.borrow_mut().tick(dt);
        let busy = self.ai_busy.get();
        if busy {
            self.glow_phase.set((self.glow_phase.get() + GLOW_SPEED * dt) % 360.0);
        }
        self.shape.set_glow(self.glow.borrow().value, self.glow_phase.get());

        self.shape.set_geom(self.geom());
        self.update_input_region();
        moving || glow_moving || busy
    }

    fn geom(&self) -> Geom {
        let s = self.springs.borrow();
        let style = self.placed_style.get().unwrap_or(Style::Hanging);
        let (w, h, r) = (s.w.value.max(0.0), s.h.value.max(0.0), s.radius.value.max(0.0));
        let idle_h = self.cfg.borrow().notch.idle_height();
        let p = ((h - idle_h) / (self.expanded_h.get() - idle_h).max(1.0)).clamp(0.0, 1.0);
        Geom {
            w,
            h,
            bottom_r: r,
            top_r: if style == Style::Floating { r } else { 0.0 },
            shoulder: if style == Style::Hanging { SHOULDER.min(h / 3.0) } else { 0.0 },
            alpha: s.alpha.value.clamp(0.0, 1.0),
            idle_alpha: 1.0 - smoothstep(0.0, 0.35, p),
            expanded_alpha: smoothstep(0.55, 1.0, p),
        }
    }

    /// Only the pill takes input; everything around it is click-through.
    fn update_input_region(&self) {
        let Some(surface) = self.window.surface() else { return };
        let g = self.shape.geom();
        let region = if g.alpha < 0.05 {
            cairo::Region::create() // empty: fully click-through while hidden
        } else {
            let (x, y, w, h) = g.bounds(SURFACE_W as f32);
            let x0 = (x.floor() as i32).clamp(0, SURFACE_W);
            let x1 = ((x + w).ceil() as i32).clamp(0, SURFACE_W);
            let y1 = ((y + h).ceil() as i32).clamp(1, SURFACE_H);
            cairo::Region::create_rectangle(&cairo::RectangleInt::new(x0, 0, (x1 - x0).max(1), y1))
        };
        surface.set_input_region(Some(&region));
    }

    fn expand(self: &Rc<Self>) {
        cancel(&self.open_timer);
        cancel(&self.close_timer);
        if self.state.replace(State::Expanded) == State::Expanded {
            return;
        }
        if !self.cfg.borrow().notch.remember_tab {
            self.expanded.show_first_tab();
        }
        // Opening during a peek goes to what it was about.
        // Waiting notifications are in the Home list now; reminders stay queued.
        self.peek_queue.borrow_mut().retain(|q| q.keep);
        if let Some(tab) = self.peek_tab.take() {
            self.expanded.show_tab(tab);
            cancel(&self.peek_timer);
            self.idle.borrow_mut().set_peek(None);
        }
        // OnDemand: Esc works once the notch has keyboard focus (e.g. after
        // a click in it); it never steals focus just from hovering.
        self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        self.idle.borrow().root.set_can_target(false);
        self.expanded.root.set_can_target(true);
        self.start_media_timer();
        self.update_fill();
        self.update_glow();
        self.retarget();
        self.refresh_google_tab();
    }

    fn collapse(self: &Rc<Self>) {
        cancel(&self.open_timer);
        cancel(&self.close_timer);
        if self.state.replace(State::Idle) == State::Idle {
            return;
        }
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.expanded.root.set_can_target(false);
        self.idle.borrow().root.set_can_target(true);
        cancel(&self.media_timer); // nothing ticks while closed
        self.control.reset();
        self.update_fill();
        self.update_glow();
        self.retarget();
        // Reminders that came while it was open.
        if self.peek_tab.get().is_none() {
            self.next_peek();
        }
    }

    // ---- input ---------------------------------------------------------------

    fn connect_input(self: &Rc<Self>) {
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_enter(move |_, _, _| {
            if let Some(n) = weak.upgrade() {
                n.on_enter();
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(n) = weak.upgrade() {
                n.on_leave();
            }
        });
        self.window.add_controller(motion);

        // A click on the closed notch opens it at once, in either mode.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            if let Some(n) = weak.upgrade()
                && n.state.get() == State::Idle {
                    n.expand();
                }
        });
        self.shape.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape
                && let Some(n) = weak.upgrade() {
                    n.collapse();
                    return glib::Propagation::Stop;
                }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
    }

    fn on_enter(self: &Rc<Self>) {
        cancel(&self.close_timer);
        let (open_on, delay) = {
            let c = self.cfg.borrow();
            (c.notch.open_on, c.notch.hover_delay_ms)
        };
        if self.state.get() != State::Idle || open_on != OpenOn::Hover {
            return;
        }
        cancel(&self.open_timer);
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(delay as u64), move || {
            if let Some(n) = weak.upgrade() {
                n.open_timer.replace(None); // fired; must not be removed again
                n.expand();
            }
        });
        self.open_timer.replace(Some(id));
    }

    fn on_leave(self: &Rc<Self>) {
        cancel(&self.open_timer);
        // The AI tab, and a Wi-Fi password being typed, don't close when
        // the pointer wanders off.
        if self.state.get() != State::Expanded || self.on_gemini_tab() || self.control.is_typing() || self.home.is_typing() {
            return;
        }
        cancel(&self.close_timer);
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(COLLAPSE_DELAY_MS), move || {
            if let Some(n) = weak.upgrade() {
                n.close_timer.replace(None);
                n.collapse();
            }
        });
        self.close_timer.replace(Some(id));
    }
}

impl Notch {
    fn on_google(self: &Rc<Self>, u: crate::google::Update) {
        use crate::google::Update;
        match u {
            Update::Account(st) => {
                eprintln!("[cosmic-notch] Google: {st:?}");
                self.google.set_account(st);
            }
            Update::Calendar(events) => {
                self.google.set_events(events);
                self.check_meeting_peek();
            }
            Update::Tasks(t) => self.google.set_tasks(t),
            Update::Inbox(inbox) => {
                self.mail_peek(&inbox);
                self.google.set_inbox(inbox);
            }
            Update::Error(e) => {
                eprintln!("[cosmic-notch] Google: {e}");
                self.google.set_error(&e);
            }
        }
    }

    /// Opening Calendar or Mail checks for news (not on every switch).
    fn refresh_google_tab(&self) {
        let tab = self.expanded.current_tab();
        if self.state.get() != State::Expanded || !matches!(tab.as_deref(), Some("calendar" | "mail")) || !self.google.signed_in() {
            return;
        }
        let now = std::time::Instant::now();
        if self.last_google_refresh.get().is_some_and(|t| now.duration_since(t) < TAB_REFRESH) {
            return;
        }
        self.last_google_refresh.set(Some(now));
        let _ = self.google_cmd.send(crate::google::Command::Refresh);
    }

    /// "Standup in 5 min" shortly before a meeting.
    fn check_meeting_peek(self: &Rc<Self>) {
        let lead = i64::from(self.cfg.borrow().google.meeting_peek_min) * 60;
        if lead == 0 {
            return;
        }
        let now = glib::DateTime::now_local().map_or(0, |d| d.to_unix());
        let due = self
            .google
            .events()
            .iter()
            .find(|e| !e.all_day && e.start >= now - 60 && e.start - now <= lead && !self.peeked.borrow().contains(&format!("{}@{}", e.id, e.start)))
            .cloned();
        if let Some(e) = due {
            self.peeked.borrow_mut().insert(format!("{}@{}", e.id, e.start));
            let when = if e.start <= now { "now".to_owned() } else { gviews::relative(e.start - now) };
            self.peek(Queued::new(Peek::text("x-office-calendar-symbolic", &format!("{} · {when}", e.title)), "calendar", MEETING_PEEK_S));
        }
    }

    /// New unread mail since the last check.
    fn mail_peek(self: &Rc<Self>, inbox: &crate::google::gmail::Inbox) {
        let ids: std::collections::HashSet<String> = inbox.latest.iter().map(|m| m.id.clone()).collect();
        let Some(seen) = self.seen_mail.replace(Some(ids.clone())) else { return }; // first check: nothing is new
        let fresh: Vec<_> = inbox.latest.iter().filter(|m| !seen.contains(&m.id)).collect();
        let mut keep = seen;
        keep.extend(ids);
        self.seen_mail.replace(Some(keep));
        let Some(m) = fresh.first() else { return };
        if !self.cfg.borrow().google.mail_peeks {
            return;
        }
        let text = if fresh.len() > 1 {
            format!("{} new emails · {}: {}", fresh.len(), m.from, m.subject)
        } else {
            format!("{}: {}", m.from, m.subject)
        };
        self.peek(Queued::new(Peek::text("mail-unread-symbolic", &text), "mail", MAIL_PEEK_S));
    }

    /// Shows a short message in the closed notch (or queues it behind the
    /// one showing); opening the notch during it goes to its tab.
    fn peek(self: &Rc<Self>, item: Queued) {
        if self.state.get() == State::Expanded && !item.keep {
            return; // the open notch shows it anyway
        }
        let mut q = self.peek_queue.borrow_mut();
        q.push_back(item);
        while q.len() > PEEK_QUEUE_MAX {
            q.pop_front();
        }
        drop(q);
        if self.peek_tab.get().is_none() && self.state.get() == State::Idle {
            self.next_peek();
        }
    }

    /// Shows the next waiting peek, or returns to the normal closed notch.
    fn next_peek(self: &Rc<Self>) {
        cancel(&self.peek_timer);
        let next = if self.state.get() == State::Idle { self.peek_queue.borrow_mut().pop_front() } else { None };
        let Some(item) = next else {
            if self.peek_tab.take().is_some() {
                self.idle.borrow_mut().set_peek(None);
                self.retarget();
            }
            return;
        };
        if item.sound && std::path::Path::new(REMINDER_SOUND).exists() {
            crate::ui::launch(&["pw-play", REMINDER_SOUND]);
        }
        self.idle.borrow_mut().set_peek(Some(&item.peek));
        self.peek_tab.set(Some(item.tab));
        self.retarget();
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_secs(item.secs), move || {
            let Some(n) = weak.upgrade() else { return };
            n.peek_timer.replace(None);
            n.next_peek();
        });
        self.peek_timer.replace(Some(id));
    }

    /// Another app's notification: into the Home list, and a one-line peek.
    fn on_notification(self: &Rc<Self>, note: crate::notify::Notification) {
        let cfg = self.cfg.borrow().notifications.clone();
        let ignored = cfg.ignore_apps.iter().any(|a| {
            let a = a.to_lowercase();
            note.app.to_lowercase() == a || note.desktop_entry.as_deref().is_some_and(|d| d.to_lowercase().contains(&a))
        });
        if ignored || note.app == "cosmic-notch test" {
            return;
        }
        let texture = hviews::texture(note.image.as_ref());
        self.home.push_notification(&note, texture.as_ref());
        if !cfg.show || crate::system::dnd::read() {
            return;
        }
        let esc = |t: &str| glib::markup_escape_text(t).to_string();
        let title = if note.summary.is_empty() { note.app.clone() } else { note.summary.clone() };
        let body = if cfg.show_text { note.body.replace('\n', " ") } else { String::new() };
        // "WhatsApp  Sam  are you coming?" (the app dim, the sender bold).
        let mut markup = String::new();
        let mut chars = 0;
        if note.app != title {
            markup.push_str(&format!("<span alpha=\"55%\">{}</span>  ", esc(&note.app)));
            chars += note.app.chars().count() + 2;
        }
        markup.push_str(&format!("<b>{}</b>", esc(&title)));
        chars += title.chars().count();
        if !body.is_empty() {
            markup.push_str(&format!("  <span alpha=\"80%\">{}</span>", esc(&body)));
            chars += body.chars().count() + 2;
        }
        let image = match texture {
            Some(t) => PeekImage::Texture(t),
            None => PeekImage::Icon(hviews::icon_name(note.image.as_ref())),
        };
        self.peek(Queued::new(Peek { image, markup, chars }, "home", u64::from(cfg.peek_seconds.clamp(2, 30))));
    }

    /// Every 10 s: due reminders, water and prayer times.
    fn tick_schedule(self: &Rc<Self>) {
        let now = crate::schedule::now();
        for r in self.schedule.take_due(now) {
            let mut item = Queued::new(Peek::text("alarm-symbolic", &format!("Reminder · {}", r.text)), "home", REMINDER_PEEK_S);
            item.sound = true;
            item.keep = true;
            self.peek(item);
        }
        let (water, prayer) = {
            let c = self.cfg.borrow();
            (c.water.clone(), c.prayer.clone())
        };
        // Water, every N minutes within the hours, until the goal is met.
        if water.remind_every_min > 0 {
            let hour = glib::DateTime::now_local().map_or(0, |d| d.hour()) as u32;
            let due = now - self.last_water_peek.get() >= i64::from(water.remind_every_min) * 60;
            let drunk = self.schedule.water();
            if self.last_water_peek.get() == 0 {
                self.last_water_peek.set(now); // first reminder one interval after start
            } else if due && (water.from_hour..water.to_hour).contains(&hour) && drunk < water.goal {
                self.last_water_peek.set(now);
                let mut item = Queued::new(Peek::text("weather-showers-symbolic", &format!("Time for water · {drunk} of {} glasses", water.goal)), "home", WATER_PEEK_S);
                item.keep = true;
                self.peek(item);
            }
        }
        self.tick_prayer(&prayer, now);
        if self.state.get() == State::Expanded && self.expanded.current_tab().as_deref() == Some("home") {
            self.home.refresh(); // "in 5 min" moves on
        }
    }

    fn tick_prayer(self: &Rc<Self>, p: &crate::config::PrayerConfig, now: i64) {
        let method = crate::prayer::Method::named(&p.method);
        let (Some(method), true) = (method, p.enabled && (p.latitude != 0.0 || p.longitude != 0.0)) else {
            self.home.set_prayer(None);
            return;
        };
        let Ok(d) = glib::DateTime::now_local() else { return };
        let tz = d.utc_offset().as_seconds() as f64 / 3600.0;
        let times = crate::prayer::times(
            (d.year(), d.month() as u32, d.day_of_month() as u32),
            crate::prayer::Place { lat: p.latitude, lng: p.longitude, tz },
            method,
            p.hanafi,
        );
        let midnight = crate::google::calendar::midnight(0);
        let at = |h: f64| midnight + (h * 3600.0).round() as i64;
        // Next prayer today (sunrise isn't one).
        let next = (0..6).filter(|&i| i != 1).find(|&i| times.0[i].is_some_and(|h| at(h) > now));
        self.home.set_prayer(Some((&times, next)));
        if p.peek_min == 0 {
            return;
        }
        if let Some(i) = next
            && let Some(h) = times.0[i]
        {
            let left = at(h) - now;
            let key = format!("{} {i}", d.format("%F").map(|s| s.to_string()).unwrap_or_default());
            if left <= i64::from(p.peek_min) * 60 && !self.prayer_peeked.borrow().contains(&key) {
                self.prayer_peeked.borrow_mut().insert(key);
                let mil = self.theme.borrow().military_time;
                let text = format!("{} at {} · {}", crate::prayer::NAMES[i], crate::prayer::clock(h, mil), gviews::relative(left));
                let mut item = Queued::new(Peek::text("weather-clear-night-symbolic", &text), "home", PRAYER_PEEK_S);
                item.keep = true;
                self.peek(item);
            }
        }
    }

    fn on_gemini_tab(&self) -> bool {
        self.expanded.current_tab().as_deref() == Some("gemini")
    }

    /// Opens the notch on the Gemini tab, ready to type (`cosmic-notch gemini`).
    pub fn open_gemini(self: &Rc<Self>) {
        self.expand();
        self.expanded.show_tab("gemini");
        // Hovering never takes the keyboard, but a shortcut means "I want to
        // type": grab it briefly, then fall back to normal focus handling so
        // a click elsewhere still moves focus away (and closes Gemini).
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(n) = weak.upgrade() {
                if n.state.get() == State::Expanded {
                    n.window.set_keyboard_mode(KeyboardMode::OnDemand);
                }
                n.gemini.focus();
            }
        });
        self.gemini.focus();
    }

    /// `cosmic-notch toggle`: open on the current tab, or close.
    /// `cosmic-notch voice`: opens the AI tab and starts talking; a second
    /// press ends the conversation.
    pub fn voice(self: &Rc<Self>) {
        if self.gemini.voice_active() {
            self.gemini.stop_voice();
            return;
        }
        self.open_gemini();
        self.gemini.toggle_voice();
    }

    pub fn toggle(self: &Rc<Self>) {
        match self.state.get() {
            State::Idle => self.expand(),
            State::Expanded => self.collapse(),
        }
    }

    fn gemini_context(&self) -> Context {
        let mil = self.theme.borrow().military_time;
        let now = glib::DateTime::now_local()
            .ok()
            .and_then(|d| d.format(if mil { "%A %-d %B %Y, %H:%M" } else { "%A %-d %B %Y, %-I:%M %p" }).ok())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let now_playing = self.media_state.borrow().active.as_ref().filter(|t| !t.title.is_empty()).map(|t| {
            let state = if t.status == Status::Playing { "playing" } else { "paused" };
            let by = if t.artist.is_empty() { String::new() } else { format!(" by {}", t.artist) };
            format!("\"{}\"{by} ({state} in {})", t.title, t.identity)
        });
        Context { now, now_playing }
    }
}

/// Shows or hides COSMIC's top panel, saying what happened.
fn set_cosmic_panel(on: bool) {
    use crate::system::panel;
    let result = if on {
        // Only undo what the notch did; a panel the user removed stays away.
        if !panel::hidden_by_us() {
            return;
        }
        panel::restore().map(|done| done.then_some("COSMIC's top panel restored"))
    } else {
        panel::hide().map(|done| done.then_some("COSMIC's top panel hidden (cosmic-notch restore-panel brings it back)"))
    };
    match result {
        Ok(Some(msg)) => eprintln!("[cosmic-notch] {msg}"),
        Ok(None) => {}
        Err(e) => eprintln!("[cosmic-notch] {e}"),
    }
}

fn cancel(timer: &RefCell<Option<glib::SourceId>>) {
    if let Some(id) = timer.take() {
        id.remove();
    }
}

fn find_monitor(connector: &str) -> Option<gdk::Monitor> {
    let monitors = gdk::Display::default()?.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .find(|m| m.connector().as_deref() == Some(connector))
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
