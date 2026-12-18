//! Tray icons: a StatusNotifierHost (plan.md 2.6, 4.12).
//!
//! Apps register their icons with `org.kde.StatusNotifierWatcher` (COSMIC
//! runs it as a user service, so it outlives COSMIC's panel). The host
//! registers itself there, reads each item's properties, re-reads an item
//! when it signals a change, and fetches an item's `com.canonical.dbusmenu`
//! menu when asked.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use futures_util::StreamExt;
use zbus::wire::Variant;
use zbus::{Connection, MessageStream, OwnedVariant};

use crate::dbus::{self, bool_of, bytes_of, i64_of, inner, str_of};
use crate::runtime;

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
/// COSMIC's D-Bus-activatable service that provides the watcher. It runs
/// alongside COSMIC's panel and quits with it, so the notch starts it.
const COSMIC_WATCHER_SERVICE: &str = "com.system76.CosmicStatusNotifierWatcher";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const MENU_IFACE: &str = "com.canonical.dbusmenu";

#[derive(Clone, Debug, PartialEq)]
pub enum Icon {
    /// A theme icon name, maybe found in the item's own theme folder.
    Name { name: String, theme_path: Option<String> },
    /// An image file (some apps put a path in `IconName`).
    File(String),
    /// Straight RGBA pixels.
    Pixels { width: i32, height: i32, rgba: Vec<u8> },
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Passive,
    Active,
    NeedsAttention,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The watcher's id for the item (`service/path`); pass it back in commands.
    pub key: String,
    pub title: String,
    pub tooltip: String,
    pub status: Status,
    pub icon: Icon,
    pub has_menu: bool,
    /// The app wants its menu, not `Activate`, on a left click.
    pub item_is_menu: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuItem {
    pub id: i32,
    /// Without the `_` mnemonic markers.
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    /// `Some(checked)` for check and radio items.
    pub toggle: Option<bool>,
    pub icon: Option<String>,
    pub children: Vec<MenuItem>,
}

#[derive(Debug)]
pub enum Update {
    Items(Vec<Item>),
    /// An item's menu (the root's children), as asked for with `OpenMenu`,
    /// and again whenever the app changes it while it's open.
    Menu { key: String, items: Vec<MenuItem> },
    Error(String),
}

#[derive(Debug, Clone)]
pub enum Command {
    Activate(String),
    SecondaryActivate(String),
    OpenMenu(String),
    /// The menu isn't shown any more: stop following its changes.
    CloseMenu,
    MenuClicked { key: String, id: i32 },
}

pub fn start() -> (async_channel::Receiver<Update>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    runtime::handle().spawn(async move {
        if let Err(e) = run(tx.clone(), cmd_rx).await {
            eprintln!("[cosmic-notch] tray: {e}");
            let _ = tx.send(Update::Error(format!("Tray: {e}"))).await;
        }
    });
    (rx, cmd_tx)
}

/// `:1.65/org/ayatana/…` or a bare bus name (default path).
fn split_key(key: &str) -> (String, String) {
    match key.find('/') {
        Some(i) => (key[..i].to_owned(), key[i..].to_owned()),
        None => (key.to_owned(), "/StatusNotifierItem".to_owned()),
    }
}

struct Entry {
    service: String,
    path: String,
    /// Unique bus name, to match its signals.
    owner: String,
    item: Item,
}

async fn run(
    tx: async_channel::Sender<Update>,
    mut cmds: tokio::sync::mpsc::UnboundedReceiver<Command>,
) -> zbus::Result<()> {
    let conn = Connection::session().await?;
    let host = format!("org.kde.StatusNotifierHost-{}-1", std::process::id());
    conn.request_name(host.as_str()).await?;

    let watcher_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(WATCHER)
        .build()?;
    let mut watcher_sigs = MessageStream::for_match_rule(watcher_rule, &conn, None).await?;
    let item_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(ITEM_IFACE)
        .build()?;
    let mut item_sigs = MessageStream::for_match_rule(item_rule, &conn, None).await?;
    let menu_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(MENU_IFACE)
        .build()?;
    let mut menu_sigs = MessageStream::for_match_rule(menu_rule, &conn, None).await?;
    // The watcher restarting (or starting after us).
    let owner_rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg(0, WATCHER)
        .build()?;
    let mut owner_sigs = MessageStream::for_match_rule(owner_rule, &conn, None).await?;

    let mut entries: Vec<Entry> = Vec::new();
    // Re-registers and re-reads everything.
    let mut resync = true;
    // Items that signalled a change, re-read after a short pause.
    let mut dirty: HashSet<String> = HashSet::new();
    let mut open_menu: Option<String> = None;
    let mut menu_dirty = false;
    // Attempts to start the watcher since it was last seen.
    let mut starts = 0u32;

    loop {
        if resync {
            resync = false;
            let watcher = dbus::proxy(&conn, WATCHER, WATCHER_PATH, WATCHER).await?;
            match watcher.call::<_, _, ()>("RegisterStatusNotifierHost", &(host.as_str(),)).await {
                Ok(()) => {
                    starts = 0;
                    let keys: Vec<String> = watcher.get_property("RegisteredStatusNotifierItems").await.unwrap_or_default();
                    entries.clear();
                    for key in keys {
                        if let Some(e) = read_entry(&conn, &key).await {
                            entries.push(e);
                        }
                    }
                }
                Err(e) => {
                    entries.clear();
                    // Its appearing triggers a resync (NameOwnerChanged).
                    if starts < 3 {
                        starts += 1;
                        if let Err(err) = start_watcher(&conn).await {
                            eprintln!("[cosmic-notch] tray: no watcher ({e}); starting it failed: {err}");
                        }
                    } else if starts == 3 {
                        starts += 1;
                        eprintln!("[cosmic-notch] tray: no watcher ({e}); giving up");
                    }
                }
            }
            send_items(&tx, &entries).await;
        }
        if !dirty.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
            for key in std::mem::take(&mut dirty) {
                if let Some(i) = entries.iter().position(|e| e.item.key == key)
                    && let Some(fresh) = read_entry(&conn, &key).await
                {
                    entries[i] = fresh;
                }
            }
            send_items(&tx, &entries).await;
        }
        if std::mem::take(&mut menu_dirty)
            && let Some(key) = &open_menu
            && let Some(e) = entries.iter().find(|e| &e.item.key == key)
        {
            let items = fetch_menu(&conn, e).await.unwrap_or_default();
            let _ = tx.send(Update::Menu { key: key.clone(), items }).await;
        }

        tokio::select! {
            Some(Ok(msg)) = watcher_sigs.next() => {
                let member = msg.header().member().map(|m| m.to_string()).unwrap_or_default();
                let key: String = msg.body().deserialize().unwrap_or_default();
                match member.as_str() {
                    "StatusNotifierItemRegistered" => {
                        entries.retain(|e| e.item.key != key);
                        if let Some(e) = read_entry(&conn, &key).await {
                            entries.push(e);
                        }
                        send_items(&tx, &entries).await;
                    }
                    "StatusNotifierItemUnregistered" => {
                        entries.retain(|e| e.item.key != key);
                        send_items(&tx, &entries).await;
                    }
                    _ => {}
                }
            }
            Some(Ok(msg)) = item_sigs.next() => {
                let h = msg.header();
                let (sender, path) = (h.sender().map(|s| s.to_string()), h.path().map(|p| p.to_string()));
                for e in &entries {
                    if Some(&e.owner) == sender.as_ref() && Some(&e.path) == path.as_ref() {
                        dirty.insert(e.item.key.clone());
                    }
                }
            }
            Some(Ok(msg)) = menu_sigs.next() => {
                // Only the open menu matters; others are fetched when opened.
                let sender = msg.header().sender().map(|s| s.to_string());
                if let Some(key) = &open_menu
                    && entries.iter().any(|e| &e.item.key == key && Some(&e.owner) == sender.as_ref())
                {
                    menu_dirty = true;
                }
            }
            Some(Ok(_)) = owner_sigs.next() => resync = true,
            cmd = cmds.recv() => {
                let Some(cmd) = cmd else { return Ok(()) };
                match cmd {
                    Command::OpenMenu(key) => {
                        open_menu = Some(key);
                        menu_dirty = true;
                    }
                    Command::CloseMenu => open_menu = None,
                    other => {
                        let target = entries.iter().find(|e| match &other {
                            Command::Activate(k) | Command::SecondaryActivate(k) => &e.item.key == k,
                            Command::MenuClicked { key, .. } => &e.item.key == key,
                            _ => false,
                        });
                        if let Some(e) = target {
                            let (conn, tx) = (conn.clone(), tx.clone());
                            let (service, path, menu) = (e.service.clone(), e.path.clone(), menu_path(&conn, e).await);
                            runtime::handle().spawn(async move {
                                if let Err(err) = act(&conn, &service, &path, menu.as_deref(), other).await {
                                    let _ = tx.send(Update::Error(err)).await;
                                }
                            });
                        }
                    }
                }
            }
        }
    }
}

