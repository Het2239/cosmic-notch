//! The closed notch: a left and a right slot (clock, date, CPU, RAM,
//! workspace dots, status icons or empty). While media plays it also shows the cover on the left and the
//! bars on the right (the plan's "compact" look), and the media takes the
//! place of the right slot. A peek (next meeting, new mail) briefly takes
//! over the whole closed notch.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::bars::Bars;
use super::status::{StatusIcons, WorkspaceDots};
use crate::config::Slot;
use crate::system::{Update, workspaces};

/// What a peek shows: a picture and one line of Pango markup.
#[derive(Clone, Debug)]
pub struct Peek {
    pub image: PeekImage,
    pub markup: String,
    /// Visible characters, for the width.
    pub chars: usize,
}

#[derive(Clone, Debug)]
pub enum PeekImage {
    Icon(String),
    /// A contact photo or app picture (shown round).
    Texture(gdk::Texture),
}

impl Peek {
    /// An icon and plain text.
    pub fn text(icon: &str, text: &str) -> Self {
        Peek { image: PeekImage::Icon(icon.to_owned()), markup: glib::markup_escape_text(text).to_string(), chars: text.chars().count() }
    }
}

/// Room the privacy dot takes at the right end.
const PRIVACY_W: f32 = 18.0;
const PRIVACY_MARGIN: i32 = 12;

/// Extra width for the cover and bars.
const MEDIA_EXTRA: f32 = 72.0;

pub struct IdleView {
    /// The slots, with the privacy dot laid over the right end.
    pub root: gtk::Overlay,
    bx: gtk::CenterBox,
    /// Camera (red) or microphone (orange) in use.
    privacy: gtk::Box,
    privacy_on: bool,
    left: SlotView,
    right: SlotView,
    thumb: gtk::Image,
    bars: Bars,
    slots: (Slot, Slot),
    media: bool,
    cpu: CpuSampler,
    peek: gtk::Box,
    peek_icon: gtk::Image,
    peek_label: gtk::Label,
    /// Characters of the peek showing, if any.
    peeking: Option<usize>,
    /// "21° Cloudy" for `weather` slots.
    weather: String,
    /// "BTC $94.2k ▲1.2%" for `markets` slots, shown in turn.
    markets: Vec<String>,
    /// The focus timer: a ring and mm:ss in place of the right side.
    focus: gtk::Box,
    focus_ring: gtk::DrawingArea,
    focus_label: gtk::Label,
    focus_progress: Rc<std::cell::Cell<f64>>,
    focus_on: bool,
    /// The latest system monitor reading, for `gpu`, `net` and `temp` slots.
    stats: Option<crate::sysmon::Stats>,
    /// Recording the screen: a red dot and the time on the left.
    rec: gtk::Box,
    rec_label: gtk::Label,
    rec_on: bool,
}

