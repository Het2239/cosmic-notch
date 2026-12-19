//! `~/.config/cosmic-notch/config.toml`: load, defaults and first-run template.
//!
//! Only the settings used so far are parsed; unknown keys and sections are
//! ignored, so a config written for a later phase still loads.

use std::path::PathBuf;

use gtk::glib;
use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub notch: NotchConfig,
    pub media: MediaConfig,
    pub gemini: GeminiConfig,
    pub desktop: DesktopConfig,
    pub google: GoogleConfig,
    pub notifications: NotificationsConfig,
    pub water: WaterConfig,
    pub weather: WeatherConfig,
    pub focus: FocusConfig,
    pub log: LogConfig,
    pub phone: PhoneConfig,
    pub finance: FinanceConfig,
}

/// The watchlist (plan.md 11.5): on the Home tab and in the `markets` slot.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct FinanceConfig {
    /// "BTC", "ETH", "crypto:<coingecko id>", "USD/INR", "AAPL" (stocks need a Finnhub key).
    pub watch: Vec<String>,
    /// Currency for crypto prices.
    pub currency: String,
    pub poll_min: u32,
}

impl Default for FinanceConfig {
    fn default() -> Self {
        Self { watch: vec!["BTC".into(), "ETH".into(), "EUR/USD".into()], currency: "usd".into(), poll_min: 10 }
    }
}

/// Tabs of the open notch, in order.
pub const ALL_TABS: [&str; 10] = ["home", "music", "calendar", "mail", "drive", "focus", "shelf", "apps", "control", "ai"];

/// Phone transfer over LocalSend (plan.md 11.4). Changes apply on restart.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct PhoneConfig {
    pub enabled: bool,
    /// The name phones see; empty = the computer's name.
    pub alias: String,
    /// Where received files go; empty = Downloads.
    pub folder: String,
    pub port: u16,
}

impl Default for PhoneConfig {
    fn default() -> Self {
        Self { enabled: true, alias: String::new(), folder: String::new(), port: 53317 }
    }
}

/// The focus timer (plan.md 11.2).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct FocusConfig {
    pub work_min: u32,
    pub short_break_min: u32,
    pub long_break_min: u32,
    /// A long break after this many focus rounds.
    pub rounds: u32,
    pub auto_start_work: bool,
    /// Do Not Disturb on while focusing.
    pub auto_dnd: bool,
}

impl Default for FocusConfig {
    fn default() -> Self {
        Self { work_min: 25, short_break_min: 5, long_break_min: 15, rounds: 4, auto_start_work: false, auto_dnd: true }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct LogConfig {
    /// Where the daily notes go; empty = Documents/Notch log.
    pub folder: String,
}

/// Other apps' notifications as one-line peeks (plan.md 11.1).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct NotificationsConfig {
    pub show: bool,
    /// Show the message itself, not just who it's from.
    pub show_text: bool,
    pub peek_seconds: u32,
    /// App or site names never shown ("Steam", "WhatsApp" …), any case.
    pub ignore_apps: Vec<String>,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self { show: true, show_text: true, peek_seconds: 5, ignore_apps: Vec::new() }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct WaterConfig {
    /// Glasses a day.
    pub goal: u32,
    /// Remind this often (minutes) between `from_hour` and `to_hour`; 0 = never.
    pub remind_every_min: u32,
    pub from_hour: u32,
    pub to_hour: u32,
}

impl Default for WaterConfig {
    fn default() -> Self {
        Self { goal: 8, remind_every_min: 0, from_hour: 9, to_hour: 21 }
    }
}

/// Weather (plan.md 11.5).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct WeatherConfig {
    /// e.g. "Ahmedabad"; looked up by name. Empty: the Home tab asks.
    pub city: String,
    /// Exact coordinates instead of the city (both 0 = use the city).
    pub latitude: f64,
    pub longitude: f64,
    pub fahrenheit: bool,
    /// Minutes between updates.
    pub poll_min: u32,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        Self { city: String::new(), latitude: 0.0, longitude: 0.0, fahrenheit: false, poll_min: 20 }
    }
}

/// Calendar and Gmail (plan.md 4.8, 4.9). Sign-in lives in the keyring.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct GoogleConfig {
    /// Minutes between calendar checks.
    pub calendar_poll_min: u32,
    /// Minutes between inbox checks.
    pub gmail_poll_min: u32,
    /// Peek in the closed notch this many minutes before a meeting; 0 = never.
    pub meeting_peek_min: u32,
    /// Peek in the closed notch when new mail arrives.
    pub mail_peeks: bool,
    /// The Drive tab, uploads from the Shelf, and Drive access at sign-in.
    pub drive: bool,
}

