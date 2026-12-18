//! Symbolic icon names and short texts for system state, shared by the bar
//! and the Control tab.

use crate::system::{network, power};

/// Whether the network is up, its icon and a short name ("Wired", the SSID …).
pub fn network_look(n: &network::State) -> (bool, String, String) {
    match &n.primary {
        _ if !n.wifi_enabled && n.has_wifi => (false, "network-wireless-disabled-symbolic".into(), "Off".into()),
        Some(p) if p.kind == network::Kind::Wifi => (true, wifi_icon(p.strength.unwrap_or(0)), p.name.clone()),
        Some(p) if p.kind == network::Kind::Wired => (true, "network-wired-symbolic".into(), "Wired".into()),
        Some(p) if p.kind == network::Kind::Vpn => (true, "network-vpn-symbolic".into(), p.name.clone()),
        Some(p) => (true, "network-wired-symbolic".into(), p.name.clone()),
        None => (n.wifi_enabled, "network-wireless-offline-symbolic".into(), "On".into()),
    }
}

pub fn volume_icon(volume: u32, muted: bool) -> &'static str {
    match volume {
        _ if muted => "audio-volume-muted-symbolic",
        0 => "audio-volume-muted-symbolic",
        1..34 => "audio-volume-low-symbolic",
        34..67 => "audio-volume-medium-symbolic",
        _ => "audio-volume-high-symbolic",
    }
}

pub fn wifi_icon(strength: u8) -> String {
    let level = match strength {
        80.. => "excellent",
        55.. => "good",
        30.. => "ok",
        5.. => "weak",
        _ => "none",
    };
    format!("network-wireless-signal-{level}-symbolic")
}

pub fn profile_look(p: &str) -> (&'static str, &'static str) {
    match p {
        "power-saver" => ("power-profile-power-saver-symbolic", "Battery saver"),
        "performance" => ("power-profile-performance-symbolic", "Performance"),
        _ => ("power-profile-balanced-symbolic", "Balanced"),
    }
}

pub fn battery_icon(b: &power::Battery) -> String {
    if b.full {
        return "battery-full-charged-symbolic".into();
    }
    let level = ((b.percent / 10.0).round() as i64 * 10).clamp(0, 100);
    if b.charging { format!("battery-level-{level}-charging-symbolic") } else { format!("battery-level-{level}-symbolic") }
}

pub fn battery_text(b: &power::Battery) -> String {
    let pct = format!("{} %", b.percent.round());
    let time = b.secs_left.map(|s| {
        let m = (s + 30) / 60;
        if m >= 60 { format!("{} h {} min", m / 60, m % 60) } else { format!("{m} min") }
    });
    match (b.full, b.charging, time) {
        (true, _, _) => format!("{pct} · Fully charged"),
        (_, true, Some(t)) => format!("{pct} · Charging, full in {t}"),
        (_, true, None) => format!("{pct} · Charging"),
        (_, false, Some(t)) => format!("{pct} · {t} left"),
        (_, false, None) => pct,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_texts() {
        let b = |percent, charging, full, secs_left| power::Battery { percent, charging, full, secs_left };
        assert_eq!(battery_text(&b(100.0, false, true, None)), "100 % · Fully charged");
        assert_eq!(battery_text(&b(78.4, false, false, Some(7800))), "78 % · 2 h 10 min left");
        assert_eq!(battery_text(&b(40.0, true, false, Some(2400))), "40 % · Charging, full in 40 min");
        assert_eq!(battery_icon(&b(76.0, false, false, None)), "battery-level-80-symbolic");
        assert_eq!(battery_icon(&b(33.0, true, false, None)), "battery-level-30-charging-symbolic");
    }

    #[test]
    fn wifi_and_volume_icons() {
        assert_eq!(wifi_icon(90), "network-wireless-signal-excellent-symbolic");
        assert_eq!(wifi_icon(63), "network-wireless-signal-good-symbolic");
        assert_eq!(wifi_icon(2), "network-wireless-signal-none-symbolic");
        assert_eq!(volume_icon(50, true), "audio-volume-muted-symbolic");
        assert_eq!(volume_icon(20, false), "audio-volume-low-symbolic");
        assert_eq!(volume_icon(90, false), "audio-volume-high-symbolic");
    }
}
