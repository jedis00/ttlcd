//! Render loop: theme + sensors -> frame -> (device, editor preview), paced on a deadline clock.

use crate::device::{DeviceHandle, State};
use crate::render::{encode_jpeg, Renderer};
use crate::sensors::SensorHub;
use crate::theme::Theme;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct Preview {
    pub seq: u64,
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

#[derive(Default, Clone, Copy)]
pub struct EngineStats {
    pub fps: f32,
    pub render_ms: f32,
    pub encode_ms: f32,
    pub jpeg_kb: f32,
    pub quality: u8,
}

pub struct Engine {
    theme: Mutex<(Arc<Theme>, PathBuf)>,
    theme_ver: AtomicU64,
    wake: (Mutex<bool>, Condvar),
    pub preview: Mutex<Preview>,
    pub preview_enabled: AtomicBool,
    pub output_enabled: AtomicBool,
    pub quality: AtomicU32,
    pub errors: Mutex<HashMap<u64, String>>,
    pub stats: Mutex<EngineStats>,
    pub ffmpeg: Mutex<Option<PathBuf>>,
    pub locale: Mutex<chrono::Locale>,
    stop: AtomicBool,
}

impl Engine {
    pub fn start(theme: Theme, dir: PathBuf, hub: Arc<SensorHub>, device: Option<DeviceHandle>, quality: u8, ffmpeg: Option<PathBuf>, locale: chrono::Locale) -> Arc<Self> {
        let e = Arc::new(Self {
            theme: Mutex::new((Arc::new(theme), dir)),
            theme_ver: AtomicU64::new(1),
            wake: (Mutex::new(false), Condvar::new()),
            preview: Mutex::new(Preview { seq: 0, w: 0, h: 0, rgba: vec![] }),
            preview_enabled: AtomicBool::new(true),
            output_enabled: AtomicBool::new(true),
            quality: AtomicU32::new(quality as u32),
            errors: Mutex::new(HashMap::new()),
            stats: Mutex::new(EngineStats::default()),
            ffmpeg: Mutex::new(ffmpeg),
            locale: Mutex::new(locale),
            stop: AtomicBool::new(false),
        });
        let e2 = e.clone();
        std::thread::Builder::new().name("ttlcd-render".into()).spawn(move || e2.run(hub, device)).unwrap();
        e
    }

    pub fn set_theme(&self, t: Theme, dir: PathBuf) {
        *self.theme.lock().unwrap() = (Arc::new(t), dir);
        self.theme_ver.fetch_add(1, Ordering::Relaxed);
        self.poke();
    }

    pub fn poke(&self) {
        *self.wake.0.lock().unwrap() = true;
        self.wake.1.notify_one();
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.poke();
    }

    fn run(self: Arc<Self>, hub: Arc<SensorHub>, device: Option<DeviceHandle>) {
        let mut r = Renderer::new(self.ffmpeg.lock().unwrap().clone());
        let mut seen_theme = 0u64;
        let mut seen_sensor = u64::MAX;
        let mut seen_sec = 0u64;
        let mut eff_q = self.quality.load(Ordering::Relaxed) as f32;
        let mut next = Instant::now();
        let mut stat_t = Instant::now();
        let (mut n, mut rms, mut ems) = (0u32, 0f32, 0f32);
        let mut last_dev_state = State::Searching;
        while !self.stop.load(Ordering::Relaxed) {
            let (theme, dir) = { let g = self.theme.lock().unwrap(); (g.0.clone(), g.1.clone()) };
            {
                let ff = self.ffmpeg.lock().unwrap().clone();
                if ff != r.media.ffmpeg {
                    r.media.ffmpeg = ff;
                    r.media.clear();
                }
            }
            r.locale = *self.locale.lock().unwrap();
            let animated = theme.animated();
            let tv = self.theme_ver.load(Ordering::Relaxed);
            let sv = hub.version.load(Ordering::Relaxed);
            let dev_state = device.as_ref().map(|d| d.status().state).unwrap_or(State::Searching);
            let became_ready = dev_state == State::Ready && last_dev_state != State::Ready;
            last_dev_state = dev_state;
            // clocks: re-render when the wall-clock second changes
            let sec = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let must = animated || tv != seen_theme || sv != seen_sensor || became_ready || sec != seen_sec;
            if must {
                seen_sec = sec;
                seen_theme = tv;
                seen_sensor = sv;
                let t0 = Instant::now();
                let pm = r.render(&theme, &dir, &hub.snapshot(), &hub);
                let t1 = Instant::now();
                *self.errors.lock().unwrap() = r.errors.clone();
                let mut enc = 0.0;
                if let Some(d) = &device {
                    if self.output_enabled.load(Ordering::Relaxed) && dev_state == State::Ready {
                        let max_q = self.quality.load(Ordering::Relaxed) as f32;
                        // adaptive quality: keep each frame within the USB time budget of the frame interval
                        if animated {
                            let ds = d.status();
                            if ds.send_ms > 0.5 && ds.frame_kb > 1.0 {
                                let kb_per_ms = ds.frame_kb / ds.send_ms;
                                let budget_kb = kb_per_ms * (1000.0 / theme.fps.clamp(1, 60) as f32) * 0.85;
                                let last_kb = self.stats.lock().unwrap().jpeg_kb;
                                if last_kb > budget_kb {
                                    eff_q = (eff_q - 2.0).max(50.0);
                                } else if last_kb < budget_kb * 0.75 {
                                    eff_q = (eff_q + 0.5).min(max_q);
                                }
                            }
                        } else {
                            eff_q = max_q;
                        }
                        eff_q = eff_q.min(max_q);
                        let jpeg = encode_jpeg(&pm, eff_q.round() as u8);
                        enc = t1.elapsed().as_secs_f32() * 1000.0;
                        {
                            let mut st = self.stats.lock().unwrap();
                            st.jpeg_kb = jpeg.len() as f32 / 1024.0;
                            st.quality = eff_q.round() as u8;
                        }
                        d.push_frame(Arc::new(jpeg));
                    }
                }
                if self.preview_enabled.load(Ordering::Relaxed) {
                    let mut p = self.preview.lock().unwrap();
                    p.seq += 1;
                    p.w = pm.width() as usize;
                    p.h = pm.height() as usize;
                    p.rgba.clear();
                    p.rgba.extend_from_slice(pm.data());
                }
                n += 1;
                rms += (t1 - t0).as_secs_f32() * 1000.0;
                ems += enc;
            }
            let el = stat_t.elapsed().as_secs_f32();
            if el >= 1.0 {
                let mut s = self.stats.lock().unwrap();
                s.fps = n as f32 / el;
                s.render_ms = if n > 0 { rms / n as f32 } else { 0.0 };
                s.encode_ms = if n > 0 { ems / n as f32 } else { 0.0 };
                (n, rms, ems) = (0, 0.0, 0.0);
                stat_t = Instant::now();
            }
            // pacing
            let interval = if animated { Duration::from_secs_f64(1.0 / theme.fps.clamp(1, 60) as f64) } else { Duration::from_millis(50) };
            next += interval;
            let now = Instant::now();
            if now > next + interval {
                next = now; // fell behind: resync
            }
            let mut woke = self.wake.0.lock().unwrap();
            if !*woke {
                let wait = next.saturating_duration_since(Instant::now());
                // sleep slightly short, then spin to the deadline for even cadence
                let coarse = if animated { wait.saturating_sub(Duration::from_micros(1500)) } else { wait };
                if !coarse.is_zero() {
                    woke = self.wake.1.wait_timeout(woke, coarse).unwrap().0;
                }
            }
            if *woke {
                *woke = false;
                next = Instant::now();
            } else {
                drop(woke);
                while Instant::now() < next {
                    std::hint::spin_loop();
                    std::thread::yield_now();
                }
            }
        }
    }
}
