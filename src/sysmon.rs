//! System monitor (plan.md 11.7): CPU, memory, disks, network speed,
//! temperatures, the busiest programs, and the NVIDIA GPU's load, memory
//! and temperature (NVML, loaded at run time from the driver).
//!
//! It samples only while something shows the numbers (the Control tab's
//! monitor page, an idle slot): `Command::Every` starts and stops it.
//! A GPU that the driver has put to sleep (hybrid graphics) is left asleep.

use std::collections::HashMap;
use std::ffi::CString;
use std::time::{Duration, Instant};

use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    /// Percent of all cores.
    pub cpu: f32,
    pub cores: usize,
    /// °C, the package sensor.
    pub cpu_temp: Option<f32>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub disks: Vec<Disk>,
    /// Bytes per second, all interfaces but loopback.
    pub net_down: f64,
    pub net_up: f64,
    pub gpu: Gpu,
    /// Busiest programs by CPU (one row per program name), busiest first.
    pub top: Vec<Proc>,
    /// °C, the hottest NVMe drive.
    pub disk_temp: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Gpu {
    /// No NVIDIA GPU or driver.
    #[default]
    None,
    /// The driver has powered it down; asking would wake it.
    Asleep(String),
    On(GpuStats),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuStats {
    pub name: String,
    /// Percent.
    pub load: u32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub temp: Option<u32>,
    /// Watts.
    pub power: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Disk {
    pub mount: String,
    pub used: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub name: String,
    /// Percent of one core (can pass 100 on several).
    pub cpu: f32,
    pub mem: u64,
}

impl Stats {
    pub fn mem_percent(&self) -> f32 {
        percent(self.mem_used, self.mem_total)
    }
}

pub fn percent(used: u64, total: u64) -> f32 {
    if total == 0 { 0.0 } else { used as f32 * 100.0 / total as f32 }
}

/// "1.2 GB", "340 MB", "12 KB".
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e12 {
        format!("{:.1} TB", n / 1e12)
    } else if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.0} MB", n / 1e6)
    } else {
        format!("{:.0} KB", n / 1e3)
    }
}

/// A speed, short: "1.2M", "340K", "0K".
pub fn speed(bps: f64) -> String {
    if bps >= 1e6 { format!("{:.1}M", bps / 1e6) } else { format!("{:.0}K", bps / 1e3) }
}

#[derive(Debug, Clone, Copy)]
pub enum Command {
    /// Sample this often; `None` stops.
    Every(Option<Duration>),
}

/// Starts the sampler, stopped. Snapshots arrive on the receiver.
pub fn start() -> (async_channel::Receiver<Stats>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    crate::runtime::handle().spawn(async move {
        let sampler = std::sync::Arc::new(std::sync::Mutex::new(Sampler::default()));
        let mut every: Option<Duration> = None;
        loop {
            let cmd = match every {
                None => cmd_rx.recv().await,
                Some(d) => match tokio::time::timeout(d, cmd_rx.recv()).await {
                    Ok(c) => c,
                    Err(_) => {
                        let s = sampler.clone();
                        let stats = tokio::task::spawn_blocking(move || s.lock().map(|mut s| s.sample()).ok()).await;
                        if let Ok(Some(stats)) = stats
                            && tx.send(stats).await.is_err()
                        {
                            return;
                        }
                        continue;
                    }
                },
            };
            match cmd {
                Some(Command::Every(d)) => {
                    let was = every;
                    every = d.map(|d| d.max(Duration::from_millis(500)));
                    // Started: a first sample now (CPU use needs two).
                    if was.is_none() && every.is_some() {
                        let s = sampler.clone();
                        let stats = tokio::task::spawn_blocking(move || {
                            let mut s = s.lock().ok()?;
                            s.sample();
                            std::thread::sleep(Duration::from_millis(250));
                            Some(s.sample())
                        })
                        .await;
                        if let Ok(Some(stats)) = stats
                            && tx.send(stats).await.is_err()
                        {
                            return;
                        }
                    }
                }
                None => return,
            }
        }
    });
    (rx, cmd_tx)
}

