//! "Face videos" window: set each MineCube face's boot and standby video, and restart faces.
//!
//! Videos come from a file or from the 720x720 videos TT's own app installs. TT's four-part
//! sets (one video per face, named ..._Left/_Mid/_Right/_Top or left/center/right/top) can be
//! sent to all faces at once, each face getting its own part.
//!
//! A face is paused (its connection closed) while a file goes to it, because nothing else may
//! write to a face during a transfer, then reconnected.

use crate::device::{Cmd, DeviceHandle};
use crate::faces::{face_name, Face};
use crate::i18n::{t, tf};
use crate::logo::{self, Slot};
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
pub struct FaceVideos {
    pub open: bool,
    busy: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
    library: Option<Library>,
    /// Faces left paused (label, handle) after a standby upload or sync, so their standby video
    /// stays on screen.
    paused: Arc<Mutex<Vec<(String, DeviceHandle)>>>,
}

#[derive(Clone, Copy)]
enum Action {
    Upload(Slot),
    Restart,
    Sync,
}

/// TT's installed 720x720 videos: every file, and the complete four-face sets among them.
#[derive(Default)]
struct Library {
    files: Vec<PathBuf>,
    sets: Vec<(String, [PathBuf; 4])>,
}

/// One face's part of a job: which face, and which file goes to it (none for a restart).
struct Task {
    label: String,
    dev: DeviceHandle,
    file: Option<PathBuf>,
}

/// Folder holding the videos TT's app installs for these faces.
fn tt_video_dir() -> Option<PathBuf> {
    let base = std::env::var_os("ProgramFiles")?;
    let d = Path::new(&base).join("TT LCD Screen").join("resources").join("static").join("default").join("720X720");
    d.is_dir().then_some(d)
}

/// Face label a TT set file belongs to, from the end of its name.
fn set_part(stem: &str) -> Option<(String, usize)> {
    let lower = stem.to_ascii_lowercase();
    let (prefix, tail) = match lower.rfind('_') {
        Some(i) => (&stem[..i], &lower[i + 1..]),
        None => ("", lower.as_str()),
    };
    let idx = match tail {
        "mid" | "center" => 0,
        "right" => 1,
        "top" => 2,
        "left" => 3,
        _ => return None,
    };
    Some((prefix.to_string(), idx))
}

fn load_library() -> Library {
    let Some(dir) = tt_video_dir() else { return Library::default() };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp4"))).collect())
        .unwrap_or_default();
    files.sort();
    let mut groups: std::collections::BTreeMap<String, [Option<PathBuf>; 4]> = Default::default();
    for f in &files {
        let stem = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if let Some((prefix, idx)) = set_part(&stem) {
            groups.entry(prefix).or_default()[idx] = Some(f.clone());
        }
    }
    let sets = groups
        .into_iter()
        .filter_map(|(name, parts)| {
            let [a, b, c, d] = parts;
            let name = if name.is_empty() { t("Positions (left, center, right, top)").to_string() } else { name };
            Some((name, [a?, b?, c?, d?]))
        })
        .collect();
    Library { files, sets }
}

