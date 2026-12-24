//! Settings and theme library on disk:
//!   <config>/ttlcd/settings.json
//!   <config>/ttlcd/themes/<id>/theme.json  (+ imported media files)

use crate::theme::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub active_theme: String,
    pub brightness: u8,
    pub rotation: u16,
    pub jpeg_quality: u8,
    pub ffmpeg: String,
    /// LibreHardwareMonitor web server, e.g. "http://127.0.0.1:8085" (empty = off)
    pub lhm_url: String,
    pub sensor_interval_ms: u64,
    pub keep_running_on_close: bool,
    pub output_enabled: bool,
    pub pid: String,
    pub locale: String,
    pub snap_grid: f32,
    pub cpu_sensor_asked: bool,
    /// UI language: "en" (default) or "pt"
    pub language: String,
    /// minimizing the editor hides it to the tray icon
    pub minimize_to_tray: bool,
    /// MineCube face label ("USB1".."USB4") -> theme id shown on that face
    pub face_themes: std::collections::BTreeMap<String, String>,
    /// the top bar leaves out the panel's serial number and firmware version
    pub hide_device_id: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            active_theme: String::new(),
            brightness: 100,
            rotation: 0,
            jpeg_quality: 88,
            ffmpeg: String::new(),
            lhm_url: String::new(),
            sensor_interval_ms: 1000,
            keep_running_on_close: false,
            output_enabled: true,
            pid: String::new(),
            locale: String::new(),
            snap_grid: 10.0,
            cpu_sensor_asked: false,
            language: "en".into(),
            minimize_to_tray: true,
            face_themes: Default::default(),
            hide_device_id: false,
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(d) = std::env::var("TTLCD_HOME") {
        return d.into();
    }
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("ttlcd")
}
pub fn themes_dir() -> PathBuf {
    config_dir().join("themes")
}

impl Settings {
    pub fn load() -> Self {
        fs::read_to_string(config_dir().join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    pub fn save(&self) -> std::io::Result<()> {
        fs::create_dir_all(config_dir())?;
        atomic_write(&config_dir().join("settings.json"), serde_json::to_string_pretty(self)?.as_bytes())
    }
    /// Date locale: explicit setting, or derived from the UI language.
    pub fn locale_code(&self) -> &str {
        if !self.locale.is_empty() {
            return &self.locale;
        }
        if self.language.starts_with("pt") { "pt_BR" } else { "en_US" }
    }
    /// Theme id for a face; an empty label (single-panel coolers) uses the active theme.
    pub fn theme_for(&self, label: &str) -> String {
        self.face_themes.get(label).cloned().unwrap_or_else(|| self.active_theme.clone())
    }
    pub fn locale(&self) -> chrono::Locale {
        chrono::Locale::try_from(self.locale_code()).unwrap_or(chrono::Locale::en_US)
    }
}

fn atomic_write(p: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = p.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::rename(&tmp, p)
}

pub fn slug(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() { "theme".into() } else { s }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct ThemeEntry {
    pub id: String,
    pub name: String,
    pub dir: PathBuf,
}

pub fn list_themes() -> Vec<ThemeEntry> {
    let mut v = vec![];
    if let Ok(rd) = fs::read_dir(themes_dir()) {
        for e in rd.flatten() {
            let dir = e.path();
            if let Ok(s) = fs::read_to_string(dir.join("theme.json")) {
                let name = serde_json::from_str::<Theme>(&s).map(|t| t.name).unwrap_or_else(|_| e.file_name().to_string_lossy().to_string());
                v.push(ThemeEntry { id: e.file_name().to_string_lossy().to_string(), name, dir });
            }
        }
    }
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    v
}

pub fn load_theme(id: &str) -> Option<(Theme, PathBuf)> {
    let dir = themes_dir().join(id);
    let s = fs::read_to_string(dir.join("theme.json")).ok()?;
    let t: Theme = serde_json::from_str(&s).ok()?;
    Some((t, dir))
}

pub fn save_theme(dir: &Path, t: &Theme) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    atomic_write(&dir.join("theme.json"), serde_json::to_string_pretty(t)?.as_bytes())
}

/// Create a new theme folder with a unique id; returns the id.
pub fn create_theme(t: &Theme) -> std::io::Result<String> {
    let base = slug(&t.name);
    let mut id = base.clone();
    let mut i = 2;
    while themes_dir().join(&id).exists() {
        id = format!("{base}-{i}");
        i += 1;
    }
    save_theme(&themes_dir().join(&id), t)?;
    Ok(id)
}

pub fn duplicate_theme(id: &str, new_name: &str) -> std::io::Result<String> {
    let (mut t, dir) = load_theme(id).ok_or_else(|| std::io::Error::other(crate::i18n::t("theme not found")))?;
    t.name = new_name.to_string();
    let nid = create_theme(&t)?;
    copy_media(&dir, &themes_dir().join(&nid))?;
    Ok(nid)
}

fn copy_media(from: &Path, to: &Path) -> std::io::Result<()> {
    for e in fs::read_dir(from)?.flatten() {
        let p = e.path();
        if p.is_file() && p.file_name().map_or(false, |n| n != "theme.json") {
            fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(())
}

pub fn delete_theme(id: &str) -> std::io::Result<()> {
    fs::remove_dir_all(themes_dir().join(id))
}

/// Copy a media file into the theme folder ("upload"); returns the relative name stored in the theme.
pub fn import_media(theme_dir: &Path, src: &Path) -> std::io::Result<String> {
    fs::create_dir_all(theme_dir)?;
    let stem = src.file_stem().map(|s| slug(&s.to_string_lossy())).unwrap_or_else(|| "media".into());
    let ext = src.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut name = format!("{stem}.{ext}");
    let mut i = 2;
    while theme_dir.join(&name).exists() {
        if fs::metadata(theme_dir.join(&name)).map(|m| m.len()).ok() == fs::metadata(src).map(|m| m.len()).ok() {
            return Ok(name); // same file already imported
        }
        name = format!("{stem}-{i}.{ext}");
        i += 1;
    }
    fs::copy(src, theme_dir.join(&name))?;
    Ok(name)
}

/// Export = copy the theme folder to `dest/<id>`.
pub fn export_theme(id: &str, dest: &Path) -> std::io::Result<PathBuf> {
    let src = themes_dir().join(id);
    let out = dest.join(id);
    fs::create_dir_all(&out)?;
    copy_media(&src, &out)?;
    fs::copy(src.join("theme.json"), out.join("theme.json"))?;
    Ok(out)
}

/// Import a theme folder (containing theme.json) or a theme.json file.
pub fn import_theme(path: &Path) -> std::io::Result<String> {
    let (json, dir) = if path.is_dir() { (path.join("theme.json"), path.to_path_buf()) } else { (path.to_path_buf(), path.parent().unwrap_or(Path::new(".")).to_path_buf()) };
    let t: Theme = serde_json::from_str(&fs::read_to_string(&json)?).map_err(std::io::Error::other)?;
    let id = create_theme(&t)?;
    let dst = themes_dir().join(&id);
    for m in t.media_paths() {
        let p = PathBuf::from(&m);
        if p.is_relative() && dir.join(&p).is_file() {
            fs::copy(dir.join(&p), dst.join(&p))?;
        }
    }
    Ok(id)
}

/// Install the built-in presets on first run.
pub fn ensure_presets() {
    if !list_themes().is_empty() {
        return;
    }
    for t in crate::presets::all(crate::i18n::is_pt()) {
        let _ = create_theme(&t);
    }
}
