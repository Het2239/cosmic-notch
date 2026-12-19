//! Phone transfer over LocalSend (plan.md 11.4): our own implementation
//! of the open LocalSend v2 protocol, so the free LocalSend app on a phone
//! (or another computer) on the same network can send files and text to
//! the notch and receive them from it.
//!
//! - Discovery: JSON announcements over UDP multicast (224.0.0.167:53317),
//!   answered by an HTTPS `register` call (or a multicast reply).
//! - Receiving: an HTTPS server (self-signed certificate, kept in the
//!   keyring) takes `prepare-upload`, asks the user unless the sender is
//!   trusted, then takes each file's `upload`. Files land in Downloads.
//! - Sending: `prepare-upload` to the phone, then each file's `upload`.

mod client;
mod discovery;
mod identity;
mod server;

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

pub const PORT: u16 = 53317;
/// How long a request waits for the user to accept it.
const ASK_WAIT: Duration = Duration::from_secs(90);
/// Devices not heard from in this long drop off the list.
const DEVICE_TTL: Duration = Duration::from_secs(10 * 60);
/// How often the notch announces itself.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(120);

/// What we say about ourselves (and what others say about themselves).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub alias: String,
    pub version: String,
    #[serde(default)]
    pub device_model: Option<String>,
    #[serde(default)]
    pub device_type: Option<String>,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default)]
    pub download: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announce: Option<bool>,
}

/// A phone or computer seen on the network.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub fingerprint: String,
    pub alias: String,
    pub model: Option<String>,
    /// mobile, desktop, web, headless or server.
    pub kind: String,
    pub ip: IpAddr,
    pub port: u16,
    pub https: bool,
}

impl Device {
    fn from_info(info: &Info, ip: IpAddr) -> Self {
        Device {
            fingerprint: info.fingerprint.clone(),
            alias: info.alias.clone(),
            model: info.device_model.clone(),
            kind: info.device_type.clone().unwrap_or_else(|| "desktop".into()),
            ip,
            port: info.port.unwrap_or(PORT),
            https: info.protocol.as_deref() != Some("http"),
        }
    }

    fn url(&self, path: &str) -> String {
        let scheme = if self.https { "https" } else { "http" };
        let host = match self.ip {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        format!("{scheme}://{host}:{}/api/localsend/v2/{path}", self.port)
    }

    /// A theme icon for the kind of device.
    pub fn icon(&self) -> &'static str {
        match self.kind.as_str() {
            "mobile" => "phone-symbolic",
            "web" => "web-browser-symbolic",
            _ => "computer-symbolic",
        }
    }
}

/// Something sent: a file or folder, or a piece of text.
#[derive(Clone, Debug)]
pub enum Item {
    File(PathBuf),
    Text(String),
}

/// Someone wants to send us something.
#[derive(Clone, Debug)]
pub struct Request {
    pub id: u64,
    pub from: Device,
    /// (name, bytes)
    pub files: Vec<(String, u64)>,
    /// A text message instead of files.
    pub text: Option<String>,
}

impl Request {
    pub fn total(&self) -> u64 {
        self.files.iter().map(|f| f.1).sum()
    }
}

#[derive(Debug)]
pub enum Event {
    /// Devices nearby, by name.
    Devices(Vec<Device>),
    /// Ask the user (answer with `Command::Answer`).
    Ask(Request),
    /// A request went away unanswered (timed out, or the sender gave up).
    AskGone(u64),
    /// A text message, accepted.
    Text { from: String, text: String },
    /// Bytes moving: received or sent so far, of the total.
    Progress { peer: String, sending: bool, done: u64, total: u64 },
    /// Files saved.
    Received { from: String, paths: Vec<PathBuf> },
    /// Our send finished.
    Sent { to: String, files: usize },
    /// A transfer stopped: why.
    Failed { peer: String, sending: bool, why: String },
    /// The notch's own name on the network, once it's running.
    Ready { alias: String },
    /// The service couldn't start.
    Error(String),
}

