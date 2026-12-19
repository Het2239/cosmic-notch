//! Clipboard history over Wayland (plan.md 11.3).
//!
//! A separate Wayland connection binds `ext-data-control-v1` (COSMIC
//! offers it): every new clipboard selection is read, as text or a PNG
//! image, and handed to the notch; and the notch can put an earlier item
//! back on the clipboard. Items a password manager marks as secret are
//! skipped. Nothing is written to disk.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::AsFd;

use tokio::io::unix::AsyncFd;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, event_created_child,
    backend::{ObjectId, WaylandError},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

/// Longest text kept; longer copies are cut.
const MAX_TEXT: usize = 200_000;
/// Biggest image kept.
const MAX_IMAGE: usize = 20 * 1024 * 1024;

const TEXT_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
/// Password managers set this on what they copy (KeePassXC and others).
const SECRET_HINT: &str = "x-kde-passwordManagerHint";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Content {
    Text(String),
    /// PNG bytes.
    Png(Vec<u8>),
}

#[derive(Debug)]
pub enum Command {
    /// Put this on the clipboard.
    Set(Content),
}

pub fn start() -> (async_channel::Receiver<Content>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let spawned = std::thread::Builder::new().name("clipboard".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return eprintln!("[cosmic-notch] clipboard: {e}"),
        };
        if let Err(e) = rt.block_on(run(tx, cmd_rx)) {
            eprintln!("[cosmic-notch] clipboard: {e}");
        }
    });
    if let Err(e) = spawned {
        eprintln!("[cosmic-notch] clipboard thread: {e}");
    }
    (rx, cmd_tx)
}

struct Inner {
    tx: async_channel::Sender<Content>,
    /// MIME types of offers seen so far.
    offers: HashMap<ObjectId, Vec<String>>,
    /// What our own sources hand out. Our own copies come back as a new
    /// selection and are read like any other; the history drops repeats.
    sources: HashMap<ObjectId, Content>,
    finished: bool,
}

async fn run(tx: async_channel::Sender<Content>, mut cmds: tokio::sync::mpsc::UnboundedReceiver<Command>) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let (globals, mut queue) = registry_queue_init::<Inner>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let manager = globals
        .bind::<ExtDataControlManagerV1, _, _>(&qh, 1..=1, ())
        .map_err(|e| format!("no ext-data-control-v1: {e}"))?;
    let seat = globals.bind::<WlSeat, _, _>(&qh, 1..=9, ()).map_err(|e| format!("no seat: {e}"))?;
    let device = manager.get_data_device(&seat, &qh, ());
    let mut inner = Inner { tx, offers: HashMap::new(), sources: HashMap::new(), finished: false };

    let socket = conn.as_fd().try_clone_to_owned().map_err(|e| e.to_string())?;
    // SAFETY: `socket` is an open fd owned by the AsyncFd for its whole life.
    let fd = unsafe { AsyncFd::register_with_interest(socket, tokio::io::Interest::READABLE) }.map_err(|e| e.to_string())?;
    loop {
        queue.dispatch_pending(&mut inner).map_err(|e| e.to_string())?;
        if inner.finished {
            return Err("the compositor ended clipboard access".into());
        }
        queue.flush().map_err(|e| e.to_string())?;
        let Some(read) = queue.prepare_read() else { continue };
        tokio::select! {
            ready = fd.readable() => {
                let mut ready = ready.map_err(|e| e.to_string())?;
                match read.read() {
                    // libwayland reports an empty read as success, so ask the
                    // socket itself whether anything is left.
                    Ok(_) if !crate::system::wl_pending(ready.get_inner()) => ready.clear_ready(),
                    Ok(_) => {}
                    Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => ready.clear_ready(),
                    Err(e) => return Err(e.to_string()),
                }
            }
            cmd = cmds.recv() => {
                drop(read);
                match cmd {
                    Some(Command::Set(content)) => {
                        let source = manager.create_data_source(&qh, ());
                        match &content {
                            Content::Text(_) => TEXT_MIMES.iter().for_each(|m| source.offer((*m).to_owned())),
                            Content::Png(_) => source.offer("image/png".to_owned()),
                        }
                        inner.sources.insert(source.id(), content);
                        device.set_selection(Some(&source));
                    }
                    None => return Ok(()),
                }
            }
        }
    }
}

/// Which type to read from an offer, if any.
fn pick(mimes: &[String]) -> Option<&'static str> {
    if mimes.iter().any(|m| m == SECRET_HINT) {
        return None;
    }
    TEXT_MIMES.iter().copied().find(|t| mimes.iter().any(|m| m == t)).or_else(|| mimes.iter().any(|m| m == "image/png").then_some("image/png"))
}