impl IdleView {
    pub fn new() -> Self {
        let bx = gtk::CenterBox::new();
        let root = gtk::Overlay::new();
        root.add_css_class("notch-idle");
        root.set_child(Some(&bx));
        let privacy = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        privacy.add_css_class("privacy-dot");
        privacy.set_size_request(8, 8);
        privacy.set_halign(gtk::Align::End);
        privacy.set_valign(gtk::Align::Center);
        privacy.set_margin_end(PRIVACY_MARGIN);
        privacy.set_visible(false);
        root.add_overlay(&privacy);
        // A fixed-size Image: artwork can't change its size.
        let thumb = gtk::Image::new();
        thumb.add_css_class("notch-thumb");
        thumb.set_pixel_size(22);
        thumb.set_size_request(22, 22);
        thumb.set_valign(gtk::Align::Center);
        thumb.set_overflow(gtk::Overflow::Hidden);
        thumb.set_margin_start(10);
        let bars = Bars::new();
        bars.set_valign(gtk::Align::Center);
        bars.set_margin_end(14);
        let peek_icon = gtk::Image::new();
        peek_icon.set_pixel_size(16);
        peek_icon.add_css_class("notch-peek-icon");
        peek_icon.set_overflow(gtk::Overflow::Hidden); // round contact photos
        let peek_label = gtk::Label::new(None);
        peek_label.add_css_class("notch-peek");
        peek_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        peek_label.set_max_width_chars(60);
        let focus_progress = Rc::new(std::cell::Cell::new(0.0f64));
        let focus_ring = gtk::DrawingArea::new();
        focus_ring.set_content_width(14);
        focus_ring.set_content_height(14);
        focus_ring.add_css_class("focus-ring");
        let p = focus_progress.clone();
        focus_ring.set_draw_func(move |w, cr, width, height| {
            let c = w.color();
            let (cx, cy) = (width as f64 / 2.0, height as f64 / 2.0);
            let r = cx.min(cy) - 1.5;
            cr.set_line_width(2.5);
            cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 0.25);
            cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
            cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 1.0);
            let start = -std::f64::consts::FRAC_PI_2;
            cr.arc(cx, cy, r, start, start + std::f64::consts::TAU * p.get().clamp(0.0, 1.0));
            let _ = cr.stroke();
        });
        let focus_label = gtk::Label::new(None);
        focus_label.add_css_class("focus-mini");
        let focus = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        focus.set_valign(gtk::Align::Center);
        focus.set_margin_end(14);
        focus.append(&focus_ring);
        focus.append(&focus_label);
        let rec_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        rec_dot.add_css_class("rec-dot");
        rec_dot.set_size_request(9, 9);
        rec_dot.set_valign(gtk::Align::Center);
        let rec_label = gtk::Label::new(Some("0:00"));
        rec_label.add_css_class("focus-mini");
        let rec = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        rec.set_valign(gtk::Align::Center);
        rec.set_margin_start(16);
        rec.append(&rec_dot);
        rec.append(&rec_label);
        rec.set_tooltip_text(Some("Recording the screen"));
        let peek = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        peek.set_valign(gtk::Align::Center);
        peek.append(&peek_icon);
        peek.append(&peek_label);
        Self {
            peek,
            peek_icon,
            peek_label,
            peeking: None,
            weather: String::new(),
            markets: Vec::new(),
            focus,
            focus_ring,
            focus_label,
            focus_progress,
            focus_on: false,
            stats: None,
            rec,
            rec_label,
            rec_on: false,
            root,
            bx,
            privacy,
            privacy_on: false,
            left: SlotView::new(),
            right: SlotView::new(),
            thumb,
            bars,
            slots: (Slot::Empty, Slot::Empty),
            media: false,
            cpu: CpuSampler::default(),
        }
    }

    pub fn set_slots(&mut self, left: Slot, right: Slot) {
        self.slots = (left, right);
        self.layout();
    }

    /// Shows or hides the media indicators.
    pub fn set_media(&mut self, playing: bool) {
        self.bars.set_playing(playing);
        if self.media != playing {
            self.media = playing;
            self.layout();
        }
    }

    pub fn set_art(&self, texture: Option<&gdk::Texture>, tint: Option<gdk::RGBA>) {
        match texture {
            Some(t) => self.thumb.set_paintable(Some(t)),
            None => self.thumb.set_icon_name(Some("audio-x-generic-symbolic")),
        }
        self.bars.set_color(tint);
    }

    /// Network, Bluetooth and battery for `status` slots.
    pub fn apply_status(&self, u: &Update) {
        self.left.status.apply(u);
        self.right.status.apply(u);
    }

    /// The focus timer, or `None` when it's stopped.
    pub fn set_focus(&mut self, f: Option<(f64, &str, bool)>) {
        let on = f.is_some();
        if let Some((progress, text, on_break)) = f {
            self.focus_progress.set(progress);
            self.focus_label.set_label(text);
            if on_break {
                self.focus_ring.add_css_class("break");
            } else {
                self.focus_ring.remove_css_class("break");
            }
            self.focus_ring.queue_draw();
        }
        if self.focus_on != on {
            self.focus_on = on;
            self.layout();
        }
    }

    /// Recording the screen ("1:23" so far), or `None` when not.
    pub fn set_recording(&mut self, elapsed: Option<&str>) {
        let on = elapsed.is_some();
        if let Some(t) = elapsed {
            self.rec_label.set_label(t);
        }
        if self.rec_on != on {
            self.rec_on = on;
            self.layout();
        }
    }

    /// Camera or microphone in use: a red dot for the camera, orange for
    /// the mic alone (none when neither).
    pub fn set_privacy(&mut self, camera: bool, mic: bool, tip: &str) {
        let on = camera || mic;
        self.privacy.set_visible(on);
        self.privacy.set_css_classes(&["privacy-dot", if camera { "camera" } else { "mic" }]);
        self.privacy.set_tooltip_text(Some(tip));
        if self.privacy_on != on {
            self.privacy_on = on;
            self.bx.set_margin_end(if on { PRIVACY_W as i32 } else { 0 });
        }
    }

    /// A system monitor reading for `gpu`, `net` and `temp` slots.
    pub fn set_stats(&mut self, s: &crate::sysmon::Stats) {
        self.stats = Some(s.clone());
    }

    /// Whether a slot needs the system monitor.
    pub fn uses_monitor(&self) -> bool {
        self.slots.0.uses_monitor() || self.slots.1.uses_monitor()
    }

    /// The weather for `weather` slots.
    pub fn set_weather(&mut self, text: String) {
        self.weather = text;
        let (l, r) = self.slots;
        if l == Slot::Weather {
            self.left.label.set_label(&self.weather);
        }
        if r == Slot::Weather {
            self.right.label.set_label(&self.weather);
        }
    }

    /// The watchlist for `markets` slots.
    pub fn set_markets(&mut self, list: Vec<String>) {
        self.markets = list;
    }

    /// Whether a slot shows the watchlist (its width depends on it).
    pub fn shows_markets(&self) -> bool {
        self.slots.0 == Slot::Markets || self.slots.1 == Slot::Markets
    }

    /// The workspaces of the notch's monitor, for `workspaces` slots.
    pub fn set_workspaces(&self, group: Option<&workspaces::Group>) {
        self.left.dots.set(group);
        self.right.dots.set(group);
    }

    /// Shows a peek in place of everything else, or ends it.
    pub fn set_peek(&mut self, peek: Option<&Peek>) {
        match peek {
            Some(p) => {
                match &p.image {
                    PeekImage::Icon(name) => {
                        self.peek_icon.set_icon_name(Some(name));
                        self.peek_icon.remove_css_class("round");
                    }
                    PeekImage::Texture(t) => {
                        self.peek_icon.set_paintable(Some(t));
                        self.peek_icon.add_css_class("round");
                    }
                }
                self.peek_label.set_markup(&p.markup);
                self.peeking = Some(p.chars);
            }
            None => self.peeking = None,
        }
        self.layout();
    }

    fn layout(&self) {
        let (left, right) = self.slots;
        self.left.show(left);
        self.right.show(right);
        let (l, r) = (&self.left.root, &self.right.root);
        // Clearing the slots unparents the widgets.
        self.bx.set_start_widget(None::<&gtk::Widget>);
        self.bx.set_center_widget(None::<&gtk::Widget>);
        self.bx.set_end_widget(None::<&gtk::Widget>);
        if self.peeking.is_some() {
            self.bx.set_center_widget(Some(&self.peek));
            return;
        }
        // Recording takes the left; the right keeps the timer, the music or a slot.
        if self.rec_on {
            self.bx.set_start_widget(Some(&self.rec));
            let end: Option<&gtk::Widget> = if self.focus_on {
                Some(self.focus.upcast_ref())
            } else if self.media {
                Some(self.bars.upcast_ref())
            } else if right != Slot::Empty {
                r.set_margin_end(16);
                Some(r.upcast_ref())
            } else if left != Slot::Empty {
                l.set_margin_start(0);
                l.set_margin_end(16);
                Some(l.upcast_ref())
            } else {
                None
            };
            self.bx.set_end_widget(end);
            return;
        }
        l.set_margin_end(0);
        if self.media {
            l.set_margin_start(0);
            r.set_margin_end(0);
            self.bx.set_start_widget(Some(&self.thumb));
            self.bx.set_end_widget(Some(if self.focus_on { self.focus.upcast_ref::<gtk::Widget>() } else { self.bars.upcast_ref() }));
            match (left, right) {
                (Slot::Empty, Slot::Empty) => {}
                (Slot::Empty, _) => self.bx.set_center_widget(Some(r)),
                _ => self.bx.set_center_widget(Some(l)),
            }
            return;
        }
        // The focus timer takes the right side.
        if self.focus_on {
            l.set_margin_start(if left == Slot::Empty { 0 } else { 16 });
            if left != Slot::Empty {
                self.bx.set_start_widget(Some(l));
            }
            self.bx.set_end_widget(Some(&self.focus));
            return;
        }
        // One slot alone sits in the middle; two sit at the ends.
        let both = left != Slot::Empty && right != Slot::Empty;
        l.set_margin_start(if both { 16 } else { 0 });
        r.set_margin_end(if both { 16 } else { 0 });
        match (left, right) {
            (Slot::Empty, Slot::Empty) => {}
            (_, Slot::Empty) => self.bx.set_center_widget(Some(l)),
            (Slot::Empty, _) => self.bx.set_center_widget(Some(r)),
            _ => {
                self.bx.set_start_widget(Some(l));
                self.bx.set_end_widget(Some(r));
            }
        }
    }

    /// Width the closed notch needs for what it shows.
    pub fn width(&self) -> f32 {
        self.base_width() + if self.privacy_on { PRIVACY_W } else { 0.0 }
    }

    fn base_width(&self) -> f32 {
        if let Some(chars) = self.peeking {
            return (chars.min(60) as f32 * 7.2 + 90.0).clamp(240.0, 540.0);
        }
        let (left, right) = self.slots;
        let (lw, rw) = (self.slot_width(left), self.slot_width(right));
        if self.rec_on {
            let other = if self.focus_on { 80.0 } else if self.media { 50.0 } else if right != Slot::Empty { rw } else { lw };
            return (other + 70.0 + 80.0).max(220.0);
        }
        if self.focus_on && !self.media {
            return (lw + 80.0 + 70.0).max(220.0);
        }
        if self.media {
            // Only one slot shows, between the cover and the bars.
            let shown = if left == Slot::Empty { rw } else { lw };
            return if shown == 0.0 { 120.0 } else { (shown + 70.0).max(200.0) } + MEDIA_EXTRA;
        }
        match (lw > 0.0, rw > 0.0) {
            (false, false) => 180.0,
            (true, true) => (lw + rw + 110.0).max(260.0),
            _ => (lw + rw + 70.0).max(200.0),
        }
    }

    /// Rough width of a slot's content.
    fn slot_width(&self, slot: Slot) -> f32 {
        match slot {
            Slot::Empty => 0.0,
            Slot::Workspaces => self.left.dots.count().max(1) as f32 * 12.0 + 12.0,
            Slot::Status => 110.0,
            Slot::Weather => (self.weather.chars().count() as f32 * 7.5).max(40.0),
            // The widest entry, so the pill doesn't jump as they turn.
            Slot::Markets => (self.markets.iter().map(|m| m.chars().count()).max().unwrap_or(0) as f32 * 7.2).max(40.0),
            Slot::Gpu => 95.0,
            Slot::Net => 105.0,
            _ => 70.0,
        }
    }

    /// Called once a second.
    pub fn refresh(&mut self, military_time: bool) {
        let (l, r) = self.slots;
        let lt = self.text(l, military_time);
        let rt = self.text(r, military_time);
        self.left.label.set_label(&lt);
        self.right.label.set_label(&rt);
        if l == Slot::Status || r == Slot::Status {
            let dnd = crate::system::dnd::read();
            self.left.status.set_dnd(dnd);
            self.right.status.set_dnd(dnd);
        }
    }

    fn text(&mut self, slot: Slot, military_time: bool) -> String {
        let now = glib::DateTime::now_local().ok();
        let fmt = |f: &str| now.as_ref().and_then(|n| n.format(f).ok()).map(|s| s.to_string()).unwrap_or_default();
        match slot {
            Slot::Empty | Slot::Workspaces | Slot::Status => String::new(),
            Slot::Clock if military_time => fmt("%H:%M"),
            Slot::Clock => fmt("%-I:%M %p"),
            Slot::Date => fmt("%a %-d %b"),
            Slot::Weather => self.weather.clone(),
            Slot::Markets => {
                // A new one every 6 seconds.
                let n = self.markets.len();
                if n == 0 { String::new() } else { self.markets[(crate::schedule::now() / 6) as usize % n].clone() }
            }
            Slot::Cpu => self.cpu.sample().map_or_else(String::new, |p| format!("CPU {p:.0}%")),
            Slot::Ram => ram_percent().map_or_else(String::new, |p| format!("RAM {p:.0}%")),
            Slot::Gpu => match self.stats.as_ref().map(|s| &s.gpu) {
                Some(crate::sysmon::Gpu::On(g)) => match g.temp {
                    Some(t) => format!("GPU {}% {t}°", g.load),
                    None => format!("GPU {}%", g.load),
                },
                Some(crate::sysmon::Gpu::Asleep(_)) => "GPU asleep".into(),
                _ => String::new(),
            },
            Slot::Net => self
                .stats
                .as_ref()
                .map(|s| format!("↓{} ↑{}", crate::sysmon::speed(s.net_down), crate::sysmon::speed(s.net_up)))
                .unwrap_or_default(),
            Slot::Temp => self.stats.as_ref().and_then(|s| s.cpu_temp).map(|t| format!("CPU {t:.0}°")).unwrap_or_default(),
        }
    }
}

