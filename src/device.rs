//! Device thread: owns the HID handle, performs the handshake / wake-up sequence of the
//! original app, keeps the panel in real-time mode, streams frames and reconnects.

use crate::hid::{self, HidDevice};
use crate::protocol as p;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const VENDOR: u16 = 0x264a;
/// PIDs of the TT LCD Screen device table. 0x2348 = water-cooling-single-panel (720x720), verified.
/// 0x22c5 = MineCube 360 Ultra face (720x720), one HID device per face, verified.
pub const KNOWN_PIDS: [u16; 7] = [0x2348, 0x2347, 0x234c, 0x234d, 0x2350, 0x2351, 0x22c5];
pub const MINECUBE_PID: u16 = 0x22c5;

/// Face labels ("USB1".."USB4") of every MineCube face present, sorted. Each face is its own
/// HID device and its product string ("ThermalTake USB1 Device") names the face.
pub fn face_labels() -> Vec<String> {
    let mut v: Vec<String> = hid::enumerate(VENDOR)
        .into_iter()
        .filter(|d| d.product_id == MINECUBE_PID && (d.usage_page == 0 || d.usage_page >= 0xff00))
        .filter_map(|d| d.product.split_whitespace().find(|w| w.starts_with("USB")).map(str::to_string))
        .collect();
    v.sort();
    v.dedup();
    v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Searching,
    Connecting,
    Waking,
    Ready,
    Suspended,
    Error,
}

#[derive(Debug, Clone)]
pub struct Status {
    pub state: State,
    pub serial: String,
    pub firmware: String,
    pub props: Option<serde_json::Value>,
    pub message: String,
    pub fps: f32,
    pub send_ms: f32,
    pub frame_kb: f32,
}

impl Status {
    /// State message in the current UI language.
    pub fn message_text(&self) -> String {
        crate::i18n::t_dyn(&self.message)
    }
}

impl Default for Status {
    fn default() -> Self {
        Self { state: State::Searching, serial: String::new(), firmware: String::new(), props: None, message: String::new(), fps: 0.0, send_ms: 0.0, frame_kb: 0.0 }
    }
}

#[derive(Debug)]
pub enum Cmd {
    Brightness(u8),
    Rotate(u16),
    Suspend,
    Resume,
    Raw(String, Option<String>),
    Shutdown,
    /// stop the thread but leave the panel in real-time mode (hand-over to another process)
    Release,
    /// close the connection and stay idle until `Unhold`, so another session can use the panel;
    /// the sender is signalled once the connection is closed
    Hold(Sender<()>),
    /// reconnect after `Hold`
    Unhold,
}

#[derive(Default)]
struct Slot {
    jpeg: Option<Arc<Vec<u8>>>,
    seq: u64,
}

#[derive(Clone)]
pub struct DeviceHandle {
    tx: Sender<Cmd>,
    slot: Arc<(Mutex<Slot>, Condvar)>,
    pub status: Arc<Mutex<Status>>,
    join: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
}

#[derive(Clone, Debug)]
pub struct DeviceConfig {
    pub pid: Option<u16>,
    pub serial: Option<String>,
    /// Word the product string must contain, e.g. "USB2" for one MineCube face.
    pub product: Option<String>,
    pub brightness: u8,
    /// None keeps the rotation the panel reports; Some(d) is applied on connect.
    pub rotation: Option<u16>,
    pub debug: bool,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self { pid: None, serial: None, product: None, brightness: 100, rotation: None, debug: false }
    }
}

impl DeviceHandle {
    pub fn spawn(cfg: DeviceConfig) -> Self {
        let (tx, rx) = channel();
        let slot = Arc::new((Mutex::new(Slot::default()), Condvar::new()));
        let status = Arc::new(Mutex::new(Status::default()));
        let (s2, st2) = (slot.clone(), status.clone());
        let j = thread::Builder::new()
            .name("ttlcd-device".into())
            .spawn(move || Worker::new(cfg, rx, s2, st2).run())
            .expect("spawn device thread");
        Self { tx, slot, status, join: Arc::new(Mutex::new(Some(j))) }
    }

