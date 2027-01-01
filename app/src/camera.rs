use eframe::egui;

/// How scroll gestures are interpreted. egui cannot tell a wheel from a
/// touchpad, so the user picks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    /// Two-finger scroll pans, pinch zooms (laptop touchpad / Mac trackpad).
    Touchpad,
    /// Wheel zooms, right/middle drag pans.
    Mouse,
}

/// Shift or Space held: left-drag pans instead of using the active tool.
/// Works on any device, including a touchpad with no middle button.
pub fn pan_modifier(ui: &egui::Ui) -> bool {
    ui.input(|i| i.modifiers.shift || i.key_down(egui::Key::Space))
}

/// Returns (pan in screen points, multiplicative zoom) for this frame.
/// Pinch and Ctrl/Cmd+scroll zoom in both modes.
fn gesture(
    ui: &egui::Ui,
    response: &egui::Response,
    mode: InputMode,
    primary_pans: bool,
) -> (egui::Vec2, f32) {
    let delta = response.drag_delta();
    let mut pan = egui::Vec2::ZERO;
    if (response.dragged_by(egui::PointerButton::Primary) && (primary_pans || pan_modifier(ui)))
        || response.dragged_by(egui::PointerButton::Secondary)
        || response.dragged_by(egui::PointerButton::Middle)
    {
        pan += delta;
    }
    let mut zoom = 1.0;
    if response.hovered() {
        let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        zoom = pinch;
        match mode {
            InputMode::Touchpad => pan += scroll,
            InputMode::Mouse => zoom *= (scroll.y * 0.002).exp(),
        }
    }
    (pan, zoom)
}

/// Orbit camera around a target point. Z is up (survey convention).
pub struct OrbitCamera {
    pub target: [f32; 3],
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    /// A framing waiting for the viewport size: fit this box into view.
    pending_frame: Option<([f32; 3], [f32; 3])>,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: [0.0; 3],
            distance: 100.0,
            yaw: 0.6,
            pitch: 0.7,
            pending_frame: None,
        }
    }
}

impl OrbitCamera {
    /// Fit the box `min..max` into view the next time the viewport size is known.
    pub fn request_frame(&mut self, min: [f32; 3], max: [f32; 3]) {
        self.pending_frame = Some((min, max));
    }

    /// Whether the camera has been placed: false while a framing still waits for the view
    /// to be drawn, when its position means nothing yet.
    pub fn is_placed(&self) -> bool {
        self.pending_frame.is_none()
    }

    /// Go back to a saved view, instead of any framing still waiting.
    pub fn restore(&mut self, target: [f32; 3], distance: f32, yaw: f32, pitch: f32) {
        self.target = target;
        self.distance = distance.max(0.1);
        self.yaw = yaw;
        self.pitch = pitch;
        self.pending_frame = None;
    }

    /// Apply a waiting framing using `aspect` (width / height).
    fn apply_frame(&mut self, aspect: f32) {
        let Some((min, max)) = self.pending_frame.take() else {
            return;
        };
        self.target = std::array::from_fn(|i| 0.5 * (min[i] + max[i]));
        let corners: Vec<[f32; 3]> = (0..8)
            .map(|k| {
                [
                    if k & 1 == 0 { min[0] } else { max[0] },
                    if k & 2 == 0 { min[1] } else { max[1] },
                    if k & 4 == 0 { min[2] } else { max[2] },
                ]
            })
            .collect();
        let diag = (0..3)
            .map(|i| (max[i] - min[i]).powi(2))
            .sum::<f32>()
            .sqrt()
            .max(1.0);
        // The nearest distance at which every corner is inside the view, with a margin.
        let (mut lo, mut hi) = (diag * 0.05, diag * 20.0);
        for _ in 0..40 {
            self.distance = 0.5 * (lo + hi);
            if self.corners_visible(&corners, aspect, 0.98) {
                hi = self.distance;
            } else {
                lo = self.distance;
            }
        }
        self.distance = hi;
    }

