//! Editor GUI (egui/eframe, OpenGL).

mod cube;
mod facevideo;
mod canvas;
mod props;
mod ui_util;

use crate::device::{Cmd, DeviceHandle, State};
use crate::engine::Engine;
use crate::faces::{self, Face};
use crate::sensors::SensorHub;
use crate::store::{self, Settings, ThemeEntry};
use crate::theme::*;
use crate::i18n::{t, tf};
use crate::{autostart, i18n, ipc};
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, RichText, TextureHandle};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type IpcRx = Receiver<(ipc::Msg, Sender<String>)>;

/// egui context for waking the UI from the tray thread.
static UI_CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();
static TRAY_EVENTS: Mutex<Vec<crate::tray::TrayEvent>> = Mutex::new(Vec::new());

pub fn run(settings: Settings, debug: bool) {
    // single instance: focus an existing editor, or take the panel over from a background instance
    match ipc::send("show").as_deref() {
        Some("ok") => return,
        Some(_) => ipc::take_over(),
        None => {}
    }
    let gui_flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let rx = ipc::listen(gui_flag.clone());
    let hub = SensorHub::start(crate::sensor_config(&settings));
    crate::ensure_cpu_sensor(hub.clone());
    let labels = crate::device::face_labels();
    if !labels.is_empty() {
        let used: Vec<String> = labels.iter().map(|l| settings.theme_for(l)).collect();
        faces::drop_identical_copies(&used);
    }
    let faces = Arc::new(faces::start(&settings, &hub, debug, None, labels));
    for f in faces.iter() {
        f.engine.output_enabled.store(settings.output_enabled, Ordering::Relaxed);
    }
    let (theme, dir, id) = faces::load_or_default(&settings.theme_for(&faces[0].label));

    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_app_id("ttlcd").with_title("TT LCD — ttlcd").with_inner_size([1360.0, 860.0]).with_min_inner_size([980.0, 640.0]).with_icon(Arc::new(icon())),
        ..Default::default()
    };
    let keep = Arc::new(std::sync::atomic::AtomicBool::new(settings.keep_running_on_close));
    let keep2 = keep.clone();
    let f2 = faces.clone();
    let rx = Arc::new(Mutex::new(rx));
    let rx2 = rx.clone();
    // tray icon: events are queued and the UI is woken up to handle them
    let tray_ok = crate::tray::start(|e| {
        if e == crate::tray::TrayEvent::Open {
            crate::tray::show_main_window();
        }
        TRAY_EVENTS.lock().unwrap().push(e);
        if let Some(c) = UI_CTX.get() {
            c.request_repaint();
        }
    });
    let r = eframe::run_native(
        "ttlcd",
        opts,
        Box::new(move |cc| {
            let _ = UI_CTX.set(cc.egui_ctx.clone());
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let mut app = App::new(settings, hub, f2, theme, dir, id, rx2, keep2);
            app.tray_ok = tray_ok;
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = r {
        say_err!("GUI error: {e}");
    }
    gui_flag.store(false, Ordering::Relaxed);
    drop(rx);
    // the background process (if any) shows its own tray icon
    crate::tray::remove();
    // The native window is only destroyed when this process ends (eframe keeps it alive after
    // run_native returns), so never keep working here: an un-pumped window is reported by
    // Windows as "not responding". Hand the panel over to a lightweight headless process instead.
    if keep.load(Ordering::Relaxed) {
        faces::release_all(&faces, Duration::from_millis(300));
        crate::no_fd_leaks();
        let spawned = crate::self_exe().and_then(|exe| {
            let mut c = std::process::Command::new(exe);
            c.args(["--headless", "--after-gui"]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
            }
            c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()
        });
        if let Err(e) = spawned {
            say_err!("could not continue in the background: {e}");
            faces::shutdown_all(&faces, Duration::from_millis(1500));
        }
    } else {
        faces::shutdown_all(&faces, Duration::from_millis(1500));
    }
    // exit right away (also tears down the window)
    std::process::exit(0);
}

pub fn icon() -> egui::IconData {
    icon_sized(64)
}

/// Gives this thread's visible top-level windows the icon built into the exe, large (taskbar,
/// Alt+Tab) and small (title bar). The window toolkit only sets the small one. True once a
/// window got it.
#[cfg(windows)]
fn set_window_icons() -> bool {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        let module = GetModuleHandleW(std::ptr::null());
        let id = 1usize as *const u16;
        for (kind, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
            let size = GetSystemMetrics(metric);
            let icon = LoadImageW(module, id, IMAGE_ICON, size, size, LR_DEFAULTCOLOR);
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize);
                *(found as *mut bool) = true;
            }
        }
        1
    }
    let mut found = false;
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each), &mut found as *mut bool as LPARAM) };
    found
}

#[cfg(not(windows))]
fn set_window_icons() -> bool {
    true
}

/// The app icon drawn at `n` x `n` pixels (the design is laid out on a 64-pixel grid).
pub fn icon_sized(n: usize) -> egui::IconData {
    let k = n as f32 / 64.0;
    let mut rgba = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = ((x as f32 + 0.5) / k - 32.0, (y as f32 + 0.5) / k - 32.0);
            let d = (dx * dx + dy * dy).sqrt();
            let i = (y * n + x) * 4;
            let ang = dy.atan2(dx).to_degrees();
            let ring = (20.0..29.0).contains(&d) && !(45.0..135.0).contains(&ang);
            let dot = d < 9.0;
            if ring || dot {
                let t = x as f32 / n as f32;
                rgba[i..i + 4].copy_from_slice(&[(41.0 + 120.0 * t) as u8, (211.0 - 100.0 * t) as u8, 255, 255]);
            } else if d < 31.0 {
                rgba[i..i + 4].copy_from_slice(&[12, 16, 28, 255]);
            }
        }
    }
    egui::IconData { rgba, width: n as u32, height: n as u32 }
}

enum Modal {
    None,
    Rename(String),
    Delete,
    NewTheme(String),
}