/// One reading now, for the AI tool (blocks for about half a second).
pub fn snapshot() -> Stats {
    let mut s = Sampler::default();
    s.sample();
    std::thread::sleep(Duration::from_millis(500));
    s.sample()
}

#[derive(Default)]
struct Sampler {
    cpu: Option<(u64, u64)>,
    net: Option<(u64, u64, Instant)>,
    /// pid → (name, utime+stime ticks).
    procs: HashMap<u32, (String, u64)>,
    procs_total: u64,
    /// `None` until tried; `Some(None)` when there's no driver.
    nvml: Option<Option<Nvml>>,
}

impl Sampler {
    fn sample(&mut self) -> Stats {
        let mut st = Stats::default();
        let stat = std::fs::read_to_string("/proc/stat").unwrap_or_default();
        let total_now = stat.lines().next().and_then(parse_cpu_line);
        if let (Some((idle, total)), Some((pi, pt))) = (total_now, self.cpu)
            && total > pt
        {
            st.cpu = 100.0 * (1.0 - (idle - pi) as f32 / (total - pt) as f32);
        }
        st.cores = stat.lines().filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit)).count().max(1);
        self.cpu = total_now;

        let mem = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = |key: &str| meminfo(&mem, key).unwrap_or(0) * 1024;
        st.mem_total = kb("MemTotal:");
        st.mem_used = st.mem_total.saturating_sub(kb("MemAvailable:"));
        st.swap_total = kb("SwapTotal:");
        st.swap_used = st.swap_total.saturating_sub(kb("SwapFree:"));

        st.disks = disks();

        let (down, up) = net_bytes(&std::fs::read_to_string("/proc/net/dev").unwrap_or_default());
        let now = Instant::now();
        if let Some((pd, pu, then)) = self.net {
            let secs = now.duration_since(then).as_secs_f64().max(0.001);
            st.net_down = down.saturating_sub(pd) as f64 / secs;
            st.net_up = up.saturating_sub(pu) as f64 / secs;
        }
        self.net = Some((down, up, now));

        st.cpu_temp = hwmon_temp("coretemp", Some("Package")).or_else(|| hwmon_temp("k10temp", Some("Tctl")));
        st.disk_temp = hwmon_temp("nvme", Some("Composite"));
        st.top = self.top(total_now.map_or(0, |(_, t)| t), st.cores);
        st.gpu = self.gpu();
        st
    }

    fn top(&mut self, total: u64, cores: usize) -> Vec<Proc> {
        let page = page_size();
        let mut now: HashMap<u32, (String, u64)> = HashMap::new();
        let mut by_name: HashMap<String, (u64, u64)> = HashMap::new();
        let elapsed = total.saturating_sub(self.procs_total);
        for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
            let Some((name, ticks, rss_pages)) = parse_pid_stat(&stat) else { continue };
            let delta = self.procs.get(&pid).filter(|(n, _)| *n == name).map_or(0, |(_, t)| ticks.saturating_sub(*t));
            let e = by_name.entry(name.clone()).or_default();
            e.0 += delta;
            e.1 += rss_pages * page;
            now.insert(pid, (name, ticks));
        }
        let first = self.procs.is_empty();
        self.procs = now;
        self.procs_total = total;
        if first || elapsed == 0 {
            return Vec::new();
        }
        // `total` counts ticks of all cores; per-core percent like `top`.
        let mut list: Vec<Proc> = by_name
            .into_iter()
            .map(|(name, (d, mem))| Proc { name, cpu: d as f32 * 100.0 * cores as f32 / elapsed as f32, mem })
            .filter(|p| p.cpu >= 0.5)
            .collect();
        list.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
        list.truncate(5);
        list
    }

    fn gpu(&mut self) -> Gpu {
        let Some(card) = nvidia_card() else { return Gpu::None };
        if card.asleep {
            return Gpu::Asleep(card.label);
        }
        let nvml = self.nvml.get_or_insert_with(|| Nvml::init().ok());
        let Some(nvml) = nvml.as_ref() else { return Gpu::None };
        let Ok(dev) = nvml.device_by_index(0) else { return Gpu::None };
        let mem = dev.memory_info().ok();
        Gpu::On(GpuStats {
            name: dev.name().map(|n| short_gpu_name(&n)).unwrap_or(card.label),
            load: dev.utilization_rates().map(|u| u.gpu).unwrap_or(0),
            mem_used: mem.as_ref().map_or(0, |m| m.used),
            mem_total: mem.as_ref().map_or(0, |m| m.total),
            temp: dev.temperature(TemperatureSensor::Gpu).ok(),
            power: dev.power_usage().ok().map(|mw| mw as f32 / 1000.0),
        })
    }
}

