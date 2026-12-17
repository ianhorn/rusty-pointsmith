//! More ways to choose the points to reclassify in the 3D and Plan views:
//! rectangle, circle, paint brush and stamp. Each one picks the points whose
//! position on the screen falls inside the shape, then the usual From / To / Apply
//! takes over (the brush and stamp can apply as soon as you let go).

use eframe::egui::{self, Color32, Pos2, Rect, Stroke};

use crate::camera::pan_modifier;
use crate::{Action, App, Requests, Tool, View};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shape {
    /// The original: drag a rectangle (Plan) or click the corners of an outline.
    Outline,
    Rectangle,
    Circle,
    Brush,
    Stamp,
}

impl Shape {
    pub const ALL: [Shape; 5] = [
        Shape::Outline,
        Shape::Rectangle,
        Shape::Circle,
        Shape::Brush,
        Shape::Stamp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Shape::Outline => "Outline",
            Shape::Rectangle => "Rectangle",
            Shape::Circle => "Circle",
            Shape::Brush => "Brush",
            Shape::Stamp => "Stamp",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Shape::Outline => {
                "Click corners around the points (in Plan you can also drag a rectangle)"
            }
            Shape::Rectangle => "Drag a rectangle",
            Shape::Circle => "Drag from the center out to the edge",
            Shape::Brush => {
                "Paint over the points, with a round or square brush ([ square, ] round, Shift changes the size)"
            }
            Shape::Stamp => {
                "Click to select everything inside a circle or square ([ square, ] round, Shift changes the size)"
            }
        }
    }

    /// The shapes that can apply as soon as the mouse is released.
    pub fn can_auto_apply(self) -> bool {
        matches!(self, Shape::Brush | Shape::Stamp)
    }

    /// The shapes whose size is the brush size.
    pub fn uses_brush_size(self) -> bool {
        matches!(self, Shape::Brush | Shape::Stamp)
    }
}

/// A region of the screen, relative to the pane.
enum Region {
    Circle {
        c: Pos2,
        r: f32,
    },
    Rect(Rect),
    /// A brush stroke, rasterised into a coarse mask so many points can be tested quickly.
    Path {
        mask: Vec<bool>,
        origin: Pos2,
        cols: usize,
        rows: usize,
        bounds: Rect,
    },
}

const CELL: f32 = 2.0;

impl Region {
    /// What a stamp at `c` covers.
    fn stamp(c: Pos2, r: f32, square: bool) -> Region {
        if square {
            Region::Rect(Rect::from_center_size(c, egui::Vec2::splat(2.0 * r)))
        } else {
            Region::Circle { c, r }
        }
    }

    fn brush(path: &[Pos2], r: f32, square: bool, pane: Rect) -> Region {
        let cols = (pane.width() / CELL).ceil() as usize + 1;
        let rows = (pane.height() / CELL).ceil() as usize + 1;
        let mut mask = vec![false; cols * rows];
        let mut stamp = |c: Pos2| {
            let (x0, x1) = (
                ((c.x - r - pane.min.x) / CELL).floor(),
                ((c.x + r - pane.min.x) / CELL).ceil(),
            );
            let (y0, y1) = (
                ((c.y - r - pane.min.y) / CELL).floor(),
                ((c.y + r - pane.min.y) / CELL).ceil(),
            );
            for gy in (y0.max(0.0) as usize)..=(y1.max(0.0) as usize).min(rows - 1) {
                for gx in (x0.max(0.0) as usize)..=(x1.max(0.0) as usize).min(cols - 1) {
                    let p = Pos2::new(
                        pane.min.x + (gx as f32 + 0.5) * CELL,
                        pane.min.y + (gy as f32 + 0.5) * CELL,
                    );
                    let inside = if square {
                        (p.x - c.x).abs().max((p.y - c.y).abs()) <= r
                    } else {
                        p.distance(c) <= r
                    };
                    if inside {
                        mask[gy * cols + gx] = true;
                    }
                }
            }
        };
        let mut bounds = Rect::NOTHING;
        for (k, &p) in path.iter().enumerate() {
            bounds.extend_with(p);
            stamp(p);
            if let Some(&q) = path.get(k + 1) {
                // Fill the gap to the next sample so a fast stroke stays solid.
                let steps = (p.distance(q) / (r * 0.5).max(1.0)).ceil() as usize;
                for s in 1..steps {
                    stamp(p + (q - p) * (s as f32 / steps as f32));
                }
            }
        }
        Region::Path {
            mask,
            origin: pane.min,
            cols,
            rows,
            bounds: bounds.expand(r),
        }
    }

