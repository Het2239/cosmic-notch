//! Media from any MPRIS player (plan.md 4.2): the shared types, and the
//! channels between the MPRIS watcher (tokio) and the UI (GTK).

pub mod art;
pub mod mpris;

use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    Stopped,
}

/// The active player's track and state, as last read over D-Bus.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// D-Bus name, e.g. `org.mpris.MediaPlayer2.chromium.instance1234`.
    pub bus: String,
    /// Human name, e.g. "Google Chrome".
    pub identity: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art_url: Option<String>,
    pub length_us: Option<i64>,
    pub track_id: Option<String>,
    pub status: Status,
    /// Position when it was read, and when that was.
    pub position_us: i64,
    pub position_at: Instant,
    pub rate: f64,
    pub can_next: bool,
    pub can_prev: bool,
    pub can_seek: bool,
    pub can_play_pause: bool,
    /// `None` when the player doesn't offer shuffle / repeat.
    pub shuffle: Option<bool>,
    pub repeat: Option<Repeat>,
}

/// MPRIS `LoopStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Off,
    /// The song over and over.
    Track,
    /// The whole playlist.
    Playlist,
}

impl Repeat {
    pub fn parse(s: &str) -> Option<Repeat> {
        match s {
            "None" => Some(Repeat::Off),
            "Track" => Some(Repeat::Track),
            "Playlist" => Some(Repeat::Playlist),
            _ => None,
        }
    }

    pub fn as_mpris(self) -> &'static str {
        match self {
            Repeat::Off => "None",
            Repeat::Track => "Track",
            Repeat::Playlist => "Playlist",
        }
    }

    /// The button's order: off → playlist → one song → off.
    pub fn next(self) -> Repeat {
        match self {
            Repeat::Off => Repeat::Playlist,
            Repeat::Playlist => Repeat::Track,
            Repeat::Track => Repeat::Off,
        }
    }
}

impl Track {
    /// `Position` never sends change events, so run a local clock from the
    /// last reading (plan.md 4.2). Resynced on Seeked and play/pause.
    pub fn position_now(&self) -> i64 {
        let mut p = self.position_us;
        if self.status == Status::Playing {
            p += (self.position_at.elapsed().as_micros() as f64 * self.rate.max(0.0)) as i64;
        }
        match self.length_us {
            Some(len) if len > 0 => p.clamp(0, len),
            _ => p.max(0),
        }
    }

    /// Same song (ignores position and play state).
    pub fn same_song(&self, o: &Track) -> bool {
        self.bus == o.bus && self.title == o.title && self.artist == o.artist && self.album == o.album
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaState {
    /// All players, as (bus name, identity), in a stable order.
    pub players: Vec<(String, String)>,
    pub active: Option<Track>,
}

/// UI → watcher.
#[derive(Clone, Debug)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    /// Absolute position in µs.
    Seek(i64),
    SetShuffle(bool),
    SetRepeat(Repeat),
    /// Switch to the next player in the list (the switcher button).
    CyclePlayer,
    /// Prefer players whose bus name or identity contains this (config).
    SetPreferred(String),
    /// Lyrics lookups on or off (config).
    SetLyrics(bool),
}