/// Reads the offer on a helper thread (the sender may be slow).
fn receive(offer: &ExtDataControlOfferV1, mime: &'static str, conn_flush: impl FnOnce(), tx: async_channel::Sender<Content>) {
    let Ok((mut reader, writer)) = std::io::pipe() else { return };
    offer.receive(mime.to_owned(), writer.as_fd());
    conn_flush();
    drop(writer); // only the sender holds the write end now
    std::thread::spawn(move || {
        let limit = if mime == "image/png" { MAX_IMAGE } else { MAX_TEXT * 4 };
        let mut buf = Vec::new();
        if reader.by_ref().take(limit as u64 + 1).read_to_end(&mut buf).is_err() || buf.is_empty() || buf.len() > limit {
            return;
        }
        let content = if mime == "image/png" {
            Content::Png(buf)
        } else {
            let text: String = String::from_utf8_lossy(&buf).chars().take(MAX_TEXT).collect();
            if text.trim().is_empty() {
                return;
            }
            Content::Text(text)
        };
        let _ = tx.send_blocking(content);
    });
}

impl Dispatch<WlRegistry, GlobalListContents> for Inner {
    fn event(_: &mut Self, _: &WlRegistry, _: wayland_client::protocol::wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSeat, ()> for Inner {
    fn event(_: &mut Self, _: &WlSeat, _: wayland_client::protocol::wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtDataControlManagerV1, ()> for Inner {
    fn event(_: &mut Self, _: &ExtDataControlManagerV1, _: wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtDataControlDeviceV1, ()> for Inner {
    fn event(s: &mut Self, _: &ExtDataControlDeviceV1, ev: ext_data_control_device_v1::Event, _: &(), conn: &Connection, _: &QueueHandle<Self>) {
        match ev {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                s.offers.insert(id.id(), Vec::new());
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                let Some(offer) = id else { return }; // clipboard emptied
                let mimes = s.offers.get(&offer.id()).cloned().unwrap_or_default();
                // Forget older offers; this one is the clipboard now.
                s.offers.retain(|k, _| *k == offer.id());
                if let Some(mime) = pick(&mimes) {
                    receive(&offer, mime, || {
                        let _ = conn.flush();
                    }, s.tx.clone());
                }
                offer.destroy();
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(o) } => {
                s.offers.remove(&o.id());
                o.destroy();
            }
            ext_data_control_device_v1::Event::Finished => s.finished = true,
            _ => {}
        }
    }

    event_created_child!(Inner, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for Inner {
    fn event(s: &mut Self, offer: &ExtDataControlOfferV1, ev: ext_data_control_offer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = ev {
            s.offers.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for Inner {
    fn event(s: &mut Self, source: &ExtDataControlSourceV1, ev: ext_data_control_source_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                let Some(content) = s.sources.get(&source.id()).cloned() else { return };
                std::thread::spawn(move || {
                    let mut f = std::fs::File::from(fd);
                    let _ = match (&content, mime_type.starts_with("image/")) {
                        (Content::Png(b), true) => f.write_all(b),
                        (Content::Text(t), false) => f.write_all(t.as_bytes()),
                        _ => Ok(()),
                    };
                });
            }
            ext_data_control_source_v1::Event::Cancelled => {
                s.sources.remove(&source.id());
                source.destroy();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_text_then_image_and_skips_secrets() {
        let m = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(pick(&m(&["image/png", "text/plain"])), Some("text/plain"));
        assert_eq!(pick(&m(&["text/plain", "text/plain;charset=utf-8"])), Some("text/plain;charset=utf-8"));
        assert_eq!(pick(&m(&["image/png", "image/jpeg"])), Some("image/png"));
        assert_eq!(pick(&m(&["text/plain", SECRET_HINT])), None);
        assert_eq!(pick(&m(&["application/octet-stream"])), None);
    }

    /// Sets the clipboard through the backend and reads it back (this
    /// replaces what's on the clipboard): `cargo test clipboard_roundtrip -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn clipboard_roundtrip() {
        let (rx, cmd) = start();
        std::thread::sleep(std::time::Duration::from_millis(500));
        // What the clipboard holds now, to put back afterwards.
        let mut before = None;
        while let Ok(c) = rx.try_recv() {
            before = Some(c);
        }
        let text = format!("cosmic-notch clipboard test {}", std::process::id());
        cmd.send(Command::Set(Content::Text(text.clone()))).unwrap();
        let got = crate::runtime::handle().block_on(async { tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()).await });
        println!("{got:?}");
        if let Some(b) = before {
            cmd.send(Command::Set(b)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        assert_eq!(got.unwrap().unwrap(), Content::Text(text));
    }
}
