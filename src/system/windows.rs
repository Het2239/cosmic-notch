//! Open windows over Wayland (plan.md 11.7): list, focus, minimise,
//! maximise, close and move to another workspace.
//!
//! Like `workspaces`, a Wayland connection of its own on its own thread.
//! `ext-foreign-toplevel-list-v1` lists the windows (title, app id);
//! COSMIC's `zcosmic_toplevel_info_v1` adds their state and workspace, and
//! `zcosmic_toplevel_manager_v1` acts on them. `ext-workspace-v1` is bound
//! too, for workspace names and to move windows between them.

use std::collections::HashMap;
use std::os::fd::AsFd;

use cosmic_protocols::toplevel_info::v1::client::{
    zcosmic_toplevel_handle_v1::{self, ZcosmicToplevelHandleV1},
    zcosmic_toplevel_info_v1::{self, ZcosmicToplevelInfoV1},
};
use cosmic_protocols::toplevel_management::v1::client::zcosmic_toplevel_manager_v1::{self, ZcosmicToplevelManagerV1};
use tokio::io::unix::AsyncFd;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child,
    backend::{ObjectId, WaylandError},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_output::{self, WlOutput},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
    },
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// Stable while the window is open; pass it back in commands.
    pub key: u32,
    /// Usually the `.desktop` id without `.desktop` (e.g. `firefox`).
    pub app_id: String,
    pub title: String,
    pub active: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    /// The workspace's name ("1", "2" …), when known.
    pub workspace: Option<String>,
    pub workspace_key: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceRef {
    pub key: u32,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// Most recently used first.
    pub windows: Vec<Window>,
    /// Every workspace, in COSMIC's order.
    pub workspaces: Vec<WorkspaceRef>,
    /// The compositor can act on windows (not only list them).
    pub can_manage: bool,
}

impl State {
    /// Windows whose title or app matches `query` (case ignored), best first.
    pub fn find(&self, query: &str) -> Vec<&Window> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.windows.iter().collect();
        }
        let mut hits: Vec<(u8, &Window)> = self
            .windows
            .iter()
            .filter_map(|w| {
                let app = w.app_id.to_lowercase();
                let app_short = app.rsplit('.').next().unwrap_or(&app).to_owned();
                let title = w.title.to_lowercase();
                let rank = if app == q || app_short == q {
                    0
                } else if app_short.starts_with(&q) || title.starts_with(&q) {
                    1
                } else if title.split(|c: char| !c.is_alphanumeric()).any(|word| word.starts_with(&q)) {
                    2
                } else if title.contains(&q) || app.contains(&q) {
                    3
                } else {
                    return None;
                };
                Some((rank, w))
            })
            .collect();
        hits.sort_by_key(|(r, _)| *r); // stable: recent first within a rank
        hits.into_iter().map(|(_, w)| w).collect()
    }
}

impl State {
    /// The window a notification from `app` is about: the app's own
    /// windows (`belongs`, from the notification's desktop entry) first,
    /// preferring one whose title names the sender, e.g. the WhatsApp tab
    /// of the browser that sent it; else any window titled after `app`.
    pub fn for_notification(&self, app: &str, belongs: impl Fn(&Window) -> bool) -> Option<&Window> {
        let name = app.trim().to_lowercase();
        let titled = |w: &&Window| !name.is_empty() && w.title.to_lowercase().contains(&name);
        let own: Vec<&Window> = self.windows.iter().filter(|w| belongs(w)).collect();
        if let Some(w) = own.iter().copied().find(titled).or(own.first().copied()) {
            return Some(w);
        }
        if name.is_empty() {
            return None;
        }
        self.windows.iter().find(titled).or_else(|| self.find(app).first().copied())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Activate(u32),
    Close(u32),
    SetMinimized(u32, bool),
    SetMaximized(u32, bool),
    /// Window key, workspace key.
    MoveTo(u32, u32),
}

/// Starts the watcher. Snapshots arrive on the receiver; nothing arrives if
/// the compositor lacks `ext-foreign-toplevel-list-v1`.
pub fn start() -> (async_channel::Receiver<State>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let spawned = std::thread::Builder::new().name("windows".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return eprintln!("[cosmic-notch] windows: {e}"),
        };
        if let Err(e) = rt.block_on(run(tx, cmd_rx)) {
            eprintln!("[cosmic-notch] windows: {e}");
        }
    });
    if let Err(e) = spawned {
        eprintln!("[cosmic-notch] windows thread: {e}");
    }
    (rx, cmd_tx)
}

