//! Workspaces and per-workspace auto-tiling over Wayland (plan.md 4.12).
//!
//! A second Wayland connection, separate from GTK's, binds `ext-workspace-v1`
//! (list and switch workspaces) and COSMIC's `zcosmic_workspace_manager_v2`
//! (tiling on or off per workspace). It runs on its own thread with a small
//! tokio runtime that waits on the Wayland socket and on commands at once,
//! and sends a whole snapshot after every `done` from the compositor.

use std::collections::HashMap;
use std::os::fd::AsFd;

use cosmic_protocols::workspace::v2::client::{
    zcosmic_workspace_handle_v2::{self, TilingState, ZcosmicWorkspaceHandleV2},
    zcosmic_workspace_manager_v2::{self, ZcosmicWorkspaceManagerV2},
};
use tokio::io::unix::AsyncFd;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child,
    backend::{ObjectId, WaylandError},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_output::{self, WlOutput}, wl_registry::{self, WlRegistry}},
};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    /// Stable while the workspace exists; pass it back in commands.
    pub key: u32,
    pub name: String,
    pub active: bool,
    pub urgent: bool,
    /// `None` when the compositor doesn't report tiling.
    pub tiling: Option<bool>,
}

/// The workspaces of one monitor (or of all monitors, when they're shared).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    /// Connector names such as `eDP-1`.
    pub outputs: Vec<String>,
    pub workspaces: Vec<Workspace>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub groups: Vec<Group>,
}

impl State {
    /// The group shown on `connector`, or the first one.
    pub fn group_for(&self, connector: Option<&str>) -> Option<&Group> {
        connector
            .and_then(|c| self.groups.iter().find(|g| g.outputs.iter().any(|o| o == c)))
            .or_else(|| self.groups.first())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Activate(u32),
    SetTiling(u32, bool),
}

/// Starts the watcher. Snapshots arrive on the receiver; nothing arrives if
/// the compositor lacks `ext-workspace-v1`.
pub fn start() -> (async_channel::Receiver<State>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let spawned = std::thread::Builder::new().name("workspaces".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return eprintln!("[cosmic-notch] workspaces: {e}"),
        };
        if let Err(e) = rt.block_on(run(tx, cmd_rx)) {
            eprintln!("[cosmic-notch] workspaces: {e}");
        }
    });
    if let Err(e) = spawned {
        eprintln!("[cosmic-notch] workspaces thread: {e}");
    }
    (rx, cmd_tx)
}

struct Ws {
    handle: ExtWorkspaceHandleV1,
    cosmic: Option<ZcosmicWorkspaceHandleV2>,
    name: String,
    coords: Vec<u32>,
    state: ext_workspace_handle_v1::State,
    tiling: Option<bool>,
}

struct Grp {
    handle: ExtWorkspaceGroupHandleV1,
    outputs: Vec<ObjectId>,
    workspaces: Vec<u32>,
}

struct Inner {
    qh: QueueHandle<Inner>,
    manager: Option<ExtWorkspaceManagerV1>,
    cosmic: Option<ZcosmicWorkspaceManagerV2>,
    /// wl_output → connector name.
    outputs: HashMap<ObjectId, String>,
    groups: Vec<Grp>,
    workspaces: HashMap<u32, Ws>,
    /// The compositor sent `done`: a snapshot is due.
    dirty: bool,
}

fn key(ws: &ExtWorkspaceHandleV1) -> u32 {
    ws.id().protocol_id()
}

impl Inner {
    fn snapshot(&self) -> State {
        let groups = self
            .groups
            .iter()
            .map(|g| {
                let mut list: Vec<(&Vec<u32>, u32, Workspace)> = g
                    .workspaces
                    .iter()
                    .filter_map(|k| self.workspaces.get(k).map(|w| (k, w)))
                    .filter(|(_, w)| !w.state.contains(ext_workspace_handle_v1::State::Hidden))
                    .map(|(&k, w)| {
                        let ws = Workspace {
                            key: k,
                            name: w.name.clone(),
                            active: w.state.contains(ext_workspace_handle_v1::State::Active),
                            urgent: w.state.contains(ext_workspace_handle_v1::State::Urgent),
                            tiling: w.tiling,
                        };
                        (&w.coords, k, ws)
                    })
                    .collect();
                // Coordinates give COSMIC's order; creation order breaks ties.
                list.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
                Group {
                    outputs: g.outputs.iter().filter_map(|o| self.outputs.get(o).cloned()).collect(),
                    workspaces: list.into_iter().map(|(_, _, w)| w).collect(),
                }
            })
            .collect();
        State { groups }
    }