struct App {
    s: Settings,
    saved_settings: Settings,
    hub: Arc<SensorHub>,
    faces: Arc<Vec<Face>>,
    /// index of the face being edited (`faces.len()` = the "All" tab); `dev` and `engine`
    /// belong to it, or to the first face on the "All" tab
    cur: usize,
    dev: DeviceHandle,
    engine: Arc<Engine>,
    themes: Vec<ThemeEntry>,
    theme_id: String,
    theme: Theme,
    dir: PathBuf,
    committed: Theme,
    saved: Theme,
    last_change: Instant,
    undo: Vec<Theme>,
    redo: Vec<Theme>,
    sel: Vec<u64>,
    clip: Vec<Widget>,
    canvas: canvas::Canvas,
    tex: Option<TextureHandle>,
    tex_seq: u64,
    fonts: Vec<ui_util::FontEntry>,
    filter: String,
    font_filter: String,
    toast: Option<(String, Instant)>,
    pending_toast: Option<String>,
    show_settings: bool,
    show_help: bool,
    show_cpu_help: bool,
    started: Instant,
    modal: Modal,
    rename_layer: Option<(u64, String)>,
    ipc: Arc<Mutex<Option<IpcRx>>>,
    keep: Arc<std::sync::atomic::AtomicBool>,
    autostart: bool,
    suspended: bool,
    tray_ok: bool,
    /// Frames left in which to hand the window its large (taskbar) icon.
    icon_tries: u32,
    /// When a MineCube face was last seen connected.
    cube_seen: Option<Instant>,
    hidden: bool,
    usb: crate::usb_access::Access,
    usb_checked: Instant,
    usb_prompted: bool,
    show_usb: bool,
    usb_result: Arc<Mutex<Option<Result<(), String>>>>,
    usb_busy: bool,
    face_videos: facevideo::FaceVideos,
    cube: cube::CubeView,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(s: Settings, hub: Arc<SensorHub>, faces: Arc<Vec<Face>>, theme: Theme, dir: PathBuf, id: String, ipc: Arc<Mutex<Option<IpcRx>>>, keep: Arc<std::sync::atomic::AtomicBool>) -> Self {
        let mut canvas = canvas::Canvas::default();
        canvas.grid = false;
        let (dev, engine) = (faces[0].dev.clone(), faces[0].engine.clone());
        Self {
            saved_settings: s.clone(),
            s,
            hub,
            faces,
            cur: 0,
            dev,
            engine,
            themes: store::list_themes(),
            theme_id: id,
            committed: theme.clone(),
            saved: theme.clone(),
            theme,
            dir,
            last_change: Instant::now(),
            undo: vec![],
            redo: vec![],
            sel: vec![],
            clip: vec![],
            canvas,
            tex: None,
            tex_seq: 0,
            fonts: ui_util::scan_fonts(),
            filter: String::new(),
            font_filter: String::new(),
            toast: None,
            pending_toast: None,
            show_settings: false,
            show_help: false,
            show_cpu_help: false,
            started: Instant::now(),
            modal: Modal::None,
            rename_layer: None,
            ipc,
            keep,
            autostart: autostart::enabled(),
            suspended: false,
            tray_ok: false,
            icon_tries: 30,
            cube_seen: None,
            hidden: false,
            usb: crate::usb_access::Access::Ok,
            usb_checked: Instant::now() - Duration::from_secs(10),
            usb_prompted: false,
            show_usb: false,
            usb_result: Arc::new(Mutex::new(None)),
            usb_busy: false,
            face_videos: facevideo::FaceVideos::default(),
            cube: cube::CubeView::default(),
        }
    }

    fn set_suspended(&mut self, off: bool) {
        self.suspended = off;
        crate::tray::SCREEN_OFF.store(off, Ordering::Relaxed);
        for f in self.faces.iter() {
            f.dev.send(if off { Cmd::Suspend } else { Cmd::Resume });
        }
    }

    fn multi(&self) -> bool {
        self.faces.len() > 1
    }

    /// True while a MineCube is attached: more than one face, and one of them connected within
    /// the last few seconds (faces briefly reconnect after a pause or restart). The cube pane,
    /// the face tabs and the Face videos window show only then.
    fn cube_present(&self) -> bool {
        self.faces.iter().filter(|f| !f.label.is_empty()).count() > 1 && self.cube_seen.is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }

    fn all_tab(&self) -> bool {
        self.cur >= self.faces.len()
    }

    /// Label of the tab being edited: a face label, `faces::ALL`, or "" on single panels.
    fn cur_label(&self) -> String {
        if self.all_tab() { faces::ALL.to_string() } else { self.faces[self.cur].label.clone() }
    }

    /// Theme ids shown on the faces other than the one being edited (none on the "All" tab).
    fn other_theme_ids(&self) -> Vec<String> {
        if self.all_tab() {
            return vec![];
        }
        let me = &self.faces[self.cur].label;
        self.faces.iter().filter(|f| &f.label != me).map(|f| self.s.theme_for(&f.label)).collect()
    }

    /// Makes face `i` (or the "All" tab when `i == faces.len()`) the one being edited.
    fn select_face(&mut self, i: usize) {
        if i == self.cur || i > self.faces.len() || (i == self.faces.len() && !self.multi()) {
            return;
        }
        self.save_now();
        self.cur = i;
        if i < self.faces.len() {
            self.cube.show(&self.faces[i].label);
        } else {
            self.cube.show_all();
        }
        let f = &self.faces[i.min(self.faces.len() - 1)];
        self.dev = f.dev.clone();
        self.engine = f.engine.clone();
        self.tex_seq = u64::MAX;
        let ids: Vec<String> = self.faces.iter().map(|f| self.s.theme_for(&f.label)).collect();
        if self.all_tab() && ids.windows(2).any(|w| w[0] != w[1]) {
            self.toast(t("The faces show different themes: pick a theme to put it on all four"));
        }
        let id = faces::load_or_default(&ids[i.min(ids.len() - 1)]).2;
        self.refresh_themes();
        self.theme_id.clear();
        self.switch_theme(&id);
    }

    /// First edit on a MineCube of a plain theme (no face suffix), or of a theme that faces
    /// outside the tab also show: the tab moves to its own copy ("<theme> (Front)", or
    /// "<theme> (All)" on every face), so plain themes and the other faces stay unchanged.
    fn copy_on_write(&mut self) {
        if !self.multi() {
            return;
        }
        let plain = faces::base_name(&self.saved.name) == self.saved.name;
        let shared = !self.all_tab() && self.other_theme_ids().contains(&self.theme_id);
        if !plain && !shared {
            return;
        }
        let label = self.cur_label();
        let want = faces::unique_name(faces::base_name(&self.saved.name), &label);
        match store::duplicate_theme(&self.theme_id, &want) {
            Ok(nid) => {
                let Some((saved, dir)) = store::load_theme(&nid) else { return };
                let old = self.saved.name.clone();
                for t in self.undo.iter_mut().chain(self.redo.iter_mut()).chain([&mut self.theme, &mut self.committed]) {
                    if t.name == old {
                        t.name = want.clone();
                    }
                }
                self.saved = saved;
                self.dir = dir;
                self.theme_id = nid.clone();
                self.s.active_theme = nid.clone();
                let labels: Vec<String> = if self.all_tab() { self.faces.iter().map(|f| f.label.clone()).collect() } else { vec![label] };
                for l in labels {
                    self.s.face_themes.insert(l, nid.clone());
                }
                self.refresh_themes();
            }
            Err(e) => self.toast(tf("Failed: {}", &[&e])),
        }
    }