fn file_label(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

impl FaceVideos {
    /// Labels of the faces paused to show their standby video.
    pub fn paused_labels(&self) -> Vec<String> {
        self.paused.lock().unwrap().iter().map(|(l, _)| l.clone()).collect()
    }

    /// Show the window when open. `faces` are the running faces; only labelled ones are listed.
    pub fn ui(&mut self, ctx: &egui::Context, faces: &[Face]) {
        if !self.open {
            return;
        }
        let library = self.library.get_or_insert_with(load_library);
        let targets: Vec<(String, DeviceHandle)> =
            faces.iter().filter(|f| !f.label.is_empty()).map(|f| (f.label.clone(), f.dev.clone())).collect();
        let mut open = self.open;
        let paused = !self.paused.lock().unwrap().is_empty();
        let working = self.busy.load(Ordering::Relaxed);
        let busy = working || paused;
        let mut start: Option<(Action, Vec<Task>)> = None;
        let mut resume = false;
        egui::Window::new(t("Face videos")).open(&mut open).resizable(false).default_width(640.0).show(ctx, |ui| {
            ui.label(t("Boot plays once at power-on. Standby plays whenever nothing is streaming to the face: after the boot video, when this app or another one stops, and while the computer sleeps."));
            ui.label(RichText::new(t("Accepted: MP4, H.264 Main or High, 720x720 or 1920x1920, 30 fps or lower, AAC or no audio.")).weak());
            if library.files.is_empty() {
                ui.label(RichText::new(t("TT's own videos were not found, so only files can be chosen.")).weak());
            }
            ui.add_space(6.0);
            let all = targets.len() > 1;
            egui::Grid::new("face_videos").num_columns(4).spacing([10.0, 6.0]).show(ui, |ui| {
                let mut rows: Vec<(String, Vec<(String, DeviceHandle)>)> =
                    targets.iter().map(|(l, d)| (face_name(l), vec![(l.clone(), d.clone())])).collect();
                if all {
                    rows.push((t("All faces").to_string(), targets.clone()));
                }
                for (row, (name, set)) in rows.into_iter().enumerate() {
                    let is_all = all && row == targets.len();
                    ui.label(RichText::new(name).strong());
                    for (slot, title) in [(Slot::Boot, t("Boot video")), (Slot::Standby, t("Standby video"))] {
                        ui.add_enabled_ui(!working, |ui| {
                            ui.menu_button(title, |ui| {
                                let same = |file: PathBuf| -> Vec<Task> {
                                    set.iter().map(|(l, d)| Task { label: l.clone(), dev: d.clone(), file: Some(file.clone()) }).collect()
                                };
                                if ui.button(t("From a file...")).clicked() {
                                    ui.close_menu();
                                    if let Some(p) = rfd::FileDialog::new().add_filter(t("MP4 video"), &["mp4"]).pick_file() {
                                        start = Some((Action::Upload(slot), same(p)));
                                    }
                                }
                                if is_all && !library.sets.is_empty() {
                                    ui.menu_button(t("TT four-face sets"), |ui| {
                                        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                            for (set_name, parts) in &library.sets {
                                                if ui.button(set_name).clicked() {
                                                    ui.close_menu();
                                                    let tasks = set
                                                        .iter()
                                                        .filter_map(|(l, d)| {
                                                            let i = ["USB1", "USB2", "USB3", "USB4"].iter().position(|x| x == l)?;
                                                            Some(Task { label: l.clone(), dev: d.clone(), file: Some(parts[i].clone()) })
                                                        })
                                                        .collect();
                                                    start = Some((Action::Upload(slot), tasks));
                                                }
                                            }
                                        });
                                    });
                                }
                                if !library.files.is_empty() {
                                    ui.menu_button(t("TT videos"), |ui| {
                                        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                            for f in &library.files {
                                                if ui.button(file_label(f)).clicked() {
                                                    ui.close_menu();
                                                    start = Some((Action::Upload(slot), same(f.clone())));
                                                }
                                            }
                                        });
                                    });
                                }
                            });
                        });
                    }
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.horizontal(|ui| {
                            let tasks = || set.iter().map(|(l, d)| Task { label: l.clone(), dev: d.clone(), file: None }).collect::<Vec<_>>();
                            if ui.button(t("Restart")).clicked() {
                                start = Some((Action::Restart, tasks()));
                            }
                            if is_all && ui.button(t("Sync standby")).on_hover_text(t("Restart the standby video on every face at the same moment and keep the faces paused so it stays on screen.")).clicked() {
                                start = Some((Action::Sync, tasks()));
                            }
                        });
                    });
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            if paused && !working {
                ui.horizontal(|ui| {
                    ui.label(t("The faces are paused and show their standby video."));
                    if ui.button(t("Resume streaming")).clicked() {
                        resume = true;
                    }
                });
            } else if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(t("Working; a face is paused while its file goes to it."));
                });
            }
            let lines = self.log.lock().unwrap().clone();
            egui::ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                for l in lines {
                    let color = if l.contains("failed") || l.contains("refused") { Color32::from_rgb(230, 110, 90) } else { Color32::GRAY };
                    ui.label(RichText::new(l).color(color).monospace());
                }
            });
        });
        self.open = open;
        if resume {
            for (_, dev) in self.paused.lock().unwrap().drain(..) {
                dev.send(Cmd::Unhold);
            }
        }
        if let Some((action, tasks)) = start {
            self.run(ctx, action, tasks);
        }
    }

    fn run(&mut self, ctx: &egui::Context, action: Action, tasks: Vec<Task>) {
        let log = self.log.clone();
        // a face's "back online" line replaces its "restarting" line
        let say = move |m: &str| {
            let mut l = log.lock().unwrap();
            if m.contains(": back online after") || m.contains(": failed: did not come back") {
                let face = m.split(':').next().unwrap_or("");
                if let Some(last) = l.iter().rposition(|x| x.starts_with(face) && x.ends_with(": restarting")) {
                    l[last] = m.to_string();
                    return;
                }
            }
            l.push(m.to_string());
        };
        self.log.lock().unwrap().clear();
        // read and check every file before touching any face
        let mut jobs = Vec::new();
        for task in tasks {
            let data = match &task.file {
                None => None,
                Some(p) => match std::fs::read(p) {
                    Ok(d) => {
                        let problems = crate::mp4spec::check(&d);
                        if !problems.is_empty() {
                            say(&tf("refused: {} does not match the face format: {}", &[&file_label(p), &problems.join("; ")]));
                            return;
                        }
                        Some(d)
                    }
                    Err(e) => {
                        say(&format!("refused: {}: {e}", p.display()));
                        return;
                    }
                },
            };
            jobs.push((task, data));
        }
        if let Some(app) = logo::streaming_app_running() {
            say(&format!("refused: {app} is running and streams to the faces; exit it from the tray first"));
            return;
        }
        self.busy.store(true, Ordering::Relaxed);
        let busy = self.busy.clone();
        let ctx = ctx.clone();
        let paused = self.paused.clone();
        std::thread::spawn(move || {
            if let Action::Restart | Action::Sync = action {
                // restarts and syncs: pause every face, then act on all of them together
                let mut held = Vec::new();
                for (task, _) in &jobs {
                    let (tx, rx) = mpsc::channel();
                    task.dev.send(Cmd::Hold(tx));
                    if rx.recv_timeout(Duration::from_secs(10)).is_ok() {
                        held.push(task);
                    } else {
                        say(&format!("{}: failed: the face did not pause", face_name(&task.label)));
                    }
                }
                let labels: Vec<&str> = held.iter().map(|t| t.label.as_str()).collect();
                let report = |label: &str, m: &str| say(&format!("{}: {m}", face_name(label)));
                if let Action::Sync = action {
                    logo::sync(&labels, false, &report);
                    paused.lock().unwrap().extend(held.iter().map(|t| (t.label.clone(), t.dev.clone())));
                } else {
                    logo::reboot(&labels, false, &report);
                    for task in held {
                        task.dev.send(Cmd::Unhold);
                    }
                }
                busy.store(false, Ordering::Relaxed);
                ctx.request_repaint();
                return;
            }
            let was_paused: Vec<String> = paused.lock().unwrap().iter().map(|(l, _)| l.clone()).collect();
            let keep_paused = |task: &Task| was_paused.contains(&task.label);
            let mut shown = Vec::new();
            let mut booted = Vec::new();
            for (task, data) in &jobs {
                let name = face_name(&task.label);
                let (tx, rx) = mpsc::channel();
                task.dev.send(Cmd::Hold(tx));
                if rx.recv_timeout(Duration::from_secs(10)).is_err() {
                    say(&format!("{name}: failed: the face did not pause"));
                    continue;
                }
                if let Some(p) = &task.file {
                    say(&format!("{name}: {}", file_label(p)));
                }
                let mut stored = false;
                if let (Action::Upload(slot), Some(d)) = (action, data) {
                    match logo::upload(&task.label, slot, d, false, &|m| say(&format!("{name}: {m}"))) {
                        Ok(()) => stored = true,
                        Err(e) => say(&format!("{name}: failed: {e}")),
                    }
                }
                match action {
                    // stay paused so the new standby video shows
                    Action::Upload(Slot::Standby) if stored => shown.push(task),
                    // restarted below so the new boot video plays once
                    Action::Upload(Slot::Boot) if stored => booted.push(task),
                    _ if keep_paused(task) => {}
                    _ => task.dev.send(Cmd::Unhold),
                }
                ctx.request_repaint();
            }
            let report = |label: &str, m: &str| say(&format!("{}: {m}", face_name(label)));
            if !shown.is_empty() {
                let labels: Vec<&str> = shown.iter().map(|t| t.label.as_str()).collect();
                logo::sync(&labels, false, &report);
                let mut p = paused.lock().unwrap();
                for task in &shown {
                    if !p.iter().any(|(l, _)| l == &task.label) {
                        p.push((task.label.clone(), task.dev.clone()));
                    }
                }
            }
            if !booted.is_empty() {
                let labels: Vec<&str> = booted.iter().map(|t| t.label.as_str()).collect();
                logo::reboot(&labels, false, &report);
                // back to what each face was doing: paused faces show standby, the rest stream again
                for task in &booted {
                    if !keep_paused(task) {
                        task.dev.send(Cmd::Unhold);
                    }
                }
            }
            busy.store(false, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn maps_tt_set_names_to_faces() {
        use super::set_part;
        assert_eq!(set_part("Cube_Mid"), Some(("Cube".into(), 0)));
        assert_eq!(set_part("Pixel Game_Right"), Some(("Pixel Game".into(), 1)));
        assert_eq!(set_part("Boot_TOP"), Some(("Boot".into(), 2)));
        assert_eq!(set_part("left"), Some(("".into(), 3)));
        assert_eq!(set_part("center"), Some(("".into(), 0)));
        assert_eq!(set_part("Minimalist"), None);
        assert_eq!(set_part("VaporPunk_720x720"), None);
    }
}
