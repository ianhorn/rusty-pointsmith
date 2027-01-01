//! Choosing which tiles of a virtual point cloud (`.vpc`) to load.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{self, Color32, RichText, Stroke};
use eframe::egui_wgpu::RenderState;
use pointsmith_core::vpc::{self, VpcTile};
use pointsmith_core::{Error, PointCloud};

use crate::chrome::group;
use crate::{App, View};

/// With more points than this, nothing is ticked to start with.
const TICK_ALL_UP_TO: u64 = 50_000_000;
/// Rough memory needed per point, for the estimate shown.
const BYTES_PER_POINT: f64 = 40.0;

/// Straight pieces each edge of a tile outline is drawn in.
const EDGE_PIECES: u32 = 16;
/// The narrowest, in screen points, that a tile's name is wrapped to.
const MIN_NAME_WIDTH: f32 = 60.0;

/// A tile being loaded or unloaded, while a message covers the window.
pub struct TileJob {
    index: usize,
    load: bool,
    /// The `.vpc` it was asked for in.
    vpc: PathBuf,
    /// Frames the message has been drawn.
    frames: u32,
    /// The file being read, for a load.
    read: Option<Receiver<Result<PointCloud, Error>>>,
    done: bool,
}

impl TileJob {
    pub fn new(index: usize, load: bool, vpc: PathBuf) -> Self {
        Self {
            index,
            load,
            vpc,
            frames: 0,
            read: None,
            done: false,
        }
    }
}

/// The tile list being shown.
pub struct VpcPick {
    path: PathBuf,
    tiles: Vec<VpcTile>,
    ticked: Vec<bool>,
    /// Load at once: a project says which tiles.
    auto: bool,
}

impl App {
    /// Read the `.vpc` at `path` and ask which of its tiles to load.
    pub(crate) fn choose_tiles(&mut self, path: &str) {
        match vpc::read(Path::new(path)) {
            Ok(tiles) => {
                let total: u64 = tiles.iter().filter_map(|t| t.count).sum();
                // A project being opened names the tiles it had loaded.
                let saved = self
                    .pending_project
                    .as_ref()
                    .filter(|p| crate::project::same_file(&p.source, Path::new(path)))
                    .map(|p| p.project.tiles.clone())
                    .map(|names| {
                        tiles
                            .iter()
                            .map(|t| t.problem.is_none() && names.contains(&t.name))
                            .collect::<Vec<bool>>()
                    })
                    .filter(|ticked| ticked.iter().any(|&on| on));
                let auto = saved.is_some();
                let ticked = saved.unwrap_or_else(|| {
                    tiles
                        .iter()
                        .map(|t| t.problem.is_none() && total <= TICK_ALL_UP_TO)
                        .collect()
                });
                self.vpc_pick = Some(VpcPick {
                    path: path.into(),
                    tiles,
                    ticked,
                    auto,
                });
            }
            Err(e) => self.status = format!("Failed to open {path}: {e}"),
        }
    }

    /// Keep `vpc_list` in step with the open `.vpc`.
    fn read_tile_list(&mut self) {
        let Some(path) = self.cloud.as_ref().and_then(|c| c.vpc_path()) else {
            return;
        };
        if self.vpc_list.as_ref().is_none_or(|(p, _)| p != path) {
            let tiles = vpc::read(path).unwrap_or_default();
            self.vpc_list = Some((path.to_path_buf(), tiles));
        }
    }