/// Asks D-Bus to start COSMIC's watcher service.
async fn start_watcher(conn: &Connection) -> zbus::Result<()> {
    let bus = dbus::proxy(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus").await?;
    let _: u32 = bus.call("StartServiceByName", &(COSMIC_WATCHER_SERVICE, 0u32)).await?;
    Ok(())
}

async fn send_items(tx: &async_channel::Sender<Update>, entries: &[Entry]) {
    let items = entries.iter().filter(|e| e.item.status != Status::Passive).map(|e| e.item.clone()).collect();
    let _ = tx.send(Update::Items(items)).await;
}

async fn read_entry(conn: &Connection, key: &str) -> Option<Entry> {
    let (service, path) = split_key(key);
    let props = dbus::proxy(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus").await.ok()?;
    let owner: String = props.call("GetNameOwner", &(service.as_str(),)).await.ok()?;
    let p = dbus::proxy(conn, &service, &path, "org.freedesktop.DBus.Properties").await.ok()?;
    let all: HashMap<String, OwnedVariant> = match p.call("GetAll", &(ITEM_IFACE,)).await {
        Ok(all) => all,
        Err(e) => {
            eprintln!("[cosmic-notch] tray item {key}: {e}");
            return None;
        }
    };
    let item = parse_item(key, &all);
    Some(Entry { service, path, owner, item })
}

fn parse_item(key: &str, all: &HashMap<String, OwnedVariant>) -> Item {
    let get = |k: &str| all.get(k).map(|v| &**v);
    let s = |k: &str| get(k).and_then(str_of).filter(|s| !s.is_empty());
    let status = match s("Status").as_deref() {
        Some("Passive") => Status::Passive,
        Some("NeedsAttention") => Status::NeedsAttention,
        _ => Status::Active,
    };
    let (tip_title, tip_body) = get("ToolTip").map(tooltip_of).unwrap_or_default();
    let title = [tip_title.clone(), s("Title"), s("Id")].into_iter().flatten().next().unwrap_or_else(|| "App".into());
    let attention = status == Status::NeedsAttention;
    let name = if attention { s("AttentionIconName").or_else(|| s("IconName")) } else { s("IconName") };
    let pixmap = if attention { get("AttentionIconPixmap").or_else(|| get("IconPixmap")) } else { get("IconPixmap") };
    let icon = match (name, pixmap.and_then(pixels_of)) {
        (Some(n), _) if n.starts_with('/') => Icon::File(n),
        (Some(n), _) => Icon::Name { name: n, theme_path: s("IconThemePath") },
        (None, Some((width, height, rgba))) => Icon::Pixels { width, height, rgba },
        (None, None) => Icon::None,
    };
    Item {
        key: key.to_owned(),
        tooltip: tip_body.or(tip_title).unwrap_or_default(),
        title,
        status,
        icon,
        has_menu: s("Menu").is_some_and(|m| m != "/"),
        // Ayatana indicators have only a menu (no Activate).
        item_is_menu: get("ItemIsMenu").and_then(bool_of).unwrap_or(false) || key.contains("/org/ayatana/NotificationItem"),
    }
}

/// `(icon name, pixmaps, title, description)` → (title, description).
fn tooltip_of(v: &Variant<'_>) -> (Option<String>, Option<String>) {
    match inner(v) {
        Variant::Structure(st) => {
            let f = st.fields();
            let get = |i: usize| f.get(i).and_then(str_of).filter(|s| !s.is_empty());
            (get(2), get(3))
        }
        _ => (None, None),
    }
}

/// The biggest of `a(iiay)` ARGB32 (network byte order) images, as RGBA.
fn pixels_of(v: &Variant<'_>) -> Option<(i32, i32, Vec<u8>)> {
    let Variant::Array(a) = inner(v) else { return None };
    a.inner()
        .iter()
        .filter_map(|img| {
            let Variant::Structure(st) = inner(img) else { return None };
            let f = st.fields();
            let (w, h) = (i64_of(f.first()?)? as i32, i64_of(f.get(1)?)? as i32);
            let argb = bytes_of(f.get(2)?)?;
            (w > 0 && h > 0 && argb.len() == (w * h * 4) as usize).then_some((w, h, argb))
        })
        .max_by_key(|(w, _, _)| *w)
        .map(|(w, h, argb)| (w, h, argb_to_rgba(&argb)))
}

fn argb_to_rgba(argb: &[u8]) -> Vec<u8> {
    argb.as_chunks::<4>().0.iter().flat_map(|p| [p[1], p[2], p[3], p[0]]).collect()
}

async fn menu_path(conn: &Connection, e: &Entry) -> Option<String> {
    let p = dbus::proxy(conn, &e.service, &e.path, ITEM_IFACE).await.ok()?;
    let path: zbus::OwnedObjectPath = p.get_property("Menu").await.ok()?;
    let path = path.as_str().to_owned();
    (path != "/").then_some(path)
}

async fn fetch_menu(conn: &Connection, e: &Entry) -> Option<Vec<MenuItem>> {
    let path = menu_path(conn, e).await?;
    let menu = dbus::proxy(conn, &e.service, &path, MENU_IFACE).await.ok()?;
    // Lets apps fill the menu in lazily; failing is fine.
    let _ = menu.call::<_, _, bool>("AboutToShow", &(0i32,)).await;
    type Node = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);
    let (_rev, (_, _, children)): (u32, Node) = menu
        .call("GetLayout", &(0i32, -1i32, Vec::<String>::new()))
        .await
        .map_err(|err| eprintln!("[cosmic-notch] tray menu: {err}"))
        .ok()?;
    Some(children.iter().filter_map(|c| parse_node(c)).collect())
}

/// One `(ia{sv}av)` menu node.
fn parse_node(v: &Variant<'_>) -> Option<MenuItem> {
    let Variant::Structure(st) = inner(v) else { return None };
    let f = st.fields();
    let id = i64_of(f.first()?)? as i32;
    let mut props: HashMap<String, &Variant<'_>> = HashMap::new();
    if let Variant::Dict(d) = inner(f.get(1)?) {
        for (k, val) in d.iter() {
            if let Some(k) = str_of(k) {
                props.insert(k, val);
            }
        }
    }
    if props.get("visible").and_then(|v| bool_of(v)) == Some(false) {
        return None;
    }
    let children = match f.get(2).map(inner) {
        Some(Variant::Array(a)) => a.inner().iter().filter_map(parse_node).collect(),
        _ => Vec::new(),
    };
    let toggle = props
        .get("toggle-type")
        .and_then(|v| str_of(v))
        .filter(|t| t == "checkmark" || t == "radio")
        .map(|_| props.get("toggle-state").and_then(|v| i64_of(v)) == Some(1));
    Some(MenuItem {
        id,
        label: strip_mnemonic(&props.get("label").and_then(|v| str_of(v)).unwrap_or_default()),
        enabled: props.get("enabled").and_then(|v| bool_of(v)).unwrap_or(true),
        separator: props.get("type").and_then(|v| str_of(v)).as_deref() == Some("separator"),
        toggle,
        icon: props.get("icon-name").and_then(|v| str_of(v)).filter(|s| !s.is_empty()),
        children,
    })
}

/// `_Quit` → `Quit`; `__` stays as one `_`.
fn strip_mnemonic(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

async fn act(conn: &Connection, service: &str, path: &str, menu: Option<&str>, cmd: Command) -> Result<(), String> {
    let item = dbus::proxy(conn, service, path, ITEM_IFACE).await.map_err(|e| e.to_string())?;
    match cmd {
        Command::Activate(_) => item.call::<_, _, ()>("Activate", &(0i32, 0i32)).await.map_err(|e| e.to_string()),
        Command::SecondaryActivate(_) => {
            item.call::<_, _, ()>("SecondaryActivate", &(0i32, 0i32)).await.map_err(|e| e.to_string())
        }
        Command::MenuClicked { id, .. } => {
            let menu = dbus::proxy(conn, service, menu.ok_or("no menu")?, MENU_IFACE).await.map_err(|e| e.to_string())?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as u32);
            menu.call::<_, _, ()>("Event", &(id, "clicked", Variant::from(0i32), now))
                .await
                .map_err(|e| e.to_string())
        }
        Command::OpenMenu(_) | Command::CloseMenu => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_labels() {
        assert_eq!(split_key(":1.65/org/ayatana/NotificationItem/x"), (":1.65".into(), "/org/ayatana/NotificationItem/x".into()));
        assert_eq!(split_key("org.kde.StatusNotifierItem-12-1"), ("org.kde.StatusNotifierItem-12-1".into(), "/StatusNotifierItem".into()));
        assert_eq!(strip_mnemonic("_Quit"), "Quit");
        assert_eq!(strip_mnemonic("Save__as"), "Save_as");
        assert_eq!(argb_to_rgba(&[255, 1, 2, 3]), [1, 2, 3, 255]);
    }

    /// Lists the real tray items and their menus (opt-in: needs a desktop
    /// session; `cargo test live_tray -- --ignored --nocapture`). Clicks nothing.
    #[test]
    #[ignore]
    fn live_tray() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let conn = Connection::session().await.unwrap();
            let w = dbus::proxy(&conn, WATCHER, WATCHER_PATH, WATCHER).await.unwrap();
            let keys: Vec<String> = w.get_property("RegisteredStatusNotifierItems").await.unwrap();
            for key in keys {
                let Some(e) = read_entry(&conn, &key).await else { continue };
                println!("{:?} {:?} {:?} menu={}", e.item.title, e.item.status, e.item.icon, e.item.has_menu);
                fn show(items: &[MenuItem], depth: usize) {
                    for m in items {
                        let mark = match m.toggle { Some(true) => "[x] ", Some(false) => "[ ] ", None => "" };
                        let text = if m.separator { "────".to_owned() } else { format!("{mark}{}", m.label) };
                        println!("{}{} (id {}{})", "   ".repeat(depth + 1), text, m.id, if m.enabled { "" } else { ", off" });
                        show(&m.children, depth + 1);
                    }
                }
                show(&fetch_menu(&conn, &e).await.unwrap_or_default(), 0);
            }
        });
    }
}
