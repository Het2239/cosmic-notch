//! Screenshots and screen recording (plan.md 11.7), through the XDG
//! desktop portals, so COSMIC's own picker chooses the area, window or
//! screen and asks for permission.
//!
//! Screenshots: `org.freedesktop.portal.Screenshot`, saved to
//! ~/Pictures/Screenshots. Recordings: `org.freedesktop.portal.ScreenCast`
//! hands over a PipeWire stream, which GStreamer encodes, on the GPU when
//! NVENC is there, into ~/Videos/Screencasts as MP4 (no sound).

use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use zbus::{Connection, MessageStream, OwnedVariant, Variant};

use crate::dbus;

const DEST: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";

#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// A screenshot, saved.
    Shot(PathBuf),
    /// Recording has started (true) or stopped (false; a `Saved` follows when it worked).
    Recording(bool),
    /// A recording, saved.
    Saved(PathBuf),
    /// Closed the picker without choosing.
    Cancelled,
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    /// `interactive`: COSMIC's picker (area, window or screen); otherwise the whole screen at once.
    Screenshot { interactive: bool },
    /// Starts recording, or stops it when one is running.
    ToggleRecording,
    StopRecording,
}

pub fn start() -> (async_channel::Receiver<Update>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    crate::runtime::handle().spawn(async move {
        let mut recording: Option<Recording> = None;
        loop {
            // While recording, also notice the recorder ending by itself
            // (the stream was stopped from COSMIC, or it failed).
            let cmd = match recording.as_mut() {
                Some(r) => tokio::select! {
                    c = cmd_rx.recv() => c,
                    status = r.child.wait() => {
                        let r = recording.take().expect("recording");
                        let ok = status.is_ok_and(|s| s.success());
                        let _ = tx.send(Update::Recording(false)).await;
                        let _ = tx.send(r.finish(ok).await).await;
                        continue;
                    }
                },
                None => cmd_rx.recv().await,
            };
            let Some(cmd) = cmd else { break };
            match cmd {
                Command::Screenshot { interactive } => {
                    let tx = tx.clone();
                    crate::runtime::handle().spawn(async move {
                        let u = match screenshot(interactive).await {
                            Ok(Some(p)) => Update::Shot(p),
                            Ok(None) => Update::Cancelled,
                            Err(e) => Update::Error(format!("Screenshot failed: {e}")),
                        };
                        let _ = tx.send(u).await;
                    });
                }
                Command::ToggleRecording | Command::StopRecording if recording.is_some() => {
                    let r = recording.take().expect("recording");
                    let _ = tx.send(Update::Recording(false)).await;
                    let u = r.stop().await;
                    let _ = tx.send(u).await;
                }
                Command::StopRecording => {}
                Command::ToggleRecording => match record().await {
                    Ok(Some(r)) => {
                        recording = Some(r);
                        let _ = tx.send(Update::Recording(true)).await;
                    }
                    Ok(None) => {
                        let _ = tx.send(Update::Cancelled).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("Recording failed: {e}"))).await;
                    }
                },
            }
        }
        if let Some(r) = recording {
            r.stop().await;
        }
    });
    (rx, cmd_tx)
}

// ---- portal requests ------------------------------------------------------------

/// Portal methods answer with a `Response` signal on a request object
/// named after a token we pick. Listen first, so a quick answer isn't missed.
async fn listen(conn: &Connection) -> Result<(String, MessageStream), String> {
    let token = format!("cn{}", rand_token());
    let sender = conn.unique_name().ok_or("no D-Bus name")?.trim_start_matches(':').replace('.', "_");
    let path = format!("{PATH}/request/{sender}/{token}");
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .member("Response")
        .path(path.as_str())
        .build()
        .map_err(|e| e.to_string())?;
    let stream = MessageStream::for_match_rule(rule, conn, None).await.map_err(|e| e.to_string())?;
    Ok((token, stream))
}

