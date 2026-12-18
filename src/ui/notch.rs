//! The notch window and its behaviour: states, spring animation, hover and
//! click, Esc, input region, styles, live config and theme reload.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::anim::Spring;
use super::shape::{Fill, Geom, NotchShape};
use super::theme::{self, Theme};
use super::views::expanded::{self, ExpandedView};
use super::views::idle::IdleView;
use crate::config::{self, Config, NotchColor, OpenOn, Style};

/// The surface never resizes; the pill animates inside it (plan.md 4.1).
const SURFACE_W: i32 = 660;
const SURFACE_H: i32 = 440;

const COLLAPSE_DELAY_MS: u64 = 400;
const SHOULDER: f32 = 10.0;
const EXPANDED_RADIUS: f32 = 28.0;
/// Spring speed-up for `fast_animations`.
const FAST: f32 = 2.0;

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
    shape: NotchShape,
    idle: RefCell<IdleView>,
    expanded: ExpandedView,
    css: gtk::CssProvider,

    cfg: RefCell<Config>,
    theme: RefCell<Theme>,
    state: Cell<State>,
    /// The style the layer surface is placed for right now.
    placed_style: Cell<Option<Style>>,
    /// A style change waiting for the fade-out to finish.
    pending_style: Cell<Option<Style>>,
    placed_monitor: RefCell<Option<String>>,

    springs: RefCell<Springs>,
    ticking: Cell<bool>,
    open_timer: RefCell<Option<glib::SourceId>>,
    close_timer: RefCell<Option<glib::SourceId>>,
    reload_timer: RefCell<Option<glib::SourceId>>,
    watchers: RefCell<Vec<gio::FileMonitor>>,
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

        let idle = IdleView::new();
        let expanded = ExpandedView::new();
        expanded.root.set_can_target(false);
        let shape = NotchShape::new(&idle.root, &expanded.root);
        window.set_child(Some(&shape));

        let css = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().expect("no display"),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let fast = cfg.notch.fast_animations;
        let n = Rc::new(Self {
            window,
            shape,
            idle: RefCell::new(idle),
            expanded,
            css,
            cfg: RefCell::new(Config::default()),
            theme: RefCell::new(theme::load()),
            state: Cell::new(State::Idle),
            placed_style: Cell::new(None),
            pending_style: Cell::new(None),
            placed_monitor: RefCell::new(None),
            springs: RefCell::new(Springs::new(fast)),
            ticking: Cell::new(false),
            open_timer: RefCell::new(None),
            close_timer: RefCell::new(None),
            reload_timer: RefCell::new(None),
            watchers: RefCell::new(Vec::new()),
        });

        let t = n.theme.borrow().clone(); // release the borrow before apply_theme replaces it
        n.apply_theme(t);
        n.apply_config(cfg);
        n.connect_input();
        n.watch_files();
        n.start_clock();

        let weak = Rc::downgrade(&n);
        n.window.connect_map(move |win| {
            if let Some(n) = weak.upgrade() {
                n.update_input_region();
                if let Some(r) = win.renderer() {
                    eprintln!("[cosmic-notch] renderer: {}", r.type_().name());
                }
            }
        });
        n.window.present();

        // Debug aid for screenshots: open the notch shortly after start.
        if std::env::var_os("COSMIC_NOTCH_DEBUG_EXPAND").is_some() {
            let weak = Rc::downgrade(&n);
            glib::timeout_add_local_once(Duration::from_millis(1200), move || {
                if let Some(n) = weak.upgrade() {
                    n.expand();
                }
            });
        }
        n
    }

    // ---- config and theme ------------------------------------------------

    fn apply_config(self: &Rc<Self>, new: Config) {
        let old = self.cfg.replace(new.clone());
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

        if *self.placed_monitor.borrow() != Some(c.monitor.clone()) {
            self.place_on_monitor(&c.monitor);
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

        self.update_fill();
        self.retarget();
    }

    fn apply_theme(&self, t: Theme) {
        self.css.load_from_string(&theme::css(&t));
        self.idle.borrow_mut().refresh(t.military_time);
        self.theme.replace(t);
        self.update_fill();
    }

    fn update_fill(&self) {
        let accent = self.theme.borrow().accent;
        let fill = match self.cfg.borrow().notch.color {
            NotchColor::Black => Fill::Black,
            NotchColor::AccentSoft => Fill::AccentSoft(accent),
            NotchColor::AccentFull => Fill::AccentFull(accent),
        };
        self.shape.set_fill(fill);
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
            // 0: COSMIC keeps us clear of the panel by itself.
            Style::Floating => {
                self.window.set_exclusive_zone(0);
                self.window.set_margin(Edge::Top, self.cfg.borrow().notch.floating_gap);
            }
        }
        self.placed_style.set(Some(style));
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
            State::Expanded => (expanded::WIDTH as f32, expanded::HEIGHT as f32, EXPANDED_RADIUS),
        }
    }

    fn retarget(self: &Rc<Self>) {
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
            (expanded::WIDTH, expanded::HEIGHT),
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

        self.shape.set_geom(self.geom());
        self.update_input_region();
        moving
    }

    fn geom(&self) -> Geom {
        let s = self.springs.borrow();
        let style = self.placed_style.get().unwrap_or(Style::Hanging);
        let (w, h, r) = (s.w.value.max(0.0), s.h.value.max(0.0), s.radius.value.max(0.0));
        let idle_h = self.cfg.borrow().notch.idle_height();
        let p = ((h - idle_h) / (expanded::HEIGHT as f32 - idle_h)).clamp(0.0, 1.0);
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
        // OnDemand: Esc works once the notch has keyboard focus (e.g. after
        // a click in it); it never steals focus just from hovering.
        self.window.set_keyboard_mode(KeyboardMode::OnDemand);
        self.idle.borrow().root.set_can_target(false);
        self.expanded.root.set_can_target(true);
        self.retarget();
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
        self.retarget();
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
            if let Some(n) = weak.upgrade() {
                if n.state.get() == State::Idle {
                    n.expand();
                }
            }
        });
        self.shape.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(n) = weak.upgrade() {
                    n.collapse();
                    return glib::Propagation::Stop;
                }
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
        if self.state.get() != State::Expanded {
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
