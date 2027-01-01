//! A grid over the points, to mark cells done or flag them for later.
//!
//! The cells are squares, hexagons or triangles, which all tile a map without gaps. Cell
//! edges are placed from the file's own coordinates, so the same grid comes back in every
//! session. The size, the shape and the marked cells are saved in a small note beside the
//! file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Stroke};
use serde::{Deserialize, Serialize};

use crate::{App, View};

pub const DEFAULT_SIZE: f64 = 100.0;
/// Cell sizes offered as buttons.
const PRESETS: [f64; 6] = [25.0, 50.0, 100.0, 250.0, 500.0, 1000.0];
/// More cells than this and the grid is too fine to draw or click.
const MAX_CELLS: f64 = 10_000.0;
/// With fewer cells than this, each edge is drawn in pieces in 3D, so that one reaching
/// behind the camera still shows the rest.
const SPLIT_EDGES_UP_TO: usize = 2_000;
const SQRT3: f64 = 1.732_050_807_568_877_2;

/// A cell is named by two whole numbers; what they mean depends on the shape.
type Cell = (i64, i64);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    Square,
    Hexagon,
    Triangle,
}

impl Shape {
    const ALL: [Shape; 3] = [Shape::Square, Shape::Hexagon, Shape::Triangle];

    fn name(self) -> &'static str {
        match self {
            Shape::Square => "Square",
            Shape::Hexagon => "Hexagon",
            Shape::Triangle => "Triangle",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Shape::Square => "square",
            Shape::Hexagon => "hexagon",
            Shape::Triangle => "triangle",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }
}

/// How the grid looks.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub shape: Shape,
    pub line: [u8; 3],
    /// Percent opaque.
    pub line_pct: u8,
    pub fill: [u8; 3],
    pub fill_pct: u8,
    pub later_fill: [u8; 3],
    pub later_pct: u8,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            shape: Shape::Square,
            line: [120, 220, 255],
            line_pct: 60,
            fill: [70, 200, 100],
            fill_pct: 30,
            later_fill: [255, 165, 35],
            later_pct: 40,
        }
    }
}

fn color(rgb: [u8; 3], pct: u8) -> Color32 {
    let a = (u16::from(pct.min(100)) * 255 / 100) as u8;
    Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a)
}

#[derive(Default)]
pub struct Grid {
    pub show: bool,
    pub panel_open: bool,
    /// Clicking a cell marks it instead of using the classification tool.
    pub marking: bool,
    mark_for_later: bool,
    pub size: f64,
    pub style: Style,
    done: HashSet<Cell>,
    later: HashSet<Cell>,
    /// The file the marks belong to; its note is saved beside it.
    file: Option<PathBuf>,
    hover: Option<Cell>,
    confirm_clear: bool,
}

/// The cells that cover the points, for one shape and size.
#[derive(Clone, Copy, Debug)]
struct Layout {
    shape: Shape,
    size: f64,
    /// The extent of the points (absolute coordinates).
    min: [f64; 2],
    max: [f64; 2],
}

impl Layout {
    /// `None` when there would be too many cells to be useful.
    fn over(shape: Shape, size: f64, min: [f64; 2], max: [f64; 2]) -> Option<Self> {
        if size.is_nan() || size <= 0.0 {
            return None;
        }
        let l = Self {
            shape,
            size,
            min,
            max,
        };
        (l.estimate() <= MAX_CELLS).then_some(l)
    }

    /// About how many cells cover the points, without listing them.
    fn estimate(&self) -> f64 {
        let (w, h) = (self.max[0] - self.min[0], self.max[1] - self.min[1]);
        let s = self.size;
        let row = s * SQRT3 / 2.0;
        match self.shape {
            Shape::Square => (w / s + 2.0) * (h / s + 2.0),
            Shape::Hexagon => (w / s + 3.0) * (h / row + 3.0),
            Shape::Triangle => 2.0 * (w / s + 3.0) * (h / row + 2.0),
        }
    }