    /// A brush stroke's mask as one shape, each run of cells a rectangle, so that a
    /// see-through color stays even where the stroke crosses itself.
    fn paint(&self, color: Color32) -> egui::Shape {
        let mut mesh = egui::Mesh::default();
        if let Region::Path {
            mask, origin, cols, ..
        } = self
        {
            for (gy, row) in mask.chunks(*cols).enumerate() {
                let mut gx = 0;
                for run in row.chunk_by(|a, b| a == b) {
                    if run[0] {
                        let min = *origin + egui::vec2(gx as f32, gy as f32) * CELL;
                        let size = egui::vec2(run.len() as f32, 1.0) * CELL;
                        mesh.add_colored_rect(Rect::from_min_size(min, size), color);
                    }
                    gx += run.len();
                }
            }
        }
        egui::Shape::mesh(mesh)
    }

    fn bounds(&self) -> Rect {
        match self {
            Region::Circle { c, r } => Rect::from_center_size(*c, egui::vec2(2.0 * r, 2.0 * r)),
            Region::Rect(r) => *r,
            Region::Path { bounds, .. } => *bounds,
        }
    }

    fn contains(&self, p: Pos2) -> bool {
        match self {
            Region::Circle { c, r } => p.distance_sq(*c) <= r * r,
            Region::Rect(r) => r.contains(p),
            Region::Path {
                mask,
                origin,
                cols,
                rows,
                ..
            } => {
                let gx = ((p.x - origin.x) / CELL).floor();
                let gy = ((p.y - origin.y) / CELL).floor();
                if gx < 0.0 || gy < 0.0 {
                    return false;
                }
                let (gx, gy) = (gx as usize, gy as usize);
                gx < *cols && gy < *rows && mask[gy * cols + gx]
            }
        }
    }
}

