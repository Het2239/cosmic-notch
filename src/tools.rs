//! Functions the AI can call (plan.md 4.6, phase 6), for typed and spoken
//! requests alike: music, volume, brightness, Wi-Fi, Bluetooth, Do Not
//! Disturb, power mode, workspaces, links and screen lock.
//!
//! They reuse the notch's own backends: commands go out on the same
//! channels the Control tab uses, and answers about state come from a
//! snapshot the notch keeps up to date. Nothing here creates, sends or
//! deletes anything, so no confirmation is needed yet (that arrives with
//! calendar and mail in phase 7).

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::media::{self, MediaState, Status};
use crate::system::{self, Update, bluetooth, dnd, network, power, sound, workspaces};

/// Latest state, written on the GTK thread, read where tools run.
#[derive(Default)]
struct Snapshot {
    media: MediaState,
    sound: Option<sound::State>,
    net: network::State,
    bt: bluetooth::State,
    power: power::State,
    workspaces: Option<workspaces::Group>,
}

struct Inner {
    snap: Mutex<Snapshot>,
    sys: UnboundedSender<system::Command>,
    media: UnboundedSender<media::Command>,
    ws: UnboundedSender<workspaces::Command>,
}

/// Cheap to clone; safe to use from any thread.
#[derive(Clone)]
pub struct Tools(Arc<Inner>);

impl std::fmt::Debug for Tools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tools")
    }
}

/// A finished call, for the UI: what was done, and whether it worked.
#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    pub note: String,
    pub ok: bool,
}

impl Tools {
    pub fn new(
        sys: UnboundedSender<system::Command>,
        media: UnboundedSender<media::Command>,
        ws: UnboundedSender<workspaces::Command>,
    ) -> Self {
        Tools(Arc::new(Inner { snap: Mutex::default(), sys, media, ws }))
    }

    fn snap(&self) -> std::sync::MutexGuard<'_, Snapshot> {
        self.0.snap.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn update_media(&self, st: &MediaState) {
        self.snap().media = st.clone();
    }

    pub fn update_system(&self, u: &Update) {
        let mut s = self.snap();
        match u {
            Update::Sound(x) => s.sound = Some(x.clone()),
            Update::Network(x) => s.net = x.clone(),
            Update::Bluetooth(x) => s.bt = x.clone(),
            Update::Power(x) => s.power = x.clone(),
            Update::Error(_) => {}
        }
    }

    pub fn update_workspaces(&self, g: Option<&workspaces::Group>) {
        self.snap().workspaces = g.cloned();
    }

    /// Runs one call. The result goes back to the model; the note to the UI.
    pub fn call(&self, name: &str, args: &Value) -> (Value, Done) {
        let result = self.run(name, args);
        let (response, note, ok) = match result {
            Ok((note, data)) => {
                let mut r = json!({"ok": true, "done": note});
                if let Some(d) = data {
                    r["data"] = d;
                }
                (r, note, true)
            }
            Err(e) => (json!({"ok": false, "error": e}), format!("Couldn't {}: {e}", describe(name)), false),
        };
        (response, Done { note, ok })
    }

