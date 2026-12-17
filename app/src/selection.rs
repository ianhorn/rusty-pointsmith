//! The Classify tool in the 3D and Plan views: draw an outline, select the points
//! under it, then reclassify them (with the same From / To controls as the profile).

use eframe::egui;
use eframe::egui_wgpu::RenderState;

use crate::{App, View, point_in_polygon};

/// Most corners a Classify outline may have.
const MAX_CORNERS: usize = 64;

impl App {
    /// Whether point `i` is hidden by the class list, the flag filter or the area box.
    pub(crate) fn point_hidden(&self, i: usize) -> bool {
        let Some(cloud) = &self.cloud else {
            return true;
        };
        self.imagery.hidden[cloud.classes[i] as usize]
            || cloud.flags[i] & self.exclude_flags != 0
            || self.outside_crop(cloud.positions[i])
    }

    /// Add a corner to the outline being drawn, unless it repeats the previous one.
    pub(crate) fn add_cls_corner(&mut self, p: [f32; 3], min_dist: f32) {
        if self.cls_draft.len() >= MAX_CORNERS {
            self.status = format!("An outline can have at most {MAX_CORNERS} corners");
            return;
        }
        if let Some(last) = self.cls_draft.last()
            && (0..3).map(|i| (last[i] - p[i]).powi(2)).sum::<f32>().sqrt() < min_dist
        {
            return;
        }
        self.cls_draft.push(p);
    }

    /// Double-click or Enter closes the outline; Backspace removes the last corner.
    pub(crate) fn cls_keys(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        active: bool,
        view: View,
        rect: egui::Rect,
    ) {
        if !active || ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (enter, backspace) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Backspace),
            )
        });
        if (response.double_clicked_by(egui::PointerButton::Primary) || enter)
            && self.cls_draft.len() >= 3
        {
            self.finish_selection(view, rect);
        }
        if backspace {
            self.cls_draft.pop();
        }
    }

    /// Close the outline and select the points under it: in Plan, those whose position is
    /// inside it; in 3D, those whose position on screen is inside it (as you see it now).
    pub(crate) fn finish_selection(&mut self, view: View, rect: egui::Rect) {
        let poly = std::mem::take(&mut self.cls_draft);
        if poly.len() < 3 {
            return;
        }
        let Some(cloud) = &self.cloud else { return };
        let mut out: Vec<u32> = Vec::new();
        match view {
            View::Plan => {
                let xy: Vec<[f32; 2]> = poly.iter().map(|p| [p[0], p[1]]).collect();
                let (lo, hi) = xy
                    .iter()
                    .fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), p| {
                        (
                            [lo[0].min(p[0]), lo[1].min(p[1])],
                            [hi[0].max(p[0]), hi[1].max(p[1])],
                        )
                    });
                for (i, p) in cloud.positions.iter().enumerate() {
                    if p[0] < lo[0] || p[0] > hi[0] || p[1] < lo[1] || p[1] > hi[1] {
                        continue;
                    }
                    if point_in_polygon([p[0], p[1]], &xy) && !self.point_hidden(i) {
                        out.push(i as u32);
                    }
                }
            }
            View::Scene => {
                let screen: Option<Vec<[f32; 2]>> = poly
                    .iter()
                    .map(|p| self.camera.project(*p, rect).map(|s| [s.x, s.y]))
                    .collect();
                let Some(screen) = screen else {
                    self.status = "Part of that outline is behind the camera; try again".into();
                    return;
                };
                let (lo, hi) = screen
                    .iter()
                    .fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), p| {
                        (
                            [lo[0].min(p[0]), lo[1].min(p[1])],
                            [hi[0].max(p[0]), hi[1].max(p[1])],
                        )
                    });
                let m = self.camera.view_proj(rect.width() / rect.height().max(1.0));
                let (cx, cy) = (rect.center().x, rect.center().y);
                let (hw, hh) = (rect.width() * 0.5, rect.height() * 0.5);
                for (i, p) in cloud.positions.iter().enumerate() {
                    let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
                    if w <= 1e-6 {
                        continue;
                    }
                    let x =
                        cx + (m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0]) / w * hw;
                    let y =
                        cy - (m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1]) / w * hh;
                    if x < lo[0] || x > hi[0] || y < lo[1] || y > hi[1] {
                        continue;
                    }
                    if point_in_polygon([x, y], &screen) && !self.point_hidden(i) {
                        out.push(i as u32);
                    }
                }
            }
            View::Profile => return,
        }
        self.set_selection(out, view, poly);
    }

    /// Make `out` the current selection (with its outline, if any).
    pub(crate) fn set_selection(&mut self, out: Vec<u32>, view: View, poly: Vec<[f32; 3]>) {
        self.status = format!("{} points selected", out.len());
        self.selection = out;
        self.cls_poly = poly;
        self.sel_view = view;
        self.sel_gen = self.sel_gen.wrapping_add(1);
        // Start the optional height limit at the selection's own range.
        if let Some(cloud) = &self.cloud {
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for &i in &self.selection {
                let z = cloud.positions[i as usize][2];
                lo = lo.min(z);
                hi = hi.max(z);
            }
            if lo <= hi {
                self.sel_zlo = cloud.origin[2] + lo as f64;
                self.sel_zhi = cloud.origin[2] + hi as f64;
            }
        }
    }

    /// The selected points that pass the From classes and the height limit.
    pub(crate) fn selection_matching(&self) -> Vec<u32> {
        let Some(cloud) = &self.cloud else {
            return Vec::new();
        };
        self.selection
            .iter()
            .copied()
            .filter(|&i| {
                let i = i as usize;
                (self.from.is_empty() || self.from.contains(&cloud.classes[i]))
                    && (!self.sel_limit_z || {
                        let z = cloud.origin[2] + cloud.positions[i][2] as f64;
                        z >= self.sel_zlo && z <= self.sel_zhi
                    })
            })
            .collect()
    }

    /// The number of selected points that would change, recomputed only when needed.
    pub(crate) fn selection_count(&mut self) -> usize {
        let key = (
            self.sel_gen,
            self.from.clone(),
            self.sel_limit_z,
            self.sel_zlo.to_bits(),
            self.sel_zhi.to_bits(),
        );
        if self.sel_key.as_ref() != Some(&key) {
            self.sel_count = self.selection_matching().len();
            self.sel_key = Some(key);
        }
        self.sel_count
    }

    pub(crate) fn apply_selection(&mut self, state: &RenderState) {
        let indices = self.selection_matching();
        self.apply_indices(state, &indices);
        self.sel_key = None;
        // A brush or stamp that applies on release starts fresh each time.
        if self.auto_apply && self.shape.can_auto_apply() {
            self.clear_selection();
        }
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection.clear();
        self.cls_poly.clear();
        self.cls_draft.clear();
        self.cls_drag = None;
        self.sel_gen = self.sel_gen.wrapping_add(1);
    }
}