impl App {
    /// Mouse handling for the Rectangle, Circle, Brush and Stamp shapes of the Classify tool.
    pub(crate) fn shape_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        rect: Rect,
        view: View,
        req: &mut Requests,
    ) {
        // Test hook: select a known shape without a mouse.
        if self.dev_frames == 40
            && let Ok(name) = std::env::var("LIDAR_DEMO_SHAPE")
        {
            let c = rect.center();
            let region = match name.as_str() {
                "rect" => Region::Rect(Rect::from_center_size(c, egui::vec2(500.0, 300.0))),
                "brush" => Region::brush(
                    &[
                        c - egui::vec2(300.0, 100.0),
                        c,
                        c + egui::vec2(300.0, 150.0),
                    ],
                    self.brush_px,
                    self.brush_square,
                    rect,
                ),
                _ => Region::Circle { c, r: 200.0 },
            };
            self.select_region(view, rect, &region, false);
        }
        // Before the check for Shift as the pan key: Shift with a bracket changes the size.
        if !ui.ctx().egui_wants_keyboard_input() && self.shape.uses_brush_size() {
            // Depending on the keyboard, Shift+[ arrives as `{` or as `[` with Shift.
            let (open, close, curly_open, curly_close, shift) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::OpenBracket),
                    i.key_pressed(egui::Key::CloseBracket),
                    i.key_pressed(egui::Key::OpenCurlyBracket),
                    i.key_pressed(egui::Key::CloseCurlyBracket),
                    i.modifiers.shift,
                )
            });
            if curly_open || (open && shift) {
                self.brush_px = (self.brush_px - 4.0).max(2.0);
            } else if open {
                self.brush_square = true;
            }
            if curly_close || (close && shift) {
                self.brush_px = (self.brush_px + 4.0).min(300.0);
            } else if close {
                self.brush_square = false;
            }
        }
        if self.shape == Shape::Outline
            || pan_modifier(ui)
            || ui.input(|i| i.modifiers.alt)
            || self.cloud.is_none()
        {
            return;
        }
        let primary = egui::PointerButton::Primary;
        let pos = response.interact_pointer_pos();
        match self.shape {
            Shape::Outline => {}
            Shape::Rectangle | Shape::Circle => {
                if response.drag_started_by(primary) {
                    if let Some(p) = pos {
                        self.shape_drag = Some((p, p));
                    }
                } else if response.dragged_by(primary)
                    && let (Some(p), Some((a, _))) = (pos, self.shape_drag)
                {
                    self.shape_drag = Some((a, p));
                }
                if response.drag_stopped_by(primary)
                    && let Some((a, b)) = self.shape_drag.take()
                {
                    let region = if self.shape == Shape::Rectangle {
                        Region::Rect(Rect::from_two_pos(a, b))
                    } else {
                        Region::Circle {
                            c: a,
                            r: a.distance(b),
                        }
                    };
                    let b = region.bounds();
                    if b.width() >= 4.0 && b.height() >= 4.0 {
                        self.select_region(view, rect, &region, false);
                    }
                }
            }
            Shape::Brush => {
                if response.drag_started_by(primary) {
                    if let Some(p) = pos {
                        self.brush_path = vec![p];
                    }
                } else if response.dragged_by(primary)
                    && let Some(p) = pos
                    && self.brush_path.last().is_none_or(|l| l.distance(p) >= 2.0)
                {
                    self.brush_path.push(p);
                }
                if response.drag_stopped_by(primary) {
                    let path = std::mem::take(&mut self.brush_path);
                    if !path.is_empty() {
                        let region = Region::brush(&path, self.brush_px, self.brush_square, rect);
                        // Strokes add up until applied, unless each one applies by itself.
                        self.select_region(view, rect, &region, !self.auto_apply);
                        self.maybe_auto_apply(req);
                    }
                }
            }
            Shape::Stamp => {
                if response.clicked_by(primary)
                    && let Some(p) = pos
                {
                    self.select_region(
                        view,
                        rect,
                        &Region::stamp(p, self.brush_px, self.brush_square),
                        false,
                    );
                    self.maybe_auto_apply(req);
                }
            }
        }
    }

    fn maybe_auto_apply(&mut self, req: &mut Requests) {
        if self.auto_apply && self.shape.can_auto_apply() && !self.selection.is_empty() {
            req.action = Some(Action::ApplySelection);
        }
    }

    /// Select the visible points whose screen position is inside `region`.
    /// `add` keeps the points already selected in this view.
    fn select_region(&mut self, view: View, rect: Rect, region: &Region, add: bool) {
        let Some(cloud) = &self.cloud else { return };
        let b = region.bounds();
        let mut out: Vec<u32> = Vec::new();
        match view {
            View::Scene => {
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
                    if x < b.min.x || x > b.max.x || y < b.min.y || y > b.max.y {
                        continue;
                    }
                    if region.contains(Pos2::new(x, y)) && !self.point_hidden(i) {
                        out.push(i as u32);
                    }
                }
            }
            View::Plan => {
                for (i, p) in cloud.positions.iter().enumerate() {
                    let s = self.plan_cam.world_to_screen([p[0], p[1]], rect);
                    if s.x < b.min.x || s.x > b.max.x || s.y < b.min.y || s.y > b.max.y {
                        continue;
                    }
                    if region.contains(s) && !self.point_hidden(i) {
                        out.push(i as u32);
                    }
                }
            }
            View::Profile => {
                let Some(p) = &self.profile else { return };
                for k in 0..p.data.len() {
                    let s = p.cam.world_to_screen([p.data.s[k], p.data.z[k]], rect);
                    if s.x < b.min.x || s.x > b.max.x || s.y < b.min.y || s.y > b.max.y {
                        continue;
                    }
                    let i = p.data.indices[k] as usize;
                    if region.contains(s) && !self.point_hidden(i) {
                        out.push(i as u32);
                    }
                }
            }
        }
        if add && self.sel_view == view && !self.selection.is_empty() {
            out.extend_from_slice(&self.selection);
            out.sort_unstable();
            out.dedup();
        }
        // In Plan the outline stays on screen (in map coordinates) until applied or cleared.
        let outline = if view == View::Plan {
            self.plan_outline(region, rect)
        } else {
            Vec::new()
        };
        self.set_selection(out, view, outline);
    }

    /// The region as a polygon in map coordinates, for drawing in Plan (not for brush strokes).
    fn plan_outline(&self, region: &Region, rect: Rect) -> Vec<[f32; 3]> {
        let w = |p: Pos2| {
            let m = self.plan_cam.screen_to_world(p, rect);
            [m[0], m[1], 0.0]
        };
        match region {
            Region::Rect(r) => vec![
                w(r.left_top()),
                w(r.right_top()),
                w(r.right_bottom()),
                w(r.left_bottom()),
            ],
            Region::Circle { c, r } => (0..48)
                .map(|k| {
                    let a = k as f32 / 48.0 * std::f32::consts::TAU;
                    w(*c + egui::vec2(a.cos(), a.sin()) * *r)
                })
                .collect(),
            Region::Path { .. } => Vec::new(),
        }
    }

    /// The shape being dragged and the brush ring under the cursor.
    pub(crate) fn shape_overlay(
        &self,
        painter: &egui::Painter,
        response: &egui::Response,
        tool: Tool,
    ) {
        if tool == Tool::Area {
            if let Some((a, b)) = self.area_drag_scr {
                let orange = Color32::from_rgb(255, 170, 60);
                if self.area_shape == AreaShape::Rectangle {
                    painter.rect_stroke(
                        Rect::from_two_pos(a, b),
                        0.0,
                        Stroke::new(2.0, orange),
                        egui::StrokeKind::Middle,
                    );
                } else {
                    painter.circle_stroke(a, a.distance(b), Stroke::new(2.0, orange));
                    painter.circle_filled(a, 3.0, orange);
                }
            }
            return;
        }
        if tool != Tool::Classify || self.shape == Shape::Outline {
            return;
        }
        let green = Color32::from_rgb(90, 230, 130);
        let stroke = Stroke::new(2.0, green);
        match self.shape {
            Shape::Rectangle => {
                if let Some((a, b)) = self.shape_drag {
                    painter.rect_stroke(
                        Rect::from_two_pos(a, b),
                        0.0,
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
            }
            Shape::Circle => {
                if let Some((a, b)) = self.shape_drag {
                    painter.circle_stroke(a, a.distance(b), stroke);
                    painter.circle_filled(a, 3.0, green);
                }
            }
            Shape::Brush | Shape::Stamp => {
                if self.shape == Shape::Brush && self.brush_path.len() > 1 {
                    let paint = Color32::from_rgba_unmultiplied(90, 230, 130, 70);
                    if self.brush_square {
                        let region =
                            Region::brush(&self.brush_path, self.brush_px, true, response.rect);
                        painter.add(region.paint(paint));
                    } else {
                        painter.add(egui::Shape::line(
                            self.brush_path.clone(),
                            Stroke::new(2.0 * self.brush_px, paint),
                        ));
                    }
                }
                let cursor = response
                    .ctx
                    .input(|i| i.pointer.latest_pos())
                    .filter(|p| response.rect.contains(*p));
                if let Some(c) = cursor {
                    if self.brush_square {
                        painter.rect_stroke(
                            Rect::from_center_size(c, egui::Vec2::splat(2.0 * self.brush_px)),
                            0.0,
                            stroke,
                            egui::StrokeKind::Middle,
                        );
                    } else {
                        painter.circle_stroke(c, self.brush_px, stroke);
                    }
                    painter.circle_filled(c, 2.0, green);
                }
            }
            Shape::Outline => {}
        }
    }
}

/// How the Area box tool draws its outline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AreaShape {
    /// Click corners (in Plan, a drag also draws a rectangle).
    Polygon,
    Rectangle,
    Circle,
}