    /// The corners of a cell, in order round it (absolute coordinates).
    fn corners(&self, c: Cell) -> Vec<[f64; 2]> {
        let s = self.size;
        match self.shape {
            Shape::Square => {
                let (x, y) = (c.0 as f64 * s, c.1 as f64 * s);
                vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]]
            }
            Shape::Hexagon => {
                // Pointed up; `s` is the distance between the centres of neighbours.
                let (q, r) = (c.0 as f64, c.1 as f64);
                let centre = [s * (q + r / 2.0), s * SQRT3 / 2.0 * r];
                let radius = s / SQRT3;
                (0..6)
                    .map(|k| {
                        let a = (30.0 + 60.0 * f64::from(k)).to_radians();
                        [centre[0] + radius * a.cos(), centre[1] + radius * a.sin()]
                    })
                    .collect()
            }
            Shape::Triangle => {
                let (i, k, j) = (c.0.div_euclid(2) as f64, c.0.rem_euclid(2), c.1 as f64);
                let h = s * SQRT3 / 2.0;
                let (x, y) = ((i + j / 2.0) * s, j * h);
                if k == 0 {
                    vec![[x, y], [x + s, y], [x + s / 2.0, y + h]]
                } else {
                    vec![[x + s, y], [x + 1.5 * s, y + h], [x + s / 2.0, y + h]]
                }
            }
        }
    }

    /// The cell that holds the point `p`.
    fn cell_at(&self, p: [f64; 2]) -> Cell {
        let s = self.size;
        match self.shape {
            Shape::Square => ((p[0] / s).floor() as i64, (p[1] / s).floor() as i64),
            Shape::Hexagon => {
                let r = p[1] / (s * SQRT3 / 2.0);
                let q = p[0] / s - r / 2.0;
                // Round to the nearest hexagon, in cube coordinates.
                let z = r;
                let y = -q - z;
                let (mut rq, ry, mut rz) = (q.round(), y.round(), z.round());
                let (dq, dy, dz) = ((rq - q).abs(), (ry - y).abs(), (rz - z).abs());
                if dq > dy && dq > dz {
                    rq = -ry - rz;
                } else if dy <= dz {
                    rz = -rq - ry;
                }
                (rq as i64, rz as i64)
            }
            Shape::Triangle => {
                let h = s * SQRT3 / 2.0;
                let j = (p[1] / h).floor();
                let fy = p[1] / h - j;
                let xs = p[0] / s - j / 2.0;
                let i = xs.floor();
                let fx = xs - i;
                let (i, j) = (i as i64, j as i64);
                if fy < 1.0 - (2.0 * fx - 1.0).abs() {
                    (2 * i, j)
                } else if fx < 0.5 {
                    // Above the left slope: the point-down triangle of the column before.
                    (2 * (i - 1) + 1, j)
                } else {
                    (2 * i + 1, j)
                }
            }
        }
    }

    /// Whether any part of the cell is over the points' extent.
    fn contains(&self, c: Cell) -> bool {
        let pts = self.corners(c);
        let lo = |k: usize| pts.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
        let hi = |k: usize| pts.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max);
        (0..2).all(|k| hi(k) > self.min[k] && lo(k) < self.max[k])
    }

    /// Every cell over the points.
    fn cells(&self) -> Vec<Cell> {
        let s = self.size;
        let row = s * SQRT3 / 2.0;
        let mut out = Vec::new();
        match self.shape {
            Shape::Square => {
                let (x0, x1) = (self.cell_at(self.min).0, self.cell_at(self.max).0);
                let (y0, y1) = (self.cell_at(self.min).1, self.cell_at(self.max).1);
                for x in x0..=x1 {
                    for y in y0..=y1 {
                        out.push((x, y));
                    }
                }
            }
            Shape::Hexagon => {
                let radius = s / SQRT3;
                let r0 = ((self.min[1] - radius) / row).floor() as i64;
                let r1 = ((self.max[1] + radius) / row).ceil() as i64;
                for r in r0..=r1 {
                    let shift = r as f64 / 2.0;
                    let q0 = ((self.min[0] - radius) / s - shift).floor() as i64;
                    let q1 = ((self.max[0] + radius) / s - shift).ceil() as i64;
                    out.extend((q0..=q1).map(|q| (q, r)).filter(|&c| self.contains(c)));
                }
            }
            Shape::Triangle => {
                let j0 = (self.min[1] / row).floor() as i64;
                let j1 = (self.max[1] / row).floor() as i64;
                for j in j0..=j1 {
                    let shift = j as f64 / 2.0;
                    let i0 = (self.min[0] / s - shift).floor() as i64 - 1;
                    let i1 = (self.max[0] / s - shift).floor() as i64 + 1;
                    for i in i0..=i1 {
                        out.extend(
                            [(2 * i, j), (2 * i + 1, j)]
                                .into_iter()
                                .filter(|&c| self.contains(c)),
                        );
                    }
                }
            }
        }
        out
    }
}

