//! The Music tab (plan.md 2.3), laid out like a Dynamic Island player:
//!
//! ```text
//!  [cover]  Title                         [bars]
//!           Artist                    Player ⇄
//!        ── current lyric line (slides up) ──
//!              next line, dimmed
//!  1:23 ━━━━━━━━━━●────────────────────── -2:10
//!               ⏮      ⏯      ⏭
//! ```
//!
//! Every size here is fixed, so artwork of any shape can't shift the layout.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use tokio::sync::mpsc::UnboundedSender;

use super::bars::Bars;
use crate::lyrics::Lyrics;
use crate::media::{Command, MediaState, Status, Track};

const COVER: i32 = 64;

pub struct MediaView {
    pub root: gtk::Stack,
    cover: gtk::Image,
    title: gtk::Label,
    artist: gtk::Label,
    bars: Bars,
    player: gtk::Button,
    scale: gtk::Scale,
    elapsed: gtk::Label,
    remaining: gtk::Label,
    prev: gtk::Button,
    play: gtk::Button,
    next: gtk::Button,
    lyrics: gtk::Box,
    /// Two pages that take turns, so a new line slides up over the old one.
    ly_stack: gtk::Stack,
    ly_pages: [gtk::Label; 2],
    ly_next: gtk::Label,
    /// Index of the line on screen, and which page holds it.
    ly_shown: Cell<Option<Option<usize>>>,
    ly_page: Cell<usize>,
    /// Ignore position updates while the user drags the seek bar.
    seeking_until: Rc<Cell<Option<Instant>>>,
    /// Suppresses `change-value` handling while we move the bar ourselves.
    updating: Rc<Cell<bool>>,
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

        // Header: cover, title/artist, bars + player switcher.
        let cover = gtk::Image::new();
        cover.add_css_class("notch-cover");
        cover.set_pixel_size(COVER);
        cover.set_size_request(COVER, COVER);
        cover.set_overflow(gtk::Overflow::Hidden);
        cover.set_valign(gtk::Align::Center);

        let title = ellipsized("notch-title");
        let artist = ellipsized("notch-artist");
        let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
        names.set_valign(gtk::Align::Center);
        names.set_hexpand(true);
        names.append(&title);
        names.append(&artist);

        let bars = Bars::new();
        bars.set_halign(gtk::Align::End);
        let player = gtk::Button::new();
        player.add_css_class("notch-player");
        player.set_halign(gtk::Align::End);
        player.set_tooltip_text(Some("Switch player"));
        player.set_focus_on_click(false);
        let side = gtk::Box::new(gtk::Orientation::Vertical, 8);
        side.set_valign(gtk::Align::Center);
        side.append(&bars);
        side.append(&player);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        header.append(&cover);
        header.append(&names);
        header.append(&side);

        // Lyrics strip.
        let ly_pages = [lyric_label(), lyric_label()];
        let ly_stack = gtk::Stack::new();
        ly_stack.set_transition_type(gtk::StackTransitionType::SlideUp);
        ly_stack.set_transition_duration(260);
        ly_stack.set_vhomogeneous(true);
        ly_stack.add_named(&ly_pages[0], Some("0"));
        ly_stack.add_named(&ly_pages[1], Some("1"));
        let ly_next = gtk::Label::new(None);
        ly_next.add_css_class("notch-lyric-next");
        ly_next.set_ellipsize(gtk::pango::EllipsizeMode::End);
        ly_next.set_max_width_chars(1);
        ly_next.set_hexpand(true);
        let lyrics = gtk::Box::new(gtk::Orientation::Vertical, 2);
        lyrics.add_css_class("notch-lyrics");
        lyrics.append(&ly_stack);
        lyrics.append(&ly_next);
        lyrics.set_visible(false);

        // Seek bar with elapsed / remaining time on either side.
        let elapsed = time_label();
        let remaining = time_label();
        remaining.set_xalign(1.0);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
        scale.add_css_class("notch-seek");
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        let seek = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        seek.append(&elapsed);
        seek.append(&scale);
        seek.append(&remaining);

