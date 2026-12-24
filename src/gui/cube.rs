//! Rotatable 3D preview of the MineCube: each screen face shows the frame its render engine is
//! sending, placed as seen from the front of the PC (Top's bottom edge touches Front, the side
//! faces stand upright). Drag rotates the cube, double-click resets the view. The back and
//! bottom have no screen and are drawn plain. A face paused for its standby video is drawn dark
//! and labelled, because its video plays on the face itself.

use crate::faces::Face;
use eframe::egui::{self, Color32, Mesh, Pos2, Sense, TextureHandle, TextureId, Vec2};

const YAW: f32 = -0.6;
const PITCH: f32 = 0.45;
/// How long the cube takes to turn to a chosen side.
const TURN_SECS: f32 = 0.8;

type V3 = [f32; 3];

/// Corners of a face in 3D (unit cube, x right, y up, z toward the viewer), in the order
/// top-left, top-right, bottom-right, bottom-left of the picture shown on it.
const FRONT: [V3; 4] = [[-1.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, -1.0, 1.0], [-1.0, -1.0, 1.0]];
const RIGHT: [V3; 4] = [[1.0, 1.0, 1.0], [1.0, 1.0, -1.0], [1.0, -1.0, -1.0], [1.0, -1.0, 1.0]];
const TOP: [V3; 4] = [[-1.0, 1.0, -1.0], [1.0, 1.0, -1.0], [1.0, 1.0, 1.0], [-1.0, 1.0, 1.0]];
const LEFT: [V3; 4] = [[-1.0, 1.0, -1.0], [-1.0, 1.0, 1.0], [-1.0, -1.0, 1.0], [-1.0, -1.0, -1.0]];
const BACK: [V3; 4] = [[1.0, 1.0, -1.0], [-1.0, 1.0, -1.0], [-1.0, -1.0, -1.0], [1.0, -1.0, -1.0]];
const BOTTOM: [V3; 4] = [[-1.0, -1.0, 1.0], [1.0, -1.0, 1.0], [1.0, -1.0, -1.0], [-1.0, -1.0, -1.0]];

/// Screen face label and its corners.
const SCREENS: [(&str, [V3; 4]); 4] = [("USB1", FRONT), ("USB2", RIGHT), ("USB3", TOP), ("USB4", LEFT)];

pub struct CubeView {
    yaw: f32,
    pitch: f32,
    tex: Vec<(String, TextureHandle, u64)>,
    /// Screen face last chosen (the editor opens on Front).
    clicked: Option<&'static str>,
    /// Turn in progress after a side was chosen: start view, end view (yaw, pitch), start time.
    target: Option<((f32, f32), (f32, f32), std::time::Instant)>,
    /// Every screen face is chosen (the editor's "All" tab).
    all: bool,
}

/// View that shows a screen face head-on, turned slightly so the cube still reads as 3D.
fn view_of(label: &str) -> (f32, f32) {
    use std::f32::consts::FRAC_PI_2;
    match label {
        "USB2" => (YAW - FRAC_PI_2 + 0.25, 0.3),
        "USB3" => (YAW + 0.25, 1.2),
        "USB4" => (YAW + FRAC_PI_2 + 0.25, 0.3),
        _ => (YAW + 0.25, 0.3),
    }
}

/// Highlight and corner label colour: the green of the connected face names in the top bar.
const MARK: Color32 = Color32::from_rgb(80, 220, 120);

impl Default for CubeView {
    fn default() -> Self {
        Self { yaw: YAW, pitch: PITCH, tex: Vec::new(), clicked: Some("USB1"), target: None, all: false }
    }
}

fn rotate(p: V3, yaw: f32, pitch: f32) -> V3 {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let x = p[0] * cy + p[2] * sy;
    let z = -p[0] * sy + p[2] * cy;
    let y = p[1] * cp - z * sp;
    let z = p[1] * sp + z * cp;
    [x, y, z]
}