struct Win {
    handle: ExtForeignToplevelHandleV1,
    cosmic: Option<ZcosmicToplevelHandleV1>,
    app_id: String,
    title: String,
    states: Vec<u32>,
    outputs: Vec<ObjectId>,
    workspaces: Vec<u32>,
    /// When it was last the active window (a counter); 0 = never seen active.
    used: u64,
    /// Order it appeared in, to break ties.
    born: u64,
}

struct Ws {
    handle: ExtWorkspaceHandleV1,
    name: String,
    coords: Vec<u32>,
    hidden: bool,
}

struct Grp {
    handle: ExtWorkspaceGroupHandleV1,
    outputs: Vec<ObjectId>,
    workspaces: Vec<u32>,
}

struct Inner {
    qh: QueueHandle<Inner>,
    list: Option<ExtForeignToplevelListV1>,
    info: Option<ZcosmicToplevelInfoV1>,
    manager: Option<ZcosmicToplevelManagerV1>,
    workspace_manager: Option<ExtWorkspaceManagerV1>,
    seat: Option<WlSeat>,
    outputs: HashMap<ObjectId, WlOutput>,
    windows: HashMap<u32, Win>,
    workspaces: HashMap<u32, Ws>,
    groups: Vec<Grp>,
    clock: u64,
    dirty: bool,
}

fn key<P: Proxy>(p: &P) -> u32 {
    p.id().protocol_id()
}

// zcosmic_toplevel_handle_v1 state values.
const MAXIMIZED: u32 = 0;
const MINIMIZED: u32 = 1;
const ACTIVATED: u32 = 2;
const FULLSCREEN: u32 = 3;

impl Inner {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn snapshot(&self) -> State {
        let mut workspaces: Vec<(&Vec<u32>, u32, &Ws)> =
            self.workspaces.iter().filter(|(_, w)| !w.hidden).map(|(k, w)| (&w.coords, *k, w)).collect();
        workspaces.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
        let mut wins: Vec<&Win> = self.windows.values().collect();
        wins.sort_by(|a, b| b.used.cmp(&a.used).then(b.born.cmp(&a.born)));
        let windows = wins
            .into_iter()
            .map(|w| {
                let ws = w.workspaces.iter().find_map(|k| self.workspaces.get(k).map(|x| (*k, x.name.clone())));
                Window {
                    key: key(&w.handle),
                    app_id: w.app_id.clone(),
                    title: w.title.clone(),
                    active: w.states.contains(&ACTIVATED),
                    minimized: w.states.contains(&MINIMIZED),
                    maximized: w.states.contains(&MAXIMIZED),
                    fullscreen: w.states.contains(&FULLSCREEN),
                    workspace_key: ws.as_ref().map(|(k, _)| *k),
                    workspace: ws.map(|(_, n)| n),
                }
            })
            .collect();
        State {
            windows,
            workspaces: workspaces.into_iter().map(|(_, k, w)| WorkspaceRef { key: k, name: w.name.clone() }).collect(),
            can_manage: self.manager.is_some(),
        }
    }

