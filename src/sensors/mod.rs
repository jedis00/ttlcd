//! Sensor hub: one background thread refreshes all sources every `interval` and keeps a
//! short history per sensor for graphs.

mod bymon;
mod hwinfo;
#[cfg(target_os = "linux")]
mod hwmon;
mod lhm;
mod nvidia;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use sysinfo::{Components, Disks, Networks, System};

pub const HISTORY: usize = 600;

#[derive(Clone, Debug)]
pub struct Reading {
    pub id: String,
    pub label: String,
    pub group: String,
    pub value: f64,
    pub unit: String,
}

#[derive(Default, Clone)]
pub struct Snapshot {
    pub map: HashMap<String, Reading>,
    pub order: Vec<String>,
    /// active providers, e.g. "HWiNFO", "LibreHardwareMonitor", "NVML", "hwmon"
    pub sources: Vec<&'static str>,
}

impl Snapshot {
    pub fn get(&self, id: &str) -> Option<&Reading> {
        self.map.get(id)
    }
    fn put(&mut self, id: impl Into<String>, label: impl Into<String>, group: &str, value: f64, unit: &str) {
        if !value.is_finite() {
            return;
        }
        let id = id.into();
        if !self.map.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.map.insert(id.clone(), Reading { id, label: label.into(), group: group.into(), value, unit: unit.into() });
    }
}

#[derive(Clone, Debug)]
pub struct SensorConfig {
    pub interval_ms: u64,
    /// LibreHardwareMonitor remote web server (Windows temperatures/fans), e.g. http://127.0.0.1:8085
    pub lhm_url: Option<String>,
}
impl Default for SensorConfig {
    fn default() -> Self {
        Self { interval_ms: 1000, lhm_url: None }
    }
}

pub struct SensorHub {
    snap: RwLock<Arc<Snapshot>>,
    history: Mutex<HashMap<String, VecDeque<f64>>>,
    pub cfg: Mutex<SensorConfig>,
    pub version: std::sync::atomic::AtomicU64,
}

impl SensorHub {
    pub fn start(cfg: SensorConfig) -> Arc<Self> {
        let hub = Arc::new(Self { snap: RwLock::new(Arc::new(Snapshot::default())), history: Mutex::new(HashMap::new()), cfg: Mutex::new(cfg), version: 0.into() });
        let h = hub.clone();
        std::thread::Builder::new().name("ttlcd-sensors".into()).spawn(move || collector(h)).unwrap();
        hub
    }
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snap.read().unwrap().clone()
    }
    pub fn history(&self, id: &str, n: usize) -> Vec<f64> {
        let h = self.history.lock().unwrap();
        h.get(id).map(|d| d.iter().rev().take(n).rev().copied().collect()).unwrap_or_default()
    }
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect::<String>().trim_matches('_').to_string()
}