/// The answer; `Ok(None)` when the user cancelled.
async fn answer(mut stream: MessageStream, wait: Duration) -> Result<Option<HashMap<String, OwnedVariant>>, String> {
    let msg = tokio::time::timeout(wait, stream.next())
        .await
        .map_err(|_| "the portal didn't answer".to_owned())?
        .ok_or("the portal went away")?
        .map_err(|e| e.to_string())?;
    let (code, results): (u32, HashMap<String, OwnedVariant>) = msg.body().deserialize().map_err(|e| e.to_string())?;
    match code {
        0 => Ok(Some(results)),
        1 => Ok(None),
        _ => Err("the portal refused".into()),
    }
}

fn rand_token() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}", n ^ u128::from(std::process::id()))
}

async fn call(conn: &Connection, iface: &str, method: &str, body: &(impl serde::Serialize + zbus::Type)) -> zbus::Result<zbus::Message> {
    conn.call_method(Some(DEST), PATH, Some(iface), method, body).await
}

// ---- screenshots -----------------------------------------------------------------

async fn screenshot(interactive: bool) -> Result<Option<PathBuf>, String> {
    let conn = Connection::session().await.map_err(|e| e.to_string())?;
    let (token, stream) = listen(&conn).await?;
    let opts: HashMap<&str, Variant> = HashMap::from([
        ("handle_token", Variant::from(token.as_str())),
        ("interactive", Variant::from(interactive)),
        ("modal", Variant::from(false)),
    ]);
    call(&conn, "org.freedesktop.portal.Screenshot", "Screenshot", &("", opts)).await.map_err(|e| e.to_string())?;
    let results = answer(stream, Duration::from_secs(600)).await?;
    let Some(results) = results else { return Ok(None) };
    let uri = results.get("uri").and_then(|v| dbus::str_of(v)).ok_or("no picture came back")?;
    let src = file_path(&uri).ok_or("the picture isn't a local file")?;
    Ok(Some(keep(&src, &screenshots_dir(), "Screenshot", "png")))
}

fn screenshots_dir() -> PathBuf {
    special(gtk::glib::UserDirectory::Pictures, "Pictures").join("Screenshots")
}

fn recordings_dir() -> PathBuf {
    special(gtk::glib::UserDirectory::Videos, "Videos").join("Screencasts")
}

fn special(which: gtk::glib::UserDirectory, fallback: &str) -> PathBuf {
    gtk::glib::user_special_dir(which).unwrap_or_else(|| gtk::glib::home_dir().join(fallback))
}

/// "Screenshot 2026-12-19 14-03-07.png" in `dir`.
fn stamped(dir: &Path, what: &str, ext: &str) -> PathBuf {
    let now = gtk::glib::DateTime::now_local().ok().and_then(|t| t.format("%Y-%m-%d %H-%M-%S").ok());
    let name = format!("{what} {}", now.map(|s| s.to_string()).unwrap_or_else(rand_token));
    let mut p = dir.join(format!("{name}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{name} ({n}).{ext}"));
        n += 1;
    }
    p
}

/// Moves a portal's file into `dir` (unless it's there already).
fn keep(src: &Path, dir: &Path, what: &str, ext: &str) -> PathBuf {
    if src.parent() == Some(dir) {
        return src.to_owned();
    }
    let _ = std::fs::create_dir_all(dir);
    let dst = stamped(dir, what, ext);
    if std::fs::rename(src, &dst).is_ok() || std::fs::copy(src, &dst).is_ok() {
        let _ = std::fs::remove_file(src);
        dst
    } else {
        src.to_owned()
    }
}

/// `file:///home/me/A%20b.png` → `/home/me/A b.png`.
fn file_path(uri: &str) -> Option<PathBuf> {
    gtk::glib::filename_from_uri(uri).ok().map(|(p, _)| p)
}

// ---- recording ---------------------------------------------------------------------

struct Recording {
    child: tokio::process::Child,
    file: PathBuf,
    conn: Connection,
    session: String,
}

