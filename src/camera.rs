//! The camera mirror in the Control tab (plan.md 11.10): a live, mirrored
//! preview and photos. GStreamer runs as `gst-launch-1.0`, as for screen
//! recording. The preview pipes small RGBx frames to us. A photo briefly
//! stops it and takes a full-size JPEG once the exposure has settled.

use std::io::Read;

use gtk::glib;
use std::path::{Path, PathBuf};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

pub const W: i32 = 480;
pub const H: i32 = 270;
const FPS: u32 = 15;
const FRAME: usize = (W * H * 4) as usize;

pub enum Update {
    /// One RGBx frame, `W`×`H`, already mirrored.
    Frame(glib::Bytes),
    /// The preview ended; the reason if it failed (camera busy, none …).
    Stopped(Option<String>),
}

/// The first video capture node (`/dev/video0` on most laptops).
pub fn device() -> Option<PathBuf> {
    let mut nodes: Vec<(u32, PathBuf)> = std::fs::read_dir("/sys/class/video4linux")
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let n = name.strip_prefix("video")?.parse().ok()?;
            // index 0 is the picture; higher ones are metadata nodes.
            let index = std::fs::read_to_string(e.path().join("index")).ok()?;
            (index.trim() == "0").then(|| (n, PathBuf::from("/dev").join(&name)))
        })
        .collect();
    nodes.sort();
    nodes.into_iter().next().map(|(_, p)| p)
}

/// A running preview; dropping it stops the camera.
pub struct Preview {
    child: Child,
}

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts the preview; frames arrive on the receiver.
pub fn start() -> Result<(Preview, async_channel::Receiver<Update>), String> {
    let dev = device().ok_or("No camera found")?;
    let caps = format!("video/x-raw,format=RGBx,width={W},height={H},pixel-aspect-ratio=1/1");
    let rate = format!("video/x-raw,framerate={FPS}/1");
    // COSMIC_NOTCH_DEBUG_CAMSRC=test: a test pattern instead of the camera.
    let source = match std::env::var_os("COSMIC_NOTCH_DEBUG_CAMSRC") {
        Some(_) => vec!["videotestsrc".to_owned(), "pattern=ball".to_owned()],
        None => vec!["v4l2src".to_owned(), format!("device={}", dev.display())],
    };
    let mut child = Command::new("gst-launch-1.0");
    // SAFETY: die_with_notch only calls prctl. The camera mustn't outlive us.
    unsafe { child.pre_exec(crate::ui::die_with_notch) };
    let mut child = child
        .arg("-q")
        .args(&source)
        .args(["!", "decodebin", "!", "videorate", "drop-only=true", "!", &rate])
        .args(["!", "videoconvert", "!", "videoscale", "!", "videoflip", "method=horizontal-flip"])
        .args(["!", &caps, "!", "fdsink", "fd=1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("GStreamer: {e}"))?;
    let mut out = child.stdout.take().ok_or("no pipe")?;
    let mut err = child.stderr.take().ok_or("no pipe")?;
    // Two frames at most in flight: a slow UI drops frames, not memory.
    let (tx, rx) = async_channel::bounded(2);
    std::thread::Builder::new()
        .name("camera".into())
        .spawn(move || {
            let mut buf = vec![0u8; FRAME];
            loop {
                if out.read_exact(&mut buf).is_err() {
                    break;
                }
                if tx.is_closed() {
                    return;
                }
                let _ = tx.try_send(Update::Frame(glib::Bytes::from(&buf[..])));
            }
            let mut text = String::new();
            let _ = err.read_to_string(&mut text);
            let _ = tx.send_blocking(Update::Stopped(explain(&text)));
        })
        .map_err(|e| e.to_string())?;
    Ok((Preview { child }, rx))
}

/// A short reason from GStreamer's error output (None if it just ended).
fn explain(stderr: &str) -> Option<String> {
    let line = stderr.lines().find(|l| l.contains("ERROR"))?;
    let lower = stderr.to_lowercase();
    Some(if lower.contains("busy") {
        "The camera is in use by another app".into()
    } else if lower.contains("permission") {
        "No permission to use the camera".into()
    } else if lower.contains("cannot identify") || lower.contains("no such file") {
        "No camera found".into()
    } else {
        line.rsplit(": ").next().unwrap_or(line).trim().to_owned()
    })
}

/// Takes a full-size photo into `~/Pictures/Camera` (the preview must be
/// stopped first). Blocks for about a second; run it off the main thread.
pub fn photo() -> Result<PathBuf, String> {
    let dev = device().ok_or("No camera found")?;
    let dir = glib::user_special_dir(glib::UserDirectory::Pictures)
        .unwrap_or_else(|| glib::home_dir().join("Pictures"))
        .join("Camera");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".shot-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    // Frames before the last let auto exposure and white balance settle.
    let out = Command::new("gst-launch-1.0")
        .args(["-q", "v4l2src", "num-buffers=12"])
        .arg(format!("device={}", dev.display()))
        .args(["!", "decodebin", "!", "videoconvert", "!", "jpegenc", "quality=92", "!", "multifilesink"])
        .arg(format!("location={}", tmp.join("f%02d.jpg").display()))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("GStreamer: {e}"))?;
    let last = newest(&tmp);
    let result = match last {
        Some(f) => {
            let stamp = glib::DateTime::now_local().and_then(|d| d.format("%Y-%m-%d %H-%M-%S")).map(|s| s.to_string()).unwrap_or_default();
            let dest = dir.join(format!("Photo {stamp}.jpg"));
            std::fs::rename(&f, &dest).map(|_| dest).map_err(|e| e.to_string())
        }
        None => Err(explain(&String::from_utf8_lossy(&out.stderr)).unwrap_or_else(|| "The camera gave no picture".into())),
    };
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

fn newest(dir: &Path) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    files.sort();
    files.pop()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_gstreamer_errors() {
        let busy = "ERROR: from element /GstPipeline:pipeline0/GstV4l2Src:v4l2src0: Device '/dev/video0' is busy\n";
        assert_eq!(explain(busy).as_deref(), Some("The camera is in use by another app"));
        assert_eq!(explain("").as_deref(), None);
        let other = "ERROR: from element x: Internal data stream error.\n";
        assert_eq!(explain(other).as_deref(), Some("Internal data stream error."));
    }
}