    /// Offer a new frame (latest wins).
    pub fn push_frame(&self, jpeg: Arc<Vec<u8>>) {
        let (m, cv) = &*self.slot;
        let mut s = m.lock().unwrap();
        s.jpeg = Some(jpeg);
        s.seq += 1;
        cv.notify_one();
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
        self.slot.1.notify_one();
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// Leave real-time mode and stop the thread (blocks up to ~2 s).
    pub fn shutdown(&self) {
        self.send(Cmd::Shutdown);
        if let Some(j) = self.join.lock().unwrap().take() {
            let _ = j.join();
        }
    }

    /// Like `shutdown`, but never waits longer than `max` (the thread may be busy reconnecting).
    pub fn shutdown_timeout(&self, max: Duration) {
        self.stop_timeout(Cmd::Shutdown, max)
    }

    /// Stop without leaving real-time mode, so another process can take over without the
    /// panel blinking. Waits at most `max`.
    pub fn release(&self, max: Duration) {
        self.stop_timeout(Cmd::Release, max)
    }

    fn stop_timeout(&self, c: Cmd, max: Duration) {
        self.send(c);
        if let Some(j) = self.join.lock().unwrap().take() {
            let (tx, rx) = channel();
            thread::spawn(move || {
                let _ = j.join();
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(max);
        }
    }
}

struct Conn {
    dev: HidDevice,
    reader: p::FrameReader,
    seq: u32,
}

struct Worker {
    cfg: DeviceConfig,
    rx: Receiver<Cmd>,
    slot: Arc<(Mutex<Slot>, Condvar)>,
    status: Arc<Mutex<Status>>,
    conn: Option<Conn>,
    suspended: bool,
    held: bool,
    sent_seq: u64,
    last_sent: Instant,
    last_frame: Option<Arc<Vec<u8>>>,
    stat_t: Instant,
    stat_n: u32,
    stat_ms: f32,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Worker {
    fn new(cfg: DeviceConfig, rx: Receiver<Cmd>, slot: Arc<(Mutex<Slot>, Condvar)>, status: Arc<Mutex<Status>>) -> Self {
        Self { cfg, rx, slot, status, conn: None, suspended: false, held: false, sent_seq: 0, last_sent: Instant::now(), last_frame: None, stat_t: Instant::now(), stat_n: 0, stat_ms: 0.0 }
    }

    fn log(&self, m: &str) {
        if self.cfg.debug {
            say_err!("[device{}] {m}", self.tag());
        }
    }

    fn tag(&self) -> String {
        self.cfg.product.as_ref().map(|p| format!(" {p}")).unwrap_or_default()
    }

    fn set_state(&self, s: State, msg: &str) {
        let mut st = self.status.lock().unwrap();
        st.state = s;
        st.message = msg.to_string();
        if s != State::Ready {
            st.fps = 0.0;
        }
    }

    fn request(&mut self, cmd: &str, body: Option<&str>, timeout: Duration) -> Result<p::Response, String> {
        let debug = self.cfg.debug;
        let tag = self.tag();
        let c = self.conn.as_mut().ok_or("not connected")?;
        // drop stale input
        let mut buf = [0u8; 2048];
        while let Ok(n) = c.dev.read_timeout(&mut buf, 0) {
            if n == 0 {
                break;
            }
        }
        let seq = c.seq;
        c.seq += 1;
        if debug {
            say_err!("[device{tag}] -> {cmd} {} seq {seq}", body.unwrap_or(""));
        }
        for r in p::to_reports(&p::pack_control(&p::build_request(cmd, seq, body, now_ms()))) {
            c.dev.write(&r).map_err(|e| e.to_string())?;
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
            let n = c.dev.read_timeout(&mut buf, left.max(1)).map_err(|e| e.to_string())?;
            for r in c.reader.push(&buf[..n]) {
                if debug {
                    say_err!("[device{tag}] <- {} ack {:?} {}", r.code, r.ack, &r.body.chars().take(160).collect::<String>());
                }
                if r.ack == Some(seq + 1) {
                    return Ok(r);
                }
            }
        }
        Err(format!("{cmd}: timeout"))
    }

    fn command(&mut self, cmd: &str, body: Option<&str>, retries: u32, delay: Duration) -> Result<p::Response, String> {
        let mut last = String::new();
        for i in 0..=retries {
            match self.request(cmd, body, Duration::from_millis(1500)) {
                Ok(r) if r.code == 200 => return Ok(r),
                Ok(r) => last = format!("{cmd}: device answered {}", r.code),
                Err(e) => {
                    last = e;
                    if self.conn.is_none() {
                        break;
                    }
                }
            }
            if i < retries {
                thread::sleep(delay);
                if self.shutdown_requested() {
                    break;
                }
            }
        }
        Err(last)
    }

    fn shutdown_requested(&self) -> bool {
        false
    }

    fn open(&mut self) -> Result<(), String> {
        let list: Vec<_> = hid::enumerate(VENDOR)
            .into_iter()
            .filter(|d| match self.cfg.pid {
                Some(p) => d.product_id == p,
                None => KNOWN_PIDS.contains(&d.product_id),
            })
            .filter(|d| self.cfg.serial.as_ref().map_or(true, |s| &d.serial == s))
            .filter(|d| self.cfg.product.as_ref().map_or(true, |w| d.product.split_whitespace().any(|x| x == w)))
            .filter(|d| d.usage_page == 0 || d.usage_page >= 0xff00)
            .collect();
        let d = list.first().ok_or("Thermaltake LCD not found")?;
        self.log(&format!("open {} pid {:04x} sn {}", d.path, d.product_id, d.serial));
        let dev = HidDevice::open(&d.path).map_err(|e| format!("open {}: {e}", d.path))?;
        self.conn = Some(Conn { dev, reader: p::FrameReader::default(), seq: 0 });
        self.status.lock().unwrap().serial = d.serial.clone();
        Ok(())
    }

    /// conn -> (power resume if asleep) -> realtimeDisplay (retry while 400) -> settings
    fn bring_up(&mut self) -> Result<(), String> {
        self.set_state(State::Connecting, "handshake");
        if self.conn.is_none() {
            self.open()?;
        }
        let r = self.command("conn", None, 2, Duration::from_millis(300))?;
        let props = r.json().unwrap_or_default();
        {
            let mut st = self.status.lock().unwrap();
            st.firmware = props["version"]["firmware"].as_str().unwrap_or("").to_string();
            if let Some(sn) = props["sn"].as_str() {
                st.serial = sn.to_string();
            }
            st.props = Some(props.clone());
        }
        let asleep = props["brightness"].as_i64() == Some(0) || props["bootFinish"].as_i64() == Some(0);
        if asleep {
            self.set_state(State::Waking, "waking the screen");
            let _ = self.command("power", Some(r#"{"event":"resume"}"#), 1, Duration::from_millis(500));
            thread::sleep(Duration::from_millis(500));
        }
        self.set_state(State::Waking, "enabling real-time mode");
        self.command("realtimeDisplay", Some(r#"{"enable":true}"#), 15, Duration::from_secs(1))?;
        let b = format!(r#"{{"value":{}}}"#, self.cfg.brightness.min(100));
        let _ = self.command("brightness", Some(&b), 2, Duration::from_millis(300));
        if let Some(rot) = self.cfg.rotation {
            if props["degree"].as_u64() != Some(rot as u64) {
                let r = format!(r#"{{"degree":{rot}}}"#);
                let _ = self.command("rotate", Some(&r), 2, Duration::from_millis(300));
            }
        }
        self.set_state(State::Ready, "streaming");
        self.last_sent = Instant::now() - Duration::from_secs(10);
        self.sent_seq = 0;
        Ok(())
    }

    fn disconnect(&mut self, why: &str) {
        self.log(&format!("disconnect: {why}"));
        self.conn = None;
        self.set_state(State::Error, why);
    }

    fn send_frame(&mut self, jpeg: &[u8]) -> Result<(), String> {
        let c = self.conn.as_mut().ok_or("not connected")?;
        let t = Instant::now();
        let secs = now_ms() / 1000;
        for b in p::jpeg_blocks(jpeg, secs) {
            c.dev.write(&b).map_err(|e| e.to_string())?;
        }
        let ms = t.elapsed().as_secs_f32() * 1000.0;
        self.last_sent = Instant::now();
        self.stat_n += 1;
        self.stat_ms += ms;
        let el = self.stat_t.elapsed().as_secs_f32();
        if el >= 1.0 {
            let mut st = self.status.lock().unwrap();
            st.fps = self.stat_n as f32 / el;
            st.send_ms = self.stat_ms / self.stat_n.max(1) as f32;
            st.frame_kb = jpeg.len() as f32 / 1024.0;
            self.stat_t = Instant::now();
            self.stat_n = 0;
            self.stat_ms = 0.0;
        }
        Ok(())
    }

    /// Returns false when the thread should exit.
    fn handle_cmd(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::Release => return false,
            Cmd::Shutdown => {
                if self.conn.is_some() && !self.suspended {
                    let _ = self.request("realtimeDisplay", Some(r#"{"enable":false}"#), Duration::from_millis(800));
                }
                return false;
            }
            Cmd::Brightness(v) => {
                self.cfg.brightness = v.min(100);
                if self.conn.is_some() && !self.suspended {
                    let b = format!(r#"{{"value":{}}}"#, self.cfg.brightness);
                    if let Err(e) = self.command("brightness", Some(&b), 1, Duration::from_millis(200)) {
                        self.log(&e);
                    }
                }
            }
            Cmd::Rotate(d) => {
                self.cfg.rotation = Some(d);
                if self.conn.is_some() && !self.suspended {
                    let r = format!(r#"{{"degree":{d}}}"#);
                    if let Err(e) = self.command("rotate", Some(&r), 1, Duration::from_millis(200)) {
                        self.log(&e);
                    }
                }
            }
            Cmd::Suspend => {
                self.suspended = true;
                if self.conn.is_some() {
                    let _ = self.request("power", Some(r#"{"event":"suspend"}"#), Duration::from_millis(1500));
                }
                self.set_state(State::Suspended, "screen off");
            }
            Cmd::Resume => {
                self.suspended = false;
                if self.conn.is_some() {
                    if let Err(e) = self.bring_up() {
                        self.disconnect(&e);
                    }
                }
            }
            Cmd::Hold(done) => {
                self.held = true;
                self.conn = None;
                self.set_state(State::Suspended, "paused for a file upload");
                let _ = done.send(());
            }
            Cmd::Unhold => {
                self.held = false;
                if !self.suspended {
                    self.set_state(State::Searching, "reconnecting");
                }
            }
            Cmd::Raw(cmd, body) => {
                let r = self.request(&cmd, body.as_deref(), Duration::from_millis(3000));
                let mut st = self.status.lock().unwrap();
                st.message = match r {
                    Ok(r) => format!("{cmd}: {} {}", r.code, r.body),
                    Err(e) => e,
                };
            }
        }
        true
    }

    fn run(mut self) {
        let mut backoff = Duration::from_millis(500);
        loop {
            // commands first
            while let Ok(c) = self.rx.try_recv() {
                if !self.handle_cmd(c) {
                    return;
                }
            }
            if self.suspended || self.held {
                if let Ok(c) = self.rx.recv_timeout(Duration::from_millis(200)) {
                    if !self.handle_cmd(c) {
                        return;
                    }
                }
                continue;
            }
            if self.status.lock().unwrap().state != State::Ready {
                match self.bring_up() {
                    Ok(()) => backoff = Duration::from_millis(500),
                    Err(e) => {
                        let searching = self.conn.is_none();
                        self.conn = None;
                        self.set_state(if searching { State::Searching } else { State::Error }, &e);
                        self.log(&e);
                        // wait, but stay responsive to commands
                        if let Ok(c) = self.rx.recv_timeout(backoff) {
                            if !self.handle_cmd(c) {
                                return;
                            }
                        }
                        backoff = (backoff * 3 / 2).min(Duration::from_secs(4));
                        continue;
                    }
                }
            }
            // wait for a new frame or keepalive deadline
            let frame = {
                let (m, cv) = &*self.slot;
                let mut s = m.lock().unwrap();
                let keepalive = Duration::from_millis(1000);
                let wait = keepalive.saturating_sub(self.last_sent.elapsed()).max(Duration::from_millis(1));
                if s.seq == self.sent_seq {
                    s = cv.wait_timeout(s, wait.min(Duration::from_millis(100))).unwrap().0;
                }
                if s.seq != self.sent_seq {
                    self.sent_seq = s.seq;
                    s.jpeg.clone()
                } else if self.last_sent.elapsed() >= keepalive {
                    s.jpeg.clone().or_else(|| self.last_frame.clone())
                } else {
                    None
                }
            };
            if let Some(f) = frame {
                if let Err(e) = self.send_frame(&f) {
                    self.disconnect(&format!("send failed: {e}"));
                } else {
                    self.last_frame = Some(f);
                }
            }
        }
    }
}