    fn corners_visible(&self, corners: &[[f32; 3]], aspect: f32, limit: f32) -> bool {
        let m = self.view_proj(aspect);
        corners.iter().all(|p| {
            let clip: [f32; 4] =
                std::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
            clip[3] > 1e-6
                && (clip[0] / clip[3]).abs() <= limit
                && (clip[1] / clip[3]).abs() <= limit
        })
    }

    /// Look at `c` (x, y) keeping the current distance. A framing that is still waiting
    /// is applied first, so the distance is the fitted one.
    pub fn sync_center(&mut self, c: [f32; 2]) {
        self.apply_frame(1.6);
        self.target[0] = c[0];
        self.target[1] = c[1];
    }

    /// Touchpad: drag orbits; two-finger scroll pans; pinch (or Ctrl/Cmd+scroll) zooms.
    /// Mouse: drag orbits; right/middle drag pans; wheel zooms.
    /// Either way: Shift/Space + drag pans.
    pub fn handle_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        mode: InputMode,
        allow_orbit: bool,
    ) {
        self.apply_frame(response.rect.width() / response.rect.height().max(1.0));
        let (pan, zoom) = gesture(ui, response, mode, false);
        let delta = response.drag_delta();
        if allow_orbit && response.dragged_by(egui::PointerButton::Primary) && !pan_modifier(ui) {
            self.yaw -= delta.x * 0.01;
            self.pitch = (self.pitch + delta.y * 0.01).clamp(-1.55, 1.55);
        }
        if pan != egui::Vec2::ZERO {
            // Pan in the camera's screen plane.
            let (right, up) = self.right_up();
            let scale = self.distance * 0.0015;
            for i in 0..3 {
                self.target[i] += (-pan.x * right[i] + pan.y * up[i]) * scale;
            }
        }
        self.distance = (self.distance / zoom).max(0.1);
    }

    /// Screen position of a world point, or `None` if it is behind the camera.
    pub fn project(&self, p: [f32; 3], rect: egui::Rect) -> Option<egui::Pos2> {
        let m = self.view_proj(rect.width() / rect.height().max(1.0));
        let clip: [f32; 4] =
            std::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
        if clip[3] <= 1e-6 {
            return None;
        }
        Some(egui::pos2(
            rect.center().x + clip[0] / clip[3] * rect.width() * 0.5,
            rect.center().y - clip[1] / clip[3] * rect.height() * 0.5,
        ))
    }

    /// World point where the ray under screen position `pos` meets the plane `z = plane_z`.
    pub fn unproject_to_plane(
        &self,
        pos: egui::Pos2,
        rect: egui::Rect,
        plane_z: f32,
    ) -> Option<[f32; 3]> {
        let aspect = rect.width() / rect.height().max(1.0);
        let nx = (pos.x - rect.center().x) / (rect.width() * 0.5);
        let ny = -(pos.y - rect.center().y) / (rect.height() * 0.5);
        let dir = self.eye_dir();
        let eye: [f32; 3] = std::array::from_fn(|i| self.target[i] + dir[i] * self.distance);
        let f = normalize(sub(self.target, eye));
        let s = normalize(cross(f, [0.0, 0.0, 1.0]));
        let u = cross(s, f);
        let t = (45f32.to_radians() * 0.5).tan();
        let ray: [f32; 3] = std::array::from_fn(|i| f[i] + s[i] * nx * t * aspect + u[i] * ny * t);
        if ray[2].abs() < 1e-6 {
            return None;
        }
        let k = (plane_z - eye[2]) / ray[2];
        if k <= 0.0 {
            return None;
        }
        Some(std::array::from_fn(|i| eye[i] + ray[i] * k))
    }

    /// A world point under screen position `pos`, for clicks that hit no points: on the
    /// plane `z = plane_z`, or where that is out of sight (above the horizon), on the
    /// plane through the target that faces the camera.
    pub fn unproject(&self, pos: egui::Pos2, rect: egui::Rect, plane_z: f32) -> [f32; 3] {
        if let Some(p) = self.unproject_to_plane(pos, rect, plane_z) {
            return p;
        }
        let aspect = rect.width() / rect.height().max(1.0);
        let nx = (pos.x - rect.center().x) / (rect.width() * 0.5);
        let ny = -(pos.y - rect.center().y) / (rect.height() * 0.5);
        let (right, up) = self.right_up();
        let t = (45f32.to_radians() * 0.5).tan() * self.distance;
        std::array::from_fn(|i| self.target[i] + right[i] * nx * t * aspect + up[i] * ny * t)
    }

    fn eye_dir(&self) -> [f32; 3] {
        [
            self.pitch.cos() * self.yaw.sin(),
            -self.pitch.cos() * self.yaw.cos(),
            self.pitch.sin(),
        ]
    }

    fn right_up(&self) -> ([f32; 3], [f32; 3]) {
        let f = neg(self.eye_dir());
        let right = normalize(cross(f, [0.0, 0.0, 1.0]));
        let up = cross(right, f);
        (right, up)
    }

    /// Column-major view-projection matrix (wgpu clip space, depth 0..1).
    /// The near and far clip distances of the 3D view.
    pub fn near_far(&self) -> (f32, f32) {
        (self.distance * 0.01, self.distance * 100.0)
    }

    pub fn view_proj(&self, aspect: f32) -> [[f32; 4]; 4] {
        let dir = self.eye_dir();
        let eye: [f32; 3] = std::array::from_fn(|i| self.target[i] + dir[i] * self.distance);
        let f = normalize(sub(self.target, eye));
        let s = normalize(cross(f, [0.0, 0.0, 1.0]));
        let u = cross(s, f);
        let view = [
            [s[0], u[0], -f[0], 0.0],
            [s[1], u[1], -f[1], 0.0],
            [s[2], u[2], -f[2], 0.0],
            [-dot(s, eye), -dot(u, eye), dot(f, eye), 1.0],
        ];
        let fovy = 45f32.to_radians();
        let (near, far) = self.near_far();
        let t = 1.0 / (fovy * 0.5).tan();
        let proj = [
            [t / aspect, 0.0, 0.0, 0.0],
            [0.0, t, 0.0, 0.0],
            [0.0, 0.0, far / (near - far), -1.0],
            [0.0, 0.0, near * far / (near - far), 0.0],
        ];
        mul(proj, view)
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn neg(a: [f32; 3]) -> [f32; 3] {
    [-a[0], -a[1], -a[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normalize(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt().max(1e-12);
    [a[0] / l, a[1] / l, a[2] / l]
}
/// Column-major a * b.
fn mul(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut r = [[0.0; 4]; 4];
    for c in 0..4 {
        for row in 0..4 {
            r[c][row] = (0..4).map(|k| a[k][row] * b[c][k]).sum();
        }
    }
    r
}

/// 2D orthographic camera used by the plan view (world x,y) and the
/// profile view (world x = distance along section, z = elevation).
pub struct OrthoCamera {
    pub center: [f32; 2],
    pub half_h: f32,
    /// true: vertical axis is world y (plan). false: world z (profile).
    pub plan: bool,
    pending_fit: Option<([f32; 2], [f32; 2])>,
    /// Plan view only: (min z, max z) so higher points draw on top.
    pub depth_z: Option<(f32, f32)>,
}

impl OrthoCamera {
    pub fn new(plan: bool) -> Self {
        Self {
            center: [0.0; 2],
            half_h: 50.0,
            plan,
            pending_fit: None,
            depth_z: None,
        }
    }

    /// Whether the view has been placed: false while a fit still waits for the view to be
    /// drawn, when its position means nothing yet.
    pub fn is_placed(&self) -> bool {
        self.pending_fit.is_none()
    }

    /// Go back to a saved view, instead of any fit still waiting.
    pub fn restore(&mut self, center: [f32; 2], half_h: f32) {
        self.center = center;
        self.half_h = half_h.max(0.05);
        self.pending_fit = None;
    }

    /// Fit `min..max` into view the next time the viewport size is known.
    pub fn request_fit(&mut self, min: [f32; 2], max: [f32; 2]) {
        self.pending_fit = Some((min, max));
    }

    /// Move the view to look at `c`, keeping the current zoom. A fit that is still
    /// waiting for the viewport size is applied first (with a typical aspect), so the
    /// zoom is the fitted one rather than the placeholder.
    pub fn sync_center(&mut self, c: [f32; 2]) {
        self.apply_fit(1.6);
        self.center = c;
    }

    fn apply_fit(&mut self, aspect: f32) {
        if let Some((min, max)) = self.pending_fit.take() {
            self.center = [0.5 * (min[0] + max[0]), 0.5 * (min[1] + max[1])];
            let hh = 0.5 * (max[1] - min[1]);
            let hw = 0.5 * (max[0] - min[0]);
            self.half_h = (hh.max(hw / aspect) * 1.1).max(0.05);
        }
    }

    fn half_w(&self, aspect: f32) -> f32 {
        self.half_h * aspect
    }

    pub fn screen_to_world(&self, pos: egui::Pos2, rect: egui::Rect) -> [f32; 2] {
        let aspect = rect.width() / rect.height().max(1.0);
        let nx = (pos.x - rect.center().x) / (rect.width() * 0.5);
        let ny = -(pos.y - rect.center().y) / (rect.height() * 0.5);
        [
            self.center[0] + nx * self.half_w(aspect),
            self.center[1] + ny * self.half_h,
        ]
    }

    pub fn world_to_screen(&self, w: [f32; 2], rect: egui::Rect) -> egui::Pos2 {
        let aspect = rect.width() / rect.height().max(1.0);
        let nx = (w[0] - self.center[0]) / self.half_w(aspect);
        let ny = (w[1] - self.center[1]) / self.half_h;
        egui::pos2(
            rect.center().x + nx * rect.width() * 0.5,
            rect.center().y - ny * rect.height() * 0.5,
        )
    }

    /// Pan and zoom (about the cursor) using the same gestures as the 3D view.
    /// Left-drag is left free for the drawing tools.
    pub fn handle_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        rect: egui::Rect,
        mode: InputMode,
        primary_pans: bool,
    ) {
        let aspect = rect.width() / rect.height().max(1.0);
        self.apply_fit(aspect);
        let (pan, zoom) = gesture(ui, response, mode, primary_pans);
        self.center[0] -= pan.x * 2.0 * self.half_w(aspect) / rect.width();
        self.center[1] += pan.y * 2.0 * self.half_h / rect.height();
        if zoom != 1.0 {
            let anchor = response.hover_pos().unwrap_or(rect.center());
            let before = self.screen_to_world(anchor, rect);
            self.half_h = (self.half_h / zoom).max(0.01);
            let after = self.screen_to_world(anchor, rect);
            self.center[0] += before[0] - after[0];
            self.center[1] += before[1] - after[1];
        }
    }

    /// Column-major matrix mapping world coordinates to clip space.
    pub fn view_proj(&self, aspect: f32) -> [[f32; 4]; 4] {
        let hw = self.half_w(aspect);
        let hh = self.half_h;
        let mut m = [[0.0f32; 4]; 4];
        m[0][0] = 1.0 / hw;
        m[3][0] = -self.center[0] / hw;
        let vrow = if self.plan { 1 } else { 2 };
        m[vrow][1] = 1.0 / hh;
        m[3][1] = -self.center[1] / hh;
        m[3][2] = 0.5;
        if let (true, Some((zmin, zmax))) = (self.plan, self.depth_z) {
            let range = (zmax - zmin).max(1e-3);
            m[2][2] = -0.98 / range;
            m[3][2] = 0.01 + 0.98 * zmax / range;
        }
        m[3][3] = 1.0;
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_off_the_points_land_under_the_cursor() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 500.0));
        // Looking down at the ground, and nearly level so the top of the view is sky.
        for pitch in [0.7, 0.05] {
            let cam = OrbitCamera {
                pitch,
                ..Default::default()
            };
            for pos in [
                rect.center(),
                egui::pos2(60.0, 40.0),
                egui::pos2(770.0, 500.0),
            ] {
                let on_screen = cam.project(cam.unproject(pos, rect, 0.0), rect).unwrap();
                assert!(
                    on_screen.distance(pos) < 0.5,
                    "{pos:?} came back as {on_screen:?}"
                );
            }
        }
    }
}