impl Default for GoogleConfig {
    fn default() -> Self {
        Self { calendar_poll_min: 5, gmail_poll_min: 2, meeting_peek_min: 5, mail_peeks: true, drive: false }
    }
}

/// How the notch fits the desktop now that it replaces COSMIC's top panel.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct DesktopConfig {
    /// Take COSMIC's top panel away (saved, and put back when switched off).
    pub hide_cosmic_panel: bool,
    /// Keep windows below the closed notch, as the panel did.
    pub reserve_top: bool,
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self { hide_cosmic_panel: true, reserve_top: true }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct GeminiConfig {
    /// `-latest` aliases follow Google's renames (plan.md 4.4).
    pub model: String,
    /// Used once when the main model hits its limit; empty = no fallback.
    pub fallback_model: String,
    /// Keep the chat between sessions (last 40 turns, on disk).
    pub save_history: bool,
    /// Gemini Live model for voice.
    pub live_model: String,
    /// Prebuilt voice for spoken answers (female: Aoede, Kore, Leda, Zephyr).
    pub voice: String,
    /// English accent for voice chats: american | british | indian | australian.
    pub accent: String,
    pub mic_mode: MicMode,
}

/// How the mic behaves while the AI speaks.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MicMode {
    /// `full` with headphones or an echo-cancelled mic, otherwise `half`.
    #[default]
    Auto,
    /// Mic always on: talk over the AI to interrupt it.
    Full,
    /// Mic off while the AI speaks, so speakers can't make it hear itself.
    Half,
}

