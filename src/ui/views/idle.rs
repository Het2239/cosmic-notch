//! The closed notch: a left and a right slot (clock, date, CPU, RAM or
//! empty). While media plays it also shows the cover on the left and the
//! bars on the right (the plan's "compact" look), and the media takes the
//! place of the right slot.

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::bars::Bars;
use crate::config::Slot;

/// Extra width for the cover and bars.
const MEDIA_EXTRA: f32 = 72.0;

pub struct IdleView {
    pub root: gtk::CenterBox,
    left: gtk::Label,
    right: gtk::Label,
    thumb: gtk::Image,
    bars: Bars,
    slots: (Slot, Slot),
    media: bool,
    cpu: CpuSampler,
}

impl IdleView {
    pub fn new() -> Self {
        let root = gtk::CenterBox::new();
        root.add_css_class("notch-idle");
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
        Self {
            root,
            left: gtk::Label::new(None),
            right: gtk::Label::new(None),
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

    fn layout(&self) {
        let (l, r) = (&self.left, &self.right);
        // Clearing the slots unparents the widgets.
        self.root.set_start_widget(None::<&gtk::Widget>);
        self.root.set_center_widget(None::<&gtk::Widget>);
        self.root.set_end_widget(None::<&gtk::Widget>);
        let (left, right) = self.slots;
        if self.media {
            l.set_margin_start(0);
            r.set_margin_end(0);
            self.root.set_start_widget(Some(&self.thumb));
            self.root.set_end_widget(Some(&self.bars));
            match (left, right) {
                (Slot::Empty, Slot::Empty) => {}
                (Slot::Empty, _) => self.root.set_center_widget(Some(r)),
                _ => self.root.set_center_widget(Some(l)),
            }
            return;
        }
        // One slot alone sits in the middle; two sit at the ends.
        let both = left != Slot::Empty && right != Slot::Empty;
        l.set_margin_start(if both { 16 } else { 0 });
        r.set_margin_end(if both { 16 } else { 0 });
        match (left, right) {
            (Slot::Empty, Slot::Empty) => {}
            (_, Slot::Empty) => self.root.set_center_widget(Some(l)),
            (Slot::Empty, _) => self.root.set_center_widget(Some(r)),
            _ => {
                self.root.set_start_widget(Some(l));
                self.root.set_end_widget(Some(r));
            }
        }
    }

    /// Width the closed notch needs for what it shows.
    pub fn width(&self) -> f32 {
        let filled = [self.slots.0, self.slots.1].iter().filter(|s| **s != Slot::Empty).count();
        if self.media {
            return if filled == 0 { 120.0 } else { 200.0 } + MEDIA_EXTRA;
        }
        match filled {
            0 => 180.0,
            1 => 200.0,
            _ => 260.0,
        }
    }

    /// Called once a second.
    pub fn refresh(&mut self, military_time: bool) {
        let (l, r) = self.slots;
        let lt = self.text(l, military_time);
        let rt = self.text(r, military_time);
        self.left.set_label(&lt);
        self.right.set_label(&rt);
    }

    fn text(&mut self, slot: Slot, military_time: bool) -> String {
        let now = glib::DateTime::now_local().ok();
        let fmt = |f: &str| now.as_ref().and_then(|n| n.format(f).ok()).map(|s| s.to_string()).unwrap_or_default();
        match slot {
            Slot::Empty => String::new(),
            Slot::Clock if military_time => fmt("%H:%M"),
            Slot::Clock => fmt("%-I:%M %p"),
            Slot::Date => fmt("%a %-d %b"),
            Slot::Cpu => self.cpu.sample().map_or_else(String::new, |p| format!("CPU {p:.0}%")),
            Slot::Ram => ram_percent().map_or_else(String::new, |p| format!("RAM {p:.0}%")),
        }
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