    /// The open `.vpc` and its tiles, ticked when loaded, for the Layers panel.
    pub(crate) fn tile_layers(&mut self, ui: &mut egui::Ui) {
        self.read_tile_list();
        let Some(cloud) = &self.cloud else { return };
        let Some((path, tiles)) = &self.vpc_list else {
            return;
        };
        let loaded = (0..tiles.len())
            .filter(|&i| cloud.loaded_tile(i).is_some())
            .count();
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        ui.separator();
        ui.checkbox(&mut self.tile_outlines, "Tile outlines and names")
            .on_hover_text("Plan and 3D views");
        egui::CollapsingHeader::new(format!("{file} ({loaded} of {} tiles)", tiles.len()))
            .id_salt("vpc_tile_list")
            .default_open(false)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 420.0).max(120.0))
                    .show(ui, |ui| {
                        for (i, t) in tiles.iter().enumerate() {
                            let edits = cloud.loaded_tile(i);
                            let mut on = edits.is_some();
                            // Why the box cannot be changed, if it cannot.
                            let locked = match edits {
                                Some(n) if n > 0 => Some("Save your changes before unloading it"),
                                Some(_) if loaded == 1 => Some("The last tile stays loaded"),
                                Some(_) => None,
                                None => t.problem,
                            };
                            let tip = t.count.map_or(t.name.clone(), |n| {
                                format!("{}: {} points", t.name, group(n))
                            });
                            let resp = ui.add_enabled(
                                locked.is_none(),
                                egui::Checkbox::new(&mut on, &t.name),
                            );
                            if resp
                                .on_hover_text(tip)
                                .on_disabled_hover_text(locked.unwrap_or(""))
                                .changed()
                            {
                                self.tile_job = Some(TileJob::new(i, on, path.clone()));
                            }
                        }
                    });
            });
    }

    /// A box around each loaded tile with its name, over the plan or 3D view.
    pub(crate) fn draw_tile_outlines(&self, painter: &egui::Painter, rect: egui::Rect, view: View) {
        let (true, Some(cloud), Some((path, tiles))) =
            (self.tile_outlines, &self.cloud, &self.vpc_list)
        else {
            return;
        };
        if cloud.vpc_path() != Some(path.as_path()) {
            return;
        }
        let project = |x: f32, y: f32| match view {
            View::Plan => Some(self.plan_cam.world_to_screen([x, y], rect)),
            // One height for every tile, so that neighbouring outlines meet.
            View::Scene => self.camera.project([x, y, cloud.min[2]], rect),
            View::Profile => None,
        };
        let stroke = Stroke::new(1.5, Color32::from_rgb(255, 120, 220));
        let font = egui::FontId::proportional(13.0);
        for (index, min, max) in cloud.tile_bounds() {
            let corners = [
                [min[0], min[1]],
                [max[0], min[1]],
                [max[0], max[1]],
                [min[0], max[1]],
            ];
            // In pieces, so that an edge reaching behind the 3D camera still shows the rest.
            for (a, b) in corners.iter().zip(corners.iter().cycle().skip(1)) {
                let mut last = project(a[0], a[1]);
                for k in 1..=EDGE_PIECES {
                    let t = k as f32 / EDGE_PIECES as f32;
                    let next = project(a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]));
                    if let (Some(p), Some(q)) = (last, next) {
                        painter.line_segment([p, q], stroke);
                    }
                    last = next;
                }
            }
            let Some(tile) = tiles.get(index) else {
                continue;
            };
            // The name sits just inside the north edge.
            let (Some(north), Some(centre)) = (
                project(0.5 * (min[0] + max[0]), max[1]),
                project(0.5 * (min[0] + max[0]), 0.5 * (min[1] + max[1])),
            ) else {
                continue;
            };
            // The tile's size on screen.
            let on_screen: Vec<egui::Pos2> =
                corners.iter().filter_map(|c| project(c[0], c[1])).collect();
            let size = egui::Rect::from_points(&on_screen).size();
            // A long name is wrapped to the tile's width.
            let wrap = (size.x - 12.0).max(MIN_NAME_WIDTH);
            let text = painter.layout(tile.name.clone(), font.clone(), Color32::WHITE, wrap);
            // Left out when the tile is too small on screen to hold it.
            if size.x < MIN_NAME_WIDTH || size.y < text.size().y {
                continue;
            }
            let at = north + (centre - north).normalized() * (0.5 * text.size().y + 6.0);
            let label = egui::Rect::from_center_size(at, text.size());
            painter.rect_filled(label.expand(3.0), 3.0, Color32::from_black_alpha(190));
            painter.galley(label.min, text, Color32::WHITE);
        }
    }

    /// Show that a tile is loading or unloading, and do it. The message also takes any
    /// clicks, so a box cannot be ticked again while the window is busy.
    pub(crate) fn tile_job_window(&mut self, ctx: &egui::Context, state: Option<&RenderState>) {
        self.read_tile_list();
        let Some(job) = &mut self.tile_job else {
            return;
        };
        let tile = self.vpc_list.as_ref().and_then(|(_, t)| t.get(job.index));
        let cloud = self.cloud.as_ref();
        // Dropped if another file has been opened meanwhile.
        let (Some(tile), Some(cloud), Some(state)) = (tile, cloud, state) else {
            self.tile_job = None;
            return;
        };
        if cloud.vpc_path() != Some(job.vpc.as_path()) {
            self.tile_job = None;
            return;
        }
        let doing = if job.load { "Loading" } else { "Unloading" };
        egui::Modal::new(egui::Id::NULL.with("tile_job")).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{doing} {}...", tile.name));
            });
        });
        ctx.request_repaint();
        // One more frame after the work, to take the clicks made during it.
        if job.done {
            self.tile_job = None;
            return;
        }
        // The message has to be on screen before anything slow starts.
        job.frames += 1;
        if job.frames < 3 {
            return;
        }
        let read = if job.load {
            let origin = cloud.origin;
            let (index, path) = (job.index, tile.path.clone());
            let rx = job.read.get_or_insert_with(|| {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(PointCloud::read_tile(origin, index, &path));
                });
                rx
            });
            match rx.try_recv() {
                Ok(read) => Some(read),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    Some(Err(Error::Unsupported("reading the file failed".into())))
                }
            }
        } else {
            None
        };
        job.done = true;
        let index = job.index;
        self.change_tile(state, index, read);
    }

    /// Unload one tile, or take in the one just read, keeping the view and any unsaved
    /// changes.
    fn change_tile(
        &mut self,
        state: &RenderState,
        index: usize,
        read: Option<Result<PointCloud, Error>>,
    ) {
        let Some(tile) = self.vpc_list.as_ref().and_then(|(_, t)| t.get(index)) else {
            return;
        };
        let Some(cloud) = &mut self.cloud else { return };
        let load = read.is_some();
        let result = if let Some(read) = read {
            read.and_then(|extra| cloud.append_tile(extra))
        } else {
            cloud.remove_tile(index).map(|removed| {
                for rec in &mut self.undo {
                    rec.forget(&removed);
                }
                self.undo.retain(|rec| !rec.indices.is_empty());
            })
        };
        if let Err(e) = result {
            self.status = format!("{}: {e}", tile.name);
            return;
        }
        let what = if load { "Loaded" } else { "Unloaded" };
        self.status = format!(
            "{what} {}: {} points now",
            tile.name,
            group(cloud.len() as u64)
        );
        self.plan_cam.depth_z = Some((cloud.min[2], cloud.max[2]));
        // Anything that refers to points by number, or was cut from them, starts over.
        self.section_line = None;
        self.awaiting_width = false;
        self.profile = None;
        if self.view == View::Profile {
            self.view = View::Plan;
        }
        self.identified = None;
        self.lookups = Default::default();
        self.clear_selection();
        self.upload_points(state);
    }

    pub(crate) fn vpc_window(&mut self, ctx: &egui::Context, state: Option<&RenderState>) {
        let Some(pick) = &mut self.vpc_pick else {
            return;
        };
        // Developer hook: load the ticked tiles without clicking.
        let mut load = pick.auto || std::env::var("LIDAR_VPC_LOAD").is_ok();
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
                    // Developer hook: open Layers and unload the tile at this position.
                    if let Ok(v) = std::env::var("LIDAR_VPC_UNLOAD") {
                        self.layers_open = true;
                        self.tile_job = v
                            .parse()
                            .ok()
                            .map(|i| TileJob::new(i, false, pick.path.clone()));
                    }
                }
                Err(e) => self.status = format!("Failed to open {name}: {e}"),
            }
        }
    }
}
