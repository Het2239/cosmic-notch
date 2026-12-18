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
    /// Network, Bluetooth, Do Not Disturb and battery.
    Status,
    Empty,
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
idle_left = "clock"       # clock | date | cpu | ram | workspaces | status | empty
idle_right = "status"
open_on = "hover"         # "hover" or "click"
hover_delay_ms = 150
remember_tab = true       # reopen on the tab you used last
fast_animations = false
color = "black"           # black | accent-soft | accent-full

[media]
preferred_player = ""     # e.g. "chromium" or "firefox"; empty = whatever is playing
lyrics = true             # sends title, artist, album and length to lrclib.net
lyrics_offset_ms = 0      # raise if lyrics show too late, lower if too early

[gemini]
model = "gemini-flash-lite-latest"   # fast; "gemini-flash-latest" is smarter but often slow or busy
fallback_model = "gemini-3.1-flash-lite"   # used when the main model is busy, slow or out of quota; "" = none
save_history = false      # keep the chat between sessions (stored in ~/.local/share/cosmic-notch)
live_model = "gemini-4-live"   # voice model (Gemini Live API)
voice = "Aoede"           # female: Aoede, Kore, Leda, Zephyr; male: Puck, Charon, Fenrir, Orus
mic_mode = "auto"         # auto | full (talk over it to interrupt) | half (mic off while it speaks)

# More settings ([google]) arrive in a later phase. The API key is never
# stored here: the notch asks for it and keeps it in the system keyring.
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

#[cfg(test)]
mod tests {
    use super::*;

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