        // Controls.
        let prev = icon_button("media-skip-backward-symbolic", "Previous");
        let play = icon_button("media-playback-start-symbolic", "Play or pause");
        play.add_css_class("notch-play");
        let next = icon_button("media-skip-forward-symbolic", "Next");
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 28);
        controls.set_halign(gtk::Align::Center);
        controls.append(&prev);
        controls.append(&play);
        controls.append(&next);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 10);
        page.append(&header);
        page.append(&lyrics);
        page.append(&seek);
        page.append(&controls);
        root.add_named(&page, Some("player"));
        root.set_visible_child_name("empty");

        // Commands.
        for (button, command) in [(&prev, Command::Previous), (&play, Command::PlayPause), (&next, Command::Next)] {
            let cmd = cmd.clone();
            button.connect_clicked(move |_| {
                let _ = cmd.send(command.clone());
            });
        }
        {
            let cmd = cmd.clone();
            player.connect_clicked(move |_| {
                let _ = cmd.send(Command::CyclePlayer);
            });
        }

        // Seeking: debounce, and hold off position updates while dragging.
        let seeking_until = Rc::new(Cell::new(None));
        let updating = Rc::new(Cell::new(false));
        let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
        {
            let (seeking_until, updating) = (seeking_until.clone(), updating.clone());
            scale.connect_change_value(move |_, _, value| {
                if updating.get() {
                    return glib::Propagation::Proceed;
                }
                seeking_until.set(Some(Instant::now() + Duration::from_millis(900)));
                if let Some(id) = pending.take() {
                    id.remove();
                }
                let (cmd, pending2) = (cmd.clone(), pending.clone());
                let id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                    pending2.replace(None);
                    let _ = cmd.send(Command::Seek((value.max(0.0) * 1e6) as i64));
                });
                pending.replace(Some(id));
                glib::Propagation::Proceed
            });
        }

        Self {
            root,
            cover,
            title,
            artist,
            bars,
            player,
            scale,
            elapsed,
            remaining,
            prev,
            play,
            next,
            lyrics,
            ly_stack,
            ly_pages,
            ly_next,
            ly_shown: Cell::new(None),
            ly_page: Cell::new(0),
            seeking_until,
            updating,
        }
    }

    pub fn set_state(&self, st: &MediaState) {
        let Some(t) = &st.active else {
            self.root.set_visible_child_name("empty");
            self.bars.set_playing(false);
            return;
        };
        self.root.set_visible_child_name("player");
        self.title.set_label(if t.title.is_empty() { &t.identity } else { &t.title });
        self.artist.set_label(&t.artist);
        self.artist.set_visible(!t.artist.is_empty());
        let switchable = st.players.len() > 1;
        self.player.set_label(&if switchable { format!("{}  ⇄", t.identity) } else { t.identity.clone() });
        self.player.set_sensitive(switchable);

        let playing = t.status == Status::Playing;
        self.bars.set_playing(playing);
        self.play.set_icon_name(if playing { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        self.play.set_sensitive(t.can_play_pause);
        self.prev.set_sensitive(t.can_prev);
        self.next.set_sensitive(t.can_next);

        let len = t.length_us.unwrap_or(0) as f64 / 1e6;
        self.scale.set_sensitive(t.can_seek && len > 0.0);
        self.updating.set(true);
        self.scale.set_range(0.0, len.max(1.0));
        self.updating.set(false);
        // A real position change (seek, new song) ends the drag hold-off.
        self.seeking_until.set(None);
        self.tick(t, None, 0);
    }

    pub fn set_art(&self, texture: Option<&gdk::Texture>, tint: Option<gdk::RGBA>) {
        match texture {
            Some(t) => self.cover.set_paintable(Some(t)),
            None => self.cover.set_icon_name(Some("audio-x-generic-symbolic")),
        }
        self.bars.set_color(tint);
    }

    /// Shows or hides the lyrics strip. Returns true if its visibility changed
    /// (the notch then resizes to fit).
    pub fn set_lyrics(&self, lyrics: Option<&Lyrics>) -> bool {
        let was = self.lyrics.is_visible();
        self.ly_shown.set(None);
        match lyrics {
            Some(l) if !l.synced.is_empty() => {
                self.lyrics.set_visible(true);
                self.show_line("♪", l.synced.first().map_or("", |(_, s)| s.as_str()), false);
            }
            Some(_) => {
                self.lyrics.set_visible(true);
                self.show_line("Lyrics aren't synced for this song", "", false);
            }
            None => self.lyrics.set_visible(false),
        }
        was != self.lyrics.is_visible()
    }

    /// Puts `line` on screen; with `animate`, it slides up over the old one.
    fn show_line(&self, line: &str, next: &str, animate: bool) {
        let page = if animate { 1 - self.ly_page.get() } else { self.ly_page.get() };
        let line = if line.trim().is_empty() { "♪" } else { line };
        self.ly_pages[page].set_label(line);
        self.ly_stack.set_transition_type(if animate {
            gtk::StackTransitionType::SlideUp
        } else {
            gtk::StackTransitionType::None
        });
        self.ly_stack.set_visible_child_name(if page == 0 { "0" } else { "1" });
        self.ly_page.set(page);
        self.ly_next.set_label(next);
    }

    /// Moves the seek bar and lyrics to the current position. Called a few
    /// times a second while the notch is open.
    pub fn tick(&self, t: &Track, lyrics: Option<&Lyrics>, offset_ms: i64) {
        let pos = t.position_now();
        let secs = pos as f64 / 1e6;
        let len = t.length_us.unwrap_or(0) as f64 / 1e6;
        let dragging = self.seeking_until.get().is_some_and(|u| Instant::now() < u);
        if !dragging {
            self.updating.set(true);
            self.scale.set_value(secs);
            self.updating.set(false);
            self.elapsed.set_label(&fmt_time(secs));
            self.remaining.set_label(&if len > 0.0 { format!("-{}", fmt_time(len - secs)) } else { String::new() });
        }

        if let Some(l) = lyrics.filter(|l| !l.synced.is_empty()) {
            let idx = l.line_at(pos / 1000 + offset_ms);
            if self.ly_shown.get() != Some(idx) {
                let first = self.ly_shown.get().is_none();
                self.ly_shown.set(Some(idx));
                let line = |i: usize| l.synced.get(i).map_or("", |(_, s)| s.as_str());
                match idx {
                    Some(i) => self.show_line(line(i), line(i + 1), !first),
                    None => self.show_line("♪", line(0), !first),
                }
            }
        }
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

fn lyric_label() -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class("notch-lyric");
    l.set_justify(gtk::Justification::Center);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_lines(2);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_max_width_chars(1);
    l.set_hexpand(true);
    // Two lines' height always, so the strip doesn't jump between lines.
    l.set_size_request(-1, 46);
    l.set_valign(gtk::Align::Center);
    l
}

fn time_label() -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class("notch-time");
    l.set_width_chars(6);
    l.set_xalign(0.0);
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