    /// `Ok((what was done, data for the model))` or why not.
    fn run(&self, name: &str, args: &Value) -> Result<(String, Option<Value>), String> {
        let s = |k: &str| args[k].as_str().unwrap_or("").trim().to_owned();
        let b = |k: &str| args[k].as_bool();
        let n = |k: &str| args[k].as_f64();
        match name {
            "now_playing" => Ok(("Checked what's playing".into(), Some(self.now_playing()))),
            "system_status" => Ok(("Checked the system status".into(), Some(self.status()))),
            "media_control" => self.media_control(&s("action"), n("position_seconds")),
            "music_search" => {
                let q = s("query");
                if q.is_empty() {
                    return Err("no search words".into());
                }
                let url = reqwest::Url::parse_with_params("https://music.youtube.com/search", &[("q", q.as_str())])
                    .map_err(|e| e.to_string())?;
                crate::ui::launch(&["xdg-open", url.as_str()]);
                Ok((format!("Searched YouTube Music for “{q}”"), Some(json!("The search opened in the browser; the user presses play there."))))
            }
            "open_url" => {
                let url = s("url");
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    return Err("only http and https links can be opened".into());
                }
                crate::ui::launch(&["xdg-open", &url]);
                Ok((format!("Opened {}", short_url(&url)), None))
            }
            "set_volume" => {
                let mut did = Vec::new();
                if let Some(p) = n("percent") {
                    let p = p.round().clamp(0.0, 100.0) as u32;
                    self.send(system::Command::SetVolume(p))?;
                    did.push(format!("volume to {p}%"));
                }
                if let Some(m) = b("muted") {
                    self.send(system::Command::SetMuted(m))?;
                    did.push(if m { "muted".into() } else { "unmuted".into() });
                }
                if did.is_empty() {
                    return Err("give a percent or muted".into());
                }
                Ok((capitalise(&format!("Set {}", did.join(", "))), None))
            }
            "set_brightness" => {
                let p = n("percent").ok_or("no percent")?.round().clamp(1.0, 100.0);
                if self.snap().power.brightness.is_none() {
                    return Err("this screen's brightness can't be changed here".into());
                }
                self.send(system::Command::SetBrightness(p / 100.0))?;
                Ok((format!("Set brightness to {p}%"), None))
            }
            "set_toggle" => {
                let on = b("on").ok_or("no on/off")?;
                let word = if on { "on" } else { "off" };
                match s("setting").as_str() {
                    "wifi" => {
                        self.send(system::Command::SetWifi(on))?;
                        Ok((format!("Turned Wi-Fi {word}"), None))
                    }
                    "bluetooth" => {
                        let adapter = self.snap().bt.adapter.clone().ok_or("there's no Bluetooth adapter")?;
                        self.send(system::Command::SetBluetooth { adapter, on })?;
                        Ok((format!("Turned Bluetooth {word}"), None))
                    }
                    "do_not_disturb" => {
                        dnd::write(on).map_err(|e| e.to_string())?;
                        Ok((format!("Turned Do Not Disturb {word}"), None))
                    }
                    "airplane_mode" => {
                        // On: radios off. Off: Wi-Fi back (Bluetooth stays as it is).
                        self.send(system::Command::SetWifi(!on))?;
                        if on && let Some(adapter) = self.snap().bt.adapter.clone() {
                            self.send(system::Command::SetBluetooth { adapter, on: false })?;
                        }
                        Ok((format!("Turned airplane mode {word}"), None))
                    }
                    other => Err(format!("unknown setting {other:?}")),
                }
            }
            "set_power_mode" => {
                let mode = s("mode");
                let profiles = self.snap().power.profiles.clone();
                if !profiles.contains(&mode) {
                    return Err(format!("this machine offers: {}", profiles.join(", ")));
                }
                self.send(system::Command::SetProfile(mode.clone()))?;
                Ok((format!("Set power mode to {}", mode.replace('-', " ")), None))
            }
            "switch_workspace" => {
                let i = n("number").ok_or("no workspace number")? as i64;
                let list = self.snap().workspaces.clone().map(|g| g.workspaces).unwrap_or_default();
                let ws = usize::try_from(i - 1).ok().and_then(|j| list.get(j)).ok_or(format!("there are {} workspaces", list.len()))?;
                self.0.ws.send(workspaces::Command::Activate(ws.key)).map_err(|_| "workspaces aren't available".to_string())?;
                Ok((format!("Switched to workspace {i}"), None))
            }
            "set_auto_tiling" => {
                let on = b("on").ok_or("no on/off")?;
                let active = self.snap().workspaces.as_ref().and_then(|g| g.workspaces.iter().find(|w| w.active).cloned());
                let ws = active.filter(|w| w.tiling.is_some()).ok_or("auto-tiling isn't available here")?;
                self.0.ws.send(workspaces::Command::SetTiling(ws.key, on)).map_err(|_| "workspaces aren't available".to_string())?;
                Ok((format!("Turned auto-tiling {} for this workspace", if on { "on" } else { "off" }), None))
            }
            "lock_screen" => {
                self.send(system::Command::Power(power::Action::Lock))?;
                Ok(("Locked the screen".into(), None))
            }
            other => Err(format!("unknown function {other}")),
        }
    }

    fn send(&self, c: system::Command) -> Result<(), String> {
        self.0.sys.send(c).map_err(|_| "the system backends aren't running".into())
    }

    fn media_control(&self, action: &str, position: Option<f64>) -> Result<(String, Option<Value>), String> {
        let track = self.snap().media.active.clone().ok_or("nothing is playing or paused")?;
        let playing = track.status == Status::Playing;
        let what = if track.title.is_empty() { track.identity.clone() } else { format!("“{}”", track.title) };
        let send = |c: media::Command| self.0.media.send(c).map_err(|_| "the media watcher isn't running".to_string());
        match action {
            "play" if playing => Ok((format!("{what} is already playing"), None)),
            "pause" if !playing => Ok((format!("{what} is already paused"), None)),
            "play" | "pause" | "toggle" => {
                send(media::Command::PlayPause)?;
                Ok((format!("{} {what}", if playing { "Paused" } else { "Played" }), None))
            }
            "next" if track.can_next => {
                send(media::Command::Next)?;
                Ok(("Skipped to the next song".into(), None))
            }
            "previous" if track.can_prev => {
                send(media::Command::Previous)?;
                Ok(("Went back to the previous song".into(), None))
            }
            "next" | "previous" => Err(format!("{} can't skip songs", track.identity)),
            "restart" | "seek" if track.can_seek => {
                let secs = if action == "restart" { 0.0 } else { position.ok_or("no position_seconds")?.max(0.0) };
                send(media::Command::Seek((secs * 1e6) as i64))?;
                Ok((if secs == 0.0 { "Started the song over".into() } else { format!("Jumped to {}", clock(secs)) }, None))
            }
            "restart" | "seek" => Err(format!("{} can't seek", track.identity)),
            other => Err(format!("unknown action {other:?}")),
        }
    }

    fn now_playing(&self) -> Value {
        let s = self.snap();
        match &s.media.active {
            None => json!({"playing": false, "note": "no media player is open"}),
            Some(t) => json!({
                "title": t.title,
                "artist": t.artist,
                "album": t.album,
                "player": t.identity,
                "state": match t.status { Status::Playing => "playing", Status::Paused => "paused", Status::Stopped => "stopped" },
                "position": clock(t.position_now() as f64 / 1e6),
                "length": t.length_us.map(|l| clock(l as f64 / 1e6)),
            }),
        }
    }

    fn status(&self) -> Value {
        let s = self.snap();
        let net = match &s.net.primary {
            Some(p) => json!({"connected": true, "name": p.name, "kind": format!("{:?}", p.kind), "wifi_signal": p.strength}),
            None => json!({"connected": false}),
        };
        json!({
            "network": net,
            "wifi_on": s.net.wifi_enabled,
            "bluetooth_on": s.bt.powered,
            "bluetooth_connected": s.bt.devices.iter().filter(|d| d.connected).map(|d| json!({"name": d.name, "battery": d.battery})).collect::<Vec<_>>(),
            "volume": s.sound.as_ref().map(|x| x.volume),
            "muted": s.sound.as_ref().map(|x| x.muted),
            "battery": s.power.battery.as_ref().map(|b| json!({
                "percent": b.percent.round(),
                "charging": b.charging,
                "full": b.full,
                "minutes_left": b.secs_left.map(|x| x / 60),
            })),
            "brightness_percent": s.power.brightness.map(|x| (x * 100.0).round()),
            "power_mode": s.power.profile,
            "do_not_disturb": dnd::read(),
            "workspace": s.workspaces.as_ref().and_then(|g| g.workspaces.iter().position(|w| w.active)).map(|i| i + 1),
            "workspaces": s.workspaces.as_ref().map(|g| g.workspaces.len()),
        })
    }
}