    /// Tray events + minimize-to-tray.
    fn tray(&mut self, ctx: &egui::Context) {
        let events: Vec<_> = std::mem::take(&mut *TRAY_EVENTS.lock().unwrap());
        for e in events {
            match e {
                crate::tray::TrayEvent::Open => {
                    self.hidden = false;
                    if !cfg!(windows) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                crate::tray::TrayEvent::ToggleScreen => {
                    let off = !self.suspended;
                    self.set_suspended(off);
                }
                crate::tray::TrayEvent::Quit => {
                    self.keep.store(false, Ordering::Relaxed);
                    if !cfg!(windows) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        if !minimized {
            self.hidden = false;
        } else if self.tray_ok && self.s.minimize_to_tray && !self.hidden {
            self.hidden = true;
            if cfg!(windows) {
                crate::tray::hide_main_window();
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
    }

    fn toast(&mut self, m: impl Into<String>) {
        self.toast = Some((m.into(), Instant::now()));
    }

    // ---------- theme state ----------
    /// Sends the edited theme to every face showing it.
    fn push_engine(&self) {
        for f in self.faces.iter().filter(|f| self.s.theme_for(&f.label) == self.theme_id || Arc::ptr_eq(&f.engine, &self.engine)) {
            f.engine.set_theme(self.theme.clone(), self.dir.clone());
        }
    }

    fn save_now(&mut self) {
        if self.theme != self.saved {
            match store::save_theme(&self.dir, &self.theme) {
                Ok(()) => self.saved = self.theme.clone(),
                Err(e) => self.toast(tf("Error saving: {}", &[&e])),
            }
        }
        if self.s != self.saved_settings {
            let _ = self.s.save();
            self.saved_settings = self.s.clone();
        }
    }

    fn switch_theme(&mut self, id: &str) {
        self.save_now();
        if let Some((t, d)) = store::load_theme(id) {
            self.theme = t;
            self.dir = d;
            self.theme_id = id.to_string();
            self.committed = self.theme.clone();
            self.saved = self.theme.clone();
            self.undo.clear();
            self.redo.clear();
            self.sel.clear();
            self.s.active_theme = id.to_string();
            if self.all_tab() {
                for f in self.faces.iter() {
                    self.s.face_themes.insert(f.label.clone(), id.to_string());
                }
            } else if self.multi() {
                let label = self.faces[self.cur].label.clone();
                self.s.face_themes.insert(label, id.to_string());
            }
            self.push_engine();
        }
    }

    /// Theme list click: the tab shows the picked theme; a copy is made only on the first edit.
    fn pick_theme(&mut self, id: &str) {
        self.switch_theme(id);
    }

    fn refresh_themes(&mut self) {
        self.themes = store::list_themes();
    }

    fn undo(&mut self) {
        if let Some(t) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.theme, t));
            self.committed = self.theme.clone();
            self.sel.retain(|id| self.theme.get(*id).is_some());
            self.push_engine();
        }
    }
    fn redo(&mut self) {
        if let Some(t) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.theme, t));
            self.committed = self.theme.clone();
            self.push_engine();
        }
    }

