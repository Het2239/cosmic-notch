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
use super::views::apps::AppsView;
use super::views::control::ControlView;
use super::views::drive::DriveView;
use super::views::gemini::GeminiView;
use super::views::google::{self as gviews, GoogleViews};
use super::views::focus::{Action as FocusAction, FocusView};
use super::views::home::{self as hviews, HomeView};
use super::views::idle::{Peek, PeekImage};
use super::views::media::MediaView;
use super::views::shelf::ShelfView;
use crate::config::{self, Config, Look, NotchColor, OpenOn, Slot, Style};
use crate::gemini::Context;
use crate::tools::Tools;
use crate::lyrics::Lyrics;
use crate::media::mpris::{self, Event};
use crate::media::{Command, MediaState, Status};

/// The surface never resizes; the pill animates inside it (plan.md 4.1).
const SURFACE_W: i32 = 760;
const SURFACE_H: i32 = 560;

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
const WATER_PEEK_S: u64 = 8;
const FOCUS_PEEK_S: u64 = 8;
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
    /// The Home tab: the day and weather, reminders, water, notifications.
    home: Rc<HomeView>,
    schedule: crate::schedule::Store,
    peek_queue: RefCell<std::collections::VecDeque<Queued>>,
    last_water_peek: Cell<i64>,
    /// The Focus tab, the timer, and whether the timer turned DND on.
    focus_view: Rc<FocusView>,
    focus: RefCell<crate::focus::Focus>,
    focus_dnd: Cell<bool>,
    /// The Drive tab.
    drive: Rc<DriveView>,
    /// The Apps tab: launcher and window switcher.
    apps: Rc<AppsView>,
    win_cmd: tokio::sync::mpsc::UnboundedSender<crate::system::windows::Command>,
    windows: RefCell<crate::system::windows::State>,
    /// Screenshots and recording; when the running recording started.
    capture_cmd: tokio::sync::mpsc::UnboundedSender<crate::capture::Command>,
    rec_since: Cell<Option<std::time::Instant>>,
    /// The system monitor, and how often it samples now.
    sysmon_cmd: tokio::sync::mpsc::UnboundedSender<crate::sysmon::Command>,
    monitor_every: Cell<Option<Duration>>,
    /// The Shelf tab: dropped files and the clipboard history.
    shelf: Rc<ShelfView>,
    /// Files are being dragged over the notch.
    drop_hover: Cell<bool>,
    /// Opened from a shortcut (`cosmic-notch clipboard`): closes when focus leaves.
    shortcut_open: Cell<bool>,
    finance_cmd: tokio::sync::mpsc::UnboundedSender<crate::finance::Command>,
    /// Phone transfer (LocalSend), if on.
    phone_cmd: Option<tokio::sync::mpsc::UnboundedSender<crate::localsend::Command>>,
    /// The pointer is over the pill (not just the wider drop strip).
    hovering: Cell<bool>,
    /// A drop just landed: the drag's leave mustn't close the notch.
    dropped: Cell<bool>,
    /// Where the weather is for; changes refetch.
    weather_place: tokio::sync::mpsc::UnboundedSender<crate::weather::Place>,
    /// The AI's functions; kept up to date with what the notch sees.
    tools: Tools,
    css: gtk::CssProvider,
    /// Blur behind the glass (mac look), once the surface exists.
    blur: RefCell<Option<super::blur::Blur>>,
    blur_tried: Cell<bool>,
    /// Faded out for a focused fullscreen window.
    fullscreen_hidden: Cell<bool>,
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
        let (drive_rx, drive_cmd) = crate::google::drive::start(google_account.clone());
        // Windows, screen capture and the system monitor (Apps tab, Control tab, AI).
        let (win_rx, win_cmd) = crate::system::windows::start();
        let (capture_rx, capture_cmd) = crate::capture::start();
        let (sysmon_rx, sysmon_cmd) = crate::sysmon::start();
        tools.set_desktop(win_cmd.clone(), capture_cmd.clone());
        tools.set_google(google_account, confirm_tx);
        // Reminders and water (Home tab and AI), and other apps' notifications.
        let (schedule, schedule_rx) = crate::schedule::Store::load();
        tools.set_schedule(schedule.clone());
        let notify_rx = crate::notify::start();
        let (weather_rx, weather_place) =
            crate::weather::start(weather_place(&cfg.weather), Duration::from_secs(u64::from(cfg.weather.poll_min.max(5)) * 60));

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

        // The watchlist (Home tab, `markets` slot, AI).
        let (finance_rx, finance_cmd) = crate::finance::start(finance_settings(&cfg.finance));
        let home = {
            let (m1, m2, m3) = (me.clone(), me.clone(), me.clone());
            HomeView::new(
                schedule.clone(),
                move || {
                    if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                        n.retarget();
                    }
                },
                move |tab| {
                    if let Some(n) = m2.get().and_then(|w| w.upgrade()) {
                        n.expanded.show_tab(tab);
                    }
                },
                move |key| {
                    let Some(n) = m3.get().and_then(|w| w.upgrade()) else { return };
                    let tx = n.finance_cmd.clone();
                    crate::runtime::handle().spawn(async move {
                        match crate::finance::set_key(&key).await {
                            Ok(()) => {
                                let _ = tx.send(crate::finance::Command::KeyChanged);
                            }
                            Err(e) => eprintln!("[cosmic-notch] Finnhub key: {e}"),
                        }
                    });
                },
            )
        };

        let focus_view = {
            let m1 = me.clone();
            FocusView::new(move |a| {
                if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                    n.on_focus_action(a);
                }
            })
        };
        let (focus_cmd_tx, focus_cmd_rx) = async_channel::unbounded();
        tools.set_focus(focus_cmd_tx, crate::quicklog::folder(&cfg.log.folder));

        let (clip_rx, clip_cmd) = crate::system::clipboard::start();
        tools.set_clipboard(clip_cmd.clone());
        let shelf = {
            let (m1, m2) = (me.clone(), me.clone());
            ShelfView::new(
                clip_cmd,
                move || {
                    if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                        n.retarget();
                    }
                },
                move || {
                    if let Some(n) = m2.get().and_then(|w| w.upgrade()) {
                        n.collapse();
                        n.peek(Queued::new(Peek::text("edit-copy-symbolic", "Copied"), "shelf", 2));
                    }
                },
            )
        };

        // Phone transfer: LocalSend devices on the network.
        let (phone_rx, phone_cmd) = if cfg.phone.enabled {
            let (rx, tx) = crate::localsend::start(phone_settings(&cfg.phone));
            (Some(rx), Some(tx))
        } else {
            (None, None)
        };
        shelf.phone.set_cmd(phone_cmd.clone());
        tools.set_phone(phone_cmd.clone());

        let drive = {
            let (m1, m2, m3) = (me.clone(), me.clone(), me.clone());
            let gcmd = google_cmd.clone();
            DriveView::new(
                drive_cmd,
                move || {
                    if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                        n.retarget();
                    }
                },
                move || {
                    let _ = gcmd.send(crate::google::Command::SignIn(None));
                },
                move |tab| {
                    if let Some(n) = m2.get().and_then(|w| w.upgrade()) {
                        n.expanded.show_tab(tab);
                    }
                },
                move |link| {
                    if let Some(n) = m3.get().and_then(|w| w.upgrade()) {
                        n.shelf.copy_text(link);
                    }
                },
            )
        };
        {
            let d = drive.clone();
            let flash = shelf.phone.clone();
            shelf.set_on_drive(move |paths| {
                flash.flash("Uploading to Google Drive…", false);
                d.upload(paths);
            });
        }

        let apps = {
            let (m1, m2, m3) = (me.clone(), me.clone(), me.clone());
            AppsView::new(
                win_cmd.clone(),
                move || {
                    if let Some(n) = m1.get().and_then(|w| w.upgrade()) {
                        n.collapse();
                    }
                },
                move || {
                    if let Some(n) = m2.get().and_then(|w| w.upgrade()) {
                        n.retarget();
                    }
                },
                move |c| {
                    if let Some(n) = m3.get().and_then(|w| w.upgrade()) {
                        n.capture(c);
                    }
                },
            )
        };

        let idle = IdleView::new();
        let expanded = ExpandedView::new(&[
            ("home", "Home", home.root.clone().upcast()),
            ("music", "Music", media.root.clone().upcast()),
            ("calendar", "Calendar", google.calendar.clone().upcast()),
            ("mail", "Mail", google.mail.clone().upcast()),
            ("drive", "Drive", drive.root.clone().upcast()),
            ("focus", "Focus", focus_view.root.clone().upcast()),
            ("shelf", "Shelf", shelf.root.clone().upcast()),
            ("apps", "Apps", apps.root.clone().upcast()),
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
            weather_place,
            focus_view,
            focus: RefCell::new(crate::focus::Focus::new(focus_settings(&cfg.focus))),
            focus_dnd: Cell::new(false),
            drive,
            apps,
            win_cmd,
            windows: RefCell::default(),
            capture_cmd,
            rec_since: Cell::new(None),
            sysmon_cmd,
            monitor_every: Cell::new(None),
            shelf,
            drop_hover: Cell::new(false),
            shortcut_open: Cell::new(false),
            hovering: Cell::new(false),
            dropped: Cell::new(false),
            phone_cmd,
            finance_cmd,
            tools,
            css,
            blur: RefCell::new(None),
            blur_tried: Cell::new(false),
            fullscreen_hidden: Cell::new(false),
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
                n.scan_phones();
                if n.expanded.current_tab().as_deref() == Some("drive") {
                    n.drive.refresh();
                }
                if n.expanded.current_tab().as_deref() == Some("apps") {
                    n.apps.refresh();
                }
                if n.expanded.current_tab().as_deref() != Some("control") {
                    n.control.hidden(); // the camera mirror goes off
                }
                n.update_monitor();
            }
        });
        let weak = Rc::downgrade(&n);
        n.control.set_on_monitor(move |_| {
            if let Some(n) = weak.upgrade() {
                n.update_monitor();
            }
        });
        let weak = Rc::downgrade(&n);
        n.home.set_on_note(move |app, desktop| {
            if let Some(n) = weak.upgrade() {
                n.open_note_app(app, desktop);
            }
        });
        // Gemini stays open until Esc or a click elsewhere (focus moves away).
        let weak = Rc::downgrade(&n);
        n.window.connect_is_active_notify(move |win| {
            if let Some(n) = weak.upgrade()
                && !win.is_active() && n.state.get() == State::Expanded && (n.on_gemini_tab() || n.shortcut_open.get()) {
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
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            // The debug sample (below) stands in for the real clipboard.
            let sample = std::env::var_os("COSMIC_NOTCH_DEBUG_SHELF").is_some();
            while let Ok(c) = clip_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                if sample {
                    continue;
                }
                n.shelf.push_clip(c);
                n.tools.update_clipboard(n.shelf.recent_texts(10));
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(st) = win_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.apps.set_windows(&st);
                n.tools.update_windows(&st);
                n.windows.replace(st);
                n.update_fullscreen();
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(s) = sysmon_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.control.set_stats(&s);
                n.idle.borrow_mut().set_stats(&s);
            }
        });
        let privacy_rx = crate::system::privacy::start();
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            let mut was_camera = false;
            while let Ok(p) = privacy_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                let camera = p.camera.is_some();
                let app = p.camera.clone().filter(|a| !a.is_empty());
                // Our own mirror isn't "another app" to the mirror page.
                let other = app.clone().filter(|a| a != crate::system::privacy::OWN_MIRROR);
                n.control.set_camera_user(if camera { other } else { None });
                let tip = match (&app, camera, p.mic) {
                    (Some(a), _, true) => format!("Camera and microphone in use · {a}"),
                    (Some(a), _, false) => format!("Camera in use · {a}"),
                    (None, true, true) => "Camera and microphone in use".into(),
                    (None, true, false) => "Camera in use".into(),
                    _ => "Microphone in use".into(),
                };
                n.idle.borrow_mut().set_privacy(camera, p.mic, &tip);
                // Only the closed pill changes width (collapsing resizes it
                // anyway); resizing while open could close it under the pointer.
                if n.state.get() != State::Expanded {
                    n.retarget();
                }
                if camera && !was_camera {
                    let text = app.map_or("Camera on".to_owned(), |a| format!("Camera on · {a}"));
                    n.peek(Queued::new(Peek::text("camera-web-symbolic", &text), "control", 3));
                }
                was_camera = camera;
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(u) = capture_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_capture(u);
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(u) = drive_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_drive(u);
            }
        });
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(u) = finance_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_finance(u);
            }
        });
        if let Some(rx) = phone_rx {
            let weak = Rc::downgrade(&n);
            glib::spawn_future_local(async move {
                while let Ok(e) = rx.recv().await {
                    let Some(n) = weak.upgrade() else { break };
                    n.on_phone(e);
                }
            });
        }
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(u) = weather_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_weather(u);
            }
        });
        // The AI starts and stops the focus timer.
        let weak = Rc::downgrade(&n);
        glib::spawn_future_local(async move {
            while let Ok(c) = focus_cmd_rx.recv().await {
                let Some(n) = weak.upgrade() else { break };
                n.on_focus_action(match c {
                    crate::focus::Command::Start(m) => FocusAction::Start(m),
                    crate::focus::Command::Stop => FocusAction::Stop,
                    crate::focus::Command::PauseResume => FocusAction::PauseResume,
                    crate::focus::Command::Skip => FocusAction::Skip,
                    crate::focus::Command::LogChanged => {
                        n.refresh_log();
                        continue;
                    }
                });
            }
        });
        n.refresh_log();
        n.update_focus_ui();
        // Reminders and water.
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
            n.update_glance();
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
                n.update_glass();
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
                    match (tab, page.parse::<usize>()) {
                        ("gemini", _) if page == "voice" => n.gemini.show_voice_settings(), // "gemini:voice"
                        (_, Ok(p)) => n.control.show_page(p.saturating_sub(1)),
                        (_, Err(_)) => n.control.show_named(page, gtk::StackTransitionType::None), // "control:camera"
                    }
                }
            });
            // COSMIC_NOTCH_DEBUG_MUSIC=1 plays a made-up song with synced lyrics.
            if std::env::var_os("COSMIC_NOTCH_DEBUG_MUSIC").is_some() {
                let weak = Rc::downgrade(&n);
                glib::timeout_add_local_once(Duration::from_millis(300), move || {
                    if let Some(n) = weak.upgrade() {
                        n.show_sample_music();
                    }
                });
            }
            // COSMIC_NOTCH_DEBUG_REC=1 shows a recording in progress (nothing is recorded).
            if std::env::var_os("COSMIC_NOTCH_DEBUG_REC").is_some() {
                let weak = Rc::downgrade(&n);
                glib::timeout_add_local_once(Duration::from_millis(500), move || {
                    if let Some(n) = weak.upgrade() {
                        n.on_capture(crate::capture::Update::Recording(true));
                    }
                });
            }
            // COSMIC_NOTCH_DEBUG_FOCUS=<minutes> starts the focus timer.
            if let Some(m) = std::env::var_os("COSMIC_NOTCH_DEBUG_FOCUS") {
                let m = m.to_string_lossy().parse().ok();
                let weak = Rc::downgrade(&n);
                glib::timeout_add_local_once(Duration::from_millis(500), move || {
                    if let Some(n) = weak.upgrade() {
                        n.on_focus_action(FocusAction::Start(m));
                    }
                });
            }
            // COSMIC_NOTCH_DEBUG_GOOGLE=1 fills Calendar and Mail with made-up data.
            if std::env::var_os("COSMIC_NOTCH_DEBUG_GOOGLE").is_some() {
                let weak = Rc::downgrade(&n);
                glib::timeout_add_local_once(Duration::from_millis(1000), move || {
                    if let Some(n) = weak.upgrade() {
                        n.google.show_sample();
                        n.drive.show_sample();
                    }
                });
            }
            // COSMIC_NOTCH_DEBUG_SHELF=1 fills the clipboard history with made-up items.
            if std::env::var_os("COSMIC_NOTCH_DEBUG_SHELF").is_some() {
                let weak = Rc::downgrade(&n);
                glib::timeout_add_local_once(Duration::from_millis(800), move || {
                    if let Some(n) = weak.upgrade() {
                        use crate::system::clipboard::Content;
                        for t in [
                            "https://open-meteo.com/en/docs",
                            "fn main() {\n    println!(\"hello, notch\");\n}",
                            "Meeting notes: ship the shelf on Friday, then start on phone transfer with LocalSend. Ask about the cassette look.",
                            "sudo apt install libgtk-4-dev",
                        ] {
                            n.shelf.push_clip(Content::Text(t.into()));
                        }
                        if let Ok(b) = std::fs::read("/usr/share/icons/hicolor/256x256/apps/brave-browser.png") {
                            n.shelf.push_clip(Content::Png(b));
                        }
                        n.shelf.push_clip(Content::Text("Pinned: 221B Baker Street".into()));
                        n.shelf.toggle_pin_first();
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
                let ms = std::env::var("COSMIC_NOTCH_DEBUG_PNG_MS").ok().and_then(|m| m.parse().ok()).unwrap_or(3000);
                glib::timeout_add_local_once(Duration::from_millis(ms), move || {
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
        if old.focus != new.focus {
            self.focus.borrow_mut().settings = focus_settings(&new.focus);
        }
        self.focus_view.set_work_min(new.focus.work_min);
        if old.log != new.log {
            self.tools.set_log_folder(crate::quicklog::folder(&new.log.folder));
            self.refresh_log();
        }
        if old.weather != new.weather {
            let _ = self.weather_place.send(weather_place(&new.weather));
        }
        let c = &new.notch;
        let first = self.placed_style.get().is_none();

        if first || old.notch.look != c.look {
            super::look::set_icons(&gdk::Display::default().expect("display"), c.look == Look::Mac);
            self.apply_theme(theme::load());
            self.update_glass();
        }

        if first || old.notch.fast_animations != c.fast_animations {
            let s = self.springs.borrow().with_speed(c.fast_animations);
            self.springs.replace(s);
        }

        {
            let mut idle = self.idle.borrow_mut();
            idle.set_slots(c.idle_left, c.idle_right);
            idle.refresh(self.theme.borrow().military_time);
        }
        crate::google::set_drive_enabled(new.google.drive);
        self.shelf.set_drive_enabled(new.google.drive);
        let tabs: Vec<String> = if new.google.drive {
            c.tabs.clone()
        } else {
            let all: Vec<String> = crate::config::ALL_TABS.iter().map(|t| (*t).to_owned()).collect();
            let list = if c.tabs.is_empty() { &all } else { &c.tabs };
            list.iter().filter(|t| *t != "drive").cloned().collect()
        };
        self.expanded.set_tabs(&tabs);
        self.update_monitor(); // an idle slot may need it now
        if old.finance != new.finance {
            let _ = self.finance_cmd.send(crate::finance::Command::Settings(finance_settings(&new.finance)));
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
            s.alpha.set_target(self.shown_alpha());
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

    fn mac(&self) -> bool {
        self.cfg.borrow().notch.look == Look::Mac
    }

    fn apply_theme(&self, mut t: Theme) {
        let mac = self.mac();
        if mac {
            t.accent = super::look::MAC_BLUE;
        }
        let mut css = theme::css(&t);
        if mac {
            css.push_str(&super::look::css(&theme::hex(&t.accent)));
        }
        self.css.load_from_string(&css);
        self.idle.borrow_mut().refresh(t.military_time);
        self.google.set_military_time(t.military_time);
        self.home.set_military_time(t.military_time);
        self.shelf.set_military_time(t.military_time);
        self.drive.set_military_time(t.military_time);
        self.theme.replace(t);
        self.update_fill();
    }

    /// Glass on or off for the look; sets up the blur the first time.
    fn update_glass(&self) {
        if !self.mac() {
            if let Some(b) = self.blur.borrow_mut().as_mut() {
                b.set(None);
            }
            self.shape.set_glass(None);
            return;
        }
        if !self.blur_tried.get() && self.window.surface().is_some() {
            self.blur_tried.set(true);
            let b = super::blur::Blur::new(self.window.upcast_ref());
            if b.is_none() {
                eprintln!("[cosmic-notch] no background blur from the compositor; using denser glass");
            }
            self.blur.replace(b);
        }
        // Without blur, more opaque so text stays readable over busy windows.
        let alpha = if self.blur.borrow().is_some() { 0.64 } else { 0.88 };
        self.shape.set_glass(Some(alpha));
        self.update_blur();
    }

    fn update_blur(&self) {
        if let Some(b) = self.blur.borrow_mut().as_mut() {
            let pill = if self.mac() { super::shape::blur_pill(&self.geom(), self.window.width() as f32) } else { None };
            b.set(pill);
        }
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
            (_, Some(t)) if on_music => Fill::Tinted(t),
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
        if std::env::var_os("COSMIC_NOTCH_DEBUG_MUSIC").is_some() {
            return; // the sample below stands in for the real players
        }
        let state_changed = matches!(ev, Event::State(_));
        self.on_media_event(ev);
        if state_changed {
            self.update_glance();
        }
    }

    fn on_media_event(self: &Rc<Self>, ev: Event) {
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

    /// The debug sample for the Music tab (COSMIC_NOTCH_DEBUG_MUSIC).
    fn show_sample_music(self: &Rc<Self>) {
        let track = crate::media::Track {
            bus: "sample".into(),
            identity: "Sample Player".into(),
            title: "Paper Lanterns".into(),
            artist: "The Quiet Hours".into(),
            album: "Night Market".into(),
            art_url: Some("sample://art".into()),
            length_us: Some(222_000_000),
            track_id: None,
            status: crate::media::Status::Playing,
            position_us: 11_000_000,
            position_at: std::time::Instant::now(),
            rate: 1.0,
            can_next: true,
            can_prev: true,
            can_seek: true,
            can_play_pause: true,
            shuffle: Some(false),
            repeat: Some(crate::media::Repeat::Playlist),
        };
        let lines = [
            "Streetlights hum a song we used to know",
            "Paper lanterns drifting slow",
            "Every window holds a little glow",
            "And I'm not ready yet to go",
            "Hold the night a little longer",
            "Let the morning wait outside",
            "",
            "Paper lanterns, carry us home",
        ];
        let lyrics = Lyrics { synced: lines.iter().enumerate().map(|(i, l)| (i as i64 * 4000, (*l).to_owned())).collect(), plain: None };
        // An olive cover, drawn: a soft diagonal gradient.
        let (w, h) = (96usize, 96usize);
        let mut px = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let t = (x + y) as f32 / (w + h) as f32;
                px.extend_from_slice(&[(150.0 - 60.0 * t) as u8, (165.0 - 50.0 * t) as u8, (95.0 - 40.0 * t) as u8, 255]);
            }
        }
        let tex = gdk::MemoryTexture::new(w as i32, h as i32, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(px), w * 4);
        let st = MediaState { players: vec![("sample".into(), "Sample Player".into())], active: Some(track) };
        self.media.set_state(&st);
        self.media_state.replace(st);
        self.media.set_lyrics(Some(&lyrics));
        self.lyrics.replace(Some((String::new(), Some(lyrics))));
        self.set_art(Some(("sample://art".into(), Some(tex.upcast()), Some(gdk::RGBA::new(0.55, 0.62, 0.36, 1.0)))));
        self.idle.borrow_mut().set_media(true);
        self.retarget();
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
            n.focus_tick();
            n.tick_recording();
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
    /// Fades the notch out while the focused window is fullscreen on the
    /// notch's monitor (its workspace is the one showing there), and back in
    /// after. Open, it stays (a shortcut opened it on purpose).
    fn update_fullscreen(self: &Rc<Self>) {
        let hide = self.cfg.borrow().notch.hide_in_fullscreen && {
            let ws = self.workspaces.borrow();
            let shown = ws.group_for(self.connector().as_deref()).and_then(|g| g.workspaces.iter().find(|x| x.active)).map(|x| x.name.clone());
            fullscreen_here(&self.windows.borrow(), shown.as_deref())
        };
        if self.fullscreen_hidden.replace(hide) == hide {
            return;
        }
        if self.state.get() != State::Expanded {
            self.springs.borrow_mut().alpha.set_target(self.shown_alpha());
            self.start_ticking();
        }
        if !hide && self.peek_tab.get().is_none() && self.state.get() == State::Idle && !self.peek_queue.borrow().is_empty() {
            self.next_peek(); // what came in meanwhile
        }
    }

    /// Opacity the notch rests at: none while hidden for fullscreen.
    fn shown_alpha(&self) -> f32 {
        if self.fullscreen_hidden.get() && self.state.get() != State::Expanded { 0.0 } else { 1.0 }
    }

    fn show_workspaces(self: &Rc<Self>) {
        self.update_fullscreen();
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
                s.alpha.set_target(self.shown_alpha());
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
        self.update_blur();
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
            let region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(x0, 0, (x1 - x0).max(1), y1));
            // Closed (or while a drag is over it), the reserved strip beside
            // the pill (empty desktop) takes input too, so files dragged to
            // the top of the screen find the notch.
            if (self.state.get() == State::Idle || self.drop_hover.get()) && self.reserve.is_visible() {
                let strip = self.reserved_strip();
                let _ = region.union_rectangle(&cairo::RectangleInt::new(0, 0, SURFACE_W, strip));
            }
            region
        };
        surface.set_input_region(Some(&region));
    }

    fn expand(self: &Rc<Self>) {
        cancel(&self.open_timer);
        cancel(&self.close_timer);
        if self.state.replace(State::Expanded) == State::Expanded {
            return;
        }
        if self.fullscreen_hidden.get() {
            self.springs.borrow_mut().alpha.set_target(1.0); // opened over a fullscreen window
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
        self.scan_phones();
        self.update_glance();
        if self.expanded.current_tab().as_deref() == Some("drive") {
            self.drive.refresh();
        }
        if self.expanded.current_tab().as_deref() == Some("apps") {
            self.apps.refresh();
        }
        self.update_monitor();
    }

    fn collapse(self: &Rc<Self>) {
        cancel(&self.open_timer);
        cancel(&self.close_timer);
        if self.state.replace(State::Idle) == State::Idle {
            return;
        }
        if self.fullscreen_hidden.get() {
            self.springs.borrow_mut().alpha.set_target(0.0); // back out of the way
        }
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.shortcut_open.set(false);
        self.expanded.root.set_can_target(false);
        self.idle.borrow().root.set_can_target(true);
        cancel(&self.media_timer); // nothing ticks while closed
        self.control.reset();
        self.apps.clear_search();
        self.update_monitor();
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
        // Hover counts over the pill only: the closed notch's input area
        // is wider than the pill so that drags find it.
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_enter(move |_, x, y| {
            if let Some(n) = weak.upgrade() {
                n.pointer_at(x, y);
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, x, y| {
            if let Some(n) = weak.upgrade() {
                n.pointer_at(x, y);
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(n) = weak.upgrade()
                && n.hovering.replace(false)
            {
                n.on_leave();
            }
        });
        self.window.add_controller(motion);

        // Any drag reaching the notch opens the Shelf at once, ready for the drop.
        let dnd = gtk::DropControllerMotion::new();
        let weak = Rc::downgrade(self);
        dnd.connect_enter(move |_, _, _| {
            if let Some(n) = weak.upgrade() {
                n.dropped.set(false);
                n.drop_hover.set(true);
                // Already open on Drive: the drop is an upload, stay there.
                let on_drive = n.state.get() == State::Expanded && n.expanded.current_tab().as_deref() == Some("drive");
                n.expand();
                if !on_drive {
                    n.expanded.show_tab("shelf");
                }
                n.shelf.set_drop_hover(true);
            }
        });
        let weak = Rc::downgrade(self);
        dnd.connect_leave(move |_| {
            if let Some(n) = weak.upgrade() {
                n.drop_hover.set(false);
                n.shelf.set_drop_hover(false);
                n.update_input_region();
                // Dragged away without dropping: close as on a normal leave.
                if !n.dropped.replace(false) && !n.hovering.get() {
                    n.on_leave();
                }
            }
        });
        self.window.add_controller(dnd);

        // Files dropped anywhere on the notch land on the shelf (a device
        // chip in the Shelf tab takes its own drops first).
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        drop.connect_enter(|_, _, _| gdk::DragAction::COPY);
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let Some(n) = weak.upgrade() else { return false };
            n.dropped.set(true);
            n.drop_hover.set(false);
            n.shelf.set_drop_hover(false);
            let Ok(list) = value.get::<gdk::FileList>() else { return false };
            let paths: Vec<_> = list.files().iter().filter_map(|f| f.path()).collect();
            if paths.is_empty() {
                return false;
            }
            n.shelf.add_files(paths);
            true
        });
        self.window.add_controller(drop);

        // A click on the closed notch opens it at once, in either mode.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, x, y| {
            if let Some(n) = weak.upgrade()
                && n.state.get() == State::Idle
                && n.over_pill(x, y)
            {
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

    /// Height of the reserved strip at the top of the surface.
    fn reserved_strip(&self) -> i32 {
        let cfg = self.cfg.borrow();
        let idle_h = cfg.notch.idle_height() as i32;
        match cfg.notch.style {
            Style::Hanging => idle_h,
            // The surface starts below the gap; the strip ends one gap below the pill.
            Style::Floating => idle_h + cfg.notch.floating_gap,
        }
        .clamp(1, SURFACE_H)
    }

    /// The pointer is over the drawn pill (the open notch is all pill).
    fn over_pill(&self, x: f64, y: f64) -> bool {
        if self.state.get() == State::Expanded {
            return true;
        }
        let (bx, by, bw, bh) = self.shape.geom().bounds(SURFACE_W as f32);
        let (x, y) = (x as f32, y as f32);
        x >= bx && x <= bx + bw && y >= by && y <= by + bh
    }

    /// Pointer moved: hover starts or ends at the pill's edge.
    fn pointer_at(self: &Rc<Self>, x: f64, y: f64) {
        let inside = self.over_pill(x, y);
        if self.hovering.replace(inside) != inside {
            if inside {
                self.on_enter();
            } else {
                self.on_leave();
            }
        }
    }

    fn on_leave(self: &Rc<Self>) {
        cancel(&self.open_timer);
        // The AI tab, and a Wi-Fi password being typed, don't close when
        // the pointer wanders off.
        if self.state.get() != State::Expanded
            || self.on_gemini_tab()
            || self.control.is_typing()
            || self.home.is_typing()
            || self.focus_view.is_typing()
            || self.shelf.is_typing()
            || self.drive.is_typing()
            || self.apps.is_typing()
            || self.shelf.is_dragging()
            || self.drop_hover.get()
        {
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
                self.drive.set_signed_in(st == crate::google::Status::SignedIn);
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
                self.drive.sign_in_failed();
                self.google.set_error(&e);
            }
        }
        self.update_glance();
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
        // Held while hidden for a fullscreen window; shown when it ends.
        let next = if self.state.get() == State::Idle && !self.fullscreen_hidden.get() { self.peek_queue.borrow_mut().pop_front() } else { None };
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

    // ---- focus and quick log ------------------------------------------------

    fn on_focus_action(self: &Rc<Self>, a: FocusAction) {
        let now = crate::schedule::now();
        match a {
            FocusAction::Start(m) => {
                self.count_partial_focus(now);
                self.focus.borrow_mut().start(now, m);
                self.focus_dnd(true);
            }
            FocusAction::PauseResume => {
                let state = self.focus.borrow().state;
                match state {
                    crate::focus::State::Stopped => {
                        self.focus.borrow_mut().start(now, None);
                        self.focus_dnd(true);
                    }
                    crate::focus::State::Running { .. } => self.focus.borrow_mut().pause(now),
                    crate::focus::State::Paused { phase, .. } => {
                        self.focus.borrow_mut().resume(now);
                        self.focus_dnd(phase == crate::focus::Phase::Work);
                    }
                }
            }
            FocusAction::Skip => {
                let sw = self.focus.borrow_mut().skip(now);
                if let Some(sw) = sw {
                    self.on_focus_switch(sw, true);
                }
            }
            FocusAction::Stop => {
                self.count_partial_focus(now);
                self.focus.borrow_mut().stop();
                self.focus_dnd(false);
            }
            FocusAction::Log(text) => {
                let dir = crate::quicklog::folder(&self.cfg.borrow().log.folder);
                if let Err(e) = crate::quicklog::add(&dir, &text) {
                    eprintln!("[cosmic-notch] quick log: {e}");
                }
                self.refresh_log();
            }
            FocusAction::OpenLog => {
                let dir = crate::quicklog::folder(&self.cfg.borrow().log.folder);
                let _ = std::fs::create_dir_all(&dir);
                crate::ui::launch(&["xdg-open", &dir.to_string_lossy()]);
            }
        }
        self.update_focus_ui();
    }

    /// Focus time spent in a round that's being cut short still counts.
    fn count_partial_focus(&self, now: i64) {
        use crate::focus::{Phase, State};
        let spent = match self.focus.borrow().state {
            State::Running { phase: Phase::Work, until, total } => total - (until - now).max(0),
            State::Paused { phase: Phase::Work, left, total } => total - left,
            _ => 0,
        };
        if spent >= 60 {
            self.schedule.add_focus(spent, false);
        }
    }

    fn focus_tick(self: &Rc<Self>) {
        if self.focus.borrow().state == crate::focus::State::Stopped {
            return;
        }
        let sw = self.focus.borrow_mut().tick(crate::schedule::now());
        if let Some(sw) = sw {
            self.on_focus_switch(sw, false);
        }
        self.update_focus_ui();
    }

    fn on_focus_switch(self: &Rc<Self>, sw: crate::focus::Switch, skipped: bool) {
        use crate::focus::Phase;
        if sw.finished == Phase::Work {
            self.schedule.add_focus(sw.spent, !skipped);
        }
        self.focus_dnd(sw.next == Phase::Work && !sw.waiting);
        let mins = |p: Phase| {
            let c = &self.cfg.borrow().focus;
            if p == Phase::LongBreak { c.long_break_min } else { c.short_break_min }
        };
        let text = match (sw.finished, sw.next) {
            (Phase::Work, next) => format!("Focus round done · {} min break", mins(next)),
            (_, _) if sw.waiting => "Break's over · start the next round when ready".to_owned(),
            _ => "Break's over · back to focus".to_owned(),
        };
        if !skipped {
            let mut item = Queued::new(Peek::text("alarm-symbolic", &text), "focus", FOCUS_PEEK_S);
            item.sound = true;
            item.keep = true;
            self.peek(item);
        }
    }

    /// The app is quitting: undo what the focus timer changed.
    pub fn shutdown(&self) {
        self.focus_dnd(false);
    }

    /// DND on for focus (only if it was off), and back off afterwards.
    fn focus_dnd(&self, on: bool) {
        use crate::system::dnd;
        if on {
            if self.cfg.borrow().focus.auto_dnd && !self.focus_dnd.get() && !dnd::read() && dnd::write(true).is_ok() {
                self.focus_dnd.set(true);
            }
        } else if self.focus_dnd.replace(false) {
            let _ = dnd::write(false);
        }
    }

    fn update_focus_ui(self: &Rc<Self>) {
        let d = self.focus.borrow().display(crate::schedule::now());
        let was = self.idle.borrow().width();
        self.idle.borrow_mut().set_focus(d.map(|d| (d.progress, crate::focus::mmss(d.left), d.phase != crate::focus::Phase::Work)).as_ref().map(|(p, t, b)| (*p, t.as_str(), *b)));
        self.focus_view.set_display(d, self.schedule.focus_today());
        self.tools.update_focus(d.map(|d| {
            let state = if d.paused { "paused" } else { "running" };
            format!("{} {state}, {} left", d.phase.label(), crate::focus::mmss(d.left))
        }));
        if (self.idle.borrow().width() - was).abs() > 0.5 {
            self.retarget();
        }
        self.update_glance();
    }

    fn refresh_log(&self) {
        let dir = crate::quicklog::folder(&self.cfg.borrow().log.folder);
        self.focus_view.set_log(&crate::quicklog::today(&dir));
    }

    fn on_weather(self: &Rc<Self>, u: crate::weather::Update) {
        use crate::weather::Update;
        match u {
            Update::Weather(w) => {
                self.home.set_weather(Ok(&w));
                self.control.set_weather(Some(&w));
                self.tools.update_weather(Some(&w));
                self.idle.borrow_mut().set_weather(format!("{} {}", w.temp_text(), w.describe()));
            }
            Update::NeedsPlace(note) => {
                self.home.set_weather(Err(&note));
                self.control.set_weather(None);
                self.tools.update_weather(None);
                self.idle.borrow_mut().set_weather(String::new());
            }
            Update::Error(e) => eprintln!("[cosmic-notch] weather: {e}"),
        }
        self.retarget();
    }

    // ---- apps, windows, capture, system monitor ---------------------------------

    /// `cosmic-notch apps`: the Apps tab, ready to type an app's name.
    pub fn open_apps(self: &Rc<Self>) {
        self.expand();
        self.expanded.show_tab("apps");
        self.apps.refresh();
        self.shortcut_open.set(true);
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(n) = weak.upgrade() {
                if n.state.get() == State::Expanded {
                    n.window.set_keyboard_mode(KeyboardMode::OnDemand);
                }
                n.apps.focus_search();
            }
        });
        self.apps.focus_search();
    }

    /// Screenshots and recordings start with the notch closed, so it isn't in them.
    pub fn capture(self: &Rc<Self>, c: crate::capture::Command) {
        use crate::capture::Command;
        let stopping = matches!(c, Command::StopRecording) || (matches!(c, Command::ToggleRecording) && self.rec_since.get().is_some());
        if stopping {
            let _ = self.capture_cmd.send(c);
            return;
        }
        let wait = if self.state.get() == State::Expanded { 450 } else { 0 };
        self.collapse();
        let tx = self.capture_cmd.clone();
        glib::timeout_add_local_once(Duration::from_millis(wait), move || {
            let _ = tx.send(c);
        });
    }

    fn on_capture(self: &Rc<Self>, u: crate::capture::Update) {
        use crate::capture::Update;
        match u {
            Update::Shot(path) => {
                // Also on the clipboard, ready to paste.
                if let Ok(t) = gdk::Texture::from_filename(&path)
                    && let Some(d) = gdk::Display::default()
                {
                    d.clipboard().set_texture(&t);
                }
                self.shelf.add_files(vec![path]);
                self.peek(Queued::new(Peek::text("camera-photo-symbolic", "Screenshot saved · copied and on the Shelf"), "shelf", 3));
            }
            Update::Saved(path) => {
                let size = std::fs::metadata(&path).map(|m| crate::sysmon::bytes(m.len())).unwrap_or_default();
                self.shelf.add_files(vec![path]);
                self.peek(Queued::new(Peek::text("media-record-symbolic", &format!("Recording saved · {size} · on the Shelf")), "shelf", 4));
            }
            Update::Recording(on) => {
                self.rec_since.set(on.then(std::time::Instant::now));
                self.apps.set_recording(on);
                self.tools.update_recording(on);
                self.idle.borrow_mut().set_recording(on.then_some("0:00"));
                self.retarget();
            }
            Update::Cancelled => {}
            Update::Error(e) => {
                eprintln!("[cosmic-notch] {e}");
                self.peek(Queued::new(Peek::text("dialog-warning-symbolic", &e), "apps", 5));
            }
        }
    }

    /// Once a second while recording: the time in the closed notch.
    fn tick_recording(&self) {
        if let Some(t) = self.rec_since.get() {
            let s = t.elapsed().as_secs();
            let text = if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) };
            self.idle.borrow_mut().set_recording(Some(&text));
        }
    }

    /// Samples while the monitor page or an idle slot shows the numbers.
    fn update_monitor(&self) {
        let page = self.state.get() == State::Expanded
            && self.expanded.current_tab().as_deref() == Some("control")
            && self.control.monitor_shown();
        let every = if page {
            Some(Duration::from_secs(2))
        } else if self.idle.borrow().uses_monitor() {
            Some(Duration::from_secs(3))
        } else {
            None
        };
        if self.monitor_every.replace(every) != every {
            let _ = self.sysmon_cmd.send(crate::sysmon::Command::Every(every));
        }
    }

    /// A notification was clicked: bring its app to the front (or start it).
    fn open_note_app(self: &Rc<Self>, app: &str, desktop: Option<&str>) {
        let key = super::views::apps::window_for_note(&self.windows.borrow(), app, desktop);
        if let Some(k) = key {
            let _ = self.win_cmd.send(crate::system::windows::Command::Activate(k));
            self.collapse();
        } else if super::views::apps::launch_for_note(desktop) {
            self.collapse();
        }
    }

    // ---- Drive -----------------------------------------------------------------

    fn on_drive(self: &Rc<Self>, u: crate::google::drive::Update) {
        use crate::google::drive::Update;
        let failed = matches!(u, Update::UploadFailed(..));
        let done = matches!(u, Update::Uploaded(_) | Update::UploadFailed(..));
        if let Some(text) = self.drive.apply(u) {
            if done {
                self.shelf.phone.flash(&text, failed);
            }
            let icon = if failed { "dialog-warning-symbolic" } else { "folder-remote-symbolic" };
            self.peek(Queued::new(Peek::text(icon, &text), "drive", 4));
        }
    }

    // ---- finance and the day at a glance ------------------------------------

    fn on_finance(self: &Rc<Self>, u: crate::finance::Update) {
        use crate::finance::Update;
        match u {
            Update::Quotes(q) => {
                self.home.set_quotes(&q);
                if !q.iter().any(|x| matches!(x.symbol.kind, crate::finance::Kind::Stock(_))) {
                    self.home.set_needs_key(false);
                }
                let texts: Vec<String> = q.iter().map(|x| format!("{} {} {}", x.symbol.label, x.short_price(), x.change_text().replace(' ', ""))).collect();
                let was = self.idle.borrow().width();
                self.idle.borrow_mut().set_markets(texts);
                if self.idle.borrow().shows_markets() && (self.idle.borrow().width() - was).abs() > 0.5 {
                    self.retarget();
                }
                self.tools.update_quotes(q.iter().map(|x| (x.symbol.label.clone(), x.price_text(), x.change_text())).collect());
            }
            Update::NeedsKey => self.home.set_needs_key(true),
            Update::Error(e) => {
                eprintln!("[cosmic-notch] finance: {e}");
                self.home.set_market_error(&e);
            }
        }
    }

    /// Fills the Home tab's cards from what the notch knows.
    fn update_glance(&self) {
        let now = crate::schedule::now();
        let mil = self.theme.borrow().military_time;
        let signed_in = self.google.signed_in();
        let next = self.google.events().iter().filter(|e| !e.all_day && e.end > now).min_by_key(|e| e.start).map(|e| {
            let when = if e.is_now(now) {
                let end = hviews::due_text(e.end, now, mil);
                if end.starts_with("in ") { format!("Now · ends {end}") } else { format!("Now · until {end}") }
            } else {
                hviews::due_text(e.start, now, mil)
            };
            (e.title.clone(), when)
        });
        let tasks = self.google.open_tasks().map(|t| (t.len(), t.first().map(|x| x.title.clone()).unwrap_or_default()));
        let mail = self.google.inbox().map(|i| (i.unread, i.latest.first().map(|m| m.from.clone()).unwrap_or_default()));
        let focus = self.focus.borrow().display(now).map(|d| {
            let left = format!("{} left{}", crate::focus::mmss(d.left), if d.paused { " · paused" } else { "" });
            (d.phase.label().to_string(), left)
        });
        let playing = self
            .media_state
            .borrow()
            .active
            .as_ref()
            .filter(|t| !t.title.is_empty())
            .map(|t| (t.title.clone(), t.artist.clone(), t.status == Status::Playing));
        self.home.set_glance(hviews::Glance { next, tasks, mail, signed_in, focus, playing });
    }

    // ---- phone transfer ------------------------------------------------------

    /// Looks for devices when the Shelf is opened.
    fn scan_phones(&self) {
        if self.expanded.current_tab().as_deref() == Some("shelf")
            && let Some(tx) = &self.phone_cmd
        {
            let _ = tx.send(crate::localsend::Command::Scan);
        }
    }

    fn on_phone(self: &Rc<Self>, e: crate::localsend::Event) {
        use crate::localsend::Event;
        let phone = &self.shelf.phone;
        match e {
            Event::Ready { alias } => phone.set_alias(&alias),
            Event::Error(e) => phone.set_error(&e),
            Event::Devices(list) => {
                self.tools.update_phone_devices(list.iter().map(|d| (d.fingerprint.clone(), d.alias.clone())).collect());
                phone.set_devices(list);
            }
            Event::Ask(r) => {
                phone.ask(&r);
                if self.state.get() == State::Expanded {
                    self.expanded.show_tab("shelf");
                } else {
                    let what = match (&r.text, r.files.len()) {
                        (Some(_), _) => "a message".to_string(),
                        (None, 1) => r.files[0].0.clone(),
                        (None, k) => format!("{k} files"),
                    };
                    let mut q = Queued::new(Peek::text(r.from.icon(), &format!("{} wants to send {what}", r.from.alias)), "shelf", 30);
                    q.sound = true;
                    q.keep = true;
                    self.peek(q);
                }
            }
            Event::AskGone(id) => {
                phone.ask_gone(id);
                self.peek_queue.borrow_mut().retain(|q| q.tab != "shelf" || !q.keep);
            }
            Event::Text { from, text } => {
                self.shelf.copy_text(&text);
                phone.done(&format!("Copied the message from {from}"), false);
                self.peek(Queued::new(Peek::text("edit-copy-symbolic", &format!("Copied text from {from}")), "shelf", 4));
            }
            Event::Progress { peer, sending, done, total } => phone.progress(&peer, sending, done, total),
            Event::Received { from, paths } => {
                let n = paths.len();
                self.shelf.add_files(paths);
                let what = if n == 1 { "a file".to_string() } else { format!("{n} items") };
                phone.done(&format!("Received {what} from {from}: it's on the shelf"), false);
                let mut q = Queued::new(Peek::text("folder-download-symbolic", &format!("Received {what} from {from}")), "shelf", 5);
                q.sound = true;
                self.peek(q);
            }
            Event::Sent { to, files } => {
                let what = if files == 1 { "1 item".to_string() } else { format!("{files} items") };
                phone.done(&format!("Sent {what} to {to}"), false);
                self.peek(Queued::new(Peek::text("object-select-symbolic", &format!("Sent to {to}")), "shelf", 3));
            }
            Event::Failed { peer, sending, why } => {
                let text = match (sending, peer.is_empty()) {
                    (true, true) => format!("Couldn't send: {why}"),
                    (true, false) => format!("Couldn't send to {peer}: {why}"),
                    (false, _) => format!("Receiving stopped: {why}"),
                };
                phone.done(&text, true);
                self.peek(Queued::new(Peek::text("dialog-warning-symbolic", &text), "shelf", 5));
            }
        }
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

    /// Every 10 s: due reminders and water.
    fn tick_schedule(self: &Rc<Self>) {
        let now = crate::schedule::now();
        for r in self.schedule.take_due(now) {
            let mut item = Queued::new(Peek::text("alarm-symbolic", &format!("Reminder · {}", r.text)), "home", REMINDER_PEEK_S);
            item.sound = true;
            item.keep = true;
            self.peek(item);
        }
        let water = self.cfg.borrow().water.clone();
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
        if self.state.get() == State::Expanded && self.expanded.current_tab().as_deref() == Some("home") {
            self.home.refresh(); // "in 5 min" moves on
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

    /// `cosmic-notch clipboard`: the Shelf tab, ready to search the clipboard history.
    pub fn open_clipboard(self: &Rc<Self>) {
        self.expand();
        self.expanded.show_tab("shelf");
        self.shortcut_open.set(true);
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(n) = weak.upgrade() {
                if n.state.get() == State::Expanded {
                    n.window.set_keyboard_mode(KeyboardMode::OnDemand);
                }
                n.shelf.focus_search();
            }
        });
        self.shelf.focus_search();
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

fn finance_settings(c: &crate::config::FinanceConfig) -> crate::finance::Settings {
    crate::finance::Settings {
        watch: c.watch.iter().filter_map(|s| crate::finance::parse(s)).collect(),
        currency: if c.currency.trim().is_empty() { "usd".into() } else { c.currency.trim().to_lowercase() },
        every: Duration::from_secs(u64::from(c.poll_min.max(1)) * 60),
    }
}

fn phone_settings(c: &crate::config::PhoneConfig) -> crate::localsend::Settings {
    let folder = if c.folder.trim().is_empty() {
        glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
    } else {
        let f = c.folder.trim();
        f.strip_prefix("~/").map(|r| glib::home_dir().join(r)).unwrap_or_else(|| std::path::PathBuf::from(f))
    };
    let alias = if c.alias.trim().is_empty() { glib::host_name().to_string() } else { c.alias.trim().to_owned() };
    crate::localsend::Settings { alias, port: c.port, folder }
}

fn focus_settings(c: &crate::config::FocusConfig) -> crate::focus::Settings {
    crate::focus::Settings {
        work: c.work_min,
        short_break: c.short_break_min,
        long_break: c.long_break_min,
        rounds: c.rounds,
        auto_start_work: c.auto_start_work,
    }
}

fn weather_place(c: &crate::config::WeatherConfig) -> crate::weather::Place {
    crate::weather::Place { city: c.city.clone(), lat: c.latitude, lon: c.longitude, fahrenheit: c.fahrenheit }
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

/// The focused window is fullscreen on the workspace `shown` on the notch's
/// monitor (`None`: not known, so assume it is).
fn fullscreen_here(st: &crate::system::windows::State, shown: Option<&str>) -> bool {
    st.windows.iter().find(|w| w.active).is_some_and(|w| {
        w.fullscreen && !w.minimized && match (w.workspace.as_deref(), shown) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::windows::{State as Windows, Window};

    fn w(active: bool, fullscreen: bool, ws: Option<&str>) -> Window {
        Window {
            key: 1,
            app_id: "mpv".into(),
            title: "video".into(),
            active,
            minimized: false,
            maximized: false,
            fullscreen,
            workspace: ws.map(Into::into),
            workspace_key: None,
        }
    }

    #[test]
    fn hides_only_for_a_focused_fullscreen_window_here() {
        let st = |v: Vec<Window>| Windows { windows: v, ..Default::default() };
        assert!(fullscreen_here(&st(vec![w(true, true, Some("1"))]), Some("1")));
        assert!(!fullscreen_here(&st(vec![w(true, true, Some("2"))]), Some("1")), "another monitor's workspace");
        assert!(!fullscreen_here(&st(vec![w(false, true, Some("1")), w(true, false, Some("1"))]), Some("1")), "fullscreen but not focused");
        assert!(fullscreen_here(&st(vec![w(true, true, None)]), Some("1")), "unknown workspace counts as here");
        assert!(!fullscreen_here(&st(vec![]), None));
    }
}