/// Whether a face (corners in picture order) points toward the viewer after rotation. A face
/// seen almost edge-on counts as hidden, so it is not drawn as a sliver.
fn facing(c: &[V3; 4], yaw: f32, pitch: f32) -> bool {
    let r: Vec<V3> = c.iter().map(|&p| rotate(p, yaw, pitch)).collect();
    let a = [r[1][0] - r[0][0], r[1][1] - r[0][1]];
    let b = [r[3][0] - r[0][0], r[3][1] - r[0][1]];
    // picture order runs clockwise on screen when the face is seen from the front
    // a face seen straight on gives -4 (two units by two units)
    a[0] * b[1] - a[1] * b[0] < -0.15
}

/// Label of the screen face turned most toward the viewer.
fn most_facing(yaw: f32, pitch: f32) -> &'static str {
    let toward = |c: &[V3; 4]| rotate([0, 1, 2].map(|k| c.iter().map(|p| p[k]).sum::<f32>() / 4.0), yaw, pitch)[2];
    SCREENS.iter().max_by(|a, b| toward(&a.1).total_cmp(&toward(&b.1))).map(|s| s.0).unwrap_or("USB1")
}

/// Whether `p` lies inside the convex quad `q` (screen points in drawing order).
fn inside(q: &[Pos2], p: Pos2) -> bool {
    let side = |a: Pos2, b: Pos2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    let s: Vec<f32> = (0..q.len()).map(|i| side(q[i], q[(i + 1) % q.len()])).collect();
    s.iter().all(|&v| v >= 0.0) || s.iter().all(|&v| v <= 0.0)
}

/// Brightness for a face from how directly it faces the viewer.
fn light(c: &[V3; 4], yaw: f32, pitch: f32) -> f32 {
    let center: V3 = [0, 1, 2].map(|k| c.iter().map(|p| p[k]).sum::<f32>() / 4.0);
    let n = rotate(center, yaw, pitch);
    0.55 + 0.45 * n[2].clamp(0.0, 1.0)
}

impl CubeView {
    /// Marks a screen face as the chosen one and turns the cube to show it.
    pub fn show(&mut self, label: &str) {
        let Some(&(l, _)) = SCREENS.iter().find(|s| s.0 == label) else { return };
        self.clicked = Some(l);
        self.all = false;
        self.turn_to(view_of(l));
    }

    /// Marks every screen face as chosen and turns to the view that shows the most of them.
    pub fn show_all(&mut self) {
        self.clicked = None;
        self.all = true;
        self.turn_to((YAW, PITCH));
    }

    fn turn_to(&mut self, (mut yaw, pitch): (f32, f32)) {
        // turn the short way round
        let full = std::f32::consts::TAU;
        while yaw - self.yaw > full / 2.0 {
            yaw -= full;
        }
        while self.yaw - yaw > full / 2.0 {
            yaw += full;
        }
        self.target = Some(((self.yaw, self.pitch), (yaw, pitch), std::time::Instant::now()));
    }

    fn texture(&mut self, ctx: &egui::Context, face: &Face) -> Option<TextureId> {
        let p = face.engine.preview.lock().unwrap();
        if p.w == 0 {
            return None;
        }
        let slot = self.tex.iter().position(|(l, _, _)| *l == face.label);
        match slot {
            Some(i) => {
                if self.tex[i].2 != p.seq {
                    let img = egui::ColorImage::from_rgba_premultiplied([p.w, p.h], &p.rgba);
                    self.tex[i].1.set(img, egui::TextureOptions::LINEAR);
                    self.tex[i].2 = p.seq;
                }
                Some(self.tex[i].1.id())
            }
            None => {
                let img = egui::ColorImage::from_rgba_premultiplied([p.w, p.h], &p.rgba);
                let h = ctx.load_texture(format!("cube-{}", face.label), img, egui::TextureOptions::LINEAR);
                let id = h.id();
                self.tex.push((face.label.clone(), h, p.seq));
                Some(id)
            }
        }
    }

