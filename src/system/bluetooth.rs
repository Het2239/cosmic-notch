//! Bluetooth adapter and paired devices, through BlueZ on the system bus.

use std::collections::HashMap;

use zbus::{Connection, OwnedObjectPath, OwnedVariant};

use super::Update;
use crate::dbus::{self, bool_of, i64_of, str_of};

const BLUEZ: &str = "org.bluez";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// The adapter's object path; `None` without Bluetooth hardware.
    pub adapter: Option<String>,
    pub powered: bool,
    /// Paired devices, connected first.
    pub devices: Vec<Device>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub path: String,
    pub name: String,
    /// Freedesktop icon name, e.g. "audio-headset".
    pub icon: String,
    pub connected: bool,
    /// Battery percent, if the device reports it.
    pub battery: Option<u8>,
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

pub async fn read(conn: &Connection) -> zbus::Result<State> {
    let om = dbus::proxy(conn, BLUEZ, "/", "org.freedesktop.DBus.ObjectManager").await?;
    let objects: Objects = om.call("GetManagedObjects", &()).await?;
    Ok(parse(&objects))
}

fn parse(objects: &Objects) -> State {
    let mut st = State::default();
    let mut paths: Vec<&OwnedObjectPath> = objects.keys().collect();
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str())); // stable: the first adapter wins
    for path in paths {
        let ifaces = &objects[path];
        if let Some(a) = ifaces.get("org.bluez.Adapter1")
            && st.adapter.is_none()
        {
            st.adapter = Some(path.as_str().to_owned());
            st.powered = a.get("Powered").and_then(|v| bool_of(v)).unwrap_or(false);
        }
        if let Some(d) = ifaces.get("org.bluez.Device1") {
            let get = |k: &str| d.get(k).map(|v| &**v);
            if !get("Paired").and_then(bool_of).unwrap_or(false) {
                continue;
            }
            let name = get("Alias").and_then(str_of).or_else(|| get("Name").and_then(str_of)).unwrap_or_default();
            let battery = ifaces
                .get("org.bluez.Battery1")
                .and_then(|b| b.get("Percentage"))
                .and_then(|v| i64_of(v))
                .map(|p| p.clamp(0, 100) as u8);
            st.devices.push(Device {
                path: path.as_str().to_owned(),
                name,
                icon: get("Icon").and_then(str_of).unwrap_or_else(|| "bluetooth".into()),
                connected: get("Connected").and_then(bool_of).unwrap_or(false),
                battery,
            });
        }
    }
    st.devices.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    st
}

/// Sends the state now and after every change.
pub async fn watch(conn: Connection, tx: async_channel::Sender<Update>) {
    // Device and adapter changes come from /org/bluez/…; devices appearing
    // or going away are announced on "/".
    let (mut props, mut objs) = match (dbus::signals_under(&conn, "/org/bluez").await, signals_at_root(&conn).await) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => {
            let _ = tx.send(Update::Error(format!("bluetooth: {e}"))).await;
            return;
        }
    };
    loop {
        match read(&conn).await {
            Ok(st) => {
                if tx.send(Update::Bluetooth(st)).await.is_err() {
                    return;
                }
            }
            Err(e) => eprintln!("[cosmic-notch] bluetooth: {e}"),
        }
        let alive = tokio::select! {
            a = dbus::next_change(&mut props) => a,
            b = dbus::next_change(&mut objs) => b,
        };
        if !alive {
            return;
        }
    }
}

async fn signals_at_root(conn: &Connection) -> zbus::Result<zbus::MessageStream> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path("/")
        .interface("org.freedesktop.DBus.ObjectManager")
        .build()?;
    zbus::MessageStream::for_match_rule(rule, conn, None).await
}

pub async fn set_powered(conn: &Connection, adapter: &str, on: bool) -> Result<(), String> {
    let a = dbus::proxy(conn, BLUEZ, adapter, "org.bluez.Adapter1").await.map_err(|e| e.to_string())?;
    a.set_property("Powered", on).await.map_err(|e| e.to_string())
}

pub async fn set_connected(conn: &Connection, device: &str, on: bool) -> Result<(), String> {
    let d = dbus::proxy(conn, BLUEZ, device, "org.bluez.Device1").await.map_err(|e| e.to_string())?;
    d.call::<_, _, ()>(if on { "Connect" } else { "Disconnect" }, &()).await.map_err(|e| {
        let m = e.to_string();
        if m.contains("br-connection") || m.contains("Failed") || m.contains("NotAvailable") {
            "the device didn't answer; is it on and nearby?".to_string()
        } else {
            m
        }
    })
}