    fn apply(&mut self, cmd: Command) {
        match cmd {
            Command::Activate(k) => {
                if let Some(w) = self.workspaces.get(&k) {
                    w.handle.activate();
                }
            }
            Command::SetTiling(k, on) => {
                if let Some(c) = self.workspaces.get(&k).and_then(|w| w.cosmic.as_ref()) {
                    c.set_tiling_state(if on { TilingState::TilingEnabled } else { TilingState::FloatingOnly });
                }
            }
        }
        if let Some(m) = &self.manager {
            m.commit();
        }
    }
}

async fn run(
    tx: async_channel::Sender<State>,
    mut cmds: tokio::sync::mpsc::UnboundedReceiver<Command>,
) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let (globals, mut queue) = registry_queue_init::<Inner>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let manager = globals
        .bind::<ExtWorkspaceManagerV1, _, _>(&qh, 1..=1, ())
        .map_err(|e| format!("no ext-workspace-v1: {e}"))?;
    let cosmic = globals.bind::<ZcosmicWorkspaceManagerV2, _, _>(&qh, 1..=2, ()).ok();
    globals.contents().with_list(|list| {
        for g in list.iter().filter(|g| g.interface == WlOutput::interface().name) {
            globals.registry().bind::<WlOutput, _, _>(g.name, g.version.min(4), &qh, ());
        }
    });
    let mut inner = Inner {
        qh: qh.clone(),
        manager: Some(manager),
        cosmic,
        outputs: HashMap::new(),
        groups: Vec::new(),
        workspaces: HashMap::new(),
        dirty: false,
    };

    // tokio waits on a duplicate of the Wayland socket that it owns.
    let socket = conn.as_fd().try_clone_to_owned().map_err(|e| e.to_string())?;
    // SAFETY: `socket` is an open fd owned by the AsyncFd for its whole life.
    let fd = unsafe { AsyncFd::register_with_interest(socket, tokio::io::Interest::READABLE) }
        .map_err(|e| e.to_string())?;
    let mut last = None::<State>;
    loop {
        queue.dispatch_pending(&mut inner).map_err(|e| e.to_string())?;
        if std::mem::take(&mut inner.dirty) {
            let snap = inner.snapshot();
            if last.as_ref() != Some(&snap) {
                last = Some(snap.clone());
                if tx.send(snap).await.is_err() {
                    return Ok(()); // the UI is gone
                }
            }
        }
        if inner.manager.is_none() {
            return Err("compositor stopped sending workspaces".into());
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
                    Some(c) => inner.apply(c),
                    None => return Ok(()),
                }
            }
        }
    }
}

// ---- Wayland events --------------------------------------------------------

impl Dispatch<WlRegistry, GlobalListContents> for Inner {
    fn event(s: &mut Self, reg: &WlRegistry, ev: wl_registry::Event, _: &GlobalListContents, _: &Connection, qh: &QueueHandle<Self>) {
        // A monitor plugged in later.
        if let wl_registry::Event::Global { name, interface, version } = ev
            && interface == WlOutput::interface().name
        {
            reg.bind::<WlOutput, _, _>(name, version.min(4), qh, ());
            s.dirty = true;
        }
    }
}

impl Dispatch<WlOutput, ()> for Inner {
    fn event(s: &mut Self, out: &WlOutput, ev: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = ev {
            s.outputs.insert(out.id(), name);
        }
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for Inner {
    fn event(s: &mut Self, _: &ExtWorkspaceManagerV1, ev: ext_workspace_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            ext_workspace_manager_v1::Event::WorkspaceGroup { workspace_group } => {
                s.groups.push(Grp { handle: workspace_group, outputs: Vec::new(), workspaces: Vec::new() });
            }
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                let cosmic = s.cosmic.as_ref().map(|c| c.get_cosmic_workspace(&workspace, &s.qh, key(&workspace)));
                s.workspaces.insert(
                    key(&workspace),
                    Ws {
                        handle: workspace,
                        cosmic,
                        name: String::new(),
                        coords: Vec::new(),
                        state: ext_workspace_handle_v1::State::empty(),
                        tiling: None,
                    },
                );
            }
            ext_workspace_manager_v1::Event::Done => s.dirty = true,
            ext_workspace_manager_v1::Event::Finished => s.manager = None,
            _ => {}
        }
    }

