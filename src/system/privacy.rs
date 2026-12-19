//! Camera and microphone in use (plan.md 11.9), for the privacy dots in the
//! closed notch: red for the camera, orange for the mic.
//!
//! Camera: the uvcvideo module's reference count rises while any process
//! holds a `/dev/video*` node; only then is `/proc` searched for who. The
//! count must stay up for two polls, so PipeWire's brief device probes
//! don't flash the dot. Mic: an ALSA capture stream in the RUNNING state.

use std::path::Path;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// The camera is on; the app holding it, if it could be told.
    pub camera: Option<String>,
    pub mic: bool,
}

/// The holder name when it's the notch's own camera mirror.
pub const OWN_MIRROR: &str = "Mirror";
const POLL: Duration = Duration::from_millis(1000);
/// Holders that only stand in for the real app (it uses them via a portal).
const MIDDLEMEN: &[&str] = &["pipewire", "wireplumber", "pipewire-media-session"];

/// Watches until the receiver is dropped; sends the state on every change.
pub fn start() -> async_channel::Receiver<State> {
    let (tx, rx) = async_channel::unbounded();
    let debug = std::env::var_os("COSMIC_NOTCH_DEBUG_CAMERA").is_some();
    std::thread::Builder::new()
        .name("privacy".into())
        .spawn(move || {
            let mut last = State::default();
            let mut up_polls = 0u32;
            loop {
                let held = debug || camera_held();
                up_polls = if held { up_polls + 1 } else { 0 };
                let camera = if up_polls >= 2 {
                    // Look up the holder once per stretch; keep it after.
                    Some(last.camera.clone().unwrap_or_else(|| if debug { "Cheese".into() } else { camera_app().unwrap_or_default() }))
                } else {
                    None
                };
                let now = State { camera, mic: mic_running() };
                if now != last {
                    if tx.send_blocking(now.clone()).is_err() {
                        return;
                    }
                    last = now;
                }
                std::thread::sleep(POLL);
            }
        })
        .expect("privacy thread");
    rx
}

fn camera_held() -> bool {
    match std::fs::read_to_string("/sys/module/uvcvideo/refcnt") {
        Ok(s) => s.trim().parse::<u32>().is_ok_and(|n| n > 0),
        // Not a UVC camera (or no module): ask /proc directly.
        Err(_) => Path::new("/dev/video0").exists() && !camera_holders().is_empty(),
    }
}

/// Names of the processes with a `/dev/video*` node open (ours left out).
fn camera_holders() -> Vec<String> {
    let me = std::process::id().to_string();
    let mut out = Vec::new();
    let Ok(procs) = std::fs::read_dir("/proc") else { return out };
    for p in procs.flatten() {
        let pid = p.file_name();
        let pid = pid.to_string_lossy();
        if !pid.bytes().all(|b| b.is_ascii_digit()) || pid == me {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(p.path().join("fd")) else { continue }; // not ours to read
        let holds = fds.flatten().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|t| t.to_string_lossy().starts_with("/dev/video")));
        if !holds {
            continue;
        }
        // Our gst-launch child is the Control tab's mirror.
        let stat = std::fs::read_to_string(p.path().join("stat")).unwrap_or_default();
        let ppid = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1));
        if ppid == Some(me.as_str()) {
            out.push(OWN_MIRROR.to_owned());
        } else if let Ok(comm) = std::fs::read_to_string(p.path().join("comm")) {
            out.push(comm.trim().to_owned());
        }
    }
    out
}

/// The app using the camera, prettified: "Firefox", "Cheese" …
fn camera_app() -> Option<String> {
    pick_app(&camera_holders())
}

fn pick_app(holders: &[String]) -> Option<String> {
    let name = holders.iter().find(|h| !MIDDLEMEN.contains(&h.as_str()))?;
    // Browsers' helper processes: "brave-browser" → "Brave".
    let base = name.split(['-', '_', ' ']).next().unwrap_or(name);
    let mut c = base.chars();
    let first = c.next()?;
    Some(first.to_uppercase().chain(c).collect())
}

fn mic_running() -> bool {
    let Ok(cards) = std::fs::read_dir("/proc/asound") else { return false };
    for card in cards.flatten() {
        if !card.file_name().to_string_lossy().starts_with("card") {
            continue;
        }
        let Ok(pcms) = std::fs::read_dir(card.path()) else { continue };
        for pcm in pcms.flatten() {
            let name = pcm.file_name();
            let name = name.to_string_lossy();
            if !(name.starts_with("pcm") && name.ends_with('c')) {
                continue; // capture devices only
            }
            let Ok(subs) = std::fs::read_dir(pcm.path()) else { continue };
            for sub in subs.flatten() {
                if sub.file_name().to_string_lossy().starts_with("sub")
                    && std::fs::read_to_string(sub.path().join("status")).is_ok_and(|s| s.contains("RUNNING"))
                {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_real_app_over_pipewire() {
        let h = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pick_app(&h(&["pipewire", "brave-browser"])).as_deref(), Some("Brave"));
        assert_eq!(pick_app(&h(&["cheese"])).as_deref(), Some("Cheese"));
        assert_eq!(pick_app(&h(&["wireplumber"])), None);
        assert_eq!(pick_app(&[]), None);
    }

    /// Reads the real devices (opt-in). Changes nothing.
    #[test]
    #[ignore]
    fn live_privacy() {
        println!("camera held={} holders={:?} mic={}", camera_held(), camera_holders(), mic_running());
    }
}
