//! The system monitor page of the Control tab (plan.md 11.7): CPU, memory,
//! the GPU and its memory on the left; disks, network and the busiest
//! programs on the right. Numbers come from `sysmon`, which only samples
//! while this page (or an idle slot) shows them.

use gtk::prelude::*;

use crate::sysmon::{self, Gpu, Stats};

pub struct MonitorPage {
    pub root: gtk::Box,
    cpu: Meter,
    mem: Meter,
    gpu: Meter,
    vram: Meter,
    disks: gtk::Box,
    net: gtk::Label,
    top: gtk::Label,
}

/// A name, a bar and a value on one line.
struct Meter {
    root: gtk::Box,
    name: gtk::Label,
    bar: gtk::ProgressBar,
    value: gtk::Label,
}

impl Meter {
    fn new(name: &str) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("mon-row");
        let n = gtk::Label::new(Some(name));
        n.add_css_class("mon-name");
        n.set_xalign(0.0);
        n.set_width_chars(5);
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("mon-bar");
        bar.set_hexpand(true);
        bar.set_valign(gtk::Align::Center);
        bar.set_size_request(30, -1);
        let value = gtk::Label::new(None);
        value.add_css_class("mon-value");
        value.set_xalign(1.0);
        value.set_width_chars(11);
        root.append(&n);
        root.append(&bar);
        root.append(&value);
        Meter { root, name: n, bar, value }
    }

    fn set(&self, percent: f32, value: &str) {
        let f = f64::from(percent / 100.0).clamp(0.0, 1.0);
        self.bar.set_fraction(f);
        // Busy turns the bar amber, then red.
        for (class, on) in [("warm", (0.75..0.9).contains(&f)), ("hot", f >= 0.9)] {
            if on {
                self.bar.add_css_class(class);
            } else {
                self.bar.remove_css_class(class);
            }
        }
        self.value.set_label(value);
    }
}

impl MonitorPage {
    pub fn new() -> Self {
        let cpu = Meter::new("CPU");
        let mem = Meter::new("RAM");
        let gpu = Meter::new("GPU");
        let vram = Meter::new("VRAM");
        let left = gtk::Box::new(gtk::Orientation::Vertical, 6);
        left.set_hexpand(true);
        left.set_homogeneous(true);
        for m in [&cpu, &mem, &gpu, &vram] {
            left.append(&m.root);
        }

        let disks = gtk::Box::new(gtk::Orientation::Vertical, 6);
        disks.set_homogeneous(true);
        let net = gtk::Label::new(None);
        net.add_css_class("mon-value");
        net.set_xalign(0.0);
        let net_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        net_row.add_css_class("mon-row");
        let net_name = gtk::Label::new(Some("Net"));
        net_name.add_css_class("mon-name");
        net_name.set_xalign(0.0);
        net_name.set_width_chars(5);
        net_row.append(&net_name);
        net_row.append(&net);
        let top = gtk::Label::new(None);
        top.add_css_class("mon-top");
        top.set_xalign(0.0);
        top.set_ellipsize(gtk::pango::EllipsizeMode::End);
        top.set_max_width_chars(1);
        top.set_hexpand(true);
        let right = gtk::Box::new(gtk::Orientation::Vertical, 6);
        right.set_hexpand(true);
        right.append(&disks);
        right.append(&net_row);
        right.append(&top);

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 18);
        root.add_css_class("mon-page");
        root.set_vexpand(true);
        root.set_valign(gtk::Align::Center);
        root.set_homogeneous(true);
        root.append(&left);
        root.append(&right);
        let page = MonitorPage { root, cpu, mem, gpu, vram, disks, net, top };
        page.set(&Stats::default());
        page.top.set_label("Reading…");
        page
    }

    pub fn set(&self, s: &Stats) {
        let temp = |t: Option<f32>| t.map(|t| format!(" · {t:.0}°")).unwrap_or_default();
        self.cpu.set(s.cpu, &format!("{:.0}%{}", s.cpu, temp(s.cpu_temp)));
        self.mem.set(s.mem_percent(), &of(s.mem_used, s.mem_total));
        match &s.gpu {
            Gpu::On(g) => {
                self.gpu.root.set_tooltip_text(Some(&g.name));
                let watts = g.power.map(|w| format!(" · {w:.0} W")).unwrap_or_default();
                self.gpu.set(g.load as f32, &format!("{}%{}{watts}", g.load, temp(g.temp.map(|t| t as f32))));
                self.vram.set(sysmon::percent(g.mem_used, g.mem_total), &of(g.mem_used, g.mem_total));
                self.vram.root.set_visible(true);
            }
            Gpu::Asleep(_) => {
                self.gpu.set(0.0, "asleep");
                self.vram.root.set_visible(false);
            }
            Gpu::None => {
                self.gpu.set(0.0, "—");
                self.vram.root.set_visible(false);
            }
        }

        while let Some(c) = self.disks.first_child() {
            self.disks.remove(&c);
        }
        for d in s.disks.iter().take(3) {
            let m = Meter::new(&disk_name(&d.mount));
            m.name.set_tooltip_text(Some(&d.mount));
            m.set(sysmon::percent(d.used, d.total), &of(d.used, d.total));
            self.disks.append(&m.root);
        }
        let disk_temp = s.disk_temp.map(|t| format!("   SSD {t:.0}°")).unwrap_or_default();
        self.net.set_label(&format!("↓ {}/s   ↑ {}/s{disk_temp}", sysmon::speed(s.net_down), sysmon::speed(s.net_up)));
        let busy: Vec<String> = s.top.iter().take(4).map(|p| format!("{} {:.0}%", p.name, p.cpu)).collect();
        self.top.set_label(&if busy.is_empty() { "Nothing busy".to_owned() } else { format!("Busiest: {}", busy.join(" · ")) });
    }
}

/// "12.8/16.5 GB", "353/451 GB", "1.2/4.3 GB": short, so the column stays narrow.
fn of(used: u64, total: u64) -> String {
    let num = |n: u64| {
        let g = n as f64 / 1e9;
        if g >= 100.0 { format!("{g:.0}") } else { format!("{g:.1}") }
    };
    format!("{}/{} GB", num(used), num(total))
}

/// "/" → "Disk", "/mnt/data" → "data", "/home" → "home".
fn disk_name(mount: &str) -> String {
    if mount == "/" { "Disk".into() } else { mount.rsplit('/').find(|p| !p.is_empty()).unwrap_or(mount).to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(disk_name("/"), "Disk");
        assert_eq!(disk_name("/mnt/data"), "data");
        assert_eq!(of(353_000_000_000, 451_000_000_000), "353/451 GB");
        assert_eq!(of(12_800_000_000, 16_500_000_000), "12.8/16.5 GB");
        assert_eq!(of(1_000_000, 4_300_000_000), "0.0/4.3 GB");
    }
}