#[derive(Debug)]
pub enum Command {
    /// Announce again to find devices.
    Scan,
    Answer { id: u64, accept: bool, trust: bool },
    Send { to: String, items: Vec<Item> },
    /// Stop our current send.
    CancelSend,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub alias: String,
    pub port: u16,
    /// Where received files go.
    pub folder: PathBuf,
}

/// Saved between runs: devices whose transfers need no asking.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    trusted: HashSet<String>,
}

fn saved_path() -> PathBuf {
    gtk::glib::user_data_dir().join("cosmic-notch").join("localsend.json")
}

/// A transfer being received.
struct Session {
    id: String,
    from: Device,
    files: HashMap<String, Incoming>,
    total: u64,
    received: u64,
    /// Saved paths, in order.
    saved: Vec<PathBuf>,
}

struct Incoming {
    name: String,
    size: u64,
    token: String,
    sha256: Option<String>,
    done: bool,
    busy: bool,
}

struct Shared {
    me: Info,
    settings: Settings,
    devices: Mutex<HashMap<String, (Device, Instant)>>,
    session: Mutex<Option<Session>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<(bool, bool)>>>,
    saved: Mutex<Saved>,
    events: async_channel::Sender<Event>,
    next_id: AtomicU64,
    http: reqwest::Client,
}

impl Shared {
    fn emit(&self, e: Event) {
        let _ = self.events.send_blocking(e);
    }

    /// Notes a device as seen (and tells the UI if the list changed).
    fn saw(&self, d: Device) {
        if d.fingerprint == self.me.fingerprint {
            return; // ourselves
        }
        let mut list = self.devices.lock().unwrap_or_else(|e| e.into_inner());
        let changed = list.get(&d.fingerprint).is_none_or(|(old, _)| *old != d);
        list.insert(d.fingerprint.clone(), (d, Instant::now()));
        drop(list);
        if changed {
            self.send_devices();
        }
    }

    fn forget(&self, fingerprint: &str) {
        let removed = self.devices.lock().unwrap_or_else(|e| e.into_inner()).remove(fingerprint).is_some();
        if removed {
            self.send_devices();
        }
    }

    fn send_devices(&self) {
        let mut list = self.devices.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|_, (_, seen)| seen.elapsed() < DEVICE_TTL);
        let mut v: Vec<Device> = list.values().map(|(d, _)| d.clone()).collect();
        drop(list);
        v.sort_by_key(|d| d.alias.to_lowercase());
        self.emit(Event::Devices(v));
    }

    fn device(&self, fingerprint: &str) -> Option<Device> {
        self.devices.lock().unwrap_or_else(|e| e.into_inner()).get(fingerprint).map(|(d, _)| d.clone())
    }

    fn trusted(&self, fingerprint: &str) -> bool {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).trusted.contains(fingerprint)
    }

    fn trust(&self, fingerprint: &str) {
        let mut s = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        s.trusted.insert(fingerprint.to_owned());
        let p = saved_path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(b) = serde_json::to_vec_pretty(&*s) {
            let _ = std::fs::write(p, b);
        }
    }

    /// Asks the user (unless trusted); true to go ahead.
    async fn ask(&self, req: Request) -> bool {
        if self.trusted(&req.from.fingerprint) {
            return true;
        }
        let id = req.id;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let fingerprint = req.from.fingerprint.clone();
        self.emit(Event::Ask(req));
        let answer = tokio::time::timeout(ASK_WAIT, rx).await;
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        self.emit(Event::AskGone(id)); // answered or not, the card and peek go
        match answer {
            Ok(Ok((accept, trust))) => {
                if accept && trust {
                    self.trust(&fingerprint);
                }
                accept
            }
            _ => false,
        }
    }

    fn id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
}

