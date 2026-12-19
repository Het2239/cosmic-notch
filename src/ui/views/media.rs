//! The Music tab (plan.md 2.3, 11.8): the cover on the left, the lyrics
//! gliding at the top right, and the wave seek bar and controls at the
//! bottom right. The notch behind it takes on the album's colour.
//!
//! ```text
//!  ┌────────┐  YouTube Music ⇄                   ▂▅▃
//!  │        │    previous line
//!  │ cover  │    THE LINE BEING SUNG
//!  │        │    next line
//!  └────────┘  ∿∿∿∿∿∿∿∿∿∿∿●──────────────────────
//!  Title       1:23                         -2:10
//!  Artist        ⤨     ⏮     ⏯     ⏭     ⟲
//! ```
//!
//! Every size here is fixed, so artwork or lyrics can't shift the layout.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;
use tokio::sync::mpsc::UnboundedSender;

use super::bars::Bars;
use super::lyric_scroll::LyricScroll;
use super::vinyl::Vinyl;
use super::wave::WaveSeek;
use crate::lyrics::Lyrics;
use crate::media::{Command, MediaState, Repeat, Status, Track};

const COVER: i32 = 172;
const LYRICS_H: i32 = 112;

pub struct MediaView {
    pub root: gtk::Stack,
    cover: gtk::Image,
    /// The cover as a turning record; a click on either switches.
    vinyl: Vinyl,
    title: gtk::Label,
    artist: gtk::Label,
    bars: Bars,
    player: gtk::Button,
    lyrics: LyricScroll,
    wave: WaveSeek,
    elapsed: gtk::Label,
    remaining: gtk::Label,
    shuffle: gtk::Button,
    prev: gtk::Button,
    play: gtk::Button,
    next: gtk::Button,
    repeat: gtk::Button,
    /// What the shuffle and repeat buttons would set next.
    shuffle_on: Rc<Cell<bool>>,
    repeat_now: Rc<Cell<Repeat>>,
    /// The song shown (for its wave outline), and its length in µs.
    song: std::cell::RefCell<String>,
    length_us: Rc<Cell<i64>>,
    /// Lyrics are on screen for this song, and synced.
    synced: Cell<bool>,
}

