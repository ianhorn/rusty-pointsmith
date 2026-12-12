//! Coordinates under the mouse, shown in the corner of the pane it is over.

use std::time::Duration;

use eframe::egui::{self, Color32};

use crate::{App, View};

/// How long the mouse must rest before the point under it is looked up, in seconds.
/// The lookup goes through every point, which is too slow to repeat while the mouse moves.
const REST: f64 = 0.1;

/// The last point looked up under the cursor in one pane.
#[derive(Default)]
pub struct PointLookup {
    /// Everything the answer depends on: cursor, camera, edits and visible classes.
    key: Vec<u32>,
    since: f64,
    /// `None` until looked up, then the point's position if there was one.
    found: Option<Option<[f32; 3]>>,
}

impl App {
    /// Write the file coordinates under the cursor in the bottom left corner of the pane.
    pub(crate) fn cursor_readout(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        response: &egui::Response,
        rect: egui::Rect,
        view: View,
    ) {
        let Some(origin) = self.cloud.as_ref().map(|c| c.origin) else {
            return;
        };
        let Some(pos) = response.hover_pos().or_else(|| demo_cursor(rect)) else {
            return;
        };
        let at = |axis: usize, v: f32| origin[axis] + v as f64;
        let text = match view {
            View::Scene => {
                let mvp = self.camera.view_proj(rect.width() / rect.height().max(1.0));
                let key = mvp.iter().flatten().copied().chain([pos.x, pos.y]);
                let found = self.point_under(ui, 0, key, |app| app.pick_index(pos, rect));
                let Some(p) = found else {
                    return;
                };
                self.position_lines(at(0, p[0]), at(1, p[1]), Some(at(2, p[2])), "")
            }
            View::Plan => {
                let w = self.plan_cam.screen_to_world(pos, rect);
                let key = [w[0], w[1], self.plan_cam.half_h];
                let top = self.point_under(ui, 1, key.into_iter(), |app| app.pick_plan(pos, rect));
                self.position_lines(at(0, w[0]), at(1, w[1]), top.map(|p| at(2, p[2])), "")
            }
            View::Profile => {
                let Some(profile) = &self.profile else {
                    return;
                };
                let [along, z] = profile.cam.screen_to_world(pos, rect);
                let (a, b, _) = profile.key;
                let w = along_line(a, b, along);
                let (x, y) = (at(0, w[0]), at(1, w[1]));
                format!(
                    "Elev {:.2}   Along {along:.2}\n{}",
                    at(2, z),
                    self.position_lines(x, y, None, "  on the section line")
                )
            }
        };
        let galley = painter.layout_no_wrap(text, egui::FontId::monospace(13.0), Color32::WHITE);
        let corner = rect.left_bottom() + egui::vec2(12.0, -12.0 - galley.size().y);
        painter.rect_filled(
            egui::Rect::from_min_size(corner, galley.size()).expand(5.0),
            4.0,
            Color32::from_black_alpha(190),
        );
        painter.galley(corner, galley, Color32::WHITE);
    }

    /// The file coordinates, then latitude and longitude in decimal degrees when the
    /// file's coordinate system is known. `note` follows the file coordinates.
    fn position_lines(&self, x: f64, y: f64, z: Option<f64>, note: &str) -> String {
        let mut text = xyz_line(x, y, z) + note;
        // A file already in degrees shows them as X and Y.
        if !is_degrees(x, y)
            && let Some(proj) = self.imagery.projection()
        {
            let (lon, lat) = proj.to_lonlat(x, y);
            text.push_str(&format!("\nLat {lat:.7}   Lon {lon:.7}"));
        }
        text
    }

    /// The point `find` picks under the cursor in pane `slot`, once the mouse has rested.
    fn point_under(
        &mut self,
        ui: &egui::Ui,
        slot: usize,
        camera_and_cursor: impl Iterator<Item = f32>,
        find: impl FnOnce(&App) -> Option<usize>,
    ) -> Option<[f32; 3]> {
        let mut key: Vec<u32> = camera_and_cursor.map(f32::to_bits).collect();
        key.extend(self.imagery.visible_mask());
        key.extend([self.undo.len() as u32, u32::from(self.exclude_flags)]);
        let now = ui.input(|i| i.time);
        if self.lookups[slot].key != key {
            self.lookups[slot] = PointLookup {
                key,
                since: now,
                found: None,
            };
        }
        if self.lookups[slot].found.is_none() {
            if now - self.lookups[slot].since < REST || ui.input(|i| i.pointer.any_down()) {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(REST));
                return None;
            }
            let found =
                find(self).and_then(|i| self.cloud.as_ref().map(|cloud| cloud.positions[i]));
            self.lookups[slot].found = Some(found);
        }
        self.lookups[slot].found.flatten()
    }
}

/// Developer hook: `LIDAR_DEMO_CURSOR=0.5,0.5` rests a pretend cursor at that fraction of
/// every pane, so a screenshot can show the readout.
fn demo_cursor(rect: egui::Rect) -> Option<egui::Pos2> {
    let v = std::env::var("LIDAR_DEMO_CURSOR").ok()?;
    let (x, y) = v.split_once(',')?;
    let (x, y): (f32, f32) = (x.parse().ok()?, y.parse().ok()?);
    Some(rect.min + egui::vec2(x * rect.width(), y * rect.height()))
}

/// The point `along` units from `a` on the way to `b`.
fn along_line(a: [f32; 2], b: [f32; 2], along: f32) -> [f32; 2] {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy);
    if len < 1e-6 {
        return a;
    }
    [a[0] + dx / len * along, a[1] + dy / len * along]
}

fn is_degrees(x: f64, y: f64) -> bool {
    x.abs() <= 180.0 && y.abs() <= 90.0
}

/// "X ..  Y ..  Z ..", with more decimals when the coordinates look like degrees.
fn xyz_line(x: f64, y: f64, z: Option<f64>) -> String {
    let decimals = if is_degrees(x, y) { 7 } else { 2 };
    let mut text = format!("X {x:.decimals$}   Y {y:.decimals$}");
    if let Some(z) = z {
        text.push_str(&format!("   Z {z:.2}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_distance_along_the_section_becomes_a_map_position() {
        assert_eq!(along_line([10.0, 20.0], [13.0, 24.0], 5.0), [13.0, 24.0]);
        assert_eq!(along_line([10.0, 20.0], [13.0, 24.0], 0.0), [10.0, 20.0]);
        assert_eq!(along_line([1.0, 1.0], [1.0, 1.0], 4.0), [1.0, 1.0]);
    }

    #[test]
    fn degrees_get_more_decimals_than_projected_units() {
        assert_eq!(
            xyz_line(5_000_000.5, 3_900_000.25, Some(912.3)),
            "X 5000000.50   Y 3900000.25   Z 912.30"
        );
        assert_eq!(xyz_line(-84.5, 38.25, None), "X -84.5000000   Y 38.2500000");
    }
}
