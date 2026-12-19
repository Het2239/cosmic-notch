//! System status and controls for the control center (plan.md 2.6, 4.12):
//! sound, network, Bluetooth, battery, power profile, brightness and power
//! actions. Each backend watches its service and sends its whole state on
//! every change; commands run as their own tasks so a slow one (Bluetooth
//! connect) doesn't hold up the rest.

pub mod bluetooth;
pub mod clipboard;
pub mod dnd;
pub mod keyboard;
pub mod network;
pub mod panel;
pub mod power;
pub mod privacy;
pub mod sound;
pub mod tray;
pub mod windows;
pub mod workspaces;

use zbus::Connection;

/// Data is waiting on a Wayland socket (a zero-timeout poll). The event
/// loops on their own connections use it to tell tokio the socket is
/// drained: with the system libwayland backend (which `gdk4-wayland` turns
/// on), an empty read still returns success, and without this check they
/// would spin.
pub fn wl_pending(fd: &impl std::os::fd::AsRawFd) -> bool {
    let mut p = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd, no waiting.
    let n = unsafe { libc::poll(&mut p, 1, 0) };
    n > 0 && p.revents & libc::POLLIN != 0
}

use crate::runtime;

#[derive(Debug)]
pub enum Update {
    Sound(sound::State),
    Network(network::State),
    Bluetooth(bluetooth::State),
    Power(power::State),
    /// A command or backend failed; shown briefly in the Control tab.
    Error(String),
}

#[derive(Debug, Clone)]
pub enum Command {
    SetVolume(u32),
    SetMuted(bool),
    SetOutput(String),
    SetWifi(bool),
    ScanWifi,
    ConnectWifi { ssid: String, password: Option<String> },
    SetBluetooth { adapter: String, on: bool },
    SetDeviceConnected { device: String, on: bool },
    SetProfile(String),
    SetBrightness(f64),
    Power(power::Action),
}

/// Starts the backends. Updates arrive on the receiver; send commands on
/// the sender.
pub fn start() -> (async_channel::Receiver<Update>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    runtime::handle().spawn(async move {
        let system = Connection::system().await;
        let session = Connection::session().await;
        let (system, session) = match (system, session) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => {
                let _ = tx.send(Update::Error(format!("D-Bus: {e}"))).await;
                return;
            }
        };
        let h = runtime::handle();
        h.spawn(sound::watch(tx.clone()));
        h.spawn(network::watch(system.clone(), tx.clone()));
        h.spawn(bluetooth::watch(system.clone(), tx.clone()));
        h.spawn(power::watch(system.clone(), session.clone(), tx.clone()));

        while let Some(cmd) = cmd_rx.recv().await {
            let (system, session, tx) = (system.clone(), session.clone(), tx.clone());
            h.spawn(async move {
                if let Err(e) = run(&system, &session, cmd).await {
                    let _ = tx.send(Update::Error(e)).await;
                }
            });
        }
    });
    (rx, cmd_tx)
}

async fn run(system: &Connection, session: &Connection, cmd: Command) -> Result<(), String> {
    match cmd {
        Command::SetVolume(p) => sound::set_volume(p).await,
        Command::SetMuted(m) => sound::set_muted(m).await,
        Command::SetOutput(name) => sound::set_output(&name).await,
        Command::SetWifi(on) => network::set_wifi(system, on).await,
        Command::ScanWifi => network::scan(system).await,
        Command::ConnectWifi { ssid, password } => network::connect(system, &ssid, password.as_deref()).await,
        Command::SetBluetooth { adapter, on } => bluetooth::set_powered(system, &adapter, on).await,
        Command::SetDeviceConnected { device, on } => bluetooth::set_connected(system, &device, on).await,
        Command::SetProfile(p) => power::set_profile(system, &p).await,
        Command::SetBrightness(f) => power::set_brightness(session, f).await,
        Command::Power(a) => power::act(system, session, a).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads every backend from the real services (opt-in: needs a desktop
    /// session; `cargo test -- --ignored`). Changes nothing.
    #[test]
    #[ignore]
    fn reads_live_state() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let system = Connection::system().await.unwrap();
            let session = Connection::session().await.unwrap();
            let s = sound::read().await.unwrap();
            println!("sound: {}% muted={} default={} outputs={:?}", s.volume, s.muted, s.default, s.outputs.iter().map(|o| &o.label).collect::<Vec<_>>());
            let n = network::read(&system).await.unwrap();
            println!("network: wifi={} has_wifi={} primary={:?} networks={}", n.wifi_enabled, n.has_wifi, n.primary, n.networks.len());
            for net in n.networks.iter().take(4) {
                println!("   {:<24} {:>3}% secure={} saved={} active={}", net.ssid, net.strength, net.secure, net.saved, net.active);
            }
            let b = bluetooth::read(&system).await.unwrap();
            println!("bluetooth: adapter={:?} powered={} devices={}", b.adapter, b.powered, b.devices.len());
            for d in b.devices.iter().take(4) {
                println!("   {:<24} {} connected={} battery={:?}", d.name, d.icon, d.connected, d.battery);
            }
            let p = power::read(&system, &session).await;
            println!("power: {:?}", p);
        });
    }
}