impl AreaShape {
    pub const ALL: [AreaShape; 3] = [AreaShape::Polygon, AreaShape::Rectangle, AreaShape::Circle];

    pub fn label(self) -> &'static str {
        match self {
            AreaShape::Polygon => "Polygon",
            AreaShape::Rectangle => "Rectangle",
            AreaShape::Circle => "Circle",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            AreaShape::Polygon => {
                "Click corners; Enter or double-click closes. In Plan a drag draws a rectangle."
            }
            AreaShape::Rectangle => {
                "Drag from one corner to the opposite one (3D: on the ground at the view's height)"
            }
            AreaShape::Circle => {
                "Drag from the center out to the edge (3D: on the ground at the view's height)"
            }
        }
    }
}

/// Move every edge of a polygon outward by `d` (inward when negative).
pub(crate) fn offset_polygon(poly: &[[f32; 2]], d: f32) -> Vec<[f32; 2]> {
    let n = poly.len();
    if n < 3 {
        return poly.to_vec();
    }
    // Which way is outward depends on the winding.
    let area2: f32 = (0..n)
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    let side = if area2 >= 0.0 { 1.0 } else { -1.0 };
    let normal = |a: [f32; 2], b: [f32; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = dx.hypot(dy).max(1e-9);
        [side * dy / len, -side * dx / len]
    };
    (0..n)
        .map(|i| {
            let (p, prev, next) = (poly[i], poly[(i + n - 1) % n], poly[(i + 1) % n]);
            let (n1, n2) = (normal(prev, p), normal(p, next));
            let sum = [n1[0] + n2[0], n1[1] + n2[1]];
            let denom = (1.0 + n1[0] * n2[0] + n1[1] * n2[1]).max(0.2);
            [p[0] + sum[0] / denom * d, p[1] + sum[1] / denom * d]
        })
        .collect()
}

