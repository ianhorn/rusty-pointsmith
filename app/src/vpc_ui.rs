//! Choosing which tiles of a virtual point cloud (`.vpc`) to load.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText};
use eframe::egui_wgpu::RenderState;
use pointsmith_core::PointCloud;
use pointsmith_core::vpc::{self, VpcTile};

use crate::App;
use crate::chrome::group;

/// With more points than this, nothing is ticked to start with.
const TICK_ALL_UP_TO: u64 = 50_000_000;
/// Rough memory needed per point, for the estimate shown.
const BYTES_PER_POINT: f64 = 40.0;

/// The tile list being shown.
pub struct VpcPick {
    path: PathBuf,
    tiles: Vec<VpcTile>,
    ticked: Vec<bool>,
}

impl App {
    /// Read the `.vpc` at `path` and ask which of its tiles to load.
    pub(crate) fn choose_tiles(&mut self, path: &str) {
        match vpc::read(Path::new(path)) {
            Ok(tiles) => {
                let total: u64 = tiles.iter().filter_map(|t| t.count).sum();
                let ticked = tiles
                    .iter()
                    .map(|t| t.problem.is_none() && total <= TICK_ALL_UP_TO)
                    .collect();
                self.vpc_pick = Some(VpcPick {
                    path: path.into(),
                    tiles,
                    ticked,
                });
            }
            Err(e) => self.status = format!("Failed to open {path}: {e}"),
        }
    }

    pub(crate) fn vpc_window(&mut self, ctx: &egui::Context, state: Option<&RenderState>) {
        let Some(pick) = &mut self.vpc_pick else {
            return;
        };
        // Developer hook: load the ticked tiles without clicking.
        let mut load = std::env::var("LIDAR_VPC_LOAD").is_ok();
        let mut cancel = false;
        let max_h = (ctx.content_rect().height() - 260.0).max(160.0);
        egui::Modal::new(egui::Id::NULL.with("vpc_tiles")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Choose tiles to load");
            ui.label(RichText::new(pick.path.display().to_string()).weak());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("All").clicked() {
                    for (t, on) in pick.tiles.iter().zip(&mut pick.ticked) {
                        *on = t.problem.is_none();
                    }
                }
                if ui.button("None").clicked() {
                    pick.ticked.fill(false);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(max_h)
                .show(ui, |ui| {
                    egui::Grid::new("tiles")
                        .num_columns(2)
                        .striped(true)
                        .show(ui, |ui| {
                            for (t, on) in pick.tiles.iter().zip(&mut pick.ticked) {
                                ui.add_enabled(
                                    t.problem.is_none(),
                                    egui::Checkbox::new(on, &t.name),
                                );
                                match t.problem {
                                    Some(why) => {
                                        ui.colored_label(Color32::from_rgb(255, 150, 120), why)
                                    }
                                    None => ui.label(
                                        t.count.map_or("point count unknown".into(), |n| {
                                            format!("{} points", group(n))
                                        }),
                                    ),
                                };
                                ui.end_row();
                            }
                        });
                });
            ui.separator();
            let chosen = pick.ticked.iter().filter(|&&on| on).count();
            let points: u64 = pick
                .tiles
                .iter()
                .zip(&pick.ticked)
                .filter(|&(_, &on)| on)
                .filter_map(|(t, _)| t.count)
                .sum();
            ui.label(format!(
                "{chosen} of {} tiles, {} points, about {:.1} GB of memory",
                pick.tiles.len(),
                group(points),
                points as f64 * BYTES_PER_POINT / 1e9
            ));
            if points > TICK_ALL_UP_TO {
                ui.colored_label(
                    Color32::from_rgb(255, 200, 90),
                    "That is a lot of points; loading may be slow or run out of memory.",
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                load |= ui
                    .add_enabled(chosen > 0, egui::Button::new("Load"))
                    .clicked();
                cancel =
                    ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        });
        if cancel {
            self.vpc_pick = None;
        } else if load
            && let Some(state) = state
            && let Some(pick) = self.vpc_pick.take()
        {
            let tiles: Vec<(usize, PathBuf)> = pick
                .tiles
                .iter()
                .zip(&pick.ticked)
                .enumerate()
                .filter(|(_, (_, on))| **on)
                .map(|(i, (t, _))| (i, t.path.clone()))
                .collect();
            let start = std::time::Instant::now();
            let name = pick.path.display().to_string();
            match PointCloud::load_vpc(&pick.path, &tiles) {
                Ok(cloud) => {
                    let file = pick.path.file_name().unwrap_or_default().to_string_lossy();
                    let what = format!("{file} ({} tiles)", tiles.len());
                    self.show_cloud(state, cloud, &what, start);
                }
                Err(e) => self.status = format!("Failed to open {name}: {e}"),
            }
        }
    }
}