    /// Draws the cube in a square as wide as the panel. `paused` lists the labels of faces
    /// showing their standby video. Returns the label of a screen face that was clicked.
    pub fn ui(&mut self, ui: &mut egui::Ui, faces: &[Face], paused: &[String]) -> Option<String> {
        let side = ui.available_width().min(260.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click_and_drag());
        if resp.dragged() {
            let d = resp.drag_delta();
            self.yaw += d.x * 0.01;
            self.pitch = (self.pitch + d.y * 0.01).clamp(-1.5, 1.5);
            self.target = None;
        }
        if resp.double_clicked() {
            self.yaw = YAW;
            self.pitch = PITCH;
            self.target = None;
        }
        if let Some(((fy, fp), (ty, tp), start)) = self.target {
            let t = (start.elapsed().as_secs_f32() / TURN_SECS).min(1.0);
            // ease in and out
            let e = t * t * (3.0 - 2.0 * t);
            self.yaw = fy + (ty - fy) * e;
            self.pitch = fp + (tp - fp) * e;
            if t >= 1.0 {
                self.target = None;
            }
            ui.ctx().request_repaint();
        }
        let click = if resp.clicked() { resp.interact_pointer_pos() } else { None };
        resp.on_hover_text(crate::i18n::t("Click a face to edit it; drag to turn the cube; double-click resets the view."));
        let mut picked = None;
        let (yaw, pitch) = (self.yaw, self.pitch);
        let facing_now = most_facing(yaw, pitch);
        let mut outlines: Vec<(Vec<Pos2>, &'static str)> = Vec::new();
        let scale = side / 2.0 / 1.75;
        let center = rect.center();
        let to_screen = |p: V3| -> Pos2 {
            let r = rotate(p, yaw, pitch);
            center + Vec2::new(r[0], -r[1]) * scale
        };
        let painter = ui.painter_at(rect);
        let uv = [Pos2::new(0.0, 0.0), Pos2::new(1.0, 0.0), Pos2::new(1.0, 1.0), Pos2::new(0.0, 1.0)];
        // a plain face samples the white texel; a picture face maps the whole picture
        let quad = |mesh: &mut Mesh, c: &[V3; 4], color: Color32, picture: bool| {
            let base = mesh.vertices.len() as u32;
            for k in 0..4 {
                let uv = if picture { uv[k] } else { egui::epaint::WHITE_UV };
                mesh.vertices.push(egui::epaint::Vertex { pos: to_screen(c[k]), uv, color });
            }
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        };
        let shade = |c: &[V3; 4], rgb: [u8; 3]| {
            let l = light(c, yaw, pitch);
            Color32::from_rgb((rgb[0] as f32 * l) as u8, (rgb[1] as f32 * l) as u8, (rgb[2] as f32 * l) as u8)
        };
        for c in [BACK, BOTTOM] {
            if facing(&c, yaw, pitch) {
                let mut m = Mesh::default();
                quad(&mut m, &c, shade(&c, [70, 72, 78]), false);
                painter.add(m);
            }
        }
        for (label, c) in SCREENS {
            if !facing(&c, yaw, pitch) {
                continue;
            }
            let face = faces.iter().find(|f| f.label == label);
            let is_paused = paused.iter().any(|p| p == label);
            let tex = if is_paused { None } else { face.and_then(|f| self.texture(ui.ctx(), f)) };
            match tex {
                Some(id) => {
                    let mut m = Mesh::with_texture(id);
                    quad(&mut m, &c, shade(&c, [255, 255, 255]), true);
                    painter.add(m);
                }
                None => {
                    let mut m = Mesh::default();
                    quad(&mut m, &c, shade(&c, [24, 30, 44]), false);
                    painter.add(m);
                    let mid = to_screen([0, 1, 2].map(|k| c.iter().map(|p| p[k]).sum::<f32>() / 4.0));
                    let text = if face.is_none() {
                        crate::i18n::t("not connected")
                    } else if is_paused {
                        crate::i18n::t("standby")
                    } else {
                        crate::i18n::t("no picture yet")
                    };
                    painter.text(mid, egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(13.0), Color32::LIGHT_GRAY);
                }
            }
            let pts: Vec<Pos2> = c.iter().map(|&p| to_screen(p)).collect();
            if click.is_some_and(|p| inside(&pts, p)) {
                picked = Some(label.to_string());
                self.clicked = Some(label);
                self.all = false;
            }
            painter.add(egui::Shape::closed_line(pts.clone(), egui::Stroke::new(1.0_f32, Color32::from_gray(90))));
            outlines.push((pts, label));
        }
        // drawn last so neighbouring faces do not cover the highlights: the clicked face gets a
        // solid outline, the face turned most toward the viewer a dashed one
        for (pts, label) in &outlines {
            if self.all || Some(*label) == self.clicked {
                painter.add(egui::Shape::closed_line(pts.clone(), egui::Stroke::new(2.5_f32, MARK)));
            } else if *label == facing_now {
                let mut ring = pts.clone();
                ring.push(pts[0]);
                painter.extend(egui::Shape::dashed_line(&ring, egui::Stroke::new(2.0_f32, MARK), 6.0, 4.0));
            }
        }
        // under the square: the side turned most toward the viewer on the left, the chosen side
        // on the right
        let chosen = if self.all { Some(crate::i18n::t("All").to_string()) } else { self.clicked.map(crate::faces::face_name) };
        let (row, _) = ui.allocate_exact_size(Vec2::new(side, 18.0), Sense::hover());
        let font = egui::FontId::proportional(14.0);
        let names = ui.painter_at(row);
        if !self.all && self.clicked == Some(facing_now) {
            names.text(row.center(), egui::Align2::CENTER_CENTER, format!("{} {}", crate::i18n::t("Facing and selected:"), crate::faces::face_name(facing_now)), font, MARK);
        } else {
            names.text(row.left_center(), egui::Align2::LEFT_CENTER, format!("{} {}", crate::i18n::t("Facing:"), crate::faces::face_name(facing_now)), font.clone(), MARK);
            if let Some(c) = chosen {
                names.text(row.right_center(), egui::Align2::RIGHT_CENTER, format!("{} {}", crate::i18n::t("Selected:"), c), font, MARK);
            }
        }
        // the face pictures change with every rendered frame
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_view_shows_front_top_and_one_side() {
        let shown: Vec<&str> = SCREENS.iter().filter(|(_, c)| facing(c, YAW, PITCH)).map(|(l, _)| *l).collect();
        assert!(shown.contains(&"USB1"));
        assert!(shown.contains(&"USB3"));
        assert_eq!(shown.len(), 3);
        assert!(!facing(&BACK, YAW, PITCH));
        assert!(!facing(&BOTTOM, YAW, PITCH));
    }

    #[test]
    fn picks_the_face_turned_most_toward_the_viewer() {
        assert_eq!(most_facing(0.0, 0.0), "USB1");
        assert_eq!(most_facing(0.0, 1.4), "USB3");
        assert_eq!(most_facing(-1.4, 0.0), "USB2");
        assert_eq!(most_facing(1.4, 0.0), "USB4");
    }

    #[test]
    fn each_chosen_view_faces_its_side() {
        for (label, _) in SCREENS {
            let (yaw, pitch) = view_of(label);
            assert_eq!(most_facing(yaw, pitch), label);
        }
    }

    #[test]
    fn edge_on_faces_are_hidden() {
        // looking straight at Front: the four neighbours are edge-on
        assert!(facing(&FRONT, 0.0, 0.0));
        for c in [RIGHT, LEFT, TOP, BOTTOM] {
            assert!(!facing(&c, 0.0, 0.0));
        }
    }

    #[test]
    fn hit_test_finds_points_inside_a_quad() {
        let q = [Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0), Pos2::new(10.0, 10.0), Pos2::new(0.0, 10.0)];
        assert!(inside(&q, Pos2::new(5.0, 5.0)));
        assert!(!inside(&q, Pos2::new(15.0, 5.0)));
    }

    #[test]
    fn opposite_faces_never_show_together() {
        for i in 0..36 {
            let yaw = i as f32 * 0.17;
            for pitch in [-1.2f32, -0.4, 0.3, 1.1] {
                assert!(!(facing(&FRONT, yaw, pitch) && facing(&BACK, yaw, pitch)));
                assert!(!(facing(&LEFT, yaw, pitch) && facing(&RIGHT, yaw, pitch)));
                assert!(!(facing(&TOP, yaw, pitch) && facing(&BOTTOM, yaw, pitch)));
            }
        }
    }
}
