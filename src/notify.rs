//! Desktop notifications, mirrored in the notch (plan.md 11.1).
//!
//! COSMIC's own notification daemon keeps doing its job; the notch only
//! watches: a separate session-bus connection becomes a D-Bus *monitor*
//! for `org.freedesktop.Notifications.Notify` calls (allowed for the
//! user's own bus) and turns each into a `Notification`. That covers
//! every app, including WhatsApp, Telegram or Gmail in the browser, which
//! send their notifications through the browser.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use zbus::MessageStream;
use zbus::wire::Variant;

use crate::dbus::{bool_of, bytes_of, i64_of, inner, str_of};
use crate::runtime;

#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    /// A theme icon name.
    Name(String),
    /// An image file.
    File(String),
    /// RGBA pixels (the sender's `image-data`, e.g. a contact's photo).
    Pixels { width: i32, height: i32, rgba: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    /// Who it's from, as people know it: "WhatsApp", "Discord", "Firefox".
    pub app: String,
    /// The `.desktop` id, when the sender gave one.
    pub desktop_entry: Option<String>,
    pub summary: String,
    /// Plain text, markup removed.
    pub body: String,
    /// The best picture: the sender's image, else its icon.
    pub image: Option<Image>,
    pub urgent: bool,
    /// Unix seconds.
    pub time: i64,
}

const RULE: &str = "type='method_call',interface='org.freedesktop.Notifications',member='Notify'";

/// Watches for notifications until the session ends; reconnects if the
/// monitor connection drops.
pub fn start() -> async_channel::Receiver<Notification> {
    let (tx, rx) = async_channel::unbounded();
    runtime::handle().spawn(async move {
        loop {
            if let Err(e) = watch(&tx).await {
                eprintln!("[cosmic-notch] notifications: {e}");
            }
            if tx.is_closed() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
    rx
}

async fn watch(tx: &async_channel::Sender<Notification>) -> zbus::Result<()> {
    // A monitor connection can't be used for anything else: its own one.
    let conn = zbus::connection::Builder::session().build().await?;
    conn.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus.Monitoring"),
        "BecomeMonitor",
        &(vec![RULE], 0u32),
    )
    .await?;
    let mut stream = MessageStream::from(&conn);
    while let Some(msg) = stream.next().await {
        let Ok(msg) = msg else { continue };
        let h = msg.header();
        if h.member().map(|m| m.as_str()) != Some("Notify") {
            continue;
        }
        type Body<'a> = (String, u32, String, String, String, Vec<String>, HashMap<String, Variant<'a>>, i32);
        let body = msg.body();
        let Ok((app, _replaces, icon, summary, text, _actions, hints, _timeout)) = body.deserialize::<Body>() else { continue };
        let n = build(app, icon, summary, text, &hints);
        if tx.send(n).await.is_err() {
            return Ok(());
        }
    }
    Err(zbus::Error::Failure("monitor connection closed".into()))
}

fn build(app: String, icon: String, summary: String, text: String, hints: &HashMap<String, Variant<'_>>) -> Notification {
    let hint = |k: &str| hints.get(k);
    let desktop_entry = hint("desktop-entry").and_then(str_of).filter(|s| !s.is_empty());
    let (source, body) = split_source(&strip_markup(&text));
    // Browsers name themselves; the site says more ("WhatsApp").
    let app = source.map(|s| site_name(&s)).unwrap_or_else(|| pretty_app(&app, desktop_entry.as_deref()));
    let image = hint("image-data")
        .or_else(|| hint("image_data"))
        .or_else(|| hint("icon_data"))
        .and_then(pixels)
        .or_else(|| hint("image-path").or_else(|| hint("image_path")).and_then(str_of).and_then(|p| image_ref(&p)))
        .or_else(|| image_ref(&icon))
        .or_else(|| desktop_entry.clone().map(Image::Name));
    Notification {
        app,
        desktop_entry,
        summary: strip_markup(&summary).trim().to_owned(),
        body,
        image,
        urgent: hint("urgency").and_then(i64_of) == Some(2),
        time: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
    }
}

/// An icon name, a path or a `file://` URL.
fn image_ref(s: &str) -> Option<Image> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(p) = s.strip_prefix("file://") {
        return Some(Image::File(p.to_owned()));
    }
    if s.starts_with('/') {
        return Some(Image::File(s.to_owned()));
    }
    Some(Image::Name(s.to_owned()))
}

/// `(iiibiiay)`: width, height, rowstride, has alpha, bits, channels, data.
fn pixels(v: &Variant<'_>) -> Option<Image> {
    let Variant::Structure(st) = inner(v) else { return None };
    let f = st.fields();
    if f.len() < 7 {
        return None;
    }
    let (w, h, stride) = (i64_of(&f[0])? as i32, i64_of(&f[1])? as i32, i64_of(&f[2])? as usize);
    let alpha = bool_of(&f[3])?;
    let channels = i64_of(&f[5])? as usize;
    let data = bytes_of(&f[6])?;
    if w <= 0 || h <= 0 || w > 1024 || h > 1024 || channels < 3 {
        return None;
    }
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = y * stride + x * channels;
            let px = data.get(i..i + channels)?;
            rgba.extend_from_slice(&[px[0], px[1], px[2], if alpha && channels > 3 { px[3] } else { 255 }]);
        }
    }
    Some(Image::Pixels { width: w, height: h, rgba })
}