impl App {
    /// Mouse handling for the Area box tool's Rectangle and Circle shapes, and for dragging
    /// the corners of an existing area box in Plan.
    pub(crate) fn area_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        rect: Rect,
        view: View,
    ) {
        if pan_modifier(ui)
            || ui.input(|i| i.modifiers.alt)
            || self.cloud.is_none()
            || !self.crop_draft.is_empty()
        {
            return;
        }
        let primary = egui::PointerButton::Primary;
        let pos = response.interact_pointer_pos();
        let to_world = |app: &App, p: Pos2| -> Option<[f32; 2]> {
            match view {
                View::Plan => Some(app.plan_cam.screen_to_world(p, rect)),
                View::Scene => app
                    .camera
                    .unproject_to_plane(p, rect, app.camera.target[2])
                    .map(|w| [w[0], w[1]]),
                View::Profile => None,
            }
        };
        // Dragging a corner of the existing area (grabbed in `area_pre_grab`).
        if let Some(k) = self.crop_grab {
            if response.dragged_by(primary)
                && let Some(p) = pos
            {
                let w = match view {
                    View::Plan => Some(self.plan_cam.screen_to_world(p, rect)),
                    // In 3D the corner slides on the horizontal plane it was grabbed at.
                    View::Scene => self
                        .camera
                        .unproject_to_plane(p, rect, self.crop_grab_z)
                        .map(|w| [w[0], w[1]]),
                    View::Profile => None,
                };
                if let (Some(w), Some(c)) = (w, &mut self.crop)
                    && k < c.poly.len()
                {
                    c.poly[k] = w;
                }
            }
            if response.drag_stopped_by(primary) {
                self.crop_grab = None;
            }
            return;
        }
        if self.area_shape == AreaShape::Polygon {
            return;
        }
        if response.drag_started_by(primary) {
            if let Some(p) = pos {
                self.area_drag_scr = Some((p, p));
            }
        } else if response.dragged_by(primary)
            && let (Some(p), Some((a, _))) = (pos, self.area_drag_scr)
        {
            self.area_drag_scr = Some((a, p));
        }
        if response.drag_stopped_by(primary) {
            let Some((a, b)) = self.area_drag_scr.take() else {
                return;
            };
            if a.distance(b) < 6.0 {
                return;
            }
            let (Some(wa), Some(wb)) = (to_world(self, a), to_world(self, b)) else {
                self.status =
                    "The view is too flat to place that on the ground; tilt it down and try again"
                        .into();
                return;
            };
            let poly: Vec<[f32; 2]> = match self.area_shape {
                AreaShape::Rectangle => vec![
                    [wa[0], wa[1]],
                    [wb[0], wa[1]],
                    [wb[0], wb[1]],
                    [wa[0], wb[1]],
                ],
                _ => {
                    let r = (wb[0] - wa[0]).hypot(wb[1] - wa[1]);
                    let n = crate::renderer::MAX_CROP_VERTICES;
                    (0..n)
                        .map(|k| {
                            let t = k as f32 / n as f32 * std::f32::consts::TAU;
                            [wa[0] + r * t.cos(), wa[1] + r * t.sin()]
                        })
                        .collect()
                }
            };
            self.crop_draft = poly;
            self.finish_new_crop();
        }
    }
}