/// The function declarations for the Gemini API (text and Live alike).
pub fn declarations() -> Value {
    let f = |name: &str, desc: &str, params: Option<Value>| {
        let mut d = json!({"name": name, "description": desc});
        if let Some(p) = params {
            d["parameters"] = p;
        }
        d
    };
    json!([
        f("now_playing", "What the media player is playing: title, artist, player, position.", None),
        f("system_status", "Battery, network, Wi-Fi, Bluetooth devices, volume, brightness, power mode, Do Not Disturb and workspaces.", None),
        f("media_control", "Control the music or video that is playing (any player: YouTube Music in the browser, Spotify, VLC …).", Some(json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["play", "pause", "toggle", "next", "previous", "restart", "seek"]},
                "position_seconds": {"type": "number", "description": "For seek: where to jump to, in seconds from the start."},
            },
            "required": ["action"],
        }))),
        f("music_search", "Search YouTube Music in the browser, to find a song, artist or album. The user presses play there.", Some(json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"],
        }))),
        f("set_volume", "Set the system volume and/or mute.", Some(json!({
            "type": "object",
            "properties": {
                "percent": {"type": "number", "description": "0 to 100"},
                "muted": {"type": "boolean"},
            },
        }))),
        f("set_brightness", "Set the screen brightness.", Some(json!({
            "type": "object",
            "properties": {"percent": {"type": "number", "description": "1 to 100"}},
            "required": ["percent"],
        }))),
        f("set_toggle", "Turn a quick setting on or off.", Some(json!({
            "type": "object",
            "properties": {
                "setting": {"type": "string", "enum": ["wifi", "bluetooth", "do_not_disturb", "airplane_mode"]},
                "on": {"type": "boolean"},
            },
            "required": ["setting", "on"],
        }))),
        f("set_power_mode", "Set the power mode.", Some(json!({
            "type": "object",
            "properties": {"mode": {"type": "string", "enum": ["power-saver", "balanced", "performance"]}},
            "required": ["mode"],
        }))),
        f("switch_workspace", "Switch to a workspace by its number (1 is the first).", Some(json!({
            "type": "object",
            "properties": {"number": {"type": "integer"}},
            "required": ["number"],
        }))),
        f("set_auto_tiling", "Turn automatic window tiling on or off for the current workspace.", Some(json!({
            "type": "object",
            "properties": {"on": {"type": "boolean"}},
            "required": ["on"],
        }))),
        f("open_url", "Open a web link in the browser.", Some(json!({
            "type": "object",
            "properties": {"url": {"type": "string", "description": "A full http or https URL."}},
            "required": ["url"],
        }))),
        f("lock_screen", "Lock the screen.", None),
    ])
}