/// A random hex string (session ids, tokens, file ids).
fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b)).is_err() {
        // Not expected on Linux; still unique enough for a LAN session.
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        for (i, x) in b.iter_mut().enumerate() {
            *x = (t >> ((i % 16) * 8)) as u8 ^ (i as u8).wrapping_mul(31);
        }
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Starts discovery and the server.
pub fn start(settings: Settings) -> (async_channel::Receiver<Event>, mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    crate::runtime::handle().spawn(async move {
        if let Err(e) = run(settings, tx.clone(), cmd_rx).await {
            eprintln!("[cosmic-notch] phone transfer: {e}");
            let _ = tx.send(Event::Error(e)).await;
        }
    });
    (rx, cmd_tx)
}

async fn run(settings: Settings, events: async_channel::Sender<Event>, mut cmds: mpsc::UnboundedReceiver<Command>) -> Result<(), String> {
    let id = identity::load().await?;
    let me = Info {
        alias: settings.alias.clone(),
        version: "2.0".into(),
        device_model: Some("COSMIC".into()),
        device_type: Some("desktop".into()),
        fingerprint: id.fingerprint.clone(),
        port: Some(settings.port),
        protocol: Some("https".into()),
        download: Some(false),
        announce: None,
    };
    let saved: Saved = std::fs::read(saved_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let http = reqwest::Client::builder()
        // Every LocalSend device has a self-signed certificate.
        .tls_danger_accept_invalid_certs(true)
        .connect_timeout(Duration::from_secs(4))
        .build()
        .map_err(|e| e.to_string())?;
    let shared = Arc::new(Shared {
        me,
        settings,
        devices: Mutex::default(),
        session: Mutex::default(),
        pending: Mutex::default(),
        saved: Mutex::new(saved),
        events,
        next_id: AtomicU64::new(1),
        http,
    });

    server::start(shared.clone(), &id).await?;
    let disc = discovery::start(shared.clone()).await?;
    shared.emit(Event::Ready { alias: shared.me.alias.clone() });

    let mut announce = tokio::time::interval(ANNOUNCE_EVERY);
    let mut sending: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        tokio::select! {
            _ = announce.tick() => {
                disc.announce().await;
                shared.send_devices(); // drops ones gone quiet
            }
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    Command::Scan => disc.announce().await,
                    Command::Answer { id, accept, trust } => {
                        if let Some(tx) = shared.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                            let _ = tx.send((accept, trust));
                        }
                    }
                    Command::Send { to, items } => {
                        if sending.as_ref().is_some_and(|h| !h.is_finished()) {
                            shared.emit(Event::Failed { peer: String::new(), sending: true, why: "a send is already running".into() });
                            continue;
                        }
                        let Some(dev) = shared.device(&to) else {
                            shared.emit(Event::Failed { peer: String::new(), sending: true, why: "that device is gone".into() });
                            continue;
                        };
                        let s = shared.clone();
                        sending = Some(tokio::spawn(async move { client::send(s, dev, items).await }));
                    }
                    Command::CancelSend => {
                        if let Some(h) = sending.take() {
                            h.abort();
                            shared.emit(Event::Failed { peer: String::new(), sending: true, why: "cancelled".into() });
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Keeps only the safe parts of a sent file name ("a/b.txt", never "../x").
fn safe_relative(name: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(parts.iter().collect())
}

/// `dir/name`, or `dir/name (2).ext` if that exists already.
fn unique_path(dir: &std::path::Path, rel: &std::path::Path) -> PathBuf {
    let p = dir.join(rel);
    if !p.exists() {
        return p;
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let parent = p.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| dir.to_path_buf());
    (2..10_000).map(|i| parent.join(format!("{stem} ({i}){ext}"))).find(|c| !c.exists()).unwrap_or(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends text, a file and a folder to our own server over HTTPS.
    #[tokio::test(flavor = "multi_thread")]
    async fn loopback_transfer() {
        let tmp = std::env::temp_dir().join(format!("cn-ls-{}", random_hex(4)));
        let (src, dest) = (tmp.join("src"), tmp.join("dest"));
        std::fs::create_dir_all(src.join("Trip/day1")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(src.join("big.bin"), &big).unwrap();
        std::fs::write(src.join("Trip/day1/a.txt"), "day one").unwrap();

        let id = identity::generate().unwrap();
        let port = 54000 + (std::process::id() % 1000) as u16;
        let (tx, rx) = async_channel::unbounded();
        let mut saved = Saved::default();
        saved.trusted.insert(id.fingerprint.clone()); // no asking
        let me = Info {
            alias: "Test".into(), version: "2.0".into(), device_model: None, device_type: Some("desktop".into()),
            fingerprint: id.fingerprint.clone(), port: Some(port), protocol: Some("https".into()), download: Some(false), announce: None,
        };
        let shared = Arc::new(Shared {
            me,
            settings: Settings { alias: "Test".into(), port, folder: dest.clone() },
            devices: Mutex::default(),
            session: Mutex::default(),
            pending: Mutex::default(),
            saved: Mutex::new(saved),
            events: tx,
            next_id: AtomicU64::new(1),
            http: reqwest::Client::builder().tls_danger_accept_invalid_certs(true).build().unwrap(),
        });
        server::start(shared.clone(), &id).await.unwrap();
        let me_dev = Device { fingerprint: "other".into(), alias: "Me".into(), model: None, kind: "desktop".into(), ip: "127.0.0.1".parse().unwrap(), port, https: true };

        let next = |want: &'static str| {
            let rx = rx.clone();
            async move {
                loop {
                    let e = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect(want).unwrap();
                    match e {
                        Event::Progress { .. } | Event::Devices(_) => continue,
                        e => return e,
                    }
                }
            }
        };
        client::send(shared.clone(), me_dev.clone(), vec![Item::Text("hello phone".into())]).await;
        assert!(matches!(next("text").await, Event::Text { text, .. } if text == "hello phone"));
        assert!(matches!(next("sent").await, Event::Sent { files: 1, .. }));

        client::send(shared.clone(), me_dev.clone(), vec![Item::File(src.join("big.bin")), Item::File(src.join("Trip"))]).await;
        let mut got = Vec::new();
        for _ in 0..2 {
            match next("received").await {
                Event::Received { paths, .. } => got = paths,
                Event::Sent { files, .. } => assert_eq!(files, 2),
                e => panic!("{e:?}"),
            }
        }
        got.sort();
        assert_eq!(got, vec![dest.join("Trip"), dest.join("big.bin")]);
        assert_eq!(std::fs::read(dest.join("big.bin")).unwrap(), big);
        assert_eq!(std::fs::read_to_string(dest.join("Trip/day1/a.txt")).unwrap(), "day one");
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn names_stay_inside() {
        assert_eq!(safe_relative("../../etc/passwd"), Some(PathBuf::from("etc/passwd")));
        assert_eq!(safe_relative("Photos/a.jpg"), Some(PathBuf::from("Photos/a.jpg")));
        assert_eq!(safe_relative("/abs/x"), Some(PathBuf::from("abs/x")));
        assert_eq!(safe_relative(".."), None);
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("cn-ls-{}", random_hex(4)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        assert_eq!(unique_path(&dir, std::path::Path::new("a.txt")), dir.join("a (2).txt"));
        assert_eq!(unique_path(&dir, std::path::Path::new("b.txt")), dir.join("b.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn info_json_matches_the_protocol() {
        let j = r#"{"alias":"Nice Orange","version":"2.0","deviceModel":"Samsung","deviceType":"mobile","fingerprint":"abc","port":53317,"protocol":"https","download":true,"announce":true}"#;
        let i: Info = serde_json::from_str(j).unwrap();
        assert_eq!(i.announce, Some(true));
        let d = Device::from_info(&i, "10.0.0.5".parse().unwrap());
        assert!(d.https);
        assert_eq!(d.url("register"), "https://10.0.0.5:53317/api/localsend/v2/register");
        // Fields a v1-ish device leaves out are fine.
        let i: Info = serde_json::from_str(r#"{"alias":"x","version":"2.0","fingerprint":"f"}"#).unwrap();
        assert_eq!(Device::from_info(&i, "10.0.0.6".parse().unwrap()).port, PORT);
    }
}