/// "NVIDIA GeForce RTX 3050 Ti Laptop GPU" → "RTX 3050 Ti".
fn short_gpu_name(name: &str) -> String {
    let s = name.trim_start_matches("NVIDIA ").trim_start_matches("GeForce ");
    s.trim_end_matches(" GPU").trim_end_matches(" Laptop").to_owned()
}

struct Card {
    label: String,
    asleep: bool,
}

/// The NVIDIA display device on PCI, and whether runtime PM has it asleep.
fn nvidia_card() -> Option<Card> {
    for dev in std::fs::read_dir("/sys/bus/pci/devices").ok()?.flatten() {
        let p = dev.path();
        let read = |f: &str| std::fs::read_to_string(p.join(f)).map(|s| s.trim().to_owned()).unwrap_or_default();
        if read("vendor") == "0x10de" && read("class").starts_with("0x03") {
            return Some(Card { label: "NVIDIA GPU".into(), asleep: read("power/runtime_status") == "suspended" });
        }
    }
    None
}

/// `cpu  user nice system idle iowait irq softirq steal …` → (idle+iowait, total).
pub fn parse_cpu_line(line: &str) -> Option<(u64, u64)> {
    let mut it = line.split_whitespace();
    if it.next()? != "cpu" {
        return None;
    }
    let v: Vec<u64> = it.take(8).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 5 {
        return None;
    }
    Some((v[3] + v[4], v.iter().sum()))
}

/// A `/proc/meminfo` value in kB.
fn meminfo(text: &str, key: &str) -> Option<u64> {
    text.lines().find(|l| l.starts_with(key))?.split_whitespace().nth(1)?.parse().ok()
}

/// Received and sent bytes over all interfaces but loopback.
fn net_bytes(dev: &str) -> (u64, u64) {
    let mut down = 0;
    let mut up = 0;
    for line in dev.lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else { continue };
        let name = name.trim();
        if name == "lo" || name.starts_with("veth") || name.starts_with("docker") || name.starts_with("virbr") {
            continue;
        }
        let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if v.len() >= 9 {
            down += v[0];
            up += v[8];
        }
    }
    (down, up)
}

/// `pid (name with spaces) S ppid …` → (name, utime+stime, rss pages).
fn parse_pid_stat(stat: &str) -> Option<(String, u64, u64)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_owned();
    let rest: Vec<&str> = stat.get(close + 2..)?.split_whitespace().collect();
    // After the name: state(0) … utime(11) stime(12) … rss(21).
    let utime: u64 = rest.get(11)?.parse().ok()?;
    let stime: u64 = rest.get(12)?.parse().ok()?;
    let rss: u64 = rest.get(21)?.parse().ok()?;
    Some((name, utime + stime, rss))
}

fn page_size() -> u64 {
    // SAFETY: sysconf only reads a constant.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 { n as u64 } else { 4096 }
}

