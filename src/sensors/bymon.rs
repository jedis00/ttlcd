//! Sensor reader for BYMonitor64.dll, the HWiNFO-based sensor library that ships with
//! Thermaltake's TT LCD Screen app. The DLL exports its calls by ordinal only, listed below.
//! Loaded only when the TT LCD Screen install is present.
#![cfg_attr(not(windows), allow(dead_code))]
use super::Snapshot;

/// Ordinals of the HWiNFO SDK calls.
const ORD_INIT: u16 = 564; // HWi32_Init
const ORD_DEINIT: u16 = 712; // HWi32_DeInit
const ORD_SENSOR_COUNT: u16 = 397; // HWi32_GetNumberOfDetectedSensors
const ORD_SENSOR_NAME: u16 = 538; // HWi32_GetSensorName
const ORD_READ_SENSOR: u16 = 268; // HWi32_ReadDataFromSensor
const ORD_SENSOR_VALUE: u16 = 871; // HWi32_GetSensorValue

/// Init flags: HWi_FLAG_SMBUS_ENABLE | HWi_FLAG_EC_DISABLE | HWi_FLAG_DRIVE_SCAN_DISABLE (IDE
/// safe mode is 0).
const INIT_FLAGS: u32 = (1 << 6) | (1 << 7) | (1 << 13);

/// Reading slots per type (1 temperature .. 8 other).
const SLOTS: [(i32, i32); 8] = [(1, 512), (2, 256), (3, 32), (4, 64), (5, 256), (6, 512), (7, 768), (8, 256)];
const MAX_SENSORS: i32 = 64;

/// Output block of the value call: valid flag, value, unit, names; the label shown is the
/// last field.
const OUT_SIZE: usize = 0x1d0;
const OFF_VALUE: usize = 0x08;
const OFF_UNIT: usize = 0x10;
const OFF_NAME: usize = 0x30;
const OFF_LABEL: usize = 0x148;

fn slug(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect::<String>().split('_').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_")
}

/// Text field of the output block: ANSI, or UTF-16 when the second byte is zero.
fn text(b: &[u8]) -> String {
    if b.len() >= 4 && b[0] != 0 && b[1] == 0 && b[2] != 0 && b[3] == 0 {
        let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        return String::from_utf16_lossy(&w);
    }
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    b[..n].iter().map(|&c| c as char).collect()
}

fn unit_for(kind: i32, raw: &str) -> String {
    match kind {
        1 => "°C".into(),
        _ => raw.to_string(),
    }
}

