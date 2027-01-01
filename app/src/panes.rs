//! Drawing and handling one view (3D, Plan or Profile) inside a rectangle, so the
//! same code serves the single full-window layout and the split layout.

use eframe::egui::{self, Color32, Stroke};
use pointsmith_core::Section;

use crate::camera::pan_modifier;
use crate::image_renderer::{ImageCallback, ImageUse};
use crate::imagery_ui::ClipMode;
use crate::renderer::{CropUniform, Layer, PointCallback};
use crate::{
    Action, App, Grab, GrabKind, Requests, Tool, View, WidthMode, draw_marker,
    nearest_profile_point, perp_distance, snap_to_points,
};
use pointsmith_imagery::Extent;

/// How close, in screen points, the cursor must be to a line vertex to grab it.
const VERTEX_REACH: f32 = 9.0;

impl App {
    /// Draw `view` in `rect` and handle its input. Returns the plan view's extent
    /// (absolute coordinates) and pixel size when `view` is the plan, for imagery.
    pub(crate) fn draw_pane(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        view: View,
        req: &mut Requests,
    ) -> Option<(Extent, [f32; 2])> {
        let painter = ui.painter_at(rect);
        let id = egui::Id::unique((
            "pane",
            match view {
                View::Scene => 0,
                View::Plan => 1,
                View::Profile => 2,
            },
        ));
        let response = ui.interact(rect, id, egui::Sense::click_and_drag());
        let [r, g, b] = self.background;
        painter.rect_filled(rect, 0.0, Color32::from_rgb(r, g, b));
        self.pane_rects[crate::view_slot(view)] = Some(rect);
        // Pressing in a pane makes it the active one, whose tools the rail shows.
        if response.is_pointer_button_down_on() && view != self.view {
            self.focus_pane(view);
        }
        // Tools belong to the active view; the other pane just navigates.
        // While marking grid cells a click marks a cell, so no tool is at work.
        let tool = if view == self.view && !(self.grid.show && self.grid.marking) {
            self.tool
        } else {
            Tool::Navigate
        };
        let aspect = rect.width() / rect.height().max(1.0);
        let slot = match view {
            View::Scene => 0,
            View::Plan => 1,
            View::Profile => 2,
        };
        let mut imagery_view: Option<(Extent, [f32; 2])> = None;
        let visible = self.imagery.visible_mask();
        let color_by = self.color_by(view);
        let ref_mode = tool == Tool::Measure;
        let mut identify_request: Option<usize> = None;
        self.pane_heights[crate::view_slot(view)] = rect.height();
        if view == View::Profile && self.profile.is_none() {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!(
                    "The profile appears here.\nChoose the Section tool ({}) and drag a cut across the points.",
                    self.keymap.label(crate::keys::Command::Section)
                ),
                egui::FontId::proportional(15.0),
                Color32::from_gray(130),
            );
        }
        match view {
            View::Scene => {
                let alt = ui.input(|i| i.modifiers.alt);
                // A shape tool owns the left-drag (Alt orbits), but must not start a section.
                let shape_tool =
                    tool == Tool::Classify && self.shape != crate::shapes::Shape::Outline && !alt;
                let drawing3d = tool == Tool::Section
                    || ui.input(|i| i.modifiers.command && !i.modifiers.shift);
                if tool == Tool::Area {
                    self.area_pre_grab(ui, &response, rect, View::Scene);
                }
                let area_shape_tool = tool == Tool::Area
                    && self.area_shape != crate::shapes::AreaShape::Polygon
                    && !alt;
                let allow_orbit = !drawing3d
                    && !shape_tool
                    && !area_shape_tool
                    && self.crop_grab.is_none()
                    && self.drag3d.is_none();
                self.camera
                    .handle_input(ui, &response, self.input, allow_orbit);
                if tool == Tool::Identify
                    && response.clicked_by(egui::PointerButton::Primary)
                    && !pan_modifier(ui)
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    identify_request = self.pick_index(pos, rect);
                }
                let mvp = self.camera.view_proj(aspect);
                if self.imagery.show_3d && self.imagery.loaded.is_some() {
                    // The surface goes first; points are depth-tested against it.
                    painter.add(eframe::egui_wgpu::Callback::new_paint_callback(
                        rect,
                        ImageCallback {
                            mvp,
                            which: ImageUse::Scene,
                            opacity: self.imagery.opacity,
                            brightness: self.imagery.brightness,
                            on_top: false,
                        },
                    ));
                }
                if self.imagery.show_points {
                    painter.add(eframe::egui_wgpu::Callback::new_paint_callback(
                        rect,
                        PointCallback {
                            mvp,
                            layer: Layer::Scene,
                            point_size: self.point_size,
                            viewport: [rect.width(), rect.height()],
                            slot,
                            visible,
                            exclude: self.exclude_flags as u32,
                            crop: self.crop_uniform(),
                            color_by,
                            edl: self.edl_params(),
                        },
                    ));
                }

                self.draw_tile_outlines(&painter, rect, view);
                self.grid_click(&response, &painter, rect, view);
                self.draw_grid(&painter, rect, view);

                // Draw a section line: press picks the start point under the
                // cursor, release picks the end, then the profile opens.
                // Area box: click corners on the points; Enter or double-click closes it.
                if tool == Tool::Area
                    && self.area_shape == crate::shapes::AreaShape::Polygon
                    && !pan_modifier(ui)
                    && response.clicked_by(egui::PointerButton::Primary)
                    && let Some(p) = response.interact_pointer_pos()
                    && let Some(pt) = self.pick(p, rect)
                {
                    self.add_crop_corner([pt[0], pt[1]], 0.01);
                }
                if tool == Tool::Area {
                    self.area_input(ui, &response, rect, View::Scene);
                }
                self.crop_keys(ui, &response, tool == Tool::Area);
                // Classify: click corners around the points to change; Enter closes.
                let had_draft = !self.cls_draft.is_empty();
                if tool == Tool::Classify
                    && self.shape == crate::shapes::Shape::Outline
                    && !pan_modifier(ui)
                    && response.clicked_by(egui::PointerButton::Primary)
                    && let Some(p) = response.interact_pointer_pos()
                {
                    // Off the points, the corner goes at the height of the one before it.
                    let z = self
                        .cls_draft
                        .last()
                        .map_or(self.camera.target[2], |c| c[2]);
                    let pt = self
                        .pick(p, rect)
                        .unwrap_or_else(|| self.camera.unproject(p, rect, z));
                    self.add_cls_corner(pt, 0.01);
                }
                if tool == Tool::Classify
                    && !had_draft
                    && !self.selection.is_empty()
                    && !ui.ctx().egui_wants_keyboard_input()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    req.action = Some(Action::ApplySelection);
                }
                self.cls_keys(ui, &response, tool == Tool::Classify, View::Scene, rect);
                if tool == Tool::Classify {
                    self.shape_input(ui, &response, rect, View::Scene, req);
                }
                // Grab the existing cut (its body or one end) to move it by hand,
                // on the ground at the cut's height.
                let mut grab_active = self.grab.is_some();
                let line_z = self.line_z;
                let plane_z = 0.5 * (line_z[0] + line_z[1]);
                let screen_cut = self.section_line.and_then(|(a, b)| {
                    let pa = self.camera.project([a[0], a[1], line_z[0]], rect)?;
                    let pb = self.camera.project([b[0], b[1], line_z[1]], rect)?;
                    let quad = self.section_quad()?;
                    let zs = [line_z[0], line_z[1], line_z[1], line_z[0]];
                    let mut q = [pa; 4];
                    for k in 0..4 {
                        q[k] = self.camera.project([quad[k][0], quad[k][1], zs[k]], rect)?;
                    }
                    Some((pa, pb, q))
                });
                let can_grab3d = drawing3d && !self.awaiting_width && !pan_modifier(ui);
                let hover_hit = match (can_grab3d, response.hover_pos(), &screen_cut) {
                    (true, Some(p), Some((pa, pb, q))) => hit_section(p, *pa, *pb, q),
                    _ => None,
                };
                if can_grab3d
                    && response.drag_started_by(egui::PointerButton::Primary)
                    && let (Some(p), Some((pa, pb, q))) =
                        (response.interact_pointer_pos(), &screen_cut)
                    && let Some(kind) = hit_section(p, *pa, *pb, q)
                    && let Some(w) = self.camera.unproject_to_plane(p, rect, plane_z)
                {
                    self.grab = Some(Grab {
                        kind,
                        last: [w[0], w[1]],
                    });
                    grab_active = true;
                }
                if grab_active {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    if let (true, Some(p)) = (
                        response.dragged_by(egui::PointerButton::Primary),
                        response.interact_pointer_pos(),
                    ) && let Some(w) = self.camera.unproject_to_plane(p, rect, plane_z)
                        && let Some(keep_poly) = self.apply_grab([w[0], w[1]])
                    {
                        req.action = Some(Action::SectionEdited { keep_poly });
                    }
                    if response.drag_stopped_by(egui::PointerButton::Primary) {
                        self.grab = None;
                    }
                } else if hover_hit.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                let start_drag = drawing3d
                    && !grab_active
                    && !pan_modifier(ui)
                    && response.drag_started_by(egui::PointerButton::Primary);
                if start_drag {
                    self.awaiting_width = false;
                    if let Some(p) = response.interact_pointer_pos() {
                        self.drag3d = Some((p, self.pick(p, rect)));
                    }
                }
                if let Some((start, a3)) = self.drag3d {
                    let now = ui.input(|i| i.pointer.latest_pos()).unwrap_or(start);
                    let stroke = Stroke::new(2.0, Color32::WHITE);
                    painter.line_segment([start, now], stroke);
                    painter.circle_filled(start, 4.0, Color32::WHITE);
                    if response.drag_stopped() {
                        self.drag3d = None;
                        if (now - start).length() >= 12.0 {
                            // An end off the points goes at the height of the other end.
                            let b3 = self.pick(now, rect);
                            let z = a3.or(b3).map_or(self.camera.target[2], |p| p[2]);
                            let a = a3.unwrap_or_else(|| self.camera.unproject(start, rect, z));
                            let b = b3.unwrap_or_else(|| self.camera.unproject(now, rect, a[2]));
                            self.section_line = Some(([a[0], a[1]], [b[0], b[1]]));
                            self.line_z = [a[2], b[2]];
                            if self.width_mode == WidthMode::Click {
                                self.awaiting_width = true;
                                self.status =
                                    "Move the cursor to set the width, click to confirm (Esc cancels)"
                                        .into();
                            } else {
                                req.action = Some(Action::MakeProfile);
                            }
                        }
                    }
                }
                // Second click: the cursor's distance from the line sets the width.
                if self.awaiting_width {
                    if let (Some((a, b)), Some(hover)) = (self.section_line, response.hover_pos()) {
                        let z = 0.5 * (self.line_z[0] + self.line_z[1]);
                        if let Some(q) = self.camera.unproject_to_plane(hover, rect, z) {
                            self.half_width = perp_distance(a, b, [q[0], q[1]]).max(0.1);
                        }
                    }
                    if response.clicked_by(egui::PointerButton::Primary) {
                        self.awaiting_width = false;
                        req.action = Some(Action::MakeProfile);
                    }
                }
                if let (Some(id), Some(cloud)) = (&self.identified, &self.cloud)
                    && let Some(sp) = self.camera.project(cloud.positions[id.index], rect)
                {
                    draw_marker(&painter, sp);
                }
                // Show the current section line and its swath in 3D.
                if let Some((a, b)) = self.section_line {
                    let (za, zb) = (self.line_z[0], self.line_z[1]);
                    let len = Section {
                        a,
                        b,
                        half_width: 0.0,
                    }
                    .length();
                    if len > 1e-6 {
                        let d = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
                        let n = [-d[1] * self.half_width, d[0] * self.half_width];
                        let corners = [
                            [a[0] + n[0], a[1] + n[1], za],
                            [b[0] + n[0], b[1] + n[1], zb],
                            [b[0] - n[0], b[1] - n[1], zb],
                            [a[0] - n[0], a[1] - n[1], za],
                        ]
                        .map(|w| self.camera.project(w, rect));
                        if corners.iter().all(Option::is_some) {
                            let pts: Vec<egui::Pos2> = corners.iter().flatten().copied().collect();
                            if tool == Tool::Section && !self.awaiting_width {
                                draw_corner_handles(&painter, &pts);
                            }
                            painter.add(egui::Shape::closed_line(
                                pts,
                                Stroke::new(1.0, Color32::from_rgb(120, 200, 255)),
                            ));
                        }
                        if let (Some(pa), Some(pb)) = (
                            self.camera.project([a[0], a[1], za], rect),
                            self.camera.project([b[0], b[1], zb], rect),
                        ) {
                            painter.line_segment([pa, pb], Stroke::new(2.0, Color32::WHITE));
                            painter.circle_filled(pa, 4.0, Color32::WHITE);
                            painter.circle_filled(pb, 4.0, Color32::from_rgb(255, 200, 0));
                        }
                    }
                }
                // The area box as a wireframe, and the area being drawn.
                let orange = Color32::from_rgb(255, 170, 60);
                let stroke = Stroke::new(2.0, orange);
                if let Some(c) = &self.crop {
                    let ring = |z: f32| -> Option<Vec<egui::Pos2>> {
                        c.poly
                            .iter()
                            .map(|p| self.camera.project([p[0], p[1], z], rect))
                            .collect()
                    };
                    if let (Some(bottom), Some(top)) = (ring(c.zmin), ring(c.zmax)) {
                        for (b, t) in bottom.iter().zip(&top) {
                            painter.line_segment([*b, *t], stroke);
                        }
                        let bottom_pts = bottom.clone();
                        painter.add(egui::Shape::closed_line(bottom, stroke));
                        painter.add(egui::Shape::closed_line(top.clone(), stroke));
                        // Corner handles on both rings: drag one to reshape the area.
                        if tool == Tool::Area {
                            for p in top.iter().chain(&bottom_pts) {
                                painter.rect_filled(
                                    egui::Rect::from_center_size(*p, egui::vec2(9.0, 9.0)),
                                    1.5,
                                    orange,
                                );
                            }
                        }
                    }
                }
                if !self.crop_draft.is_empty() {
                    let z = self.camera.target[2];
                    let pts: Vec<egui::Pos2> = self
                        .crop_draft
                        .iter()
                        .filter_map(|p| self.camera.project([p[0], p[1], z], rect))
                        .collect();
                    painter.add(egui::Shape::line(pts.clone(), stroke));
                    for p in &pts {
                        painter.circle_filled(*p, 4.0, orange);
                    }
                }
                self.shape_overlay(&painter, &response, tool);
                // The Classify outline: being drawn, or finished (kept as it was when closed).
                let green = Color32::from_rgb(90, 230, 130);
                let project = |p: &[f32; 3]| self.camera.project(*p, rect);
                if !self.cls_draft.is_empty() {
                    let pts: Vec<egui::Pos2> = self.cls_draft.iter().filter_map(project).collect();
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, green)));
                    for p in &pts {
                        painter.circle_filled(*p, 4.0, green);
                    }
                } else if self.sel_view == View::Scene && !self.cls_poly.is_empty() {
                    let pts: Option<Vec<egui::Pos2>> = self.cls_poly.iter().map(project).collect();
                    if let Some(pts) = pts {
                        painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, green)));
                    }
                }
            }
            View::Plan => {
                self.map_aspect = rect.width() / rect.height().max(1.0);
                self.plan_cam.handle_input(
                    ui,
                    &response,
                    rect,
                    self.input,
                    (tool == Tool::Navigate || tool == Tool::Identify)
                        && !self.imagery.picking_area,
                );
                if tool == Tool::Identify
                    && response.clicked_by(egui::PointerButton::Primary)
                    && !pan_modifier(ui)
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    identify_request = self.pick_plan(pos, rect);
                }
                let origin = self.cloud.as_ref().map_or([0.0; 3], |c| c.origin);
                {
                    // The plan view's extent in absolute coordinates, for View-mode imagery.
                    let a = self.plan_cam.screen_to_world(rect.left_top(), rect);
                    let b = self.plan_cam.screen_to_world(rect.right_bottom(), rect);
                    imagery_view = Some((
                        Extent {
                            min: [
                                a[0].min(b[0]) as f64 + origin[0],
                                a[1].min(b[1]) as f64 + origin[1],
                            ],
                            max: [
                                a[0].max(b[0]) as f64 + origin[0],
                                a[1].max(b[1]) as f64 + origin[1],
                            ],
                        },
                        [rect.width(), rect.height()],
                    ));
                }
                // Dragging out the imagery Area rectangle takes over left-drag.
                let area_tool = self.imagery.picking_area && self.imagery.clip == ClipMode::Area;
                if area_tool && !pan_modifier(ui) {
                    let to_abs = |w: [f32; 2]| [w[0] as f64 + origin[0], w[1] as f64 + origin[1]];
                    if response.drag_started_by(egui::PointerButton::Primary) {
                        if let Some(p) = response.interact_pointer_pos() {
                            let a = to_abs(self.plan_cam.screen_to_world(p, rect));
                            self.imagery.area_drag = Some((a, a));
                        }
                    } else if response.dragged_by(egui::PointerButton::Primary)
                        && let (Some(p), Some((a, _))) =
                            (response.interact_pointer_pos(), self.imagery.area_drag)
                    {
                        self.imagery.area_drag =
                            Some((a, to_abs(self.plan_cam.screen_to_world(p, rect))));
                    }
                    if response.drag_stopped_by(egui::PointerButton::Primary)
                        && let Some((a, b)) = self.imagery.area_drag.take()
                    {
                        let e = Extent {
                            min: [a[0].min(b[0]), a[1].min(b[1])],
                            max: [a[0].max(b[0]), a[1].max(b[1])],
                        };
                        if e.width() > 1.0 && e.height() > 1.0 {
                            self.imagery.area = Some(e);
                            self.imagery.picking_area = false;
                            self.imagery.request_fetch();
                        }
                    }
                }
                let drawing = !pan_modifier(ui) && !area_tool && tool == Tool::Section;
                // Grab the existing cut (its body or one end) to move it by hand.
                let mut grab_active = self.grab.is_some();
                let quad_screen = self
                    .section_quad()
                    .map(|q| q.map(|w| self.plan_cam.world_to_screen(w, rect)));
                let ends_screen = self.section_line.map(|(a, b)| {
                    (
                        self.plan_cam.world_to_screen(a, rect),
                        self.plan_cam.world_to_screen(b, rect),
                    )
                });
                let can_grab = drawing && !self.awaiting_width;
                let hover_hit = match (can_grab, response.hover_pos(), ends_screen, &quad_screen) {
                    (true, Some(p), Some((pa, pb)), Some(q)) => hit_section(p, pa, pb, q),
                    _ => None,
                };
                if can_grab
                    && response.drag_started_by(egui::PointerButton::Primary)
                    && let (Some(p), Some((pa, pb)), Some(q)) =
                        (response.interact_pointer_pos(), ends_screen, &quad_screen)
                    && let Some(kind) = hit_section(p, pa, pb, q)
                {
                    let last = self.plan_cam.screen_to_world(p, rect);
                    self.grab = Some(Grab { kind, last });
                    grab_active = true;
                }
                if grab_active {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    if let (true, Some(p)) = (
                        response.dragged_by(egui::PointerButton::Primary),
                        response.interact_pointer_pos(),
                    ) {
                        let world = self.plan_cam.screen_to_world(p, rect);
                        if let Some(keep_poly) = self.apply_grab(world) {
                            req.action = Some(Action::SectionEdited { keep_poly });
                        }
                    }
                    if response.drag_stopped_by(egui::PointerButton::Primary) {
                        self.grab = None;
                    }
                } else if hover_hit.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                let highlight = grab_active || hover_hit.is_some();
                // A grabbed cut is not also a new line being drawn.
                let drawing = drawing && !grab_active;
                if drawing && response.drag_started_by(egui::PointerButton::Primary) {
                    if let Some(p) = response.interact_pointer_pos() {
                        let w = self.plan_cam.screen_to_world(p, rect);
                        self.section_line = Some((w, w));
                        self.line_z = [self.camera.target[2]; 2];
                        self.awaiting_width = false;
                    }
                } else if drawing
                    && response.dragged_by(egui::PointerButton::Primary)
                    && let (Some(p), Some((a, _))) =
                        (response.interact_pointer_pos(), self.section_line)
                {
                    self.section_line = Some((a, self.plan_cam.screen_to_world(p, rect)));
                }
                let line_done = drawing
                    && response.drag_stopped_by(egui::PointerButton::Primary)
                    && self
                        .section_line
                        .is_some_and(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) > 1e-3);
                if line_done {
                    if self.width_mode == WidthMode::Click {
                        self.awaiting_width = true;
                        self.status =
                            "Move the cursor to set the width, click to confirm (Esc cancels)"
                                .into();
                    } else {
                        req.action = Some(Action::MakeProfile);
                    }
                }
                if self.awaiting_width {
                    if let (Some((a, b)), Some(hover)) = (self.section_line, response.hover_pos()) {
                        let q = self.plan_cam.screen_to_world(hover, rect);
                        self.half_width = perp_distance(a, b, q).max(0.1);
                    }
                    if response.clicked_by(egui::PointerButton::Primary) {
                        self.awaiting_width = false;
                        req.action = Some(Action::MakeProfile);
                    }
                }
                if tool == Tool::Area {
                    self.area_pre_grab(ui, &response, rect, View::Plan);
                    self.area_input(ui, &response, rect, View::Plan);
                }
                // Area box: drag a rectangle, or click the corners of a polygon.
                if tool == Tool::Area
                    && !pan_modifier(ui)
                    && self.area_shape == crate::shapes::AreaShape::Polygon
                {
                    if self.crop_draft.is_empty() && self.crop_grab.is_none() {
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            if let Some(p) = response.interact_pointer_pos() {
                                let w = self.plan_cam.screen_to_world(p, rect);
                                self.crop_drag = Some((w, w));
                            }
                        } else if response.dragged_by(egui::PointerButton::Primary)
                            && let (Some(p), Some((a, _))) =
                                (response.interact_pointer_pos(), self.crop_drag)
                        {
                            self.crop_drag = Some((a, self.plan_cam.screen_to_world(p, rect)));
                        }
                        if response.drag_stopped_by(egui::PointerButton::Primary)
                            && let Some((a, b)) = self.crop_drag.take()
                            && (a[0] - b[0]).abs() > 1e-3
                            && (a[1] - b[1]).abs() > 1e-3
                        {
                            self.crop_draft =
                                vec![[a[0], a[1]], [b[0], a[1]], [b[0], b[1]], [a[0], b[1]]];
                            self.finish_new_crop();
                        }
                    }
                    if response.clicked_by(egui::PointerButton::Primary)
                        && let Some(p) = response.interact_pointer_pos()
                    {
                        let w = self.plan_cam.screen_to_world(p, rect);
                        let min_dist = 4.0 * 2.0 * self.plan_cam.half_h / rect.height().max(1.0);
                        self.add_crop_corner(w, min_dist);
                    }
                }
                self.crop_keys(ui, &response, tool == Tool::Area);
                // Classify: drag a rectangle, or click the corners of an outline.
                let had_draft = !self.cls_draft.is_empty();
                if tool == Tool::Classify
                    && self.shape == crate::shapes::Shape::Outline
                    && !pan_modifier(ui)
                {
                    if self.cls_draft.is_empty() {
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            if let Some(p) = response.interact_pointer_pos() {
                                let w = self.plan_cam.screen_to_world(p, rect);
                                self.cls_drag = Some((w, w));
                            }
                        } else if response.dragged_by(egui::PointerButton::Primary)
                            && let (Some(p), Some((a, _))) =
                                (response.interact_pointer_pos(), self.cls_drag)
                        {
                            self.cls_drag = Some((a, self.plan_cam.screen_to_world(p, rect)));
                        }
                        if response.drag_stopped_by(egui::PointerButton::Primary)
                            && let Some((a, b)) = self.cls_drag.take()
                            && (a[0] - b[0]).abs() > 1e-3
                            && (a[1] - b[1]).abs() > 1e-3
                        {
                            self.cls_draft = vec![
                                [a[0], a[1], 0.0],
                                [b[0], a[1], 0.0],
                                [b[0], b[1], 0.0],
                                [a[0], b[1], 0.0],
                            ];
                            self.finish_selection(View::Plan, rect);
                        }
                    }
                    if response.clicked_by(egui::PointerButton::Primary)
                        && let Some(p) = response.interact_pointer_pos()
                    {
                        let w = self.plan_cam.screen_to_world(p, rect);
                        let min_dist = 4.0 * 2.0 * self.plan_cam.half_h / rect.height().max(1.0);
                        self.add_cls_corner([w[0], w[1], 0.0], min_dist);
                    }
                }
                // Enter applies a finished selection (not the Enter that closed the outline).
                if tool == Tool::Classify
                    && !had_draft
                    && !self.selection.is_empty()
                    && !ui.ctx().egui_wants_keyboard_input()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    req.action = Some(Action::ApplySelection);
                }
                self.cls_keys(ui, &response, tool == Tool::Classify, View::Plan, rect);
                if tool == Tool::Classify {
                    self.shape_input(ui, &response, rect, View::Plan, req);
                }
                let mvp = self.plan_cam.view_proj(aspect);
                let show_image = self.imagery.show_plan && self.imagery.loaded.is_some();
                let image_callback = || {
                    eframe::egui_wgpu::Callback::new_paint_callback(
                        rect,
                        ImageCallback {
                            mvp,
                            which: ImageUse::Plan,
                            opacity: self.imagery.opacity,
                            brightness: self.imagery.brightness,
                            on_top: self.imagery.on_top,
                        },
                    )
                };
                if show_image && !self.imagery.on_top {
                    painter.add(image_callback());
                }
                // The Layers window can hide the points.
                if self.imagery.show_points {
                    painter.add(eframe::egui_wgpu::Callback::new_paint_callback(
                        rect,
                        PointCallback {
                            mvp,
                            layer: Layer::Scene,
                            point_size: self.point_size,
                            viewport: [rect.width(), rect.height()],
                            slot,
                            visible,
                            exclude: self.exclude_flags as u32,
                            crop: self.crop_uniform(),
                            color_by,
                            edl: None,
                        },
                    ));
                }
                if show_image && self.imagery.on_top {
                    painter.add(image_callback());
                }
                self.draw_tile_outlines(&painter, rect, view);
                self.grid_click(&response, &painter, rect, view);
                self.draw_grid(&painter, rect, view);
                // Outlines of the imagery extent and the Area rectangle.
                if self.cloud.is_some() {
                    let to_screen = |e: &Extent| -> Vec<egui::Pos2> {
                        [
                            [e.min[0], e.min[1]],
                            [e.max[0], e.min[1]],
                            [e.max[0], e.max[1]],
                            [e.min[0], e.max[1]],
                        ]
                        .iter()
                        .map(|p| {
                            self.plan_cam.world_to_screen(
                                [(p[0] - origin[0]) as f32, (p[1] - origin[1]) as f32],
                                rect,
                            )
                        })
                        .collect()
                    };
                    if self.imagery.show_plan
                        && let Some(l) = &self.imagery.loaded
                    {
                        painter.add(egui::Shape::closed_line(
                            to_screen(l),
                            Stroke::new(1.0, Color32::from_rgba_unmultiplied(120, 255, 160, 140)),
                        ));
                    }
                    if self.imagery.clip == ClipMode::Area {
                        let dragging = self.imagery.area_drag.map(|(a, b)| Extent {
                            min: [a[0].min(b[0]), a[1].min(b[1])],
                            max: [a[0].max(b[0]), a[1].max(b[1])],
                        });
                        if let Some(a) = dragging.or(self.imagery.area) {
                            painter.add(egui::Shape::closed_line(
                                to_screen(&a),
                                Stroke::new(1.5, Color32::from_rgb(255, 170, 60)),
                            ));
                        }
                    }
                }
                if let (Some(id), Some(cloud)) = (&self.identified, &self.cloud) {
                    let q = cloud.positions[id.index];
                    draw_marker(&painter, self.plan_cam.world_to_screen([q[0], q[1]], rect));
                }
                if let Some((a, b)) = self.section_line {
                    let sec = Section {
                        a,
                        b,
                        half_width: self.half_width,
                    };
                    let len = sec.length();
                    if len > 1e-6 {
                        let d = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
                        let n = [-d[1] * self.half_width, d[0] * self.half_width];
                        let pts = [
                            [a[0] + n[0], a[1] + n[1]],
                            [b[0] + n[0], b[1] + n[1]],
                            [b[0] - n[0], b[1] - n[1]],
                            [a[0] - n[0], a[1] - n[1]],
                        ]
                        .map(|w| self.plan_cam.world_to_screen(w, rect));
                        let stroke = Stroke::new(1.0, Color32::from_rgb(120, 200, 255));
                        let fill = if highlight {
                            Color32::from_rgba_unmultiplied(120, 200, 255, 36)
                        } else {
                            Color32::TRANSPARENT
                        };
                        painter.add(egui::Shape::convex_polygon(pts.to_vec(), fill, stroke));
                        if tool == Tool::Section && !self.awaiting_width {
                            draw_corner_handles(&painter, &pts);
                        }
                    }
                    let pa = self.plan_cam.world_to_screen(a, rect);
                    let pb = self.plan_cam.world_to_screen(b, rect);
                    painter.line_segment([pa, pb], Stroke::new(2.0, Color32::WHITE));
                    let r = if highlight { 6.5 } else { 4.0 };
                    painter.circle_filled(pa, r, Color32::WHITE);
                    painter.circle_filled(pb, r, Color32::from_rgb(255, 200, 0));
                }
                // The area box, the area being drawn, and a rectangle being dragged.
                let orange = Color32::from_rgb(255, 170, 60);
                let to_screen = |w: &[f32; 2]| self.plan_cam.world_to_screen(*w, rect);
                if let Some(c) = &self.crop {
                    let pts: Vec<egui::Pos2> = c.poly.iter().map(&to_screen).collect();
                    painter.add(egui::Shape::closed_line(
                        pts.clone(),
                        Stroke::new(2.0, orange),
                    ));
                    // Corner handles: drag one to reshape the area.
                    if tool == Tool::Area {
                        for p in &pts {
                            painter.rect_filled(
                                egui::Rect::from_center_size(*p, egui::vec2(9.0, 9.0)),
                                1.5,
                                orange,
                            );
                        }
                    }
                }
                if !self.crop_draft.is_empty() {
                    let mut pts: Vec<egui::Pos2> = self.crop_draft.iter().map(&to_screen).collect();
                    let placed = pts.len();
                    if let Some(h) = response.hover_pos() {
                        pts.push(h);
                    }
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, orange)));
                    for p in &pts[..placed] {
                        painter.circle_filled(*p, 4.0, orange);
                    }
                }
                if let Some((a, b)) = self.crop_drag {
                    painter.rect_stroke(
                        egui::Rect::from_two_pos(to_screen(&a), to_screen(&b)),
                        0.0,
                        Stroke::new(2.0, orange),
                        egui::StrokeKind::Middle,
                    );
                }
                self.shape_overlay(&painter, &response, tool);
                // The Classify outline: being drawn, dragged, or finished.
                let green = Color32::from_rgb(90, 230, 130);
                let cls_screen = |p: &[f32; 3]| self.plan_cam.world_to_screen([p[0], p[1]], rect);
                if self.sel_view == View::Plan
                    && !self.cls_poly.is_empty()
                    && self.cls_draft.is_empty()
                {
                    let pts: Vec<egui::Pos2> = self.cls_poly.iter().map(&cls_screen).collect();
                    painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, green)));
                }
                if !self.cls_draft.is_empty() {
                    let mut pts: Vec<egui::Pos2> = self.cls_draft.iter().map(&cls_screen).collect();
                    let placed = pts.len();
                    if let Some(h) = response.hover_pos() {
                        pts.push(h);
                    }
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, green)));
                    for p in &pts[..placed] {
                        painter.circle_filled(*p, 4.0, green);
                    }
                }
                if let Some((a, b)) = self.cls_drag {
                    painter.rect_stroke(
                        egui::Rect::from_two_pos(
                            self.plan_cam.world_to_screen(a, rect),
                            self.plan_cam.world_to_screen(b, rect),
                        ),
                        0.0,
                        Stroke::new(2.0, green),
                        egui::StrokeKind::Middle,
                    );
                }
            }
            View::Profile => {
                if let Some(p) = self.profile.as_mut() {
                    let pans = tool == Tool::Navigate || tool == Tool::Identify;
                    p.cam.handle_input(ui, &response, rect, self.input, pans);
                    if tool == Tool::Identify
                        && response.clicked_by(egui::PointerButton::Primary)
                        && !pan_modifier(ui)
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        let w = p.cam.screen_to_world(pos, rect);
                        let r = 12.0 * 2.0 * p.cam.half_h / rect.height().max(1.0);
                        identify_request = nearest_profile_point(&p.data, w, r)
                            .map(|k| p.data.indices[k] as usize);
                    }
                    // Snap reference vertices to the nearest point within ~14 px (Alt inverts).
                    let snapping = ref_mode && (self.ref_snap != ui.input(|i| i.modifiers.alt));
                    let snap_radius = 14.0 * 2.0 * p.cam.half_h / rect.height().max(1.0);
                    let can_click = (tool == Tool::Classify
                        && self.shape == crate::shapes::Shape::Outline)
                        || ref_mode;
                    // A vertex of the classify line can be dragged to move it.
                    let line_tool = can_click && !ref_mode;
                    let vertex_at = |p: &crate::ProfileState, pos: egui::Pos2| {
                        p.poly
                            .points()
                            .iter()
                            .map(|&w| p.cam.world_to_screen(w, rect).distance(pos))
                            .enumerate()
                            .filter(|&(_, d)| d <= VERTEX_REACH)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(i, _)| i)
                    };
                    if !line_tool || !response.dragged_by(egui::PointerButton::Primary) {
                        p.poly_drag = None;
                    }
                    if line_tool
                        && !pan_modifier(ui)
                        && response.drag_started_by(egui::PointerButton::Primary)
                        && let Some(pos) = ui.input(|i| i.pointer.press_origin())
                    {
                        p.poly_drag = vertex_at(p, pos);
                    }
                    let on_vertex = line_tool
                        && response
                            .hover_pos()
                            .is_some_and(|pos| vertex_at(p, pos).is_some());
                    if let (Some(i), Some(pos)) = (p.poly_drag, response.interact_pointer_pos()) {
                        let mut w = p.cam.screen_to_world(pos, rect);
                        if ui.input(|i| i.modifiers.alt)
                            && let Some(s) = snap_to_points(&p.data, w, snap_radius)
                        {
                            w = s;
                        }
                        p.poly.move_to(i, w);
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else if on_vertex {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                    if can_click
                        && !on_vertex
                        && response.clicked_by(egui::PointerButton::Primary)
                        && !pan_modifier(ui)
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        let mut w = p.cam.screen_to_world(pos, rect);
                        if snapping && let Some(s) = snap_to_points(&p.data, w, snap_radius) {
                            w = s;
                        }
                        if ref_mode {
                            // Reference lines keep click order and never classify.
                            if !p.ref_open || p.refs.is_empty() {
                                p.refs.push(Vec::new());
                                p.ref_open = true;
                            }
                            p.refs.last_mut().unwrap().push(w);
                        } else {
                            p.poly.add(w);
                        }
                    }
                    // Keys only act on the lines while a drawing tool is active and no text box has focus.
                    let typing = ui.ctx().egui_wants_keyboard_input();
                    let (backspace, delete) = ui.input(|i| {
                        (
                            i.key_pressed(egui::Key::Backspace),
                            i.key_pressed(egui::Key::Delete),
                        )
                    });
                    if can_click && !typing {
                        if delete {
                            // Start over: drop the whole classify line, or every reference line.
                            if ref_mode {
                                p.refs.clear();
                                p.ref_open = false;
                            } else {
                                p.poly.clear();
                            }
                        } else if backspace {
                            if ref_mode {
                                if let Some(l) = p.refs.last_mut() {
                                    l.pop();
                                    if l.is_empty() {
                                        p.refs.pop();
                                        p.ref_open = false;
                                    }
                                }
                            } else {
                                p.poly.remove_last();
                            }
                        }
                    }
                    let mvp = p.cam.view_proj(aspect);
                    painter.add(eframe::egui_wgpu::Callback::new_paint_callback(
                        rect,
                        PointCallback {
                            mvp,
                            layer: Layer::Profile,
                            point_size: self.point_size,
                            viewport: [rect.width(), rect.height()],
                            slot,
                            visible,
                            exclude: self.exclude_flags as u32
                                | if self.crop.as_ref().is_some_and(|c| c.on) {
                                    crate::OUTSIDE_BOX
                                } else {
                                    0
                                },
                            crop: CropUniform::none(),
                            color_by,
                            edl: None,
                        },
                    ));
                    let pts: Vec<egui::Pos2> = p
                        .poly
                        .points()
                        .iter()
                        .map(|&w| p.cam.world_to_screen(w, rect))
                        .collect();
                    let line = Color32::from_rgb(255, 255, 80);
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.0, line)));
                    for pt in pts {
                        painter.circle_filled(pt, 4.0, line);
                    }

                    // Reference lines: dashed, with run / rise / length / slope per segment.
                    let ref_color = Color32::from_rgb(90, 220, 255);
                    let mut hover = response.hover_pos().map(|h| p.cam.screen_to_world(h, rect));
                    let mut snapped_to: Option<[f32; 2]> = None;
                    if let (true, Some(h)) = (snapping, hover) {
                        snapped_to = snap_to_points(&p.data, h, snap_radius);
                        if let Some(s) = snapped_to {
                            hover = Some(s);
                        }
                    }
                    if let Some(s) = snapped_to {
                        let sp = p.cam.world_to_screen(s, rect);
                        painter.circle_stroke(
                            sp,
                            8.0,
                            Stroke::new(2.0, Color32::from_rgb(120, 255, 140)),
                        );
                    }
                    for (li, l) in p.refs.iter().enumerate() {
                        let mut world: Vec<[f32; 2]> = l.clone();
                        // Rubber band from the last vertex of the open line to the cursor.
                        let open = ref_mode && p.ref_open && li + 1 == p.refs.len();
                        if let (true, Some(h)) = (open, hover) {
                            world.push(h);
                        }
                        let pts: Vec<egui::Pos2> = world
                            .iter()
                            .map(|&w| p.cam.world_to_screen(w, rect))
                            .collect();
                        painter.extend(egui::Shape::dashed_line(
                            &pts,
                            Stroke::new(1.5, ref_color),
                            8.0,
                            5.0,
                        ));
                        for (k, pt) in pts.iter().enumerate() {
                            if k < l.len() {
                                painter.circle_stroke(*pt, 4.0, Stroke::new(1.5, ref_color));
                            }
                        }
                        for k in 1..world.len() {
                            let (a, b) = (world[k - 1], world[k]);
                            let (run, rise) = (b[0] - a[0], b[1] - a[1]);
                            let text = format!(
                                "{:.2}  (run {:.2}, rise {:+.2}, {:+.1}\u{b0})",
                                run.hypot(rise),
                                run.abs(),
                                rise,
                                rise.atan2(run.abs()).to_degrees()
                            );
                            let mid = egui::pos2(
                                0.5 * (pts[k - 1].x + pts[k].x),
                                0.5 * (pts[k - 1].y + pts[k].y) - 10.0,
                            );
                            painter.text(
                                mid,
                                egui::Align2::CENTER_BOTTOM,
                                text,
                                egui::FontId::proportional(12.0),
                                ref_color,
                            );
                        }
                    }
                }
                if tool == Tool::Classify {
                    self.shape_input(ui, &response, rect, View::Profile, req);
                }
                self.shape_overlay(&painter, &response, tool);
                if view == self.view && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    // Shapes apply their selection; the line applies what is above or below it.
                    if self.shape != crate::shapes::Shape::Outline {
                        if tool == Tool::Classify && !self.selection.is_empty() {
                            req.action = Some(Action::ApplySelection);
                        }
                    } else {
                        req.action = Some(Action::Apply);
                    }
                }
            }
        }
        if self.oblique_key
            && self.cloud.is_some()
            && let Some(pos) = response.hover_pos()
        {
            self.oblique_key = false;
            if let Some(spot) = self.oblique_spot_at(view, pos, rect) {
                self.open_oblique(spot);
            }
        }
        self.cursor_readout(ui, &painter, &response, rect, view);
        if let Some(i) = identify_request {
            self.identify_at(i);
        }
        imagery_view
    }
}

