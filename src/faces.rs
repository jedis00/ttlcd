//! One device thread + one render engine per screen. A MineCube has four faces, each its own
//! HID device; single-panel coolers get one entry with an empty label.

use crate::device::{self, DeviceHandle};
use crate::engine::Engine;
use crate::sensors::SensorHub;
use crate::store::{self, Settings};
use crate::theme::Theme;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct Face {
    /// "USB1".."USB4" on a MineCube, empty on single-panel coolers
    pub label: String,
    pub dev: DeviceHandle,
    pub engine: Arc<Engine>,
}

impl Face {
    pub fn name(&self) -> String {
        face_name(&self.label)
    }
}

/// Label of the editor's "All" tab, which edits the theme shown on every face.
pub const ALL: &str = "ALL";

/// Side of the cube a face sits on, for display.
pub fn face_name(label: &str) -> String {
    match label {
        ALL => "All".into(),
        "USB1" => "Front".into(),
        "USB2" => "Right".into(),
        "USB3" => "Top".into(),
        "USB4" => "Left".into(),
        "" => "LCD".into(),
        l => l.into(),
    }
}

/// Splits "<base> (Front)" or "<base> (Front 2)" into the base name and the tab label.
pub fn split_tab(name: &str) -> Option<(&str, &'static str)> {
    let inner = name.strip_suffix(')')?;
    let at = inner.rfind(" (")?;
    let (base, tag) = (&inner[..at], &inner[at + 2..]);
    let word = tag.split(' ').next()?;
    let rest = &tag[word.len()..];
    if !(rest.is_empty() || rest.trim_start().parse::<u32>().is_ok()) {
        return None;
    }
    ["USB1", "USB2", "USB3", "USB4", ALL].into_iter().find(|l| face_name(l) == word).map(|l| (base, l))
}

/// Theme name without a trailing tab suffix such as " (Front)".
pub fn base_name(name: &str) -> &str {
    split_tab(name).map_or(name, |(b, _)| b)
}

/// "<base> (Front)", or "<base> (Front 2)", "(Front 3)"... when that name is taken.
pub fn unique_name(base: &str, label: &str) -> String {
    let names: Vec<String> = store::list_themes().into_iter().map(|e| e.name).collect();
    let face = face_name(label);
    let first = format!("{base} ({face})");
    if !names.contains(&first) {
        return first;
    }
    (2..).map(|n| format!("{base} ({face} {n})")).find(|n| !names.contains(n)).unwrap_or(first)
}

/// Deletes tab copies no face shows whose name and content equal another theme's.
pub fn drop_identical_copies(used: &[String]) {
    let all: Vec<(store::ThemeEntry, Theme)> = store::list_themes().into_iter().filter_map(|e| store::load_theme(&e.id).map(|(t, _)| (e, t))).collect();
    let mut gone: Vec<String> = vec![];
    for (i, (e, t)) in all.iter().enumerate() {
        if split_tab(&e.name).is_none() || used.contains(&e.id) {
            continue;
        }
        let twin = all.iter().enumerate().any(|(j, (o, ot))| j != i && !gone.contains(&o.id) && o.name == e.name && ot == t);
        if twin && store::delete_theme(&e.id).is_ok() {
            gone.push(e.id.clone());
        }
    }
}

/// Theme by id, else the first installed theme, else a newly created default theme.
pub fn load_or_default(id: &str) -> (Theme, PathBuf, String) {
    if let Some((t, d)) = store::load_theme(id) {
        return (t, d, id.to_string());
    }
    if let Some(e) = store::list_themes().first() {
        if let Some((t, d)) = store::load_theme(&e.id) {
            return (t, d, e.id.clone());
        }
    }
    let t = crate::presets::dashboard(crate::i18n::is_pt());
    let id = store::create_theme(&t).unwrap_or_default();
    (t, store::themes_dir().join(&id), id)
}

/// Starts every screen found. `theme` overrides the per-face theme choice for all faces.
pub fn start(s: &Settings, hub: &Arc<SensorHub>, debug: bool, theme: Option<&str>, labels: Vec<String>) -> Vec<Face> {
    let mut labels = labels;
    if labels.is_empty() {
        labels.push(String::new());
    }
    labels
        .into_iter()
        .map(|label| {
            let mut cfg = crate::device_config(s, debug);
            if !label.is_empty() {
                cfg.product = Some(label.clone());
                cfg.pid = Some(device::MINECUBE_PID);
            }
            let dev = DeviceHandle::spawn(cfg);
            let id = theme.map(str::to_string).unwrap_or_else(|| s.theme_for(&label));
            let (t, dir, _) = load_or_default(&id);
            let engine = Engine::start(t, dir, hub.clone(), Some(dev.clone()), s.jpeg_quality, crate::ffmpeg_of(s), s.locale());
            Face { label, dev, engine }
        })
        .collect()
}

/// Stops every face in parallel, each bounded by `max`.
pub fn shutdown_all(faces: &[Face], max: Duration) {
    std::thread::scope(|sc| {
        for f in faces {
            sc.spawn(move || {
                f.engine.stop();
                f.dev.shutdown_timeout(max);
            });
        }
    });
}

/// Hands every face over without leaving real-time mode, in parallel.
pub fn release_all(faces: &[Face], max: Duration) {
    std::thread::scope(|sc| {
        for f in faces {
            sc.spawn(move || {
                f.engine.stop();
                f.dev.release(max);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_suffixes() {
        assert_eq!(split_tab("Clock (Front)"), Some(("Clock", "USB1")));
        assert_eq!(split_tab("Clock (Left 3)"), Some(("Clock", "USB4")));
        assert_eq!(split_tab("My (big) theme (All)"), Some(("My (big) theme", ALL)));
        assert_eq!(split_tab("Clock (copy)"), None);
        assert_eq!(split_tab("Clock (Front x)"), None);
        assert_eq!(split_tab("Clock"), None);
        assert_eq!(base_name("Minimal (Top 2)"), "Minimal");
        assert_eq!(base_name("Minimal"), "Minimal");
    }
}
