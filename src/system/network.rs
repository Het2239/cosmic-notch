//! Network status and Wi-Fi, through NetworkManager on the system bus.

use std::collections::HashMap;

use zbus::wire::Variant;
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

use super::Update;
use crate::dbus::{self, bytes_of};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE_WIFI: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Wifi,
    Wired,
    Vpn,
    #[default]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub wifi_enabled: bool,
    /// There is a Wi-Fi device at all.
    pub has_wifi: bool,
    /// The connection used for the internet, if any.
    pub primary: Option<Primary>,
    /// Visible Wi-Fi networks, strongest first, one per name.
    pub networks: Vec<Network>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Primary {
    pub name: String,
    pub kind: Kind,
    /// Wi-Fi signal, percent.
    pub strength: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: String,
    pub strength: u8,
    pub secure: bool,
    /// A saved connection exists (connects without a password).
    pub saved: bool,
    pub active: bool,
}

type Settings = HashMap<String, HashMap<String, OwnedVariant>>;

pub async fn read(conn: &Connection) -> zbus::Result<State> {
    let nm = dbus::proxy(conn, NM, NM_PATH, NM).await?;
    let mut st = State { wifi_enabled: nm.get_property("WirelessEnabled").await?, ..Default::default() };

    let primary: OwnedObjectPath = nm.get_property("PrimaryConnection").await?;
    let mut active_ap: Option<OwnedObjectPath> = None;
    if primary.as_str() != "/" {
        let ac = dbus::proxy(conn, NM, primary.as_str(), "org.freedesktop.NetworkManager.Connection.Active").await?;
        let name: String = ac.get_property("Id").await.unwrap_or_default();
        let kind = match ac.get_property::<String>("Type").await.unwrap_or_default().as_str() {
            "802-11-wireless" => Kind::Wifi,
            "802-3-ethernet" => Kind::Wired,
            "vpn" | "wireguard" => Kind::Vpn,
            _ => Kind::Other,
        };
        st.primary = Some(Primary { name, kind, strength: None });
    }

    let saved = saved_ssids(conn).await.unwrap_or_default();
    let devices: Vec<OwnedObjectPath> = nm.call("GetDevices", &()).await?;
    for d in devices {
        let dev = dbus::proxy(conn, NM, d.as_str(), "org.freedesktop.NetworkManager.Device").await?;
        if dev.get_property::<u32>("DeviceType").await? != DEVICE_WIFI {
            continue;
        }
        st.has_wifi = true;
        let wifi = dbus::proxy(conn, NM, d.as_str(), "org.freedesktop.NetworkManager.Device.Wireless").await?;
        let current: OwnedObjectPath = wifi.get_property("ActiveAccessPoint").await?;
        if current.as_str() != "/" {
            active_ap = Some(current);
        }
        let aps: Vec<OwnedObjectPath> = wifi.get_property("AccessPoints").await.unwrap_or_default();
        for ap_path in aps {
            let Ok(ap) = dbus::proxy(conn, NM, ap_path.as_str(), "org.freedesktop.NetworkManager.AccessPoint").await else {
                continue;
            };
            let ssid_raw: Vec<u8> = ap.get_property("Ssid").await.unwrap_or_default();
            let ssid = String::from_utf8_lossy(&ssid_raw).into_owned();
            if ssid.is_empty() {
                continue; // hidden network
            }
            let strength: u8 = ap.get_property("Strength").await.unwrap_or(0);
            let flags = |n: &'static str| async { ap.get_property::<u32>(n).await.unwrap_or(0) };
            let secure = flags("WpaFlags").await != 0 || flags("RsnFlags").await != 0 || flags("Flags").await & 1 != 0;
            let active = active_ap.as_ref() == Some(&ap_path);
            match st.networks.iter_mut().find(|n| n.ssid == ssid) {
                Some(n) => {
                    n.strength = n.strength.max(strength);
                    n.active |= active;
                }
                None => st.networks.push(Network { saved: saved.contains(&ssid), ssid, strength, secure, active }),
            }
        }
    }
    if let (Some(p), Some(n)) = (st.primary.as_mut(), st.networks.iter().find(|n| n.active))
        && p.kind == Kind::Wifi
    {
        p.strength = Some(n.strength);
    }
    st.networks.sort_by(|a, b| b.active.cmp(&a.active).then(b.strength.cmp(&a.strength)));
    Ok(st)
}