/// Squares on the corners of the cut, to show they can be dragged.
fn draw_corner_handles(painter: &egui::Painter, corners: &[egui::Pos2]) {
    for p in corners {
        painter.rect_filled(
            egui::Rect::from_center_size(*p, egui::vec2(8.0, 8.0)),
            1.5,
            Color32::from_rgb(120, 200, 255),
        );
    }
}

/// What a press at `p` would grab: an end of the cut (`a`, `b` in screen space), or its
/// body (inside the swath `quad`, or close to the centre line).
pub(crate) fn hit_section(
    p: egui::Pos2,
    a: egui::Pos2,
    b: egui::Pos2,
    quad: &[egui::Pos2; 4],
) -> Option<GrabKind> {
    const END_RADIUS: f32 = 12.0;
    const LINE_REACH: f32 = 8.0;
    // The nearest handle within reach. Ends come first, so they win when the swath is so
    // thin that its corners sit on top of them.
    let handles = [
        (a, GrabKind::Start),
        (b, GrabKind::End),
        (quad[0], GrabKind::Corner(0)),
        (quad[1], GrabKind::Corner(1)),
        (quad[2], GrabKind::Corner(2)),
        (quad[3], GrabKind::Corner(3)),
    ];
    let nearest = handles
        .into_iter()
        .map(|(at, kind)| (p.distance(at), kind))
        .filter(|(d, _)| *d <= END_RADIUS)
        .min_by(|x, y| x.0.total_cmp(&y.0));
    if let Some((_, kind)) = nearest {
        return Some(kind);
    }
    // Inside the swath: the cross products around the edges all share a sign.
    let mut signs = [false; 4];
    for k in 0..4 {
        let (u, v) = (quad[k], quad[(k + 1) % 4]);
        let cross = (v.x - u.x) * (p.y - u.y) - (v.y - u.y) * (p.x - u.x);
        signs[k] = cross >= 0.0;
    }
    let inside = signs.iter().all(|&s| s) || signs.iter().all(|&s| !s);
    // Distance to the centre line.
    let ab = b - a;
    let t = if ab.length_sq() > 0.0 {
        ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let near_line = p.distance(a + ab * t) <= LINE_REACH;
    (inside || near_line).then_some(GrabKind::Move)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    /// A vertical cut from (100, 50) down to (100, 350), 20 px each side.
    fn cut() -> (egui::Pos2, egui::Pos2, [egui::Pos2; 4]) {
        let (a, b) = (pos2(100.0, 50.0), pos2(100.0, 350.0));
        (
            a,
            b,
            [
                pos2(80.0, 50.0),
                pos2(80.0, 350.0),
                pos2(120.0, 350.0),
                pos2(120.0, 50.0),
            ],
        )
    }

    #[test]
    fn ends_body_and_outside() {
        let (a, b, q) = cut();
        // Near either end grabs that end.
        assert_eq!(
            hit_section(pos2(104.0, 54.0), a, b, &q),
            Some(GrabKind::Start)
        );
        assert_eq!(
            hit_section(pos2(97.0, 345.0), a, b, &q),
            Some(GrabKind::End)
        );
        // Inside the swath, away from the ends, grabs the whole cut.
        assert_eq!(
            hit_section(pos2(112.0, 200.0), a, b, &q),
            Some(GrabKind::Move)
        );
        assert_eq!(
            hit_section(pos2(100.0, 200.0), a, b, &q),
            Some(GrabKind::Move)
        );
        // Outside the swath grabs nothing, so the drag draws a new line.
        assert_eq!(hit_section(pos2(150.0, 200.0), a, b, &q), None);
        assert_eq!(hit_section(pos2(100.0, 20.0), a, b, &q), None);
    }

    #[test]
    fn each_corner_can_be_grabbed() {
        let (a, b, q) = cut();
        for (k, corner) in q.into_iter().enumerate() {
            let near = corner + egui::vec2(3.0, -3.0);
            assert_eq!(hit_section(near, a, b, &q), Some(GrabKind::Corner(k)));
        }
    }

    #[test]
    fn a_thin_swath_can_still_be_grabbed_on_the_line() {
        // Half-width of 1 px: the quad is tiny, but the centre line has some reach.
        let (a, b) = (pos2(0.0, 0.0), pos2(0.0, 100.0));
        let q = [
            pos2(-1.0, 0.0),
            pos2(-1.0, 100.0),
            pos2(1.0, 100.0),
            pos2(1.0, 0.0),
        ];
        assert_eq!(hit_section(pos2(5.0, 50.0), a, b, &q), Some(GrabKind::Move));
        assert_eq!(hit_section(pos2(30.0, 50.0), a, b, &q), None);
    }
}