impl Default for GeminiConfig {
    fn default() -> Self {
        Self {
            model: "gemini-flash-lite-latest".into(),
            fallback_model: "gemini-3.1-flash-lite".into(),
            save_history: false,
            live_model: "gemini-4-live".into(),
            voice: "Aoede".into(),
            accent: "american".into(),
            mic_mode: MicMode::Auto,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct MediaConfig {
    /// Prefer a player whose name contains this, e.g. "chromium"; empty = whatever plays.
    pub preferred_player: String,
    /// Look up lyrics on lrclib.net (sends title, artist, album, length).
    pub lyrics: bool,
    /// Shifts lyrics timing: positive if lyrics show too late.
    pub lyrics_offset_ms: i64,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self { preferred_player: String::new(), lyrics: true, lyrics_offset_ms: 0 }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub struct NotchConfig {
    /// Connector name such as `eDP-1`; empty lets the compositor choose.
    pub monitor: String,
    pub style: Style,
    /// px between the panel and the pill in floating style.
    pub floating_gap: i32,
    /// Height of the closed notch, clamped to 28–48.
    pub idle_height: i32,
    pub idle_left: Slot,
    pub idle_right: Slot,
    pub open_on: OpenOn,
    pub hover_delay_ms: u32,
    /// Reopen on the tab used last; otherwise always the first tab.
    pub remember_tab: bool,
    pub fast_animations: bool,
    pub color: NotchColor,
    /// Overall look: macOS-like (own icons, Inter, glass) or COSMIC's.
    pub look: Look,
    /// Fade out while a fullscreen window (video, game) has focus.
    pub hide_in_fullscreen: bool,
    /// Which tabs show, in order (names from `ALL_TABS`).
    pub tabs: Vec<String>,
}

impl Default for NotchConfig {
    fn default() -> Self {
        Self {
            monitor: String::new(),
            style: Style::Hanging,
            floating_gap: 6,
            idle_height: 36,
            idle_left: Slot::Clock,
            idle_right: Slot::Status,
            open_on: OpenOn::Hover,
            hover_delay_ms: 150,
            remember_tab: true,
            fast_animations: false,
            color: NotchColor::Black,
            look: Look::Mac,
            hide_in_fullscreen: true,
            tabs: ALL_TABS.iter().map(|t| (*t).to_owned()).collect(),
        }
    }
}

impl NotchConfig {
    pub fn idle_height(&self) -> f32 {
        self.idle_height.clamp(28, 48) as f32
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    /// Flush with the top edge, over the panel's centre.
    Hanging,
    /// A rounded pill below the panel.
    Floating,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OpenOn {
    Hover,
    Click,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    Clock,
    Date,
    Cpu,
    Ram,
    /// Workspace dots.
    Workspaces,
    /// "☀ 21°"
    Weather,
    /// The watchlist, one at a time: "BTC $94.2k ▲1.2%".
    Markets,
    /// Network, Bluetooth, Do Not Disturb and battery.
    Status,
    /// The NVIDIA GPU's load and temperature: "GPU 12% 54°".
    Gpu,
    /// Download and upload speed: "↓1.2M ↑30K".
    Net,
    /// The CPU's temperature: "CPU 61°".
    Temp,
    Empty,
}

impl Slot {
    /// Needs the system monitor running.
    pub fn uses_monitor(self) -> bool {
        matches!(self, Slot::Gpu | Slot::Net | Slot::Temp)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Look {
    /// Own icons, Inter, macOS blue, smoked glass with real blur.
    Mac,
    /// COSMIC's icons, font and accent; a solid notch.
    Cosmic,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum NotchColor {
    Black,
    /// Black with a dim glow in the COSMIC accent colour.
    AccentSoft,
    /// An accent-colour gradient across the whole notch.
    AccentFull,
}

/// Written on first run. Must parse to `Config::default()` (see the test).
const TEMPLATE: &str = r#"# cosmic-notch settings. Changes apply as soon as you save.

[notch]
monitor = ""              # connector name, e.g. "eDP-1"; empty = let COSMIC choose
style = "hanging"         # "hanging" (over the panel, shows the clock) or "floating" (below the panel)
floating_gap = 6          # px between the panel and the floating pill
idle_height = 36          # 28–48
idle_left = "clock"       # clock | date | weather | markets | cpu | ram | gpu | net | temp | workspaces | status | empty
idle_right = "status"
open_on = "hover"         # "hover" or "click"
hover_delay_ms = 150
remember_tab = true       # reopen on the tab you used last
fast_animations = false
color = "black"           # black | accent-soft | accent-full
look = "mac"              # "mac" (own icons, Inter, glass) or "cosmic" (COSMIC's icons, font, accent)
hide_in_fullscreen = true # fade out while a fullscreen video or game has focus (shortcuts still open it)
tabs = ["home", "music", "calendar", "mail", "drive", "focus", "shelf", "apps", "control", "ai"]  # which, in order

[media]
preferred_player = ""     # e.g. "chromium" or "firefox"; empty = whatever is playing
lyrics = true             # sends title, artist, album and length to lrclib.net
lyrics_offset_ms = 0      # raise if lyrics show too late, lower if too early

[gemini]
model = "gemini-flash-lite-latest"   # fast; "gemini-flash-latest" is smarter but often slow or busy
fallback_model = "gemini-3.1-flash-lite"   # used when the main model is busy, slow or out of quota; "" = none
save_history = false      # keep the chat between sessions (stored in ~/.local/share/cosmic-notch)
live_model = "gemini-4-live"   # voice model (Gemini Live API)
voice = "Aoede"           # female: Aoede, Kore, Leda, Zephyr …; male: Puck, Charon, Fenrir, Orus … (all in the AI tab's voice settings)
accent = "american"       # american | british | indian | australian
mic_mode = "auto"         # auto | full (talk over it to interrupt) | half (mic off while it speaks)

[desktop]
hide_cosmic_panel = true  # the notch replaces COSMIC's top panel; false puts the panel back
reserve_top = true        # keep windows below the closed notch; false lets them use the full screen

[google]                  # sign in from the Calendar tab, or: cosmic-notch google-login
calendar_poll_min = 5     # minutes between calendar checks
gmail_poll_min = 2        # minutes between inbox checks
meeting_peek_min = 5      # show the next meeting in the closed notch this long before; 0 = never
mail_peeks = true         # show new mail in the closed notch
drive = false             # Drive tab and uploads; asks for Drive access at the next sign-in

[notifications]           # other apps' notifications (WhatsApp, Discord …) as one-line peeks
show = true
show_text = true          # false: only who it's from
peek_seconds = 5
ignore_apps = []          # e.g. ["Steam", "Telegram"]

[water]
goal = 8                  # glasses a day
remind_every_min = 0      # 0 = no reminders; e.g. 60
from_hour = 9             # reminders only between these hours
to_hour = 21

[weather]
city = ""                 # e.g. "Ahmedabad" (or type it in the Home tab)
latitude = 0.0            # exact place instead of the city; 0 and 0 = use the city
longitude = 0.0
fahrenheit = false
poll_min = 20

[focus]
work_min = 25
short_break_min = 5
long_break_min = 15
rounds = 4                # a long break after this many focus rounds
auto_start_work = false   # start the next round by itself after a break
auto_dnd = true           # Do Not Disturb on while focusing

[log]
folder = ""               # quick log notes; empty = ~/Documents/Notch log

[phone]
enabled = true            # send and receive with the LocalSend app (phones, other PCs)
alias = ""                # the name others see; empty = this computer's name
folder = ""               # received files; empty = ~/Downloads
port = 53317

[finance]
# Crypto ("BTC", "ETH", "crypto:<coingecko id>"), currency pairs ("USD/INR")
# and US stocks ("AAPL": add a free finnhub.io key in the Home tab).
watch = ["BTC", "ETH", "EUR/USD"]
currency = "usd"          # for crypto prices
poll_min = 10

# The Gemini API key and the Google sign-in are never stored here: they
# live in the system keyring.
"#;

pub fn dir() -> PathBuf {
    glib::user_config_dir().join("cosmic-notch")
}

pub fn path() -> PathBuf {
    dir().join("config.toml")
}

/// Loads the config, writing the template first if there is none.
pub fn load() -> Result<Config, String> {
    let path = path();
    if !path.exists() {
        std::fs::create_dir_all(dir()).map_err(|e| format!("create {}: {e}", dir().display()))?;
        std::fs::write(&path, TEMPLATE).map_err(|e| format!("write {}: {e}", path.display()))?;
        eprintln!("[cosmic-notch] wrote default config to {}", path.display());
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Sets `key = value` in `[section]` of the config file, keeping its
/// comments and layout (adds the key or section if missing). `value` is a
/// TOML literal: `true`, `"floating"`. The file watcher applies it.
pub fn set(section: &str, key: &str, value: &str) -> Result<(), String> {
    let path = path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| TEMPLATE.to_owned());
    let new = set_in(&text, section, key, value);
    toml::from_str::<Config>(&new).map_err(|e| format!("config: {e}"))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, new)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("write {}: {e}", path.display()))
}

fn set_in(text: &str, section: &str, key: &str, value: &str) -> String {
    let header = format!("[{section}]");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let start = lines.iter().position(|l| l.trim() == header);
    let Some(start) = start else {
        // No such section: add it at the end.
        let mut out = text.trim_end().to_owned();
        out.push_str(&format!("\n\n{header}\n{key} = {value}\n"));
        return out;
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    let found = (start + 1..end).find(|&i| {
        let l = lines[i].trim_start();
        l.strip_prefix(key).is_some_and(|rest| rest.trim_start().starts_with('='))
    });
    match found {
        Some(i) => {
            // Keep a trailing comment, aligned as before.
            let line = &lines[i];
            let comment = line.find(" #").map(|c| &line[c..]).unwrap_or("");
            let mut new = format!("{key} = {value}");
            let comment_trim = comment.trim_start();
            if !comment_trim.is_empty() {
                let col = line.len() - comment_trim.len();
                let pad = col.saturating_sub(new.len()).max(1);
                new.push_str(&" ".repeat(pad));
                new.push_str(comment_trim);
            }
            lines[i] = new;
        }
        None => {
            // After the section's last setting, before blank lines.
            let mut at = end;
            while at > start + 1 && lines[at - 1].trim().is_empty() {
                at -= 1;
            }
            lines.insert(at, format!("{key} = {value}"));
        }
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_values_in_place() {
        let t = "[notch]\nstyle = \"hanging\"         # comment\nidle_height = 36\n\n[desktop]\nreserve_top = true\n";
        let r = set_in(t, "notch", "style", "\"floating\"");
        assert!(r.contains("style = \"floating\"        # comment\n"), "{r}");
        assert!(r.contains("idle_height = 36"));
        let r = set_in(t, "desktop", "hide_cosmic_panel", "false");
        assert!(r.contains("[desktop]\nreserve_top = true\nhide_cosmic_panel = false\n"), "{r}");
        let r = set_in(t, "media", "lyrics", "false");
        assert!(r.ends_with("[media]\nlyrics = false\n"), "{r}");
        let r = set_in(t, "notch", "idle_height", "40");
        assert!(r.contains("\nidle_height = 40\n"), "{r}");
        // The template survives a round trip.
        let r = set_in(TEMPLATE, "desktop", "reserve_top", "false");
        let c: Config = toml::from_str(&r).unwrap();
        assert!(!c.desktop.reserve_top);
    }

    #[test]
    fn template_matches_defaults() {
        let parsed: Config = toml::from_str(TEMPLATE).unwrap();
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn unknown_keys_and_partial_sections_load() {
        let parsed: Config = toml::from_str(
            "[notch]\nstyle = \"floating\"\npeek_style = \"card\"\n[gemini]\nmodel = \"x\"\n",
        )
        .unwrap();
        assert_eq!(parsed.notch.style, Style::Floating);
        assert_eq!(parsed.notch.idle_height, 36);
    }

    #[test]
    fn idle_height_is_clamped() {
        let low = NotchConfig { idle_height: 5, ..Default::default() };
        assert_eq!(low.idle_height(), 28.0);
        let high = NotchConfig { idle_height: 99, ..Default::default() };
        assert_eq!(high.idle_height(), 48.0);
    }
}