    /// Group continuous edits (drags, sliders, typing) into single undo steps.
    fn commit_if_idle(&mut self, ctx: &egui::Context) {
        if self.theme == self.committed {
            return;
        }
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.memory(|m| m.focused().is_some());
        if !busy || self.undo.is_empty() && self.committed != self.theme && self.last_change.elapsed() > Duration::from_secs(2) {
            self.undo.push(std::mem::replace(&mut self.committed, self.theme.clone()));
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    fn add_widget(&mut self, kind: &str) {
        let (cx, cy) = (self.theme.width as f32 / 2.0, self.theme.height as f32 / 2.0);
        let mut w = props::new_widget(kind, cx, cy);
        if matches!(kind, "image" | "media") {
            match props::pick_media(&self.dir, kind == "image", &mut self.pending_toast) {
                Some(n) => {
                    if let WidgetKind::Image { path, .. } | WidgetKind::Media { path, .. } = &mut w.kind {
                        *path = n;
                    }
                }
                None => return,
            }
        }
        let id = self.theme.add(w);
        self.sel = vec![id];
    }

    fn selected_indices(&self) -> Vec<usize> {
        self.theme.widgets.iter().enumerate().filter(|(_, w)| self.sel.contains(&w.id)).map(|(i, _)| i).collect()
    }

    fn act(&mut self, a: canvas::Action) {
        use canvas::Action::*;
        match a {
            Delete => {
                let sel = self.sel.clone();
                self.theme.widgets.retain(|w| !sel.contains(&w.id) || w.locked);
                self.sel.clear();
            }
            Duplicate => {
                let copies: Vec<Widget> = self.theme.widgets.iter().filter(|w| self.sel.contains(&w.id)).cloned().collect();
                self.sel.clear();
                for mut w in copies {
                    w.x += 20.0;
                    w.y += 20.0;
                    w.name = tf("{} copy", &[&w.name]);
                    w.locked = false;
                    let id = self.theme.add(w);
                    self.sel.push(id);
                }
            }
            Copy => {
                self.clip = self.theme.widgets.iter().filter(|w| self.sel.contains(&w.id)).cloned().collect();
                self.toast(tf("{} item(s) copied", &[&self.clip.len()]));
            }
            Paste(at) => {
                if self.clip.is_empty() {
                    return;
                }
                let bb_x = self.clip.iter().map(|w| w.x).fold(f32::MAX, f32::min);
                let bb_y = self.clip.iter().map(|w| w.y).fold(f32::MAX, f32::min);
                self.sel.clear();
                for mut w in self.clip.clone() {
                    w.x = (at.x + w.x - bb_x).round();
                    w.y = (at.y + w.y - bb_y).round();
                    let id = self.theme.add(w);
                    self.sel.push(id);
                }
            }
            Lock => {
                let all_locked = self.theme.widgets.iter().filter(|w| self.sel.contains(&w.id)).all(|w| w.locked);
                for w in self.theme.widgets.iter_mut().filter(|w| self.sel.contains(&w.id)) {
                    w.locked = !all_locked;
                }
            }
            Front | Back | Forward | Backward => {
                let idx = self.selected_indices();
                let n = self.theme.widgets.len();
                let mut ws = std::mem::take(&mut self.theme.widgets);
                match a {
                    Front | Back => {
                        let (picked, rest): (Vec<_>, Vec<_>) = ws.into_iter().enumerate().partition(|(i, _)| idx.contains(i));
                        let picked: Vec<Widget> = picked.into_iter().map(|x| x.1).collect();
                        let rest: Vec<Widget> = rest.into_iter().map(|x| x.1).collect();
                        ws = if matches!(a, Front) { [rest, picked].concat() } else { [picked, rest].concat() };
                    }
                    Forward => {
                        for &i in idx.iter().rev() {
                            if i + 1 < n && !idx.contains(&(i + 1)) { ws.swap(i, i + 1) }
                        }
                    }
                    _ => {
                        for &i in &idx {
                            if i > 0 && !idx.contains(&(i - 1)) { ws.swap(i, i - 1) }
                        }
                    }
                }
                self.theme.widgets = ws;
            }
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        let cmd = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
        let cmd_shift = |k| KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, k);
        // these work even while typing
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::S))) {
            self.save_now();
            self.toast(t("Theme saved"));
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd_shift(Key::Z)) || i.consume_shortcut(&cmd(Key::Y))) {
            self.redo();
        } else if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::Z))) {
            self.undo();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::C))) { self.act(canvas::Action::Copy) }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::X))) { self.act(canvas::Action::Copy); self.act(canvas::Action::Delete) }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::V))) {
            let at = self.canvas.hover.filter(|p| p.x >= 0.0 && p.y >= 0.0 && p.x <= self.theme.width as f32 && p.y <= self.theme.height as f32).unwrap_or(egui::pos2(40.0, 40.0));
            self.act(canvas::Action::Paste(at))
        }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::D))) { self.act(canvas::Action::Duplicate) }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::A))) { self.sel = self.theme.widgets.iter().filter(|w| w.visible && !w.locked).map(|w| w.id).collect() }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::G))) { self.canvas.grid = !self.canvas.grid }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace)) { self.act(canvas::Action::Delete) }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) { self.sel.clear() }
        if ctx.input_mut(|i| i.consume_shortcut(&cmd(Key::Num0))) { self.canvas.zoom = 1.0; self.canvas.pan = egui::Vec2::ZERO }
        // nudge
        let step = if ctx.input(|i| i.modifiers.shift) { 10.0 } else { 1.0 };
        let mut d = egui::Vec2::ZERO;
        ctx.input(|i| {
            if i.key_pressed(Key::ArrowLeft) { d.x -= step }
            if i.key_pressed(Key::ArrowRight) { d.x += step }
            if i.key_pressed(Key::ArrowUp) { d.y -= step }
            if i.key_pressed(Key::ArrowDown) { d.y += step }
        });
        if d != egui::Vec2::ZERO {
            for w in self.theme.widgets.iter_mut().filter(|w| self.sel.contains(&w.id) && !w.locked) {
                w.x += d.x;
                w.y += d.y;
            }
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context, at: Option<egui::Pos2>) {
        let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if files.is_empty() {
            return;
        }
        let at = at.unwrap_or(egui::pos2(self.theme.width as f32 / 2.0, self.theme.height as f32 / 2.0));
        self.sel.clear();
        for f in files {
            let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ext == "json" || f.is_dir() {
                match store::import_theme(&f) {
                    Ok(id) => { self.refresh_themes(); self.switch_theme(&id); self.toast(t("Theme imported")); }
                    Err(e) => self.toast(tf("Failed to import theme: {}", &[&e])),
                }
                continue;
            }
            match store::import_media(&self.dir, &f) {
                Ok(name) => {
                    let anim = is_gif(&name) || is_video(&name);
                    let mut w = props::new_widget(if anim { "media" } else { "image" }, at.x, at.y);
                    if let WidgetKind::Image { path, .. } | WidgetKind::Media { path, .. } = &mut w.kind {
                        *path = name;
                    }
                    let id = self.theme.add(w);
                    self.sel.push(id);
                }
                Err(e) => self.toast(tf("Failed to import {}: {}", &[&f.display(), &e])),
            }
        }
    }

    /// First run on Windows: offer the CPU temperature setup once.
    fn first_run_prompt(&mut self) {
        if self.s.cpu_sensor_asked || !cfg!(windows) || self.started.elapsed() < Duration::from_secs(8) {
            return;
        }
        let snap = self.hub.snapshot();
        if !snap.order.is_empty() && snap.get("cpu.temp").is_none() && crate::cpu_sensor::bundled_lhm().is_some() {
            self.show_cpu_help = true;
        }
        self.s.cpu_sensor_asked = true;
    }

    fn poll_ipc(&mut self, ctx: &egui::Context) {
        let msgs: Vec<_> = self.ipc.lock().unwrap().as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for (m, reply) in msgs {
            match m {
                ipc::Msg::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                ipc::Msg::Quit => {
                    self.keep.store(false, Ordering::Relaxed);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ipc::Msg::Suspend => self.set_suspended(true),
                ipc::Msg::Resume => self.set_suspended(false),
                ipc::Msg::Reload => {
                    let id = self.theme_id.clone();
                    self.refresh_themes();
                    self.switch_theme(&id);
                    for (i, f) in self.faces.iter().enumerate() {
                        if i != self.cur {
                            if let Some((t, d)) = store::load_theme(&self.s.theme_for(&f.label)) {
                                f.engine.set_theme(t, d);
                            }
                        }
                    }
                }
            }
            let _ = reply.send("ok".into());
        }
    }

    // ---------- panels ----------
    fn top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button(t("File"), |ui| {
                    if ui.button(t("➕ New theme…")).clicked() { self.modal = Modal::NewTheme(t("My theme").into()); ui.close_menu(); }
                    if ui.button(t("📥 Import theme…")).clicked() {
                        ui.close_menu();
                        if let Some(p) = rfd::FileDialog::new().add_filter(t("Theme"), &["json"]).pick_file() {
                            match store::import_theme(&p) {
                                Ok(id) => { self.refresh_themes(); self.switch_theme(&id); self.toast(t("Theme imported")); }
                                Err(e) => self.toast(tf("Failed: {}", &[&e])),
                            }
                        }
                    }
                    if ui.button(t("📤 Export theme…")).clicked() {
                        ui.close_menu();
                        self.save_now();
                        if let Some(d) = rfd::FileDialog::new().pick_folder() {
                            match store::export_theme(&self.theme_id, &d) {
                                Ok(p) => self.toast(tf("Exported to {}", &[&p.display()])),
                                Err(e) => self.toast(tf("Failed: {}", &[&e])),
                            }
                        }
                    }
                    if ui.button(t("📁 Open themes folder")).clicked() {
                        ui.close_menu();
                        let _ = open_path(&store::themes_dir());
                    }
                    ui.separator();
                    if ui.button(t("💾 Save  (Ctrl+S)")).clicked() { self.save_now(); self.toast(t("Theme saved")); ui.close_menu(); }
                    if ui.button(t("⚙ Settings…")).clicked() { self.show_settings = true; ui.close_menu(); }
                    ui.separator();
                    if ui.button(t("Quit")).clicked() { self.keep.store(false, Ordering::Relaxed); ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
                });
                ui.menu_button(t("Edit"), |ui| {
                    if ui.add_enabled(!self.undo.is_empty(), egui::Button::new(t("⏪ Undo  (Ctrl+Z)"))).clicked() { self.undo(); ui.close_menu(); }
                    if ui.add_enabled(!self.redo.is_empty(), egui::Button::new(t("⏩ Redo  (Ctrl+Y)"))).clicked() { self.redo(); ui.close_menu(); }
                    ui.separator();
                    for (a, t) in [(0, t("📋 Copy  (Ctrl+C)")), (1, t("📥 Paste  (Ctrl+V)")), (2, t("🗐 Duplicate  (Ctrl+D)")), (3, t("🗑 Delete  (Del)"))] {
                        if ui.button(t).clicked() {
                            self.act(match a { 0 => canvas::Action::Copy, 1 => canvas::Action::Paste(egui::pos2(40.0, 40.0)), 2 => canvas::Action::Duplicate, _ => canvas::Action::Delete });
                            ui.close_menu();
                        }
                    }
                    if ui.button(t("Select all  (Ctrl+A)")).clicked() { self.sel = self.theme.widgets.iter().map(|w| w.id).collect(); ui.close_menu(); }
                });
                ui.menu_button(t("View"), |ui| {
                    ui.checkbox(&mut self.canvas.grid, t("Grid  (Ctrl+G)"));
                    ui.checkbox(&mut self.canvas.snap, t("Snap to grid"));
                    ui.checkbox(&mut self.canvas.guides_on, t("Smart guides (Alt disables)"));
                    ui.horizontal(|ui| { ui.label(t("Grid")); ui.add(egui::DragValue::new(&mut self.s.snap_grid).range(2.0..=100.0).suffix(" px")); });
                    if ui.button(t("Fit zoom  (Ctrl+0)")).clicked() { self.canvas.zoom = 1.0; self.canvas.pan = egui::Vec2::ZERO; ui.close_menu(); }
                });
                ui.menu_button(t("Panel"), |ui| {
                    let mut out = self.engine.output_enabled.load(Ordering::Relaxed);
                    if ui.checkbox(&mut out, t("Stream to the LCD")).changed() {
                        for f in self.faces.iter() {
                            f.engine.output_enabled.store(out, Ordering::Relaxed);
                        }
                        self.s.output_enabled = out;
                    }
                    if ui.button(if self.suspended { t("💡 Turn screen on") } else { t("🌙 Turn screen off") }).clicked() {
                        let off = !self.suspended;
                        self.set_suspended(off);
                        ui.close_menu();
                    }
                    if self.cube_present() && ui.button(t("🎞 Face videos...")).clicked() {
                        self.face_videos.open = true;
                        ui.close_menu();
                    }
                });
                ui.menu_button(t("Help"), |ui| {
                    if ui.button(t("Shortcuts and tips")).clicked() { self.show_help = true; ui.close_menu(); }
                });
                if self.cube_present() {
                    ui.separator();
                    let mut pick = None;
                    for (i, f) in self.faces.iter().enumerate() {
                        let col = if f.dev.status().state == State::Ready { Color32::from_rgb(80, 220, 120) } else { Color32::from_rgb(160, 160, 160) };
                        if ui.selectable_label(i == self.cur, RichText::new(f.name()).color(col)).clicked() {
                            pick = Some(i);
                        }
                    }
                    if ui.selectable_label(self.all_tab(), t("All")).clicked() {
                        pick = Some(self.faces.len());
                    }
                    if let Some(i) = pick {
                        self.select_face(i);
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let st = self.dev.status();
                    let (col, txt) = match st.state {
                        State::Ready if self.s.hide_device_id => (Color32::from_rgb(80, 220, 120), format!("⏺ {:.0} fps", st.fps)),
                        State::Ready => (Color32::from_rgb(80, 220, 120), format!("⏺ {:.0} fps · {} · fw {}", st.fps, st.serial, st.firmware)),
                        State::Waking | State::Connecting => (Color32::from_rgb(255, 200, 60), format!("⏺ {}", st.message_text())),
                        State::Suspended => (Color32::from_rgb(140, 140, 160), t("⏺ screen off").into()),
                        State::Searching => (Color32::from_rgb(160, 160, 160), t("⏺ looking for the LCD…").into()),
                        State::Error => (Color32::from_rgb(255, 100, 90), format!("⏺ {}", st.message_text())),
                    };
                    ui.label(RichText::new(txt).color(col));
                    ui.separator();
                    // MineCube faces keep the rotation they report; only single panels offer it
                    if !self.multi() && self.faces[0].label.is_empty() {
                        let mut rot = self.s.rotation;
                        egui::ComboBox::from_id_salt("rot").width(64.0).selected_text(format!("{rot}°")).show_ui(ui, |ui| {
                            for d in [0u16, 90, 180, 270] {
                                ui.selectable_value(&mut rot, d, format!("{d}°"));
                            }
                        });
                        if rot != self.s.rotation {
                            self.s.rotation = rot;
                            self.dev.send(Cmd::Rotate(rot));
                        }
                        ui.label(t("Rotation"));
                    }
                    let mut b = self.s.brightness as f32;
                    let r = ui.add(egui::Slider::new(&mut b, 0.0..=100.0).show_value(false));
                    if r.changed() {
                        self.s.brightness = b as u8;
                    }
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        for f in self.faces.iter() {
                            f.dev.send(Cmd::Brightness(self.s.brightness));
                        }
                    }
                    ui.label(format!("☀ {}%", self.s.brightness));
                });
            });
        });
    }

    fn left_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("left").resizable(true).default_width(230.0).show(ctx, |ui| {
            if self.cube_present() {
                ui.heading(t("Cube"));
                let paused = self.face_videos.paused_labels();
                if let Some(label) = self.cube.ui(ui, &self.faces, &paused) {
                    if let Some(i) = self.faces.iter().position(|f| f.label == label) {
                        self.select_face(i);
                    }
                }
                ui.separator();
            }
            ui.horizontal(|ui| {
                ui.heading(t("Themes"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("🗑").on_hover_text(t("Delete theme")).clicked() { self.modal = Modal::Delete; }
                    if ui.small_button("✏").on_hover_text(t("Rename")).clicked() { self.modal = Modal::Rename(self.theme.name.clone()); }
                    if ui.small_button("🗐").on_hover_text(t("Duplicate theme")).clicked() {
                        self.save_now();
                        match store::duplicate_theme(&self.theme_id, &tf("{} (copy)", &[&self.theme.name])) {
                            Ok(id) => { self.refresh_themes(); self.switch_theme(&id); }
                            Err(e) => self.toast(tf("Failed: {}", &[&e])),
                        }
                    }
                    if ui.small_button("➕").on_hover_text(t("New theme")).clicked() { self.modal = Modal::NewTheme(t("My theme").into()); }
                });
            });
            egui::ScrollArea::vertical().id_salt("themes").max_height(ui.available_height() * 0.35).show(ui, |ui| {
                let mut go = None;
                // on a MineCube: plain themes plus this tab's own copies
                let tab = self.cur_label();
                let multi = self.multi();
                for e in &self.themes {
                    let shown = !multi || faces::split_tab(&e.name).map_or(true, |(_, l)| l == tab) || e.id == self.theme_id;
                    if !shown {
                        continue;
                    }
                    if ui.selectable_label(e.id == self.theme_id, &e.name).clicked() && e.id != self.theme_id {
                        go = Some(e.id.clone());
                    }
                }
                if let Some(id) = go {
                    self.pick_theme(&id);
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.heading(t("Layers"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("⬇").on_hover_text(t("Send backward")).clicked() { self.act(canvas::Action::Backward) }
                    if ui.small_button("⬆").on_hover_text(t("Bring forward")).clicked() { self.act(canvas::Action::Forward) }
                });
            });
            let errors = self.engine.errors.lock().unwrap().clone();
            egui::ScrollArea::vertical().id_salt("layers").auto_shrink([false, false]).show(ui, |ui| {
                let shift = ui.input(|i| i.modifiers.shift || i.modifiers.command);
                let mut click = None;
                for w in self.theme.widgets.iter_mut().rev() {
                    ui.horizontal(|ui| {
                        let eye = if w.visible { "👁" } else { "–" };
                        if ui.add(egui::Button::new(eye).small().frame(false)).on_hover_text(t("Show/hide")).clicked() { w.visible = !w.visible; }
                        let lock = if w.locked { "🔒" } else { "🔓" };
                        if ui.add(egui::Button::new(RichText::new(lock).weak()).small().frame(false)).on_hover_text(t("Lock")).clicked() { w.locked = !w.locked; }
                        if let Some((rid, buf)) = &mut self.rename_layer {
                            if *rid == w.id {
                                let r = ui.text_edit_singleline(buf);
                                if r.lost_focus() {
                                    w.name = buf.clone();
                                    self.rename_layer = None;
                                } else {
                                    r.request_focus();
                                }
                                return;
                            }
                        }
                        let mut txt = RichText::new(&w.name);
                        if !w.visible { txt = txt.weak(); }
                        if errors.contains_key(&w.id) { txt = txt.color(Color32::from_rgb(255, 120, 100)); }
                        let r = ui.selectable_label(self.sel.contains(&w.id), txt).on_hover_text(t(w.kind.type_name()));
                        if r.double_clicked() {
                            self.rename_layer = Some((w.id, w.name.clone()));
                        } else if r.clicked() {
                            click = Some(w.id);
                        }
                    });
                }
                if let Some(id) = click {
                    if shift {
                        if let Some(i) = self.sel.iter().position(|&x| x == id) { self.sel.remove(i); } else { self.sel.push(id); }
                    } else {
                        self.sel = vec![id];
                    }
                }
            });
        });
    }

    fn right_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("right").resizable(true).default_width(340.0).min_width(300.0).show(ctx, |ui| {
            ui.heading(t("Add"));
            ui.horizontal_wrapped(|ui| {
                for (k, label) in props::ADDABLE {
                    if ui.button(t(label)).clicked() {
                        self.add_widget(k);
                    }
                }
            });
            ui.separator();
            let snap = self.hub.snapshot();
            let errors = self.engine.errors.lock().unwrap().clone();
            let (cw, chh) = (self.theme.width as f32, self.theme.height as f32);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let mut cx = props::Ctx {
                    theme_dir: &self.dir,
                    snap: &snap,
                    fonts: &self.fonts,
                    filter: &mut self.filter,
                    font_filter: &mut self.font_filter,
                    error: None,
                    toast: &mut self.pending_toast,
                    canvas_w: cw,
                    canvas_h: chh,
                };
                if self.sel.len() == 1 {
                    let id = self.sel[0];
                    cx.error = errors.get(&id);
                    if let Some(w) = self.theme.get_mut(id) {
                        props::widget_props(ui, w, &mut cx);
                    }
                } else if self.sel.len() > 1 {
                    ui.label(tf("{} items selected", &[&self.sel.len()]));
                    ui.label(RichText::new(t("Drag on the canvas to move them together; right-click for order, lock, duplicate.")).weak());
                    ui.horizontal_wrapped(|ui| {
                        let ws: Vec<Widget> = self.theme.widgets.iter().filter(|w| self.sel.contains(&w.id)).cloned().collect();
                        let l = ws.iter().map(|w| w.x).fold(f32::MAX, f32::min);
                        let r = ws.iter().map(|w| w.x + w.w).fold(f32::MIN, f32::max);
                        let top = ws.iter().map(|w| w.y).fold(f32::MAX, f32::min);
                        let b = ws.iter().map(|w| w.y + w.h).fold(f32::MIN, f32::max);
                        let mut f: Option<Box<dyn Fn(&mut Widget)>> = None;
                        if ui.button(t("⬅ left")).clicked() { f = Some(Box::new(move |w| w.x = l)); }
                        if ui.button(t("⬌ center")).clicked() { f = Some(Box::new(move |w| w.x = ((l + r - w.w) / 2.0).round())); }
                        if ui.button(t("➡ right")).clicked() { f = Some(Box::new(move |w| w.x = r - w.w)); }
                        if ui.button(t("⬆ top")).clicked() { f = Some(Box::new(move |w| w.y = top)); }
                        if ui.button(t("⬍ middle")).clicked() { f = Some(Box::new(move |w| w.y = ((top + b - w.h) / 2.0).round())); }
                        if ui.button(t("⬇ bottom")).clicked() { f = Some(Box::new(move |w| w.y = b - w.h)); }
                        if let Some(f) = f {
                            for w in self.theme.widgets.iter_mut().filter(|w| self.sel.contains(&w.id) && !w.locked) {
                                f(w);
                            }
                        }
                    });
                } else {
                    cx.error = errors.get(&0);
                    props::theme_props(ui, &mut self.theme, &mut cx);
                    ui.separator();
                    ui.label(RichText::new(t("Sensors (click to add)")).strong());
                    ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text(t("filter…")));
                    let f = self.filter.to_lowercase();
                    let mut add: Option<String> = None;
                    for id in &snap.order {
                        let r = &snap.map[id];
                        if !f.is_empty() && !r.label.to_lowercase().contains(&f) && !r.id.contains(&f) {
                            continue;
                        }
                        if ui.add(egui::Button::new(format!("{}   {:.1} {}", i18n::sensor_text(&r.label), r.value, r.unit)).frame(false)).on_hover_text(&r.id).clicked() {
                            add = Some(r.id.clone());
                        }
                    }
                    if let Some(sid) = add {
                        let mut w = props::new_widget("sensor", cw / 2.0, chh / 2.0);
                        if let WidgetKind::Sensor { sensor, .. } = &mut w.kind {
                            *sensor = sid;
                        }
                        let id = self.theme.add(w);
                        self.sel = vec![id];
                    }
                }
            });
        });
    }

    fn bottom_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("bottom").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let s = *self.engine.stats.lock().unwrap();
                let d = self.dev.status();
                ui.label(RichText::new(format!("render {:.1} fps · {:.1} ms · jpeg {:.1} ms {:.0} KB q{}", s.fps, s.render_ms, s.encode_ms, s.jpeg_kb, s.quality)).weak().small());
                ui.separator();
                ui.label(RichText::new(tf("usb {} fps · {} ms/frame", &[&format!("{:.1}", d.fps), &format!("{:.1}", d.send_ms)])).weak().small());
                ui.separator();
                let snap = self.hub.snapshot();
                let src = if snap.sources.is_empty() { String::new() } else { format!(" ({})", snap.sources.join(", ")) };
                ui.label(RichText::new(tf("{} sensors{}", &[&snap.order.len(), &src])).weak().small());
                if cfg!(windows) && snap.get("cpu.temp").is_none() && !snap.order.is_empty() {
                    ui.separator();
                    if ui.add(egui::Button::new(RichText::new(t("⚠ No CPU temperature: how to enable")).small().color(Color32::from_rgb(255, 200, 60))).frame(false)).clicked() {
                        self.show_cpu_help = true;
                    }
                }
                if let crate::usb_access::Access::Denied(_) = &self.usb {
                    ui.separator();
                    if ui.add(egui::Button::new(RichText::new(t("⚠ No USB permission for the LCD: fix")).small().color(Color32::from_rgb(255, 120, 90))).frame(false)).clicked() {
                        self.show_usb = true;
                    }
                }
                if self.theme != self.saved {
                    ui.separator();
                    ui.label(RichText::new(t("⏺ unsaved")).small().color(Color32::from_rgb(255, 200, 60)));
                }
                if let Some((m, t)) = &self.toast {
                    if t.elapsed() < Duration::from_secs(5) {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(m).color(Color32::from_rgb(130, 200, 255))));
                    }
                }
            });
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new(t("Settings")).open(&mut open).resizable(false).default_width(460.0).show(ctx, |ui| {
            egui::Grid::new("set").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label(t("Language"));
                let mut lang = self.s.language.clone();
                egui::ComboBox::from_id_salt("lang").selected_text(i18n::LANGUAGES.iter().find(|l| l.0 == lang).map(|l| l.1).unwrap_or("English")).show_ui(ui, |ui| {
                    for (c, n) in i18n::LANGUAGES {
                        ui.selectable_value(&mut lang, c.to_string(), *n);
                    }
                });
                if lang != self.s.language {
                    self.s.language = lang;
                    i18n::set_lang(&self.s.language);
                }
                ui.end_row();
                ui.label(t("JPEG quality"));
                if ui.add(egui::Slider::new(&mut self.s.jpeg_quality, 40..=100)).changed() {
                    for f in self.faces.iter() {
                        f.engine.quality.store(self.s.jpeg_quality as u32, Ordering::Relaxed);
                    }
                }
                ui.end_row();
                ui.label(t("ffmpeg (video)"));
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.s.ffmpeg).hint_text(t("automatic")).desired_width(240.0));
                        if ui.button("…").clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_file() {
                                self.s.ffmpeg = p.to_string_lossy().to_string();
                            }
                        }
                        if ui.button(t("Apply")).clicked() {
                            for f in self.faces.iter() {
                                *f.engine.ffmpeg.lock().unwrap() = crate::ffmpeg_of(&self.s);
                                f.engine.poke();
                            }
                        }
                    });
                    let f = crate::ffmpeg_of(&self.s);
                    ui.label(RichText::new(f.map(|p| tf("using {}", &[&p.display()])).unwrap_or(t("not found — videos will not play").into())).small().weak());
                });
                ui.end_row();
                ui.label("LibreHardwareMonitor");
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.s.lhm_url).hint_text("http://127.0.0.1:8085").desired_width(240.0));
                        if ui.button(t("Apply")).clicked() {
                            *self.hub.cfg.lock().unwrap() = crate::sensor_config(&self.s);
                        }
                    });
                    ui.label(RichText::new(t("CPU, motherboard, fan and liquid temperatures on Windows:\nLHM → Options → Remote Web Server → Run.")).small().weak());
                });
                ui.end_row();
                ui.label(t("Sensor interval"));
                if ui.add(egui::Slider::new(&mut self.s.sensor_interval_ms, 250..=5000).suffix(" ms")).changed() {
                    *self.hub.cfg.lock().unwrap() = crate::sensor_config(&self.s);
                }
                ui.end_row();
                ui.label(t("Date language"));
                egui::ComboBox::from_id_salt("loc").selected_text(self.s.locale_code()).show_ui(ui, |ui| {
                    for l in ["en_US", "en_GB", "pt_BR", "pt_PT", "es_ES", "fr_FR", "de_DE", "it_IT"] {
                        if ui.selectable_value(&mut self.s.locale, l.to_string(), l).changed() {
                            for f in self.faces.iter() {
                                *f.engine.locale.lock().unwrap() = self.s.locale();
                                f.engine.poke();
                            }
                        }
                    }
                });
                ui.end_row();
                ui.label(t("Top bar"));
                ui.checkbox(&mut self.s.hide_device_id, t("hide serial number and firmware version"));
                ui.end_row();
                ui.label(t("When closing the window"));
                let mut k = self.s.keep_running_on_close;
                if ui.checkbox(&mut k, t("keep streaming in the background")).changed() {
                    self.s.keep_running_on_close = k;
                    self.keep.store(k, Ordering::Relaxed);
                }
                ui.end_row();
                ui.label(t("Startup"));
                let mut a = self.autostart;
                if ui.checkbox(&mut a, t("start with the system (no window)")).changed() {
                    match autostart::set(a) {
                        Ok(()) => self.autostart = a,
                        Err(e) => self.toast(tf("Failed: {}", &[&e])),
                    }
                }
                ui.end_row();
                ui.label(t("Data folder"));
                if ui.link(store::config_dir().display().to_string()).clicked() {
                    let _ = open_path(&store::config_dir());
                }
                ui.end_row();
            });
            ui.label(RichText::new(t("Close the original TT LCD Screen: only one program can use the panel.")).small().weak());
        });
        self.show_settings = open;
    }

    /// Linux: detect a panel the user cannot open (missing udev rule) every few seconds.
    fn check_usb(&mut self) {
        if !cfg!(target_os = "linux") || self.usb_checked.elapsed() < Duration::from_secs(3) {
            return;
        }
        self.usb_checked = Instant::now();
        self.usb = crate::usb_access::status();
        if matches!(self.usb, crate::usb_access::Access::Denied(_)) && !self.usb_prompted {
            self.usb_prompted = true;
            self.show_usb = true;
        }
        if let Some(r) = self.usb_result.lock().unwrap().take() {
            self.usb_busy = false;
            match r {
                Ok(()) => {
                    self.usb = crate::usb_access::status();
                    self.toast = Some((t("USB access granted").into(), Instant::now()));
                    if self.usb == crate::usb_access::Access::Ok {
                        self.show_usb = false;
                    }
                }
                Err(e) => self.toast = Some((tf("Not granted: {}", &[&e]), Instant::now())),
            }
        }
    }

    fn usb_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_usb;
        egui::Window::new(t("USB permission for the LCD")).open(&mut open).resizable(false).default_width(560.0).show(ctx, |ui| {
            let node = match &self.usb {
                crate::usb_access::Access::Denied(n) => n.clone(),
                crate::usb_access::Access::Ok => {
                    ui.colored_label(Color32::from_rgb(80, 220, 120), t("✔ The LCD is accessible."));
                    return;
                }
                crate::usb_access::Access::NoPanel => {
                    ui.label(t("No Thermaltake LCD is connected."));
                    return;
                }
            };
            ui.label(tf("The LCD was found ({}), but your user is not allowed to open it. Linux needs a udev rule for that, installed once with administrator permission.", &[&node]));
            ui.add_space(6.0);
            let label = if self.usb_busy { t("Waiting for the password…") } else { t("🔓 Grant USB access (asks for your password)") };
            if ui.add_enabled(!self.usb_busy, egui::Button::new(RichText::new(label).strong())).clicked() {
                self.usb_busy = true;
                let res = self.usb_result.clone();
                let ctx2 = ctx.clone();
                std::thread::spawn(move || {
                    let r = crate::usb_access::grant();
                    *res.lock().unwrap() = Some(r);
                    ctx2.request_repaint();
                });
            }
            ui.add_space(8.0);
            ui.label(RichText::new(t("Or run these commands in a terminal:")).weak());
            let mut cmds = crate::usb_access::manual_commands();
            ui.add(egui::TextEdit::multiline(&mut cmds).code_editor().desired_rows(7).desired_width(f32::INFINITY));
        });
        self.show_usb = open;
    }

    fn cpu_help_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_cpu_help;
        let snap = self.hub.snapshot();
        egui::Window::new(t("CPU temperature on Windows")).open(&mut open).resizable(false).default_width(520.0).show(ctx, |ui| {
            ui.label(t("Windows does not provide the CPU temperature without a hardware driver. The official TT LCD Screen uses a licensed copy of HWiNFO running as administrator for that."));
            if crate::cpu_sensor::bundled_lhm().is_some() {
                ui.add_space(6.0);
                ui.label(RichText::new(t("ttlcd ships LibreHardwareMonitor (open source). Enable it once:")).strong());
                ui.label(t("Windows asks for administrator permission only once. LibreHardwareMonitor then starts with Windows (minimized); the first time it may ask to install the PawnIO driver: accept it."));
                if ui.button(RichText::new(t("🔥 Enable CPU temperature now")).strong()).clicked() {
                    match crate::cpu_sensor::enable() {
                        Ok(()) => self.toast = Some((t("Enabling… the temperature shows up in a few seconds").into(), Instant::now())),
                        Err(e) => self.toast = Some((tf("Not enabled: {}", &[&e]), Instant::now())),
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new(t("Alternatives (if you prefer another program):")).weak());
            } else {
                ui.label(t("ttlcd reads automatically from one of these free programs while it is running (nothing to configure):"));
            }
            ui.add_space(6.0);
            ui.label(RichText::new(t("Option 1: HWiNFO")).strong());
            ui.label(t("Install it, open in \"Sensors only\" mode and, in Settings, check \"Shared Memory Support\". To avoid opening it every time, also check \"Auto Start\" and \"Minimize Sensors on Startup\"."));
            if ui.button(t("Download HWiNFO")).clicked() {
                let _ = open_url("https://www.hwinfo.com/download/");
            }
            ui.add_space(6.0);
            ui.label(RichText::new(t("Option 2: LibreHardwareMonitor (open source)")).strong());
            ui.label(t("Run it as administrator and enable Options → Remote Web Server → Run (port 8085). To start it with Windows: Options → Run On Windows Startup."));
            if ui.button(t("Download LibreHardwareMonitor")).clicked() {
                let _ = open_url("https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases");
            }
            ui.add_space(8.0);
            let st = if snap.get("cpu.temp").is_some() {
                RichText::new(tf("✔ Working: CPU {} °C", &[&format!("{:.0}", snap.get("cpu.temp").unwrap().value)])).color(Color32::from_rgb(80, 220, 120))
            } else {
                RichText::new(tf("Waiting... active sources: {}", &[&if snap.sources.is_empty() { t("none").to_string() } else { snap.sources.join(", ") }])).weak()
            };
            ui.label(st);
        });
        self.show_cpu_help = open;
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_help;
        egui::Window::new(t("Shortcuts and tips")).open(&mut open).show(ctx, |ui| {
            ui.label("Canvas");
            ui.monospace(t("Click / Shift+click     select / add to selection\nDrag on empty area     box selection\nDrag handles           resize (Shift keeps ratio)\nRound handle           rotate (Shift: 15° steps)\nAlt while moving       disables smart guides\nArrows / Shift+arrows  move 1 px / 10 px\nCtrl+wheel / middle    zoom / pan the view\nRight click            order, duplicate, lock, delete"));
            ui.label(t("Editing"));
            ui.monospace(t("Ctrl+Z / Ctrl+Y   undo / redo\nCtrl+C/X/V/D      copy, cut, paste, duplicate\nCtrl+A            select all\nDel               delete\nCtrl+S            save\nCtrl+G            grid"));
            ui.label(t("Dynamic text"));
            ui.monospace(t("{cpu.temp}       value, no decimals\n{cpu.temp:1}     1 decimal\n{gpu.usage:u}    with unit\n{time:%H:%M}     time   {date:%d/%m}  date"));
            ui.label(t("Drop images, GIFs and videos on the window to add them; drop a theme.json to import a theme."));
        });
        self.show_help = open;
    }

    fn modals(&mut self, ctx: &egui::Context) {
        let mut close = false;
        match &mut self.modal {
            Modal::None => {}
            Modal::NewTheme(name) => {
                let mut create = false;
                egui::Window::new(t("New theme")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.text_edit_singleline(name).request_focus();
                    ui.horizontal(|ui| {
                        create = ui.button(t("Create")).clicked() || ui.input(|i| i.key_pressed(Key::Enter));
                        if ui.button(t("Cancel")).clicked() { close = true; }
                    });
                });
                if create {
                    let t = Theme { name: name.clone(), ..Default::default() };
                    match store::create_theme(&t) {
                        Ok(id) => { self.refresh_themes(); self.switch_theme(&id); }
                        Err(e) => self.toast(tf("Failed: {}", &[&e])),
                    }
                    close = true;
                }
            }
            Modal::Rename(name) => {
                let mut ok = false;
                egui::Window::new(t("Rename theme")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.text_edit_singleline(name).request_focus();
                    ui.horizontal(|ui| {
                        ok = ui.button("OK").clicked() || ui.input(|i| i.key_pressed(Key::Enter));
                        if ui.button(t("Cancel")).clicked() { close = true; }
                    });
                });
                if ok {
                    self.theme.name = name.clone();
                    close = true;
                    self.save_now();
                    self.refresh_themes();
                }
            }
            Modal::Delete => {
                let mut del = false;
                egui::Window::new(t("Delete theme")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.label(tf("Delete \"{}\" and its media? This cannot be undone.", &[&self.theme.name]));
                    ui.horizontal(|ui| {
                        del = ui.button(t("Delete")).clicked();
                        if ui.button(t("Cancel")).clicked() { close = true; }
                    });
                });
                if del {
                    let id = self.theme_id.clone();
                    if self.themes.len() <= 1 {
                        self.toast(t("Cannot delete the only theme"));
                    } else if let Err(e) = store::delete_theme(&id) {
                        self.toast(tf("Failed: {}", &[&e]));
                    } else {
                        self.saved = self.theme.clone(); // avoid re-saving the deleted theme
                        self.refresh_themes();
                        if let Some(e) = self.themes.first().cloned() {
                            self.theme_id.clear();
                            self.switch_theme(&e.id);
                        }
                    }
                    close = true;
                }
            }
        }
        if close {
            self.modal = Modal::None;
        }
    }
}