/// One side of the closed notch: text, workspace dots or status icons.
struct SlotView {
    root: gtk::Box,
    label: gtk::Label,
    dots: Rc<WorkspaceDots>,
    status: StatusIcons,
}

impl SlotView {
    fn new() -> Self {
        let label = gtk::Label::new(None);
        let dots = WorkspaceDots::new(None);
        let status = StatusIcons::new();
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.set_valign(gtk::Align::Center);
        root.append(&label);
        root.append(&dots.root);
        root.append(&status.root);
        Self { root, label, dots, status }
    }

    fn show(&self, slot: Slot) {
        self.label.set_visible(!matches!(slot, Slot::Workspaces | Slot::Status));
        self.dots.root.set_visible(slot == Slot::Workspaces);
        self.status.root.set_visible(slot == Slot::Status);
    }
}

/// CPU use since the previous sample, from `/proc/stat`.
#[derive(Default)]
struct CpuSampler {
    prev: Option<(u64, u64)>, // (idle, total)
}

impl CpuSampler {
    fn sample(&mut self) -> Option<f64> {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let (idle, total) = parse_cpu_line(stat.lines().next()?)?;
        let prev = self.prev.replace((idle, total));
        let (pi, pt) = prev?;
        let dt = total.checked_sub(pt)?;
        if dt == 0 {
            return None;
        }
        Some(100.0 * (1.0 - (idle - pi) as f64 / dt as f64))
    }
}