/// Real filesystems on block devices, one row per device.
fn disks() -> Vec<Disk> {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for line in mounts.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [dev, mount, fs, ..] = f[..] else { continue };
        if !dev.starts_with("/dev/") || matches!(fs, "vfat" | "squashfs" | "iso9660") || mount.starts_with("/snap") {
            continue;
        }
        if seen.contains(&dev) {
            continue;
        }
        let mount = mount.replace("\\040", " ");
        let Some((used, total)) = statvfs(&mount) else { continue };
        if total < 1_000_000_000 {
            continue; // tiny boot partitions
        }
        seen.push(dev);
        out.push(Disk { mount, used, total });
    }
    out
}

fn statvfs(path: &str) -> Option<(u64, u64)> {
    let c = CString::new(path).ok()?;
    // SAFETY: a zeroed statvfs is a valid out-parameter; `c` is a valid C string.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let frsize = s.f_frsize as u64;
    let free = s.f_bavail as u64 * frsize;
    let used = (s.f_blocks as u64).saturating_sub(s.f_bfree as u64) * frsize;
    // Like `df`: used out of what a user can fill.
    Some((used, used + free))
}

/// The hottest reading of a hwmon chip, from labels starting with `label`.
fn hwmon_temp(chip: &str, label: Option<&str>) -> Option<f32> {
    let mut best: Option<f32> = None;
    for dir in std::fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let p = dir.path();
        if !std::fs::read_to_string(p.join("name")).is_ok_and(|n| n.trim() == chip) {
            continue;
        }
        for i in 1..32 {
            let Ok(raw) = std::fs::read_to_string(p.join(format!("temp{i}_input"))) else { continue };
            let lab = std::fs::read_to_string(p.join(format!("temp{i}_label"))).unwrap_or_default();
            if label.is_some_and(|l| !lab.trim().starts_with(l)) {
                continue;
            }
            if let Ok(milli) = raw.trim().parse::<f32>() {
                let c = milli / 1000.0;
                best = Some(best.map_or(c, |b| b.max(c)));
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_files() {
        assert_eq!(parse_cpu_line("cpu  10 0 5 80 5 0 0 0 0 0"), Some((85, 100)));
        let dev = "Inter-|   Receive\n face |bytes\n    lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n  wlp2s0: 1000 10 0 0 0 0 0 0 300 3 0 0 0 0 0 0\n";
        assert_eq!(net_bytes(dev), (1000, 300));
        let stat = "1234 (Web Content) S 1 2 3 4 5 6 7 8 9 10 70 30 0 0 20 0 1 0 100 2000000 512 18446744073709551615";
        assert_eq!(parse_pid_stat(stat), Some(("Web Content".into(), 100, 512)));
        assert_eq!(meminfo("MemTotal:       16000 kB\nMemAvailable:   4000 kB\n", "MemAvailable:"), Some(4000));
    }

    #[test]
    fn formats() {
        assert_eq!(bytes(1_500_000_000), "1.5 GB");
        assert_eq!(bytes(340_000_000), "340 MB");
        assert_eq!(speed(1_250_000.0), "1.2M");
        assert_eq!(speed(340.0), "0K");
        assert_eq!(short_gpu_name("NVIDIA GeForce RTX 3050 Ti Laptop GPU"), "RTX 3050 Ti");
    }

    /// One real reading (opt-in: `cargo test live_stats -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn live_stats() {
        let s = snapshot();
        println!("cpu {:.0}% of {} cores, {:?}°C", s.cpu, s.cores, s.cpu_temp);
        println!("mem {} / {}", bytes(s.mem_used), bytes(s.mem_total));
        println!("net ↓{} ↑{}", speed(s.net_down), speed(s.net_up));
        println!("disks {:?}", s.disks.iter().map(|d| (&d.mount, bytes(d.used), bytes(d.total))).collect::<Vec<_>>());
        println!("gpu {:?}", s.gpu);
        println!("top {:?}", s.top.iter().map(|p| (&p.name, p.cpu as u32)).collect::<Vec<_>>());
        assert!(s.mem_total > 0);
    }
}
