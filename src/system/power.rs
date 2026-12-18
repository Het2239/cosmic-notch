//! Battery (UPower), power profile (power-profiles API, served by
//! system76-power on Pop!_OS), screen brightness (COSMIC settings daemon)
//! and the session actions (lock, log out, suspend, restart, shut down).

use std::collections::HashMap;

use zbus::{Connection, OwnedVariant};

use super::Update;
use crate::dbus::{self, str_of};

const UPOWER: &str = "org.freedesktop.UPower";
const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const SETTINGS: &str = "com.system76.CosmicSettingsDaemon";
const SETTINGS_PATH: &str = "/com/system76/CosmicSettingsDaemon";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub battery: Option<Battery>,
    /// "power-saver" | "balanced" | "performance"
    pub profile: Option<String>,
    pub profiles: Vec<String>,
    /// Screen brightness 0..1, if it can be set.
    pub brightness: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Battery {
    pub percent: f64,
    pub charging: bool,
    pub full: bool,
    /// Seconds until empty (discharging) or full (charging), if known.
    pub secs_left: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Lock,
    LogOut,
    Suspend,
    Restart,
    ShutDown,
}

pub async fn read(system: &Connection, session: &Connection) -> State {
    let mut st = State::default();

    if let Ok(dev) = dbus::proxy(system, UPOWER, DISPLAY_DEVICE, "org.freedesktop.UPower.Device").await
        && dev.get_property::<bool>("IsPresent").await.unwrap_or(false)
    {
        let percent: f64 = dev.get_property("Percentage").await.unwrap_or(0.0);
        // 1 charging, 2 discharging, 4 fully charged, 5 pending charge.
        let state: u32 = dev.get_property("State").await.unwrap_or(0);
        let charging = state == 1;
        let secs: i64 = dev.get_property(if charging { "TimeToFull" } else { "TimeToEmpty" }).await.unwrap_or(0);
        st.battery = Some(Battery { percent, charging, full: state == 4, secs_left: (secs > 0).then_some(secs) });
    }

    if let Ok(pp) = dbus::proxy(system, PROFILES, PROFILES_PATH, PROFILES).await {
        st.profile = pp.get_property::<String>("ActiveProfile").await.ok();
        let list: Vec<HashMap<String, OwnedVariant>> = pp.get_property("Profiles").await.unwrap_or_default();
        st.profiles = list.iter().filter_map(|p| p.get("Profile").and_then(|v| str_of(v))).collect();
    }

    if let Ok(sd) = dbus::proxy(session, SETTINGS, SETTINGS_PATH, SETTINGS).await {
        let cur: i32 = sd.get_property("DisplayBrightness").await.unwrap_or(-1);
        let max: i32 = sd.get_property("MaxDisplayBrightness").await.unwrap_or(-1);
        if cur >= 0 && max > 0 {
            st.brightness = Some(cur as f64 / max as f64);
        }
    }
    st
}

/// Sends the state now and after every change.
pub async fn watch(system: Connection, session: Connection, tx: async_channel::Sender<Update>) {
    let streams = (
        dbus::signals_under(&system, "/org/freedesktop/UPower").await,
        dbus::signals_under(&session, SETTINGS_PATH).await,
    );
    let (mut upower, mut settings) = match streams {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            let _ = tx.send(Update::Error(format!("power: {e}"))).await;
            return;
        }
    };
    loop {
        if tx.send(Update::Power(read(&system, &session).await)).await.is_err() {
            return;
        }
        // Battery time estimates change slowly and don't always signal.
        let alive = tokio::select! {
            a = dbus::next_change(&mut upower) => a,
            b = dbus::next_change(&mut settings) => b,
            _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => true,
        };
        if !alive {
            return;
        }
    }
}

pub async fn set_profile(system: &Connection, profile: &str) -> Result<(), String> {
    let pp = dbus::proxy(system, PROFILES, PROFILES_PATH, PROFILES).await.map_err(|e| e.to_string())?;
    pp.set_property("ActiveProfile", profile).await.map_err(|e| e.to_string())
}

pub async fn set_brightness(session: &Connection, fraction: f64) -> Result<(), String> {
    let sd = dbus::proxy(session, SETTINGS, SETTINGS_PATH, SETTINGS).await.map_err(|e| e.to_string())?;
    let max: i32 = sd.get_property("MaxDisplayBrightness").await.map_err(|e| e.to_string())?;
    // Never all the way to black: the screen would look off.
    let value = ((fraction.clamp(0.0, 1.0) * max as f64).round() as i32).max(max / 100);
    sd.set_property("DisplayBrightness", value).await.map_err(|e| e.to_string())
}

pub async fn act(system: &Connection, session: &Connection, action: Action) -> Result<(), String> {
    let e = |e: zbus::Error| e.to_string();
    match action {
        Action::Lock => {
            let st = tokio::process::Command::new("loginctl").arg("lock-session").status().await.map_err(|e| e.to_string())?;
            if !st.success() {
                return Err("couldn't lock the screen".into());
            }
        }
        Action::LogOut => {
            let s = dbus::proxy(session, "com.system76.CosmicSession", "/com/system76/CosmicSession", "com.system76.CosmicSession")
                .await
                .map_err(e)?;
            s.call::<_, _, ()>("Exit", &()).await.map_err(e)?;
        }
        Action::Suspend | Action::Restart | Action::ShutDown => {
            let login = dbus::proxy(system, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager")
                .await
                .map_err(e)?;
            let method = match action {
                Action::Suspend => "Suspend",
                Action::Restart => "Reboot",
                _ => "PowerOff",
            };
            // `true`: let polkit ask if needed.
            login.call::<_, _, ()>(method, &(true,)).await.map_err(e)?;
        }
    }
    Ok(())
}