/// The note that holds the marks for `file`.
fn note_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".grid.json");
    PathBuf::from(name)
}

impl Grid {
    pub fn new(show: bool, size: f64, style: Style) -> Self {
        Self {
            show,
            size: if size >= 1.0 { size } else { DEFAULT_SIZE },
            style,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn done_count(&self) -> usize {
        self.done.len()
    }

    pub fn has_marks(&self) -> bool {
        !self.done.is_empty() || !self.later.is_empty()
    }

    fn select_mark_tool(&mut self, for_later: bool) {
        self.marking = !self.marking || self.mark_for_later != for_later;
        self.mark_for_later = for_later;
    }

    fn toggle_mark(&mut self, cell: Cell) {
        let (selected, other) = if self.mark_for_later {
            (&mut self.later, &mut self.done)
        } else {
            (&mut self.done, &mut self.later)
        };
        other.remove(&cell);
        if !selected.remove(&cell) {
            selected.insert(cell);
        }
        self.confirm_clear = false;
    }

    /// Switch to the marks saved for `file` (none if it is `None` or has no note).
    pub fn load_for(&mut self, file: Option<&Path>) {
        self.file = file.map(Path::to_path_buf);
        self.done.clear();
        self.later.clear();
        self.hover = None;
        self.confirm_clear = false;
        let Some(file) = file else { return };
        let Ok(text) = std::fs::read_to_string(note_path(file)) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            return;
        };
        let read_cells = |key: &str| -> HashSet<Cell> {
            v[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| Some((c[0].as_i64()?, c[1].as_i64()?)))
                .collect()
        };
        let done = read_cells("done");
        let mut later = read_cells("later");
        later.retain(|cell| !done.contains(cell));
        // The cells only mean something at the size and shape they were marked in. A note
        // from before shapes existed holds squares.
        let shape = v["shape"]
            .as_str()
            .map_or(Some(Shape::Square), Shape::from_id);
        if (!done.is_empty() || !later.is_empty())
            && let (Some(size), Some(shape)) = (v["size"].as_f64().filter(|s| *s >= 1.0), shape)
        {
            self.size = size;
            self.style.shape = shape;
            self.done = done;
            self.later = later;
        }
    }

    /// Write the marks beside the file; with none left, remove the note.
    fn save(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let path = note_path(file);
        if !self.has_marks() {
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
        let mut cells: Vec<_> = self.done.iter().copied().collect();
        cells.sort_unstable();
        let mut later: Vec<_> = self.later.iter().copied().collect();
        later.sort_unstable();
        let note = serde_json::json!({
            "size": self.size,
            "shape": self.style.shape.id(),
            "done": cells,
            "later": later,
        });
        std::fs::write(&path, note.to_string()).map_err(|e| e.to_string())
    }
}

impl App {
    fn grid_layout(&self) -> Option<Layout> {
        let cloud = self.cloud.as_ref()?;
        let o = cloud.origin;
        Layout::over(
            self.grid.style.shape,
            self.grid.size,
            [o[0] + cloud.min[0] as f64, o[1] + cloud.min[1] as f64],
            [o[0] + cloud.max[0] as f64, o[1] + cloud.max[1] as f64],
        )
    }

    /// The cell under the screen position, in Plan or 3D.
    fn grid_cell_at(&self, pos: egui::Pos2, rect: egui::Rect, view: View) -> Option<Cell> {
        let cloud = self.cloud.as_ref()?;
        let rel = match view {
            View::Plan => self.plan_cam.screen_to_world(pos, rect),
            View::Scene => {
                let p = self.camera.unproject_to_plane(pos, rect, cloud.min[2])?;
                [p[0], p[1]]
            }
            View::Profile => return None,
        };
        let o = cloud.origin;
        let layout = self.grid_layout()?;
        let cell = layout.cell_at([o[0] + f64::from(rel[0]), o[1] + f64::from(rel[1])]);
        layout.contains(cell).then_some(cell)
    }

    /// Clicking a cell applies the selected mark or removes a matching mark.
    pub(crate) fn grid_click(
        &mut self,
        response: &egui::Response,
        painter: &egui::Painter,
        rect: egui::Rect,
        view: View,
    ) {
        self.grid.hover = None;
        if !self.grid.show || !self.grid.marking || view == View::Profile {
            return;
        }
        painter.text(
            rect.center_top() + egui::vec2(0.0, 14.0),
            egui::Align2::CENTER_TOP,
            if self.grid.mark_for_later {
                "Mark for later: click a cell. Drag to move the view. Esc stops."
            } else {
                "Mark done: click a cell. Drag to move the view. Esc stops."
            },
            egui::FontId::proportional(14.0),
            if self.grid.mark_for_later {
                Color32::from_rgb(255, 190, 80)
            } else {
                Color32::from_rgb(120, 230, 140)
            },
        );
        self.grid.hover = response
            .hover_pos()
            .and_then(|p| self.grid_cell_at(p, rect, view));
        if response.clicked_by(egui::PointerButton::Primary)
            && let Some(cell) = response
                .interact_pointer_pos()
                .and_then(|p| self.grid_cell_at(p, rect, view))
        {
            self.grid.toggle_mark(cell);
            self.status = match self.grid.save() {
                Ok(()) => self.grid_status(),
                Err(e) => format!("The marks could not be saved: {e}"),
            };
        }
    }

    fn grid_status(&self) -> String {
        let total = self.grid_layout().map_or(0, |l| l.cells().len());
        format!(
            "{} of {total} cells done, {} for later",
            self.grid.done.len(),
            self.grid.later.len()
        )
    }

    /// The grid lines and marked cells over the plan or 3D view.
    pub(crate) fn draw_grid(&self, painter: &egui::Painter, rect: egui::Rect, view: View) {
        if !self.grid.show || view == View::Profile {
            return;
        }
        let (Some(cloud), Some(layout)) = (&self.cloud, self.grid_layout()) else {
            return;
        };
        let o = cloud.origin;
        let project = |p: [f64; 2]| {
            let (x, y) = ((p[0] - o[0]) as f32, (p[1] - o[1]) as f32);
            match view {
                View::Plan => Some(self.plan_cam.world_to_screen([x, y], rect)),
                // One height for every point, so that the lines meet.
                View::Scene => self.camera.project([x, y, cloud.min[2]], rect),
                View::Profile => None,
            }
        };
        let cells = layout.cells();
        let pieces = if view == View::Scene && cells.len() <= SPLIT_EDGES_UP_TO {
            4
        } else {
            1
        };
        let style = &self.grid.style;
        let (line, fill) = (
            Stroke::new(1.0, color(style.line, style.line_pct)),
            color(style.fill, style.fill_pct),
        );
        let clip = painter.clip_rect();
        let later_fill = color(style.later_fill, style.later_pct);
        for &c in &cells {
            let corners = layout.corners(c);
            // Corners on screen, or none if a corner is behind the 3D camera.
            let on_screen: Option<Vec<egui::Pos2>> = corners.iter().map(|&p| project(p)).collect();
            if let Some(pts) = &on_screen {
                if !egui::Rect::from_points(pts).intersects(clip) {
                    continue;
                }
                let cell_fill = if self.grid.done.contains(&c) {
                    Some(fill)
                } else if self.grid.later.contains(&c) {
                    Some(later_fill)
                } else {
                    None
                };
                if let Some(fill) = cell_fill {
                    painter.add(egui::Shape::convex_polygon(pts.clone(), fill, Stroke::NONE));
                }
            }
            for (a, b) in corners.iter().zip(corners.iter().cycle().skip(1)) {
                let mut last = project(*a);
                for k in 1..=pieces {
                    let t = f64::from(k) / f64::from(pieces);
                    let next = project([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
                    if let (Some(p), Some(q)) = (last, next) {
                        painter.line_segment([p, q], line);
                    }
                    last = next;
                }
            }
        }
        if let Some(c) = self.grid.hover
            && let Some(points) = layout
                .corners(c)
                .iter()
                .map(|&p| project(p))
                .collect::<Option<Vec<_>>>()
        {
            painter.add(egui::Shape::closed_line(
                points,
                Stroke::new(2.5, Color32::from_rgb(255, 220, 90)),
            ));
        }
    }

    /// Developer hook (LIDAR_GRID=size, LIDAR_GRID_SHAPE, LIDAR_GRID_DONE=n): show the grid
    /// with some cells marked.
    pub(crate) fn dev_grid(&mut self) {
        let Ok(size) = std::env::var("LIDAR_GRID").map(|s| s.parse::<f64>().unwrap_or(100.0))
        else {
            return;
        };
        self.grid.show = true;
        self.grid.size = size;
        if let Ok(shape) = std::env::var("LIDAR_GRID_SHAPE") {
            self.grid.style.shape = Shape::from_id(&shape).unwrap_or_default();
        }
        if let (Some(layout), Ok(n)) = (self.grid_layout(), std::env::var("LIDAR_GRID_DONE")) {
            let n: usize = n.parse().unwrap_or(0);
            self.grid.done = layout.cells().into_iter().step_by(3).take(n).collect();
        }
        self.grid.marking = std::env::var("LIDAR_GRID_MARK").is_ok();
        if std::env::var("LIDAR_GRID_PLAN").is_ok() {
            self.view = View::Plan;
        }
    }

    pub(crate) fn toggle_grid_panel(&mut self) {
        self.grid.panel_open = !self.grid.panel_open;
        if self.grid.panel_open {
            self.grid.show = true;
        }
    }

    /// The Grid window: shape, size, colors, marking and progress.
    pub(crate) fn grid_window(&mut self, ctx: &egui::Context) {
        if !self.grid.panel_open {
            return;
        }
        let layout = self.grid_layout();
        let total = layout.map_or(0, |l| l.cells().len());
        let marked = self.grid.done.len();
        let later = self.grid.later.len();
        let mut open = true;
        let mut cleared = false;
        egui::Window::new("Grid")
            .open(&mut open)
            .default_pos([120.0, 160.0])
            .resizable(false)
            .show(ctx, |ui| {
                ui.checkbox(&mut self.grid.show, "Show grid");
                if !self.grid.show {
                    self.grid.marking = false;
                }
                ui.add_enabled_ui(self.grid.show && layout.is_some(), |ui| {
                    ui.horizontal(|ui| {
                        for (for_later, label, rgb) in [
                            (false, "Mark", self.grid.style.fill),
                            (true, "Mark for later", self.grid.style.later_fill),
                        ] {
                            let active = self.grid.marking && self.grid.mark_for_later == for_later;
                            let ink = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                            let button = egui::Button::new(egui::RichText::new(label).color(ink))
                                .selected(active);
                            if ui.add(button)
                                .on_hover_text("Click cells to apply or remove this mark. Esc stops marking.")
                                .clicked()
                            {
                                self.grid.select_mark_tool(for_later);
                            }
                        }
                    });
                });
                ui.separator();
                let locked = self.grid.has_marks();
                ui.add_enabled_ui(!locked, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Shape");
                        for s in Shape::ALL {
                            ui.selectable_value(&mut self.grid.style.shape, s, s.name());
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Cell size");
                        ui.add(
                            egui::DragValue::new(&mut self.grid.size)
                                .speed(1.0)
                                .range(1.0..=1_000_000.0)
                                .max_decimals(1),
                        )
                        .on_hover_text("In the file's map units: the width of a square, or the distance between the centres of neighbouring cells");
                    });
                    ui.horizontal(|ui| {
                        for p in PRESETS {
                            if ui
                                .selectable_label(self.grid.size == p, format!("{p}"))
                                .clicked()
                            {
                                self.grid.size = p;
                            }
                        }
                    });
                })
                .response
                .on_hover_text(if locked {
                    "Clear the marks to change the shape or size"
                } else {
                    ""
                });
                ui.separator();
                let style = &mut self.grid.style;
                egui::Grid::new("grid_style").num_columns(3).show(ui, |ui| {
                    ui.label("Lines");
                    ui.color_edit_button_srgb(&mut style.line);
                    ui.add(egui::Slider::new(&mut style.line_pct, 0..=100).suffix("%").text("opaque"));
                    ui.end_row();
                    ui.label("Done cells");
                    ui.color_edit_button_srgb(&mut style.fill);
                    ui.add(egui::Slider::new(&mut style.fill_pct, 0..=100).suffix("%").text("opaque"));
                    ui.end_row();
                    ui.label("For later");
                    ui.color_edit_button_srgb(&mut style.later_fill);
                    ui.add(egui::Slider::new(&mut style.later_pct, 0..=100).suffix("%").text("opaque"));
                    ui.end_row();
                });
                if ui.small_button("Reset look").clicked() {
                    self.grid.style = Style {
                        shape: self.grid.style.shape,
                        ..Style::default()
                    };
                }
                if self.cloud.is_none() {
                    ui.weak("Open a file to see the grid");
                } else if layout.is_none() {
                    ui.colored_label(
                        Color32::from_rgb(240, 190, 80),
                        "Too many cells: make them bigger",
                    );
                } else {
                    ui.separator();
                    ui.add(
                        egui::ProgressBar::new(if total > 0 {
                            marked as f32 / total as f32
                        } else {
                            0.0
                        })
                        .text(format!("{marked} of {total} cells done, {later} for later")),
                    );
                    if locked {
                        if self.grid.confirm_clear {
                            ui.horizontal(|ui| {
                                ui.label(format!("Clear all {} marks?", marked + later));
                                if ui.button("Yes").clicked() {
                                    cleared = true;
                                }
                                if ui.button("No").clicked() {
                                    self.grid.confirm_clear = false;
                                }
                            });
                        } else if ui.button("Clear marks").clicked() {
                            self.grid.confirm_clear = true;
                        }
                    }
                    ui.weak(if self.grid.file.is_some() {
                        "Marks are saved beside the file"
                    } else {
                        "Marks are not saved for this file"
                    });
                }
            });
        if cleared {
            self.grid.done.clear();
            self.grid.later.clear();
            self.grid.confirm_clear = false;
            if let Err(e) = self.grid.save() {
                self.status = format!("The marks could not be cleared: {e}");
            }
        }
        self.grid.panel_open = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(shape: Shape) -> Layout {
        Layout::over(shape, 100.0, [635_578.5, 848_882.0], [636_010.0, 849_300.0]).unwrap()
    }

    fn inside(poly: &[[f64; 2]], p: [f64; 2]) -> bool {
        let mut inside = false;
        for (a, b) in poly.iter().zip(poly.iter().cycle().skip(1)) {
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
            {
                inside = !inside;
            }
        }
        inside
    }

    #[test]
    fn every_shape_tiles_without_gaps() {
        // Each point lies in the corners of the cell it is reported to be in.
        for shape in Shape::ALL {
            let l = layout(shape);
            for i in 0..60 {
                for j in 0..40 {
                    let p = [
                        -250.37 + 13.37 * f64::from(i),
                        -170.41 + 11.91 * f64::from(j),
                    ];
                    let cell = l.cell_at(p);
                    assert!(
                        inside(&l.corners(cell), p),
                        "{shape:?}: {p:?} is not in cell {cell:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_cells_cover_every_point_of_the_extent() {
        for shape in Shape::ALL {
            let l = layout(shape);
            let cells: HashSet<Cell> = l.cells().into_iter().collect();
            for i in 0..20 {
                for j in 0..20 {
                    let p = [
                        l.min[0] + (l.max[0] - l.min[0]) * f64::from(i) / 19.0 * 0.999,
                        l.min[1] + (l.max[1] - l.min[1]) * f64::from(j) / 19.0 * 0.999,
                    ];
                    assert!(cells.contains(&l.cell_at(p)), "{shape:?}: {p:?}");
                }
            }
        }
    }

    #[test]
    fn negative_coordinates_fall_in_the_cell_below() {
        let l = Layout::over(Shape::Square, 100.0, [0.0, 0.0], [1.0, 1.0]).unwrap();
        assert_eq!(l.cell_at([0.0, 0.0]), (0, 0));
        assert_eq!(l.cell_at([99.9, 0.0]), (0, 0));
        assert_eq!(l.cell_at([100.0, 0.0]), (1, 0));
        assert_eq!(l.cell_at([-0.1, -100.0]), (-1, -1));
        assert_eq!(l.cell_at([-100.1, -100.1]), (-2, -2));
    }

    #[test]
    fn squares_sit_on_round_numbers() {
        let l = layout(Shape::Square);
        let cells = l.cells();
        assert_eq!(cells.len(), 6 * 6);
        assert_eq!(l.corners((6355, 8488))[0], [635_500.0, 848_800.0]);
    }

    #[test]
    fn a_grid_that_is_too_fine_is_refused() {
        for shape in Shape::ALL {
            assert!(Layout::over(shape, 1.0, [0.0, 0.0], [10_000.0, 10_000.0]).is_none());
            assert!(Layout::over(shape, 100.0, [0.0, 0.0], [5_000.0, 5_000.0]).is_some());
            assert!(Layout::over(shape, 0.0, [0.0, 0.0], [10.0, 10.0]).is_none());
        }
    }

    #[test]
    fn marks_come_back_with_their_size_and_shape() {
        let dir = std::env::temp_dir().join(format!("pointsmith-grid-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tile.las");
        let mut g = Grid::new(true, 250.0, Style::default());
        g.style.shape = Shape::Hexagon;
        g.load_for(Some(&file));
        g.done.extend([(3, -4), (0, 0)]);
        g.select_mark_tool(false);
        assert!(g.marking);
        g.select_mark_tool(true);
        assert!(g.marking);
        g.toggle_mark((0, 0));
        g.select_mark_tool(true);
        assert!(!g.marking);
        assert!(!g.done.contains(&(0, 0)));
        assert!(g.later.contains(&(0, 0)));
        g.save().unwrap();

        let mut again = Grid::new(false, 100.0, Style::default());
        again.load_for(Some(&file));
        assert_eq!(again.size, 250.0);
        assert_eq!(again.style.shape, Shape::Hexagon);
        assert_eq!(again.done, g.done);
        assert_eq!(again.later, g.later);

        // A note with only deferred cells still keeps its size and shape.
        again.done.clear();
        again.save().unwrap();
        let mut reopened = Grid::default();
        reopened.load_for(Some(&file));
        assert_eq!(reopened.size, 250.0);
        assert_eq!(reopened.style.shape, Shape::Hexagon);
        assert_eq!(reopened.later, g.later);
        reopened.toggle_mark((0, 0));
        assert!(reopened.later.is_empty());
        assert_eq!(reopened.done_count(), 1);
        reopened.toggle_mark((0, 0));
        assert!(!reopened.has_marks());
        again.later.clear();
        again.save().unwrap();
        assert!(!note_path(&file).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_note_from_before_shapes_holds_squares() {
        let dir = std::env::temp_dir().join(format!("pointsmith-grid-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("old.las");
        std::fs::write(note_path(&file), r#"{"size":100.0,"done":[[1,2]]}"#).unwrap();
        let mut g = Grid::new(
            true,
            500.0,
            Style {
                shape: Shape::Hexagon,
                ..Style::default()
            },
        );
        g.load_for(Some(&file));
        assert_eq!(g.style.shape, Shape::Square);
        assert_eq!(g.done_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_without_a_note_keeps_the_chosen_size() {
        let mut g = Grid::new(true, 500.0, Style::default());
        g.load_for(Some(Path::new("no-such-folder/none.las")));
        assert_eq!(g.size, 500.0);
        assert_eq!(g.done_count(), 0);
    }
}