/// `cpu  user nice system idle iowait irq softirq steal …` → (idle+iowait, total).
fn parse_cpu_line(line: &str) -> Option<(u64, u64)> {
    let mut it = line.split_whitespace();
    if it.next()? != "cpu" {
        return None;
    }
    let v: Vec<u64> = it.take(8).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 5 {
        return None;
    }
    Some((v[3] + v[4], v.iter().sum()))
}

fn ram_percent() -> Option<f64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    parse_meminfo(&info)
}

fn parse_meminfo(info: &str) -> Option<f64> {
    let kb = |key: &str| -> Option<f64> {
        let line = info.lines().find(|l| l.starts_with(key))?;
        line.split_whitespace().nth(1)?.parse().ok()
    };
    let (total, avail) = (kb("MemTotal:")?, kb("MemAvailable:")?);
    Some(100.0 * (total - avail) / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_line() {
        assert_eq!(parse_cpu_line("cpu  10 0 5 80 5 0 0 0 0 0"), Some((85, 100)));
        assert_eq!(parse_cpu_line("cpu0 1 2 3 4 5"), None);
    }

    #[test]
    fn meminfo() {
        let p = parse_meminfo("MemTotal:  1000 kB\nMemFree: 100 kB\nMemAvailable:  250 kB\n").unwrap();
        assert!((p - 75.0).abs() < 1e-9);
    }
}