impl Recording {
    /// Asks GStreamer to finish the file (it needs the end-of-stream to
    /// write the MP4's index), then closes the portal session.
    async fn stop(mut self) -> Update {
        if let Some(pid) = self.child.id() {
            // SAFETY: signalling our own child.
            unsafe { libc::kill(pid as i32, libc::SIGINT) };
        }
        let ok = match tokio::time::timeout(Duration::from_secs(8), self.child.wait()).await {
            Ok(s) => s.is_ok_and(|s| s.success()),
            Err(_) => {
                let _ = self.child.kill().await;
                false
            }
        };
        self.finish(ok).await
    }

    async fn finish(self, ok: bool) -> Update {
        let _ = self
            .conn
            .call_method(Some(DEST), self.session.as_str(), Some("org.freedesktop.portal.Session"), "Close", &())
            .await;
        let size = std::fs::metadata(&self.file).map(|m| m.len()).unwrap_or(0);
        if size > 0 && (ok || size > 4096) {
            Update::Saved(self.file)
        } else {
            let _ = std::fs::remove_file(&self.file);
            Update::Error("Recording failed: nothing was saved".into())
        }
    }
}

const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";

async fn record() -> Result<Option<Recording>, String> {
    let conn = Connection::session().await.map_err(|e| e.to_string())?;
    let wait = Duration::from_secs(600);

    let session_token = format!("cns{}", rand_token());
    let (token, stream) = listen(&conn).await?;
    let opts: HashMap<&str, Variant> =
        HashMap::from([("handle_token", Variant::from(token.as_str())), ("session_handle_token", Variant::from(session_token.as_str()))]);
    call(&conn, SCREENCAST, "CreateSession", &(opts,)).await.map_err(|e| e.to_string())?;
    let created = answer(stream, Duration::from_secs(20)).await?.ok_or("cancelled")?;
    let session = created.get("session_handle").and_then(|v| dbus::str_of(v)).ok_or("no session")?;
    let session_path = zbus::ObjectPath::try_from(session.as_str()).map_err(|e| e.to_string())?;

    // Monitors and windows; the pointer drawn into the video.
    let (token, stream) = listen(&conn).await?;
    let opts: HashMap<&str, Variant> = HashMap::from([
        ("handle_token", Variant::from(token.as_str())),
        ("types", Variant::from(1u32 | 2u32)),
        ("multiple", Variant::from(false)),
        ("cursor_mode", Variant::from(2u32)),
    ]);
    call(&conn, SCREENCAST, "SelectSources", &(&session_path, opts)).await.map_err(|e| e.to_string())?;
    let chosen = answer(stream, Duration::from_secs(20)).await?;
    if chosen.is_none() {
        close(&conn, &session).await;
        return Ok(None);
    }

    let (token, stream) = listen(&conn).await?;
    let opts: HashMap<&str, Variant> = HashMap::from([("handle_token", Variant::from(token.as_str()))]);
    call(&conn, SCREENCAST, "Start", &(&session_path, "", opts)).await.map_err(|e| e.to_string())?;
    let started = answer(stream, wait).await?;
    let Some(started) = started else {
        close(&conn, &session).await;
        return Ok(None);
    };
    let Some(node) = started.get("streams").and_then(|v| first_node(v)) else {
        close(&conn, &session).await;
        return Err("no stream to record".into());
    };

    let empty: HashMap<&str, Variant> = HashMap::new();
    let reply = call(&conn, SCREENCAST, "OpenPipeWireRemote", &(&session_path, empty)).await.map_err(|e| e.to_string())?;
    let fd: zbus::OwnedFd = reply.body().deserialize().map_err(|e| e.to_string())?;
    let fd: OwnedFd = fd.into();

    let dir = recordings_dir();
    let _ = std::fs::create_dir_all(&dir);
    let file = stamped(&dir, "Recording", "mp4");
    let child = match spawn_recorder(&fd, node, &file, encoder().await).await {
        Ok(c) => c,
        Err(e) => {
            close(&conn, &session).await;
            return Err(e);
        }
    };
    Ok(Some(Recording { child, file, conn, session }))
}