/// Chrome and Firefox start the body with the site ("web.whatsapp.com"),
/// as plain text or a link; split it off.
fn split_source(body: &str) -> (Option<String>, String) {
    let mut lines = body.lines();
    let first = lines.next().unwrap_or("").trim();
    let looks_like_site = !first.is_empty()
        && !first.contains(' ')
        && first.contains('.')
        && first.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    if looks_like_site {
        let rest = lines.collect::<Vec<_>>().join("\n").trim().to_owned();
        (Some(first.to_owned()), rest)
    } else {
        (None, body.trim().to_owned())
    }
}

/// "web.whatsapp.com" → "WhatsApp"; unknown sites keep their name.
fn site_name(site: &str) -> String {
    let s = site.trim_start_matches("www.");
    let known = [
        ("whatsapp.com", "WhatsApp"),
        ("telegram.org", "Telegram"),
        ("discord.com", "Discord"),
        ("mail.google.com", "Gmail"),
        ("calendar.google.com", "Google Calendar"),
        ("chat.google.com", "Google Chat"),
        ("messages.google.com", "Messages"),
        ("instagram.com", "Instagram"),
        ("facebook.com", "Facebook"),
        ("messenger.com", "Messenger"),
        ("slack.com", "Slack"),
        ("teams.microsoft.com", "Teams"),
        ("teams.live.com", "Teams"),
        ("outlook.live.com", "Outlook"),
        ("outlook.office.com", "Outlook"),
        ("youtube.com", "YouTube"),
        ("music.youtube.com", "YouTube Music"),
    ];
    known
        .iter()
        .filter(|(domain, _)| s == *domain || s.ends_with(&format!(".{domain}")))
        .max_by_key(|(domain, _)| domain.len())
        .map_or_else(|| s.to_owned(), |(_, name)| (*name).to_owned())
}

/// "brave-browser" → "Brave Browser"; prefers the sender's own name.
fn pretty_app(app: &str, desktop: Option<&str>) -> String {
    let a = app.trim();
    if !a.is_empty() {
        return a.to_owned();
    }
    let d = desktop.unwrap_or("Notification");
    // "org.telegram.desktop" → "telegram": skip generic last parts.
    let last = d.rsplit('.').find(|p| !matches!(*p, "desktop" | "app" | "client" | "Desktop")).unwrap_or(d);
    last.split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Notification bodies may carry simple markup (`<b>`, `<a href>`) and entities.
pub fn strip_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_notifications_name_the_site() {
        let (src, body) = split_source(&strip_markup("<a href=\"https://web.whatsapp.com/\">web.whatsapp.com</a>\n\nAre you coming?"));
        assert_eq!(src.as_deref(), Some("web.whatsapp.com"));
        assert_eq!(body, "Are you coming?");
        assert_eq!(site_name("web.whatsapp.com"), "WhatsApp");
        assert_eq!(site_name("music.youtube.com"), "YouTube Music");
        assert_eq!(site_name("example.org"), "example.org");
        // An ordinary first line stays in the body.
        assert_eq!(split_source("Build finished. All tests passed").0, None);
    }

    #[test]
    fn builds_from_hints() {
        let hints: HashMap<String, Variant> = HashMap::from([("desktop-entry".to_owned(), Variant::from("discord"))]);
        let n = build("".into(), "".into(), "<b>Sam</b>".into(), "hi &amp; bye".into(), &hints);
        assert_eq!((n.app.as_str(), n.summary.as_str(), n.body.as_str()), ("Discord", "Sam", "hi & bye"));
        assert_eq!(n.image, Some(Image::Name("discord".into())));
        assert_eq!(pretty_app("", Some("org.telegram.desktop")), "Telegram");
        assert_eq!(image_ref("file:///tmp/a.png"), Some(Image::File("/tmp/a.png".into())));
    }

    /// Sends a real notification and checks the monitor sees it:
    /// `cargo test notify_monitor_sees -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn notify_monitor_sees() {
        let rx = start();
        std::thread::sleep(Duration::from_millis(800));
        std::process::Command::new("gdbus")
            .args([
                "call", "--session", "--dest", "org.freedesktop.Notifications", "--object-path", "/org/freedesktop/Notifications",
                "--method", "org.freedesktop.Notifications.Notify", "cosmic-notch test", "0", "", "Hello", "from the monitor test", "[]", "{}", "3000",
            ])
            .status()
            .unwrap();
        let n = runtime::handle().block_on(async { tokio::time::timeout(Duration::from_secs(5), rx.recv()).await });
        println!("{n:?}");
        assert_eq!(n.unwrap().unwrap().summary, "Hello");
    }
}