/// Saved Wi-Fi connections: SSID → connection path.
async fn saved_connections(conn: &Connection) -> zbus::Result<Vec<(String, OwnedObjectPath)>> {
    let settings = dbus::proxy(conn, NM, "/org/freedesktop/NetworkManager/Settings", "org.freedesktop.NetworkManager.Settings").await?;
    let paths: Vec<OwnedObjectPath> = settings.call("ListConnections", &()).await?;
    let mut out = Vec::new();
    for p in paths {
        let c = dbus::proxy(conn, NM, p.as_str(), "org.freedesktop.NetworkManager.Settings.Connection").await?;
        let Ok(s) = c.call::<_, _, Settings>("GetSettings", &()).await else { continue };
        if let Some(ssid) = s.get("802-11-wireless").and_then(|w| w.get("ssid")).and_then(|v| bytes_of(v)) {
            out.push((String::from_utf8_lossy(&ssid).into_owned(), p));
        }
    }
    Ok(out)
}

async fn saved_ssids(conn: &Connection) -> zbus::Result<Vec<String>> {
    Ok(saved_connections(conn).await?.into_iter().map(|(s, _)| s).collect())
}

/// Sends the state now and after every change.
pub async fn watch(conn: Connection, tx: async_channel::Sender<Update>) {
    let mut changes = match dbus::signals_under(&conn, NM_PATH).await {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(Update::Error(format!("network: {e}"))).await;
            return;
        }
    };
    loop {
        match read(&conn).await {
            Ok(st) => {
                if tx.send(Update::Network(st)).await.is_err() {
                    return;
                }
            }
            Err(e) => eprintln!("[cosmic-notch] network: {e}"),
        }
        if !dbus::next_change(&mut changes).await {
            return;
        }
    }
}

pub async fn set_wifi(conn: &Connection, on: bool) -> Result<(), String> {
    let nm = dbus::proxy(conn, NM, NM_PATH, NM).await.map_err(|e| e.to_string())?;
    nm.set_property("WirelessEnabled", on).await.map_err(|e| e.to_string())
}

async fn wifi_device(conn: &Connection) -> zbus::Result<Option<OwnedObjectPath>> {
    let nm = dbus::proxy(conn, NM, NM_PATH, NM).await?;
    let devices: Vec<OwnedObjectPath> = nm.call("GetDevices", &()).await?;
    for d in devices {
        let dev = dbus::proxy(conn, NM, d.as_str(), "org.freedesktop.NetworkManager.Device").await?;
        if dev.get_property::<u32>("DeviceType").await? == DEVICE_WIFI {
            return Ok(Some(d));
        }
    }
    Ok(None)
}

/// Asks the Wi-Fi device for a fresh list of networks.
pub async fn scan(conn: &Connection) -> Result<(), String> {
    let Some(d) = wifi_device(conn).await.map_err(|e| e.to_string())? else { return Ok(()) };
    let wifi = dbus::proxy(conn, NM, d.as_str(), "org.freedesktop.NetworkManager.Device.Wireless")
        .await
        .map_err(|e| e.to_string())?;
    let opts: HashMap<&str, Variant> = HashMap::new();
    // Fails harmlessly if a scan ran very recently.
    let _ = wifi.call::<_, _, ()>("RequestScan", &(opts,)).await;
    Ok(())
}

/// Connects to `ssid`: a saved connection if there is one, otherwise a new
/// one (with `password` for secured networks).
pub async fn connect(conn: &Connection, ssid: &str, password: Option<&str>) -> Result<(), String> {
    let e = |e: zbus::Error| e.to_string();
    let device = wifi_device(conn).await.map_err(e)?.ok_or("no Wi-Fi device")?;
    let nm = dbus::proxy(conn, NM, NM_PATH, NM).await.map_err(e)?;
    let root = OwnedObjectPath::try_from("/").map_err(|e| e.to_string())?;

    if password.is_none()
        && let Some((_, path)) = saved_connections(conn).await.map_err(e)?.into_iter().find(|(s, _)| s == ssid)
    {
        nm.call::<_, _, OwnedObjectPath>("ActivateConnection", &(path, &device, &root)).await.map_err(e)?;
        return Ok(());
    }

    let mut wireless: HashMap<&str, Variant> = HashMap::new();
    wireless.insert("ssid", Variant::from(ssid.as_bytes().to_vec()));
    let mut settings: HashMap<&str, HashMap<&str, Variant>> = HashMap::new();
    settings.insert("802-11-wireless", wireless);
    if let Some(pw) = password {
        let mut sec: HashMap<&str, Variant> = HashMap::new();
        sec.insert("key-mgmt", Variant::from("wpa-psk"));
        sec.insert("psk", Variant::from(pw));
        settings.insert("802-11-wireless-security", sec);
    }
    nm.call::<_, _, (OwnedObjectPath, OwnedObjectPath)>("AddAndActivateConnection", &(settings, &device, &root))
        .await
        .map_err(|err| {
            let m = err.to_string();
            if m.contains("802-11-wireless-security") || m.contains("secrets") {
                format!("{ssid} needs a password")
            } else {
                m
            }
        })?;
    Ok(())
}