fn open_url(u: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    let c = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", u]).spawn();
    #[cfg(not(windows))]
    let c = std::process::Command::new("xdg-open").arg(u).spawn();
    c.map(|_| ())
}

fn open_path(p: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let c = std::process::Command::new("explorer").arg(p).spawn();
    #[cfg(not(windows))]
    let c = std::process::Command::new("xdg-open").arg(p).spawn();
    c.map(|_| ())
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.icon_tries > 0 {
            self.icon_tries = if set_window_icons() { 0 } else { self.icon_tries - 1 };
        }
        if self.faces.iter().any(|f| !f.label.is_empty() && !matches!(f.dev.status().state, State::Searching | State::Error)) {
            self.cube_seen = Some(Instant::now());
        }
        self.poll_ipc(ctx);
        self.tray(ctx);
        self.check_usb();
        self.first_run_prompt();
        let before = self.theme.clone();
        let before_id = self.theme_id.clone();

        // preview texture from the render engine (same frame that goes to the LCD)
        {
            let p = self.engine.preview.lock().unwrap();
            if p.seq != self.tex_seq && p.w > 0 {
                let img = egui::ColorImage::from_rgba_premultiplied([p.w, p.h], &p.rgba);
                self.tex_seq = p.seq;
                match &mut self.tex {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.tex = Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR)),
                }
            }
        }

        self.top_bar(ctx);
        self.bottom_bar(ctx);
        self.left_panel(ctx);
        self.right_panel(ctx);
        let mut drop_at = None;
        egui::CentralPanel::default().frame(egui::Frame::none()).show(ctx, |ui| {
            let grid = self.s.snap_grid;
            let out = self.canvas.ui(ui, self.tex.as_ref(), &mut self.theme, &mut self.sel, grid);
            if let Some(a) = out.action {
                self.act(a);
            }
            drop_at = out.drop_at;
        });
        self.handle_drops(ctx, drop_at);
        self.keyboard(ctx);
        self.settings_window(ctx);
        self.help_window(ctx);
        self.cpu_help_window(ctx);
        self.usb_window(ctx);
        if self.cube_present() {
            self.face_videos.ui(ctx, &self.faces);
        }
        self.modals(ctx);
        if let Some(t) = self.pending_toast.take() {
            self.toast(t);
        }

        if self.theme != before {
            self.last_change = Instant::now();
            // a theme switch, delete, or rename is not an edit of the theme's content
            let mut renamed = before.clone();
            renamed.name = self.theme.name.clone();
            if self.theme_id == before_id && renamed != self.theme {
                self.copy_on_write();
            }
            self.push_engine();
        }
        self.commit_if_idle(ctx);
        // autosave shortly after the last edit
        if (self.theme != self.saved || self.s != self.saved_settings) && self.last_change.elapsed() > Duration::from_millis(1200) && !ctx.input(|i| i.pointer.any_down()) {
            self.save_now();
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.save_now();
        }
        // repaint: fast while animating/interacting, slow otherwise (keeps CPU low)
        let animated = self.theme.animated();
        ctx.request_repaint_after(Duration::from_millis(if animated { 33 } else { 250 }));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_now();
    }
}