impl MediaView {
    pub fn new(cmd: UnboundedSender<Command>) -> Self {
        let root = gtk::Stack::new();
        root.set_vhomogeneous(false); // measure only the visible page
        root.set_transition_type(gtk::StackTransitionType::Crossfade);
        root.set_transition_duration(160);

        let empty = gtk::Label::new(Some("Nothing playing"));
        empty.add_css_class("notch-placeholder");
        empty.set_margin_top(28);
        empty.set_margin_bottom(28);
        root.add_named(&empty, Some("empty"));

        // ---- left: the cover, and the song under it
        let cover = gtk::Image::new();
        cover.add_css_class("notch-cover");
        cover.add_css_class("big");
        cover.set_pixel_size(COVER);
        cover.set_size_request(COVER, COVER);
        cover.set_overflow(gtk::Overflow::Hidden);
        let vinyl = Vinyl::new(COVER);
        let art = gtk::Stack::new();
        art.set_transition_type(gtk::StackTransitionType::Crossfade);
        art.set_transition_duration(280);
        art.add_named(&cover, Some("cover"));
        art.add_named(&vinyl, Some("disc"));
        art.set_visible_child_name(if disc_saved() { "disc" } else { "cover" });
        art.set_tooltip_text(Some("Click to switch between the cover and the record"));
        art.set_cursor_from_name(Some("pointer"));
        let click = gtk::GestureClick::new();
        let a = art.clone();
        click.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            let disc = a.visible_child_name().as_deref() != Some("disc");
            a.set_visible_child_name(if disc { "disc" } else { "cover" });
            save_disc(disc);
        });
        art.add_controller(click);
        let title = ellipsized("notch-title");
        let artist = ellipsized("notch-artist");
        let left = gtk::Box::new(gtk::Orientation::Vertical, 2);
        left.set_size_request(COVER, -1);
        left.set_hexpand(false);
        left.append(&art);
        art.set_margin_bottom(8);
        left.append(&title);
        left.append(&artist);

        // ---- top right: the player, the bars and the lyrics
        let player = gtk::Button::new();
        player.add_css_class("notch-player");
        player.set_tooltip_text(Some("Switch player"));
        player.set_focus_on_click(false);
        player.set_halign(gtk::Align::Start);
        let bars = Bars::new();
        bars.set_halign(gtk::Align::End);
        bars.set_hexpand(true);
        bars.set_valign(gtk::Align::Center);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        top.append(&player);
        top.append(&bars);
        let lyrics = LyricScroll::new(LYRICS_H);

        // ---- bottom right: the wave seek bar, times and controls
        let length_us: Rc<Cell<i64>> = Rc::default();
        let wave = {
            let (cmd, len) = (cmd.clone(), length_us.clone());
            WaveSeek::new(move |f| {
                let _ = cmd.send(Command::Seek((f * len.get() as f64) as i64));
            })
        };
        let elapsed = time_label(0.0);
        let remaining = time_label(1.0);
        remaining.set_hexpand(true);
        let times = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        times.append(&elapsed);
        times.append(&remaining);

        let shuffle = icon_button("media-playlist-shuffle-symbolic", "Shuffle");
        shuffle.add_css_class("notch-toggle");
        let prev = icon_button("media-skip-backward-symbolic", "Previous");
        let play = icon_button("media-playback-start-symbolic", "Play or pause");
        play.add_css_class("notch-play");
        let next = icon_button("media-skip-forward-symbolic", "Next");
        let repeat = icon_button("media-playlist-repeat-symbolic", "Repeat");
        repeat.add_css_class("notch-toggle");
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        controls.set_homogeneous(true);
        for b in [&shuffle, &prev, &play, &next, &repeat] {
            b.set_halign(gtk::Align::Center);
            controls.append(b);
        }

        let right = gtk::Box::new(gtk::Orientation::Vertical, 4);
        right.set_hexpand(true);
        right.append(&top);
        right.append(&lyrics.widget);
        right.append(&wave.root);
        right.append(&times);
        right.append(&controls);

        let page = gtk::Box::new(gtk::Orientation::Horizontal, 20);
        page.add_css_class("music-page");
        page.append(&left);
        page.append(&right);
        root.add_named(&page, Some("player"));
        root.set_visible_child_name("empty");

        // ---- commands
        for (button, command) in [(&prev, Command::Previous), (&play, Command::PlayPause), (&next, Command::Next)] {
            let cmd = cmd.clone();
            button.connect_clicked(move |_| {
                let _ = cmd.send(command.clone());
            });
        }
        let shuffle_on: Rc<Cell<bool>> = Rc::default();
        {
            let (cmd, on) = (cmd.clone(), shuffle_on.clone());
            shuffle.connect_clicked(move |_| {
                let _ = cmd.send(Command::SetShuffle(!on.get()));
            });
        }
        let repeat_now = Rc::new(Cell::new(Repeat::Off));
        {
            let (cmd, now) = (cmd.clone(), repeat_now.clone());
            repeat.connect_clicked(move |_| {
                let _ = cmd.send(Command::SetRepeat(now.get().next()));
            });
        }
        player.connect_clicked(move |_| {
            let _ = cmd.send(Command::CyclePlayer);
        });

        Self {
            root,
            cover,
            vinyl,
            title,
            artist,
            bars,
            player,
            lyrics,
            wave,
            elapsed,
            remaining,
            shuffle,
            prev,
            play,
            next,
            repeat,
            shuffle_on,
            repeat_now,
            song: Default::default(),
            length_us,
            synced: Cell::new(false),
        }
    }

    pub fn set_state(&self, st: &MediaState) {
        let Some(t) = &st.active else {
            self.root.set_visible_child_name("empty");
            self.bars.set_playing(false);
            self.wave.set_playing(false);
            self.vinyl.set_playing(false);
            return;
        };
        self.root.set_visible_child_name("player");
        self.title.set_label(if t.title.is_empty() { &t.identity } else { &t.title });
        self.artist.set_label(&t.artist);
        self.artist.set_visible(!t.artist.is_empty());
        let switchable = st.players.len() > 1;
        self.player.set_label(&if switchable { format!("{}  ⇄", t.identity) } else { t.identity.clone() });
        self.player.set_sensitive(switchable);

        let key = format!("{}|{}", t.artist, t.title);
        if *self.song.borrow() != key {
            self.wave.set_song(&key);
            self.song.replace(key);
        }

        let playing = t.status == Status::Playing;
        self.bars.set_playing(playing);
        self.wave.set_playing(playing);
        self.vinyl.set_playing(playing);
        self.play.set_icon_name(if playing { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        self.play.set_sensitive(t.can_play_pause);
        self.prev.set_sensitive(t.can_prev);
        self.next.set_sensitive(t.can_next);

        // Shuffle and repeat only where the player offers them.
        self.shuffle.set_opacity(if t.shuffle.is_some() { 1.0 } else { 0.0 });
        self.shuffle.set_sensitive(t.shuffle.is_some());
        let on = t.shuffle.unwrap_or(false);
        self.shuffle_on.set(on);
        set_class(&self.shuffle, "on", on);
        self.repeat.set_opacity(if t.repeat.is_some() { 1.0 } else { 0.0 });
        self.repeat.set_sensitive(t.repeat.is_some());
        let r = t.repeat.unwrap_or(Repeat::Off);
        self.repeat_now.set(r);
        set_class(&self.repeat, "on", r != Repeat::Off);
        self.repeat.set_icon_name(if r == Repeat::Track { "media-playlist-repeat-song-symbolic" } else { "media-playlist-repeat-symbolic" });
        self.repeat.set_tooltip_text(Some(match r {
            Repeat::Off => "Repeat: off",
            Repeat::Playlist => "Repeat: all",
            Repeat::Track => "Repeat: this song",
        }));

        let len = t.length_us.unwrap_or(0);
        self.length_us.set(len);
        self.wave.root.set_sensitive(t.can_seek && len > 0);
        self.tick(t, None, 0);
    }

    pub fn set_art(&self, texture: Option<&gdk::Texture>, tint: Option<gdk::RGBA>) {
        match texture {
            Some(t) => self.cover.set_paintable(Some(t)),
            None => self.cover.set_icon_name(Some("audio-x-generic-symbolic")),
        }
        self.vinyl.set_art(texture, tint);
        self.bars.set_color(tint.map(lighten));
        self.wave.set_color(tint.map(lighten));
    }

    /// New lyrics for the song (None: none, or still looking). The strip
    /// keeps its size either way; returns whether the notch must resize
    /// (it never does now, but callers still ask).
    pub fn set_lyrics(&self, lyrics: Option<&Lyrics>) -> bool {
        match lyrics {
            Some(l) if !l.synced.is_empty() => {
                let lines: Vec<&str> = l.synced.iter().map(|(_, s)| s.as_str()).collect();
                self.lyrics.set_lines(&lines, true);
                self.synced.set(true);
            }
            Some(Lyrics { plain: Some(p), .. }) if !p.trim().is_empty() => {
                let lines: Vec<&str> = p.lines().filter(|l| !l.trim().is_empty()).collect();
                self.lyrics.set_lines(&lines, false);
                self.synced.set(false);
            }
            Some(_) => {
                self.lyrics.show_message("No lyrics for this song");
                self.synced.set(false);
            }
            None => {
                self.lyrics.show_message("♪");
                self.synced.set(false);
            }
        }
        false
    }

    /// Moves the seek bar and lyrics to the current position. Called a few
    /// times a second while the notch is open.
    pub fn tick(&self, t: &Track, lyrics: Option<&Lyrics>, offset_ms: i64) {
        let pos = t.position_now();
        let secs = pos as f64 / 1e6;
        let len = t.length_us.unwrap_or(0) as f64 / 1e6;
        self.wave.set_fraction(if len > 0.0 { secs / len } else { 0.0 });
        self.elapsed.set_label(&fmt_time(secs));
        self.remaining.set_label(&if len > 0.0 { format!("-{}", fmt_time(len - secs)) } else { String::new() });

        if self.synced.get()
            && let Some(l) = lyrics.filter(|l| !l.synced.is_empty())
        {
            self.lyrics.set_current(l.line_at(pos / 1000 + offset_ms), true);
        }
    }
}

/// Whether the record (not the cover) shows: kept across restarts as a
/// marker file in the data dir.
fn disc_marker() -> std::path::PathBuf {
    gtk::glib::user_data_dir().join("cosmic-notch").join("music-disc")
}

fn disc_saved() -> bool {
    disc_marker().exists()
}

fn save_disc(on: bool) {
    let p = disc_marker();
    if on {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&p, b"");
    } else {
        let _ = std::fs::remove_file(&p);
    }
}

/// The album's colour, lifted so it reads on the darker tinted notch.
fn lighten(c: gdk::RGBA) -> gdk::RGBA {
    let mix = |x: f32| x + (1.0 - x) * 0.35;
    gdk::RGBA::new(mix(c.red()), mix(c.green()), mix(c.blue()), 1.0)
}

fn set_class(w: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        w.add_css_class(class);
    } else {
        w.remove_css_class(class);
    }
}

fn ellipsized(class: &str) -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class(class);
    l.set_xalign(0.0);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_max_width_chars(1); // shrink and ellipsize rather than grow
    l.set_hexpand(true);
    l
}

fn time_label(xalign: f32) -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class("notch-time");
    l.set_width_chars(6);
    l.set_xalign(xalign);
    l
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("notch-control");
    b.set_tooltip_text(Some(tip));
    b.set_focus_on_click(false);
    b.set_valign(gtk::Align::Center);
    b
}

/// 75 s → "1:15"; 3725 s → "1:02:05".
pub fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    #[test]
    fn formats_times() {
        assert_eq!(super::fmt_time(0.0), "0:00");
        assert_eq!(super::fmt_time(75.9), "1:15");
        assert_eq!(super::fmt_time(3725.0), "1:02:05");
    }
}