/// What a function does, for "Couldn't …" notes.
fn describe(name: &str) -> &'static str {
    match name {
        "media_control" => "control the music",
        "music_search" => "search for music",
        "open_url" => "open the link",
        "set_volume" => "change the volume",
        "set_brightness" => "change the brightness",
        "set_toggle" => "change that setting",
        "set_power_mode" => "change the power mode",
        "switch_workspace" => "switch workspace",
        "set_auto_tiling" => "change auto-tiling",
        "lock_screen" => "lock the screen",
        _ => "do that",
    }
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn short_url(url: &str) -> String {
    let host = url.split("//").nth(1).unwrap_or(url).split('/').next().unwrap_or(url);
    host.trim_start_matches("www.").to_owned()
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> (Tools, tokio::sync::mpsc::UnboundedReceiver<system::Command>, tokio::sync::mpsc::UnboundedReceiver<media::Command>) {
        let (sys, sys_rx) = tokio::sync::mpsc::unbounded_channel();
        let (media, media_rx) = tokio::sync::mpsc::unbounded_channel();
        let (ws, _) = tokio::sync::mpsc::unbounded_channel();
        (Tools::new(sys, media, ws), sys_rx, media_rx)
    }

    #[test]
    fn declarations_are_well_formed() {
        let d = declarations();
        let names: Vec<&str> = d.as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"media_control") && names.contains(&"set_toggle"));
        for f in d.as_array().unwrap() {
            assert!(!f["description"].as_str().unwrap().is_empty());
            if let Some(p) = f.get("parameters") {
                assert_eq!(p["type"], "object");
            }
        }
    }

    #[test]
    fn volume_and_toggles_send_commands() {
        let (t, mut sys, _) = tools();
        let r = t.run("set_volume", &json!({"percent": 130})).unwrap();
        assert_eq!(r.0, "Set volume to 100%");
        assert!(matches!(sys.try_recv(), Ok(system::Command::SetVolume(100))));
        t.run("set_toggle", &json!({"setting": "wifi", "on": false})).unwrap();
        assert!(matches!(sys.try_recv(), Ok(system::Command::SetWifi(false))));
        // No adapter known: Bluetooth says so instead of guessing.
        assert!(t.run("set_toggle", &json!({"setting": "bluetooth", "on": true})).is_err());
        assert!(t.run("open_url", &json!({"url": "file:///etc/passwd"})).is_err());
        assert!(t.run("nope", &json!({})).is_err());
    }

    #[test]
    fn media_needs_a_player() {
        let (t, _, mut media) = tools();
        assert!(t.run("media_control", &json!({"action": "next"})).is_err());
        let track = media::Track {
            bus: "b".into(),
            identity: "Brave".into(),
            title: "Song".into(),
            artist: "A".into(),
            album: String::new(),
            art_url: None,
            length_us: Some(200_000_000),
            track_id: None,
            status: Status::Playing,
            position_us: 0,
            position_at: std::time::Instant::now(),
            rate: 1.0,
            can_next: true,
            can_prev: true,
            can_seek: true,
            can_play_pause: true,
        };
        t.update_media(&MediaState { players: vec![], active: Some(track) });
        assert_eq!(t.run("media_control", &json!({"action": "pause"})).unwrap().0, "Paused “Song”");
        assert!(matches!(media.try_recv(), Ok(media::Command::PlayPause)));
        assert_eq!(t.run("media_control", &json!({"action": "play"})).unwrap().0, "“Song” is already playing");
        assert_eq!(t.run("media_control", &json!({"action": "seek", "position_seconds": 75})).unwrap().0, "Jumped to 1:15");
        assert!(matches!(media.try_recv(), Ok(media::Command::Seek(75_000_000))));
    }
}