impl App {
    /// Screen positions of the area box's corner handles: (corner, position, height).
    /// In 3D every corner has a handle on the top and on the bottom ring.
    pub(crate) fn crop_handles(&self, view: View, rect: Rect) -> Vec<(usize, Pos2, f32)> {
        let Some(c) = &self.crop else {
            return Vec::new();
        };
        match view {
            View::Plan => c
                .poly
                .iter()
                .enumerate()
                .map(|(k, w)| (k, self.plan_cam.world_to_screen(*w, rect), 0.0))
                .collect(),
            View::Scene => c
                .poly
                .iter()
                .enumerate()
                .flat_map(|(k, w)| [c.zmax, c.zmin].into_iter().map(move |z| (k, w, z)))
                .filter_map(|(k, w, z)| {
                    self.camera
                        .project([w[0], w[1], z], rect)
                        .map(|s| (k, s, z))
                })
                .collect(),
            View::Profile => Vec::new(),
        }
    }

    /// Start dragging a corner of the area box when a drag begins on its handle. Called before
    /// the camera handles the same drag, so grabbing a corner never also spins the view.
    pub(crate) fn area_pre_grab(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        rect: Rect,
        view: View,
    ) {
        if self.crop.is_none()
            || !self.crop_draft.is_empty()
            || pan_modifier(ui)
            || ui.input(|i| i.modifiers.alt)
            || !response.drag_started_by(egui::PointerButton::Primary)
        {
            return;
        }
        let Some(start) = ui
            .input(|i| i.pointer.press_origin())
            .or(response.interact_pointer_pos())
        else {
            return;
        };
        let nearest = self
            .crop_handles(view, rect)
            .into_iter()
            .map(|(k, s, z)| (k, z, s.distance(start)))
            .filter(|(_, _, d)| *d <= 14.0)
            .min_by(|a, b| a.2.total_cmp(&b.2));
        if let Some((k, z, _)) = nearest {
            self.crop_grab = Some(k);
            self.crop_grab_z = z;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    #[test]
    fn a_square_stamp_and_brush_reach_into_the_corners() {
        let pane = Rect::from_min_size(Pos2::ZERO, vec2(200.0, 200.0));
        let c = pos2(100.0, 100.0);
        let corner = c + vec2(17.0, 17.0);
        for square in [false, true] {
            for region in [
                Region::stamp(c, 20.0, square),
                Region::brush(&[c], 20.0, square, pane),
            ] {
                assert!(region.contains(c));
                assert_eq!(region.contains(corner), square);
                assert!(!region.contains(c + vec2(30.0, 0.0)));
            }
        }
    }
}
