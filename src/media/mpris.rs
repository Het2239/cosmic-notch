//! Watches every `org.mpris.MediaPlayer2.*` player on the session bus,
//! picks the active one, runs commands on it, and loads its album art and
//! lyrics. Runs on tokio; talks to the UI only through channels.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::fdo::{DBusProxy, PropertiesProxy};
use zbus::names::InterfaceName;
use zbus::proxy::CacheProperties;
use zbus::wire::Variant;
use zbus::{Connection, ObjectPath, OwnedVariant, proxy};

use super::art::{self, Art};
use super::{Command, MediaState, Status, Track};
use crate::lyrics::{self, Lyrics};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// playerctld re-exposes the last-used player; counting it would show
/// every song twice.
const IGNORED: &[&str] = &["org.mpris.MediaPlayer2.playerctld"];

fn is_player(name: &str) -> bool {
    name.starts_with(PREFIX) && !IGNORED.contains(&name)
}
const PATH: &str = "/org/mpris/MediaPlayer2";

/// Set COSMIC_NOTCH_DEBUG=1 to log media events.
fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("COSMIC_NOTCH_DEBUG").is_some())
}

#[proxy(interface = "org.mpris.MediaPlayer2.Player", default_path = "/org/mpris/MediaPlayer2")]
trait Player {
    fn play_pause(&self) -> zbus::Result<()>;
    fn next(&self) -> zbus::Result<()>;
    fn previous(&self) -> zbus::Result<()>;
    fn seek(&self, offset: i64) -> zbus::Result<()>;
    fn set_position(&self, track_id: &ObjectPath<'_>, position: i64) -> zbus::Result<()>;
    #[zbus(signal)]
    fn seeked(&self, position: i64) -> zbus::Result<()>;
}

/// Watcher → UI.
#[derive(Debug)]
pub enum Event {
    State(MediaState),
    /// Album art for `url` (None: no art or it failed to load).
    Art { url: String, art: Option<Art> },
    /// Lyrics for the song with this key (see `song_key`).
    Lyrics { key: String, lyrics: Option<Lyrics> },
}

pub fn song_key(t: &Track) -> String {
    format!("{}|{}|{}", t.artist, t.title, t.album)
}

/// Starts the watcher. It reconnects by itself if the bus goes away.
pub fn start(preferred: String, lyrics: bool) -> (async_channel::Receiver<Event>, mpsc::UnboundedSender<Command>) {
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    crate::runtime::handle().spawn(async move {
        let mut cfg = (preferred, lyrics);
        loop {
            if let Err(e) = run(&ev_tx, &mut cmd_rx, &mut cfg).await {
                eprintln!("[cosmic-notch] media: {e}; retrying in 5 s");
            }
            if ev_tx.is_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    (ev_rx, cmd_tx)
}

struct Entry {
    props: PropertiesProxy<'static>,
    player: PlayerProxy<'static>,
    identity: String,
    track: Option<Track>,
    /// When the song or play state last changed (to pick the active player).
    changed_at: Instant,
    watcher: tokio::task::JoinHandle<()>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

struct Service {
    conn: Connection,
    players: BTreeMap<String, Entry>,
    /// Chosen with the switcher; kept until that player goes away.
    pinned: Option<String>,
    preferred: String,
    lyrics_on: bool,
    /// What was last sent, to skip duplicate work.
    sent_art: Option<String>,
    sent_song: Option<String>,
    changed_tx: mpsc::UnboundedSender<String>,
}

async fn run(
    ev_tx: &async_channel::Sender<Event>,
    cmd_rx: &mut mpsc::UnboundedReceiver<Command>,
    cfg: &mut (String, bool),
) -> zbus::Result<()> {
    let conn = Connection::session().await?;
    let dbus = DBusProxy::new(&conn).await?;
    let mut owners = dbus.receive_name_owner_changed().await?;
    let (changed_tx, mut changed_rx) = mpsc::unbounded_channel::<String>();

    let mut svc = Service {
        conn,
        players: BTreeMap::new(),
        pinned: None,
        preferred: cfg.0.clone(),
        lyrics_on: cfg.1,
        sent_art: None,
        sent_song: None,
        changed_tx,
    };

    for name in dbus.list_names().await? {
        let name = name.to_string();
        if is_player(&name) {
            svc.add(&name).await;
        }
    }
    svc.publish(ev_tx);

    loop {
        tokio::select! {
            sig = owners.next() => {
                let Some(sig) = sig else { return Err(zbus::Error::Failure("bus closed".into())) };
                let Ok(args) = sig.args() else { continue };
                let name = args.name().to_string();
                if !is_player(&name) {
                    continue;
                }
                if debug() {
                    eprintln!("[media] owner changed: {name} new={:?}", args.new_owner());
                }
                if args.new_owner().is_some() {
                    svc.players.remove(&name);
                    svc.add(&name).await;
                } else {
                    svc.players.remove(&name);
                    if svc.pinned.as_deref() == Some(name.as_str()) {
                        svc.pinned = None;
                    }
                }
            }
            Some(bus) = changed_rx.recv() => {
                // Signals often come in bursts; take them all, refresh once each.
                let mut buses = vec![bus];
                while let Ok(b) = changed_rx.try_recv() {
                    if !buses.contains(&b) {
                        buses.push(b);
                    }
                }
                for b in buses {
                    svc.refresh(&b).await;
                }
            }
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { return Ok(()) };
                match cmd {
                    Command::SetPreferred(p) => { cfg.0 = p.clone(); svc.preferred = p; }
                    Command::SetLyrics(on) => {
                        cfg.1 = on;
                        svc.lyrics_on = on;
                        svc.sent_song = None; // look up the current song now if just enabled
                    }
                    other => svc.command(other).await,
                }
            }
        }
        svc.publish(ev_tx);
    }
}

impl Service {
    async fn add(&mut self, bus: &str) {
        match self.connect(bus).await {
            Ok(entry) => {
                self.players.insert(bus.to_owned(), entry);
                self.refresh(bus).await;
            }
            Err(e) => eprintln!("[cosmic-notch] media: can't watch {bus}: {e}"),
        }
    }

    async fn connect(&self, bus: &str) -> zbus::Result<Entry> {
        let props = PropertiesProxy::builder(&self.conn)
            .destination(bus.to_owned())
            .path(PATH)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let player = PlayerProxy::builder(&self.conn)
            .destination(bus.to_owned())
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let identity = props
            .get(iface("org.mpris.MediaPlayer2"), "Identity")
            .await
            .ok()
            .and_then(|v| str_of(&v))
            .unwrap_or_else(|| bus.trim_start_matches(PREFIX).split('.').next().unwrap_or(bus).to_owned());

        // Any property change or seek → refresh this player.
        let mut changes = props.receive_properties_changed().await?;
        let mut seeks = player.receive_seeked().await?;
        let tx = self.changed_tx.clone();
        let name = bus.to_owned();
        let watcher = tokio::spawn(async move {
            loop {
                tokio::select! {
                    c = changes.next() => if c.is_none() { break },
                    s = seeks.next() => if s.is_none() { break },
                }
                if tx.send(name.clone()).is_err() {
                    break;
                }
            }
        });

        Ok(Entry { props, player, identity, track: None, changed_at: Instant::now(), watcher })
    }

    async fn refresh(&mut self, bus: &str) {
        let Some(e) = self.players.get_mut(bus) else { return };
        let all = match e.props.get_all(iface("org.mpris.MediaPlayer2.Player")).await {
            Ok(all) => all,
            Err(err) => {
                eprintln!("[cosmic-notch] media: {bus}: {err}");
                return;
            }
        };
        let t = parse_track(bus, &e.identity, &all);
        let changed = match &e.track {
            Some(old) => !old.same_song(&t) || old.status != t.status,
            None => true,
        };
        if changed {
            e.changed_at = Instant::now();
            // A player that starts playing takes over from a pinned one.
            if t.status == Status::Playing && self.pinned.as_deref().is_some_and(|p| p != bus) {
                self.pinned = None;
            }
        }
        e.track = Some(t);
    }

    fn active_bus(&self) -> Option<&str> {
        if let Some(p) = &self.pinned
            && self.players.contains_key(p) {
                return Some(p);
            }
        let pref = self.preferred.to_lowercase();
        self.players
            .iter()
            .filter_map(|(bus, e)| e.track.as_ref().map(|t| (bus, e, t)))
            .filter(|(_, _, t)| !(t.title.is_empty() && t.status == Status::Stopped))
            .max_by_key(|(bus, e, t)| {
                let preferred = !pref.is_empty()
                    && (bus.to_lowercase().contains(&pref) || e.identity.to_lowercase().contains(&pref));
                (t.status == Status::Playing, preferred, e.changed_at)
            })
            .map(|(bus, _, _)| bus.as_str())
    }

    fn state(&self) -> MediaState {
        MediaState {
            players: self.players.iter().map(|(b, e)| (b.clone(), e.identity.clone())).collect(),
            active: self.active_bus().and_then(|b| self.players[b].track.clone()),
        }
    }

    /// Sends the state, and starts art/lyrics loads when the song changes.
    fn publish(&mut self, ev_tx: &async_channel::Sender<Event>) {
        let state = self.state();
        if let Some(t) = &state.active {
            if let Some(url) = &t.art_url
                && self.sent_art.as_deref() != Some(url) {
                    self.sent_art = Some(url.clone());
                    let (url, tx) = (url.clone(), ev_tx.clone());
                    tokio::spawn(async move {
                        let art = art::load(&url).await;
                        let _ = tx.send(Event::Art { url, art }).await;
                    });
                }
            let key = song_key(t);
            if self.lyrics_on && self.sent_song.as_deref() != Some(&key) && !t.title.is_empty() {
                self.sent_song = Some(key.clone());
                let (t, tx) = (t.clone(), ev_tx.clone());
                tokio::spawn(async move {
                    let secs = t.length_us.map(|us| us as f64 / 1e6);
                    let lyrics = lyrics::fetch(&t.title, &t.artist, &t.album, secs).await;
                    let _ = tx.send(Event::Lyrics { key, lyrics }).await;
                });
            }
        }
        if debug() {
            eprintln!(
                "[media] players={} active={:?}",
                state.players.len(),
                state.active.as_ref().map(|t| (&t.identity, &t.title, t.status))
            );
        }
        let _ = ev_tx.try_send(Event::State(state));
    }

    async fn command(&mut self, cmd: Command) {
        if let Command::CyclePlayer = cmd {
            let buses: Vec<&String> = self.players.keys().collect();
            if buses.len() > 1 {
                let cur = self.active_bus().and_then(|a| buses.iter().position(|b| b.as_str() == a));
                let next = cur.map_or(0, |i| (i + 1) % buses.len());
                self.pinned = Some(buses[next].clone());
            }
            return;
        }
        let Some(bus) = self.active_bus().map(str::to_owned) else { return };
        let e = &self.players[&bus];
        let res = match cmd {
            Command::PlayPause => e.player.play_pause().await,
            Command::Next => e.player.next().await,
            Command::Previous => e.player.previous().await,
            Command::Seek(pos) => {
                let track = e.track.as_ref();
                match track.and_then(|t| t.track_id.clone()) {
                    Some(id) => match ObjectPath::try_from(id.as_str()) {
                        Ok(path) => e.player.set_position(&path, pos.max(0)).await,
                        Err(err) => Err(err),
                    },
                    // No track id: fall back to a relative seek.
                    None => {
                        let now = track.map_or(0, |t| t.position_now());
                        e.player.seek(pos - now).await
                    }
                }
            }
            Command::CyclePlayer | Command::SetPreferred(_) | Command::SetLyrics(_) => Ok(()),
        };
        if let Err(err) = res {
            eprintln!("[cosmic-notch] media: command failed on {bus}: {err}");
        }
        // Some players don't signal every change; read back now.
        self.refresh(&bus).await;
    }
}

fn iface(name: &'static str) -> InterfaceName<'static> {
    InterfaceName::from_static_str_unchecked(name)
}

fn parse_track(bus: &str, identity: &str, all: &std::collections::HashMap<String, OwnedVariant>) -> Track {
    let get = |k: &str| all.get(k).map(|v| &**v);
    let mut t = Track {
        bus: bus.to_owned(),
        identity: identity.to_owned(),
        title: String::new(),
        artist: String::new(),
        album: String::new(),
        art_url: None,
        length_us: None,
        track_id: None,
        status: match get("PlaybackStatus").and_then(str_of) .as_deref() {
            Some("Playing") => Status::Playing,
            Some("Paused") => Status::Paused,
            _ => Status::Stopped,
        },
        position_us: get("Position").and_then(i64_of).unwrap_or(0),
        position_at: Instant::now(),
        rate: get("Rate").and_then(f64_of).unwrap_or(1.0),
        can_next: get("CanGoNext").and_then(bool_of).unwrap_or(false),
        can_prev: get("CanGoPrevious").and_then(bool_of).unwrap_or(false),
        can_seek: get("CanSeek").and_then(bool_of).unwrap_or(false),
        can_play_pause: get("CanPause").and_then(bool_of).unwrap_or(true)
            || get("CanPlay").and_then(bool_of).unwrap_or(true),
    };
    if let Some(Variant::Dict(meta)) = get("Metadata").map(inner) {
        for (k, v) in meta.iter() {
            let Some(k) = str_of(k) else { continue };
            match k.as_str() {
                "xesam:title" => t.title = str_of(v).unwrap_or_default(),
                "xesam:artist" => t.artist = list_of(v).join(", "),
                "xesam:album" => t.album = str_of(v).unwrap_or_default(),
                "mpris:artUrl" => t.art_url = str_of(v).filter(|s| !s.is_empty()),
                "mpris:length" => t.length_us = i64_of(v).filter(|&l| l > 0),
                "mpris:trackid" => t.track_id = str_of(v),
                _ => {}
            }
        }
    }
    t
}

/// Variants inside `a{sv}` arrive wrapped; look through the wrapping.
fn inner<'a>(v: &'a Variant<'a>) -> &'a Variant<'a> {
    match v {
        Variant::Variant(b) => inner(b),
        _ => v,
    }
}

fn str_of(v: &Variant<'_>) -> Option<String> {
    match inner(v) {
        Variant::Str(s) => Some(s.to_string()),
        Variant::ObjectPath(p) => Some(p.as_str().to_owned()),
        _ => None,
    }
}

fn list_of(v: &Variant<'_>) -> Vec<String> {
    match inner(v) {
        Variant::Array(a) => a.inner().iter().filter_map(str_of).collect(),
        other => str_of(other).into_iter().collect(),
    }
}

fn i64_of(v: &Variant<'_>) -> Option<i64> {
    match inner(v) {
        Variant::I64(x) => Some(*x),
        Variant::U64(x) => Some(*x as i64),
        Variant::I32(x) => Some(*x as i64),
        Variant::U32(x) => Some(*x as i64),
        Variant::F64(x) => Some(*x as i64),
        _ => None,
    }
}

fn f64_of(v: &Variant<'_>) -> Option<f64> {
    match inner(v) {
        Variant::F64(x) => Some(*x),
        other => i64_of(other).map(|x| x as f64),
    }
}

fn bool_of(v: &Variant<'_>) -> Option<bool> {
    match inner(v) {
        Variant::Bool(b) => Some(*b),
        _ => None,
    }
}