fn collector(hub: Arc<SensorHub>) {
    let mut sys = System::new();
    let mut nets = Networks::new_with_refreshed_list();
    let mut disks = Disks::new_with_refreshed_list();
    let mut comps = Components::new_with_refreshed_list();
    let mut nv = nvidia::Nvidia::new();
    let mut last = Instant::now();
    let mut tick = 0u64;
    let mut lhm_ok = false;
    loop {
        let cfg = hub.cfg.lock().unwrap().clone();
        let dt = last.elapsed().as_secs_f64().max(0.001);
        last = Instant::now();
        let mut s = Snapshot::default();

        // CPU
        sys.refresh_cpu_all();
        let cpus = sys.cpus();
        if !cpus.is_empty() {
            s.put("cpu.usage", "CPU usage", "CPU", sys.global_cpu_usage() as f64, "%");
            let f = cpus.iter().map(|c| c.frequency() as f64).sum::<f64>() / cpus.len() as f64;
            if f > 0.0 {
                s.put("cpu.freq", "CPU frequency", "CPU", f / 1000.0, "GHz");
            }
            for (i, c) in cpus.iter().enumerate() {
                s.put(format!("cpu.core{i}.usage"), format!("Core {i} usage"), "CPU", c.cpu_usage() as f64, "%");
            }
        }
        // memory
        sys.refresh_memory();
        let (tot, used) = (sys.total_memory() as f64, sys.used_memory() as f64);
        if tot > 0.0 {
            s.put("mem.usage", "RAM usage", "Memory", 100.0 * used / tot, "%");
            s.put("mem.used", "RAM used", "Memory", used / 1073741824.0, "GB");
            s.put("mem.total", "RAM total", "Memory", tot / 1073741824.0, "GB");
            s.put("mem.free", "RAM free", "Memory", (tot - used) / 1073741824.0, "GB");
        }
        if sys.total_swap() > 0 {
            s.put("swap.usage", "Swap usage", "Memory", 100.0 * sys.used_swap() as f64 / sys.total_swap() as f64, "%");
        }
        // network (sum of interfaces)
        nets.refresh();
        let (mut rx, mut tx) = (0u64, 0u64);
        for (_, n) in nets.iter() {
            rx += n.received();
            tx += n.transmitted();
        }
        s.put("net.down", "Network download", "Network", rx as f64 / dt / 1048576.0, "MB/s");
        s.put("net.up", "Network upload", "Network", tx as f64 / dt / 1048576.0, "MB/s");
        s.put("net.down_kb", "Network download", "Network", rx as f64 / dt / 1024.0, "KB/s");
        s.put("net.up_kb", "Network upload", "Network", tx as f64 / dt / 1024.0, "KB/s");
        // disks: list every 60 s, free space every 5 s
        if tick % 60 == 0 {
            disks.refresh_list();
        } else if tick % 5 == 0 {
            disks.refresh();
        }
        for d in disks.list() {
            let total = d.total_space() as f64;
            if total <= 0.0 {
                continue;
            }
            let mp = d.mount_point().to_string_lossy().to_string();
            let id = sanitize(&mp);
            let id = if id.is_empty() { "root".into() } else { id };
            s.put(format!("disk.{id}.usage"), format!("Disk {mp} usage"), "Disks", 100.0 * (total - d.available_space() as f64) / total, "%");
            s.put(format!("disk.{id}.free"), format!("Disk {mp} free"), "Disks", d.available_space() as f64 / 1073741824.0, "GB");
        }
        s.put("sys.uptime", "Uptime", "System", System::uptime() as f64 / 3600.0, "h");

        // temperatures from sysinfo (Linux: hwmon; Windows: WMI thermal zones, needs admin)
        // Windows reads these through WMI (slow): refresh every 5 s there
        if cfg!(not(windows)) || tick % 5 == 0 {
            comps.refresh();
        }
        for c in comps.iter() {
            let t = c.temperature();
            if t.is_finite() && t > 0.0 {
                s.put(format!("temp.{}", sanitize(c.label())), c.label().to_string(), "Temperatures", t as f64, "°C");
            }
        }
        #[cfg(target_os = "linux")]
        {
            hwmon::read(&mut s);
            s.sources.push("hwmon");
        }

        if nv.read(&mut s) {
            s.sources.push("NVML");
        }
        // HWiNFO shared memory (Windows): no configuration needed
        if cfg!(windows) && hwinfo::read(&mut s) {
            s.sources.push("HWiNFO");
        } else if cfg!(windows) && bymon::read(&mut s) {
            s.sources.push("BYMonitor");
        }
        // LibreHardwareMonitor web server: configured URL, or auto-detected on the default port
        let lhm_url = cfg.lhm_url.clone().or_else(|| cfg!(windows).then(|| "http://127.0.0.1:8085".to_string()));
        if let Some(url) = lhm_url {
            let explicit = cfg.lhm_url.is_some();
            // when only probing, back off while nothing answers
            if explicit || lhm_ok || tick % 10 == 0 {
                lhm_ok = lhm::read(&url, &mut s);
            }
            if lhm_ok {
                s.sources.push("LibreHardwareMonitor");
            }
        }
        derive_aliases(&mut s);

        // publish + history
        {
            let mut h = hub.history.lock().unwrap();
            for (id, r) in &s.map {
                let d = h.entry(id.clone()).or_insert_with(|| VecDeque::with_capacity(HISTORY));
                if d.len() == HISTORY {
                    d.pop_front();
                }
                d.push_back(r.value);
            }
        }
        *hub.snap.write().unwrap() = Arc::new(s);
        hub.version.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tick += 1;
        std::thread::sleep(Duration::from_millis(cfg.interval_ms.max(250)).saturating_sub(last.elapsed()));
    }
}

/// Fill generic ids (cpu.temp, gpu.temp ...) from the best available source.
fn derive_aliases(s: &mut Snapshot) {
    if s.get("cpu.temp").is_none() {
        let prefs = ["hwmon.k10temp.tctl", "hwmon.k10temp.tdie", "hwmon.zenpower.tdie", "hwmon.coretemp.package_id_0", "lhm.cpu.core_tctl_tdie", "lhm.cpu.cpu_package", "lhm.cpu.package", "temp.tctl", "temp.cpu", "temp.package_id_0"];
        // by label, in order of preference (works for HWiNFO, LHM and any naming)
        let label_prefs: [&dyn Fn(&str) -> bool; 4] = [
            &|l: &str| l.contains("tctl") || l.contains("tdie"),
            &|l: &str| l.contains("cpu package") || l == "package id 0" || l.contains("cpu (package)"),
            &|l: &str| l.starts_with("cpu") && (l.contains("die") || l.contains("ccd") || l.contains("core")),
            &|l: &str| l == "cpu" || l.contains("cpu temp"),
        ];
        let temps: Vec<&Reading> = s.order.iter().filter_map(|id| s.get(id)).filter(|r| r.unit == "°C" && r.value > 0.0 && r.value < 150.0).collect();
        let found = prefs
            .iter()
            .find_map(|p| s.get(p).map(|r| r.value))
            .or_else(|| label_prefs.iter().find_map(|f| temps.iter().find(|r| f(&r.label.to_lowercase())).map(|r| r.value)));
        if let Some(v) = found {
            s.put("cpu.temp", "CPU temperature", "CPU", v, "°C");
        }
    }
}

/// Format a reading value with `decimals`; returns ("--", unit) when missing.
pub fn format_value(r: Option<&Reading>, decimals: u8) -> (String, String) {
    match r {
        Some(r) => (format!("{:.*}", decimals as usize, r.value), r.unit.clone()),
        None => ("--".into(), String::new()),
    }
}