async fn close(conn: &Connection, session: &str) {
    let _ = conn.call_method(Some(DEST), session, Some("org.freedesktop.portal.Session"), "Close", &()).await;
}

/// The PipeWire node of the first stream in `a(ua{sv})`.
fn first_node(v: &Variant<'_>) -> Option<u32> {
    let Variant::Array(a) = dbus::inner(v) else { return None };
    a.inner().iter().find_map(|s| match dbus::inner(s) {
        Variant::Structure(st) => st.fields().first().and_then(|f| dbus::i64_of(f)).map(|n| n as u32),
        _ => None,
    })
}

/// The best H.264 encoder GStreamer has: NVENC on the GPU, else on the CPU.
async fn encoder() -> &'static str {
    for (element, pipeline) in [
        ("nvh264enc", "video/x-raw,format=NV12 ! queue ! nvh264enc preset=low-latency-hq ! h264parse"),
        ("vah264enc", "video/x-raw,format=NV12 ! queue ! vah264enc ! h264parse"),
        ("openh264enc", "video/x-raw,format=I420 ! queue ! openh264enc ! h264parse"),
        ("x264enc", "video/x-raw,format=I420 ! queue ! x264enc tune=zerolatency speed-preset=veryfast ! h264parse"),
    ] {
        let ok = tokio::process::Command::new("gst-inspect-1.0")
            .args(["--exists", element])
            .status()
            .await
            .is_ok_and(|s| s.success());
        if ok {
            return pipeline;
        }
    }
    "video/x-raw,format=I420 ! queue ! openh264enc ! h264parse"
}

async fn spawn_recorder(fd: &OwnedFd, node: u32, file: &Path, enc: &str) -> Result<tokio::process::Child, String> {
    let launch = format!(
        "pipewiresrc fd=3 path={node} do-timestamp=true keepalive-time=1000 resend-last=true \
         ! videoconvert ! {enc} ! mp4mux faststart=true ! filesink"
    );
    let mut cmd = tokio::process::Command::new("gst-launch-1.0");
    // gst-launch escapes the spaces inside each argument, so the path is one.
    cmd.arg("-e").args(launch.split_whitespace()).arg(format!("location={}", file.display()));
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    let raw = fd.as_raw_fd();
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            crate::ui::die_with_notch()?;
            if libc::dup2(raw, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("can't start GStreamer: {e}"))?;
    // A pipeline that can't start fails within a second or two.
    match tokio::time::timeout(Duration::from_millis(1500), child.wait()).await {
        Ok(status) => {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                use tokio::io::AsyncReadExt;
                let _ = e.read_to_string(&mut err).await;
            }
            let line = err.lines().find(|l| l.contains("ERROR")).unwrap_or("").trim().to_owned();
            let _ = std::fs::remove_file(file);
            Err(format!("GStreamer stopped ({}){}", status.map(|s| s.to_string()).unwrap_or_default(), if line.is_empty() { String::new() } else { format!(": {line}") }))
        }
        Err(_) => {
            // Drain stderr so the recorder never blocks on a full pipe.
            if let Some(mut e) = child.stderr.take() {
                crate::runtime::handle().spawn(async move {
                    let _ = tokio::io::copy(&mut e, &mut tokio::io::sink()).await;
                });
            }
            Ok(child)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(file_path("file:///tmp/A%20b.png"), Some(PathBuf::from("/tmp/A b.png")));
        assert_eq!(file_path("https://x"), None);
        let dir = std::env::temp_dir();
        let p = stamped(&dir, "Screenshot", "png");
        assert!(p.file_name().unwrap().to_string_lossy().starts_with("Screenshot "));
    }

    /// Takes a real full-screen screenshot without the picker (opt-in:
    /// `cargo test live_screenshot -- --ignored --nocapture`). The file
    /// lands in ~/Pictures/Screenshots; delete it afterwards.
    #[test]
    #[ignore]
    fn live_screenshot() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let _g = rt.enter();
        let r = rt.block_on(screenshot(false));
        println!("{r:?}");
        assert!(matches!(r, Ok(Some(_))));
    }
}