    fn apply(&mut self, cmd: Command) {
        let (Some(m), k) = (&self.manager, match cmd {
            Command::Activate(k) | Command::Close(k) | Command::SetMinimized(k, _) | Command::SetMaximized(k, _) | Command::MoveTo(k, _) => k,
        }) else {
            return;
        };
        let Some(w) = self.windows.get(&k) else { return };
        let Some(h) = w.cosmic.as_ref() else { return };
        match cmd {
            Command::Activate(_) => {
                if let Some(seat) = &self.seat {
                    if w.states.contains(&MINIMIZED) {
                        m.unset_minimized(h);
                    }
                    m.activate(h, seat);
                }
            }
            Command::Close(_) => m.close(h),
            Command::SetMinimized(_, true) => m.set_minimized(h),
            Command::SetMinimized(_, false) => m.unset_minimized(h),
            Command::SetMaximized(_, true) => m.set_maximized(h),
            Command::SetMaximized(_, false) => m.unset_maximized(h),
            Command::MoveTo(_, ws) => {
                let Some(target) = self.workspaces.get(&ws) else { return };
                // The output of the workspace's group, else the window's own.
                let out = self
                    .groups
                    .iter()
                    .find(|g| g.workspaces.contains(&ws))
                    .and_then(|g| g.outputs.first())
                    .or_else(|| w.outputs.first())
                    .and_then(|o| self.outputs.get(o));
                if let Some(out) = out
                    && m.version() >= 4
                {
                    m.move_to_ext_workspace(h, &target.handle, out);
                }
            }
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
    let list = globals
        .bind::<ExtForeignToplevelListV1, _, _>(&qh, 1..=1, ())
        .map_err(|e| format!("no ext-foreign-toplevel-list-v1: {e}"))?;
    let info = globals.bind::<ZcosmicToplevelInfoV1, _, _>(&qh, 2..=3, ()).ok();
    let manager = globals.bind::<ZcosmicToplevelManagerV1, _, _>(&qh, 1..=4, ()).ok();
    let workspace_manager = globals.bind::<ExtWorkspaceManagerV1, _, _>(&qh, 1..=1, ()).ok();
    let seat = globals.bind::<WlSeat, _, _>(&qh, 1..=1, ()).ok();
    // ObjectId hashes by identity; its inner mutability is a liveness flag.
    #[allow(clippy::mutable_key_type)]
    let mut outputs = HashMap::new();
    globals.contents().with_list(|l| {
        for g in l.iter().filter(|g| g.interface == WlOutput::interface().name) {
            let o = globals.registry().bind::<WlOutput, _, _>(g.name, g.version.min(4), &qh, ());
            outputs.insert(o.id(), o);
        }
    });
    let mut inner = Inner {
        qh: qh.clone(),
        list: Some(list),
        info,
        manager,
        workspace_manager,
        seat,
        outputs,
        windows: HashMap::new(),
        workspaces: HashMap::new(),
        groups: Vec::new(),
        clock: 0,
        dirty: true,
    };

    let socket = conn.as_fd().try_clone_to_owned().map_err(|e| e.to_string())?;
    // SAFETY: `socket` is an open fd owned by the AsyncFd for its whole life.
    let fd = unsafe { AsyncFd::register_with_interest(socket, tokio::io::Interest::READABLE) }
        .map_err(|e| e.to_string())?;
    let mut last = None::<State>;
    // Let the first burst of windows arrive before the first snapshot.
    queue.roundtrip(&mut inner).map_err(|e| e.to_string())?;
    queue.roundtrip(&mut inner).map_err(|e| e.to_string())?;
    loop {
        queue.dispatch_pending(&mut inner).map_err(|e| e.to_string())?;
        if std::mem::take(&mut inner.dirty) {
            let snap = inner.snapshot();
            if last.as_ref() != Some(&snap) {
                last = Some(snap.clone());
                if tx.send(snap).await.is_err() {
                    return Ok(());
                }
            }
        }
        if inner.list.is_none() {
            return Err("compositor stopped listing windows".into());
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
        if let wl_registry::Event::Global { name, interface, version } = ev
            && interface == WlOutput::interface().name
        {
            let o = reg.bind::<WlOutput, _, _>(name, version.min(4), qh, ());
            s.outputs.insert(o.id(), o);
        }
    }
}

impl Dispatch<WlOutput, ()> for Inner {
    fn event(_: &mut Self, _: &WlOutput, _: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSeat, ()> for Inner {
    fn event(_: &mut Self, _: &WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Inner {
    fn event(s: &mut Self, _: &ExtForeignToplevelListV1, ev: ext_foreign_toplevel_list_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                let k = key(&toplevel);
                let cosmic = s.info.as_ref().map(|i| i.get_cosmic_toplevel(&toplevel, &s.qh, k));
                let born = s.tick();
                s.windows.insert(
                    k,
                    Win {
                        handle: toplevel,
                        cosmic,
                        app_id: String::new(),
                        title: String::new(),
                        states: Vec::new(),
                        outputs: Vec::new(),
                        workspaces: Vec::new(),
                        used: 0,
                        born,
                    },
                );
            }
            ext_foreign_toplevel_list_v1::Event::Finished => s.list = None,
            _ => {}
        }
    }

    event_created_child!(Inner, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Inner {
    fn event(s: &mut Self, h: &ExtForeignToplevelHandleV1, ev: ext_foreign_toplevel_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let k = key(h);
        match ev {
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(w) = s.windows.remove(&k) {
                    if let Some(c) = w.cosmic {
                        c.destroy();
                    }
                    w.handle.destroy();
                }
                s.dirty = true;
            }
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(w) = s.windows.get_mut(&k) {
                    w.title = title;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(w) = s.windows.get_mut(&k) {
                    w.app_id = app_id;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Done => s.dirty = true,
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicToplevelInfoV1, ()> for Inner {
    fn event(_: &mut Self, _: &ZcosmicToplevelInfoV1, _: zcosmic_toplevel_info_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}

    event_created_child!(Inner, ZcosmicToplevelInfoV1, [
        zcosmic_toplevel_info_v1::EVT_TOPLEVEL_OPCODE => (ZcosmicToplevelHandleV1, 0),
    ]);
}

impl Dispatch<ZcosmicToplevelHandleV1, u32> for Inner {
    fn event(s: &mut Self, _: &ZcosmicToplevelHandleV1, ev: zcosmic_toplevel_handle_v1::Event, k: &u32, _: &Connection, _: &QueueHandle<Self>) {
        let now = s.clock + 1;
        let Some(w) = s.windows.get_mut(k) else { return };
        match ev {
            zcosmic_toplevel_handle_v1::Event::State { state } => {
                let states: Vec<u32> = state.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect();
                if states.contains(&ACTIVATED) && !w.states.contains(&ACTIVATED) {
                    w.used = now;
                    s.clock = now;
                }
                w.states = states;
            }
            zcosmic_toplevel_handle_v1::Event::OutputEnter { output } => w.outputs.push(output.id()),
            zcosmic_toplevel_handle_v1::Event::OutputLeave { output } => w.outputs.retain(|o| *o != output.id()),
            zcosmic_toplevel_handle_v1::Event::ExtWorkspaceEnter { workspace } => w.workspaces.push(key(&workspace)),
            zcosmic_toplevel_handle_v1::Event::ExtWorkspaceLeave { workspace } => {
                let wk = key(&workspace);
                w.workspaces.retain(|x| *x != wk);
            }
            _ => return,
        }
        // COSMIC follows these with the foreign handle's `done`, but a
        // workspace move can come alone.
        s.dirty = true;
    }
}

impl Dispatch<ZcosmicToplevelManagerV1, ()> for Inner {
    fn event(_: &mut Self, _: &ZcosmicToplevelManagerV1, _: zcosmic_toplevel_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for Inner {
    fn event(s: &mut Self, _: &ExtWorkspaceManagerV1, ev: ext_workspace_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            ext_workspace_manager_v1::Event::WorkspaceGroup { workspace_group } => {
                s.groups.push(Grp { handle: workspace_group, outputs: Vec::new(), workspaces: Vec::new() });
            }
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                s.workspaces.insert(key(&workspace), Ws { handle: workspace, name: String::new(), coords: Vec::new(), hidden: false });
            }
            ext_workspace_manager_v1::Event::Done => s.dirty = true,
            ext_workspace_manager_v1::Event::Finished => s.workspace_manager = None,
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
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                let wk = key(&workspace);
                g.workspaces.retain(|x| *x != wk);
            }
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
                w.handle.destroy();
            }
            return;
        }
        let Some(w) = s.workspaces.get_mut(&k) else { return };
        match ev {
            ext_workspace_handle_v1::Event::Name { name } => w.name = name,
            ext_workspace_handle_v1::Event::Coordinates { coordinates } => {
                w.coords = coordinates.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect();
            }
            ext_workspace_handle_v1::Event::State { state: WEnum::Value(st) } => {
                w.hidden = st.contains(ext_workspace_handle_v1::State::Hidden);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(key: u32, app: &str, title: &str) -> Window {
        Window {
            key,
            app_id: app.into(),
            title: title.into(),
            active: false,
            minimized: false,
            maximized: false,
            fullscreen: false,
            workspace: None,
            workspace_key: None,
        }
    }

    #[test]
    fn finds_windows() {
        let st = State {
            windows: vec![
                win(1, "brave-browser", "WhatsApp - Brave"),
                win(2, "com.system76.CosmicTerm", "het@pop-os: ~"),
                win(3, "code", "notch.rs - cosmic-notch - Visual Studio Code"),
                win(4, "firefox", "YouTube Music — Mozilla Firefox"),
            ],
            ..State::default()
        };
        let keys = |q: &str| st.find(q).iter().map(|w| w.key).collect::<Vec<_>>();
        assert_eq!(keys("whatsapp"), [1]);
        assert_eq!(keys("CosmicTerm"), [2]);
        assert_eq!(keys("code"), [3]);
        assert_eq!(keys("music"), [4]);
        assert_eq!(keys("cosmic"), [2, 3]);
        assert_eq!(keys(""), [1, 2, 3, 4]);
        assert!(keys("zzz").is_empty());
    }

    #[test]
    fn finds_notification_window() {
        let st = State {
            windows: vec![win(1, "brave-browser", "GitHub - Brave"), win(2, "brave-browser", "WhatsApp - Brave"), win(3, "discord", "Discord")],
            ..State::default()
        };
        let brave = |w: &Window| w.app_id == "brave-browser";
        assert_eq!(st.for_notification("WhatsApp", brave).map(|w| w.key), Some(2));
        assert_eq!(st.for_notification("Slack", brave).map(|w| w.key), Some(1));
        assert_eq!(st.for_notification("Discord", |_| false).map(|w| w.key), Some(3));
        assert_eq!(st.for_notification("Telegram", |_| false), None);
    }

    /// Lists the real windows (opt-in: needs a COSMIC session;
    /// `cargo test live_windows -- --ignored --nocapture`). Changes nothing.
    #[test]
    #[ignore]
    fn live_windows() {
        let (rx, _cmd) = start();
        let mut st = rx.recv_blocking().expect("no snapshot");
        std::thread::sleep(std::time::Duration::from_millis(400));
        while let Ok(next) = rx.try_recv() {
            st = next;
        }
        println!("can manage: {}; workspaces: {:?}", st.can_manage, st.workspaces.iter().map(|w| &w.name).collect::<Vec<_>>());
        for w in &st.windows {
            println!(
                "{:>4} {:<28} ws={:<4} act={} min={} | {} chars of title",
                w.key,
                w.app_id,
                w.workspace.as_deref().unwrap_or("?"),
                w.active,
                w.minimized,
                w.title.chars().count()
            );
        }
        assert!(!st.windows.is_empty());
    }
}