/// Parse one output block. Returns (label, value, unit) for a valid reading.
pub fn parse_reading(kind: i32, out: &[u8]) -> Option<(String, f64, String)> {
    if i32::from_le_bytes(out.get(0..4)?.try_into().ok()?) != 1 {
        return None;
    }
    let value = f64::from_le_bytes(out.get(OFF_VALUE..OFF_VALUE + 8)?.try_into().ok()?);
    let unit = text(out.get(OFF_UNIT..OFF_NAME)?);
    let mut label = text(out.get(OFF_LABEL..OUT_SIZE)?);
    if label.is_empty() {
        label = text(out.get(OFF_NAME..OFF_LABEL)?);
    }
    if label.is_empty() || !value.is_finite() {
        return None;
    }
    Some((label, value, unit_for(kind, &unit)))
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::Mutex;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};

    type InitFn = unsafe extern "C" fn(u32) -> u8;
    type DeinitFn = unsafe extern "C" fn() -> i32;
    type CountFn = unsafe extern "C" fn() -> i32;
    type NameFn = unsafe extern "C" fn(u32, *mut u8, i32);
    type UpdateFn = unsafe extern "C" fn(i32);
    type ReadingFn = unsafe extern "C" fn(i32, u32, i32, *mut u8) -> i32;

    struct Api {
        count: CountFn,
        name: NameFn,
        update: UpdateFn,
        reading: ReadingFn,
    }

    enum State {
        Untried,
        Failed,
        Ready(Api),
    }

    static STATE: Mutex<State> = Mutex::new(State::Untried);

    fn dll_path() -> Option<std::path::PathBuf> {
        let mut roots: Vec<std::path::PathBuf> = Vec::new();
        if let Some(p) = std::env::var_os("TTLCD_BYMONITOR") {
            roots.push(p.into());
        }
        for v in ["ProgramFiles", "ProgramW6432"] {
            if let Some(p) = std::env::var_os(v) {
                roots.push(std::path::PathBuf::from(p).join("TT LCD Screen").join("lib").join("BYMonitor64.dll"));
            }
        }
        roots.push("C:\\Program Files\\TT LCD Screen\\lib\\BYMonitor64.dll".into());
        roots.into_iter().find(|p| p.is_file())
    }

    unsafe fn load() -> Option<Api> {
        let path = dll_path()?;
        let w: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
        let h = LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
        if h.is_null() {
            return None;
        }
        let sym = |o: u16| GetProcAddress(h, o as usize as *const u8);
        let (Some(init), Some(deinit), Some(count), Some(name), Some(update), Some(reading)) = (sym(ORD_INIT), sym(ORD_DEINIT), sym(ORD_SENSOR_COUNT), sym(ORD_SENSOR_NAME), sym(ORD_READ_SENSOR), sym(ORD_SENSOR_VALUE)) else { return None };
        let init: InitFn = std::mem::transmute(init);
        let deinit: DeinitFn = std::mem::transmute(deinit);
        deinit();
        // 0 means success
        if init(INIT_FLAGS) != 0 {
            return None;
        }
        Some(Api { count: std::mem::transmute(count), name: std::mem::transmute(name), update: std::mem::transmute(update), reading: std::mem::transmute(reading) })
    }

    pub fn read(s: &mut Snapshot) -> bool {
        let mut st = STATE.lock().unwrap();
        if let State::Untried = *st {
            *st = match unsafe { load() } {
                Some(a) => State::Ready(a),
                None => State::Failed,
            };
        }
        let State::Ready(api) = &*st else { return false };
        let n = unsafe { (api.count)() }.clamp(0, MAX_SENSORS);
        let mut seen = std::collections::HashSet::new();
        let mut any = false;
        for si in 0..n {
            unsafe { (api.update)(si) };
            let mut nb = vec![0u8; 1024];
            unsafe { (api.name)(si as u32, nb.as_mut_ptr(), 512) };
            let sensor = text(&nb);
            for (kind, slots) in SLOTS {
                for ri in 0..slots {
                    let mut out = vec![0u8; OUT_SIZE];
                    if unsafe { (api.reading)(kind, si as u32, ri, out.as_mut_ptr()) } == 0 {
                        continue;
                    }
                    let Some((label, value, unit)) = parse_reading(kind, &out) else { continue };
                    let mut id = format!("bymon.{}.{}", slug(&sensor), slug(&label));
                    let mut k = 2;
                    while !seen.insert(id.clone()) {
                        id = format!("bymon.{}.{}_{k}", slug(&sensor), slug(&label));
                        k += 1;
                    }
                    s.put(id, label, &format!("TT {sensor}"), value, &unit);
                    any = true;
                }
            }
        }
        any
    }
}

#[cfg(windows)]
pub use imp::read;

#[cfg(not(windows))]
pub fn read(_: &mut Snapshot) -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_reading_block() {
        let mut out = vec![0u8; super::OUT_SIZE];
        out[0..4].copy_from_slice(&1i32.to_le_bytes());
        out[8..16].copy_from_slice(&52.25f64.to_le_bytes());
        out[0x10] = b'C';
        out[0x148..0x148 + 15].copy_from_slice(b"CPU (Tctl/Tdie)");
        let (label, value, unit) = super::parse_reading(1, &out).expect("reading");
        assert_eq!((label.as_str(), value, unit.as_str()), ("CPU (Tctl/Tdie)", 52.25, "°C"));
        out[0..4].copy_from_slice(&0i32.to_le_bytes());
        assert!(super::parse_reading(1, &out).is_none());
    }

    #[test]
    fn reads_utf16_label() {
        let w: Vec<u8> = "Tctl".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(super::text(&w), "Tctl");
    }
}
