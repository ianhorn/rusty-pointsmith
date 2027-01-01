//! Opening tiles: drag and drop onto the window, and a confirmation before
//! unsaved edits would be thrown away (for drops and File > Open alike).

use eframe::egui::{self, Color32, RichText};

use crate::App;

/// Whether `path` is a virtual point cloud.
pub fn is_vpc(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vpc"))
}

/// Whether `path` looks like a point cloud this app opens.
pub fn is_point_cloud(path: &std::path::Path) -> bool {
    is_vpc(path)
        || crate::project::is_project(path)
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("las") || e.eq_ignore_ascii_case("laz"))
}

impl App {
    /// Open `path` now, or ask first if the open tile has unsaved edits.
    pub(crate) fn request_open(&mut self, path: String) {
        let unsaved = self.cloud.as_ref().map_or(0, |c| c.unsaved_count());
        if unsaved > 0 {
            self.pending_open = Some(path);
        } else {
            self.open_now = Some(path);
        }
    }

    /// Files dragged over or dropped on the window: highlight while dragging, and
    /// open the first LAS/LAZ file dropped.
    pub(crate) fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let (hovered, dropped) = ctx.input(|i| {
            (
                i.raw
                    .hovered_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect::<Vec<_>>(),
                i.raw
                    .dropped_files
                    .iter()
                    .map(|f| f.path().to_path_buf())
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect::<Vec<_>>(),
            )
        });
        if !hovered.is_empty() {
            // Some systems don't say which files are being dragged until they're dropped.
            let ok = hovered.iter().any(|p| is_point_cloud(p));
            let text = if ok {
                "Drop to open the point cloud"
            } else {
                "Drop a .las, .laz or .vpc file to open it"
            };
            let rect = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::NULL.with("drop_overlay"),
            ));
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(150));
            painter.rect_stroke(
                rect.shrink(12.0),
                8.0,
                egui::Stroke::new(3.0, crate::chrome::ACCENT),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(24.0),
                Color32::WHITE,
            );
        }
        if dropped.is_empty() {
            return;
        }
        match dropped.iter().find(|p| is_point_cloud(p)) {
            Some(p) => {
                let others = dropped.iter().filter(|q| is_point_cloud(q)).count() - 1;
                self.request_open(p.to_string_lossy().into_owned());
                if others > 0 {
                    self.status = format!(
                        "Opening {}; the other {others} dropped file(s) were ignored",
                        p.display()
                    );
                }
            }
            None => self.status = "Only .las, .laz and .vpc files can be opened".into(),
        }
    }

    /// "Discard unsaved edits?" before opening another tile.
    pub(crate) fn confirm_open_window(&mut self, ctx: &egui::Context) {
        let Some(path) = self.pending_open.clone() else {
            return;
        };
        let unsaved = self.cloud.as_ref().map_or(0, |c| c.unsaved_count());
        let name = std::path::Path::new(&path)
            .file_name()
            .map_or(path.clone(), |n| n.to_string_lossy().into_owned());
        let mut choice: Option<bool> = None;
        egui::Modal::new(egui::Id::NULL.with("confirm_open")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Open another tile?");
            ui.add_space(4.0);
            ui.label(format!(
                "The open tile has {} unsaved {}. Opening {name} will discard {}.",
                crate::chrome::group(unsaved as u64),
                if unsaved == 1 { "edit" } else { "edits" },
                if unsaved == 1 { "it" } else { "them" },
            ));
            ui.label(RichText::new("Save first with Ctrl+S if you want to keep them.").weak());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .button(
                        RichText::new("Discard and open").color(Color32::from_rgb(255, 150, 120)),
                    )
                    .clicked()
                {
                    choice = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    choice = Some(false);
                }
            });
        });
        match choice {
            Some(true) => {
                self.pending_open = None;
                self.open_now = Some(path);
            }
            Some(false) => {
                self.pending_open = None;
                self.pending_project = None;
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_point_cloud_files() {
        for ok in [
            "a.las",
            "b.LAZ",
            r"D:\x\N091E300_LAS_Phase3.las",
            "/t/tile.Las",
            "county.vpc",
        ] {
            assert!(is_point_cloud(std::path::Path::new(ok)), "{ok}");
        }
        for no in ["a.tif", "las", "notes.las.txt", "a.copc"] {
            assert!(!is_point_cloud(std::path::Path::new(no)), "{no}");
        }
    }
}