    event_created_child!(Inner, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for Inner {
    fn event(s: &mut Self, h: &ExtWorkspaceGroupHandleV1, ev: ext_workspace_group_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(i) = s.groups.iter().position(|g| g.handle == *h) else { return };
        let g = &mut s.groups[i];
        match ev {
            ext_workspace_group_handle_v1::Event::OutputEnter { output } => g.outputs.push(output.id()),
            ext_workspace_group_handle_v1::Event::OutputLeave { output } => g.outputs.retain(|o| *o != output.id()),
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace } => g.workspaces.push(key(&workspace)),
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => g.workspaces.retain(|k| *k != key(&workspace)),
            ext_workspace_group_handle_v1::Event::Removed => {
                s.groups.remove(i).handle.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for Inner {
    fn event(s: &mut Self, h: &ExtWorkspaceHandleV1, ev: ext_workspace_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let k = key(h);
        if let ext_workspace_handle_v1::Event::Removed = ev {
            if let Some(w) = s.workspaces.remove(&k) {
                if let Some(c) = w.cosmic {
                    c.destroy();
                }
                w.handle.destroy();
            }
            for g in &mut s.groups {
                g.workspaces.retain(|x| *x != k);
            }
            return;
        }
        let Some(w) = s.workspaces.get_mut(&k) else { return };
        match ev {
            ext_workspace_handle_v1::Event::Name { name } => w.name = name,
            ext_workspace_handle_v1::Event::Coordinates { coordinates } => {
                w.coords = coordinates.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect();
            }
            ext_workspace_handle_v1::Event::State { state: WEnum::Value(st) } => w.state = st,
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicWorkspaceManagerV2, ()> for Inner {
    fn event(_: &mut Self, _: &ZcosmicWorkspaceManagerV2, _: zcosmic_workspace_manager_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZcosmicWorkspaceHandleV2, u32> for Inner {
    fn event(s: &mut Self, _: &ZcosmicWorkspaceHandleV2, ev: zcosmic_workspace_handle_v2::Event, k: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let zcosmic_workspace_handle_v2::Event::TilingState { state } = ev
            && let Some(w) = s.workspaces.get_mut(k)
        {
            w.tiling = Some(matches!(state, WEnum::Value(TilingState::TilingEnabled)));
            // Tiling changes come without a `done` from the ext manager.
            s.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(key: u32, active: bool) -> Workspace {
        Workspace { key, name: key.to_string(), active, urgent: false, tiling: Some(false) }
    }

    #[test]
    fn group_for_monitor() {
        let st = State {
            groups: vec![
                Group { outputs: vec!["eDP-1".into()], workspaces: vec![ws(1, true)] },
                Group { outputs: vec!["HDMI-A-1".into()], workspaces: vec![ws(2, true), ws(3, false)] },
            ],
        };
        assert_eq!(st.group_for(Some("HDMI-A-1")).unwrap().workspaces.len(), 2);
        assert_eq!(st.group_for(Some("DP-9")).unwrap().outputs, ["eDP-1"]);
        assert_eq!(st.group_for(None).unwrap().outputs, ["eDP-1"]);
    }

    /// Lists the real workspaces (opt-in: needs a COSMIC session;
    /// `cargo test live_workspaces -- --ignored --nocapture`). Changes nothing.
    #[test]
    #[ignore]
    fn live_workspaces() {
        let (rx, _cmd) = start();
        // The first snapshot can come before monitor names and tiling.
        let mut st = rx.recv_blocking().expect("no snapshot");
        std::thread::sleep(std::time::Duration::from_millis(400));
        while let Ok(next) = rx.try_recv() {
            st = next;
        }
        for g in &st.groups {
            println!("{:?}", g.outputs);
            for w in &g.workspaces {
                println!("   {:<4} key={} active={} tiling={:?}", w.name, w.key, w.active, w.tiling);
            }
        }
        assert!(!st.groups.is_empty());
    }
}
