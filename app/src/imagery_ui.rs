//! Imagery layer: settings window, background fetching, clipping, cache.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use pointsmith_core::PointCloud;
use pointsmith_imagery::{Cache, Extent, Format, Image, Request, Source};

use crate::image_renderer::{ImageMesh, ImageRenderer, ImageVertex};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    ArcGis,
    Wms,
    /// XYZ / WMTS tiles (Web Mercator), reprojected here.
    Xyz,
    /// A local GeoTIFF file.
    GeoTiff,
}

/// How the area to fetch is chosen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClipMode {
    /// The extent of the loaded point cloud, fetched once.
    Tile,
    /// What the plan view shows; refetched (with a margin) when you pan or zoom out of it.
    View,
    /// A rectangle you drag out in the plan view.
    Area,
}

struct Pending {
    rx: Receiver<Result<Image, String>>,
    extent: Extent,
}

pub struct ImageryState {
    pub open: bool,
    pub kind: SourceKind,
    pub url: String,
    pub layers: String,
    pub format: Format,
    pub epsg: u32,
    /// Highest tile level the XYZ service has.
    pub max_zoom: u8,
    /// Keep the parts of a streamed GeoTIFF in the cache folder (off: stream only).
    pub cache_cog: bool,
    /// The point cloud's projection, for tile sources.
    projection: Option<std::sync::Arc<pointsmith_imagery::Projection>>,
    pub clip: ClipMode,
    pub max_px: u32,
    pub show_plan: bool,
    /// Draw the imagery over the points (blended by opacity) instead of behind them.
    pub on_top: bool,
    /// Draw the points at all (turn off to see the imagery alone).
    pub show_points: bool,
    /// Show the imagery in the 3D view.
    pub show_3d: bool,
    /// 3D: drape over the ground points (true) or lay on a flat plane (false).
    pub draped: bool,
    /// Elevation of the flat plane, absolute.
    pub flat_z: f64,
    /// Median ground elevation of the loaded cloud, absolute.
    ground_z: f64,
    scene_key: (bool, u64),
    scene_dirty: bool,
    /// Classes not drawn in the plan and 3D views (the profile always shows everything).
    pub hidden: [bool; 256],
    pub opacity: f32,
    pub brightness: f32,
    pub cache_dir: PathBuf,
    /// The Area rectangle, absolute coordinates.
    pub area: Option<Extent>,
    /// The next drag in the plan view draws the Area rectangle.
    pub picking_area: bool,
    /// Corners of the Area rectangle while it is being dragged (absolute).
    pub area_drag: Option<([f64; 2], [f64; 2])>,
    /// Extent of the image currently on screen, absolute coordinates.
    pub loaded: Option<Extent>,
    loaded_px: [u32; 2],
    pending: Option<Pending>,
    pub status: String,
    fetch_requested: bool,
    view_seen: Option<Extent>,
    view_changed_at: f64,
}

impl Default for ImageryState {
    fn default() -> Self {
        Self {
            open: false,
            kind: SourceKind::ArcGis,
            url: String::new(),
            layers: String::new(),
            format: Format::Jpeg,
            epsg: 3089,
            max_zoom: 19,
            cache_cog: true,
            projection: None,
            clip: ClipMode::Tile,
            max_px: 4096,
            show_plan: true,
            on_top: true,
            show_points: true,
            show_3d: true,
            draped: true,
            flat_z: 0.0,
            ground_z: 0.0,
            scene_key: (true, 0),
            scene_dirty: false,
            hidden: [false; 256],
            opacity: 0.6,
            brightness: 1.0,
            cache_dir: Self::default_cache_dir(),
            area: None,
            picking_area: false,
            area_drag: None,
            loaded: None,
            loaded_px: [0, 0],
            pending: None,
            status: "Enter a service URL and press Fetch".into(),
            fetch_requested: false,
            view_seen: None,
            view_changed_at: 0.0,
        }
    }
}

/// Services mostly know the 2009 NAD83 Kentucky zone, not the 2011 realization;
/// the two differ by well under a pixel of imagery.
pub fn service_epsg(code: u32) -> u32 {
    match code {
        6473 => 3089,
        c => c,
    }
}

const GROUND_CLASS: u8 = 2;

/// How far below the ground points the draped surface sits, so points are not hidden by it.
const DRAPE_OFFSET: f32 = 0.3;

/// Ground elevation (relative z) at the `(n+1) x (n+1)` vertices of a grid over
/// `min..max` (relative xy): the mean of the ground points nearest each vertex,
/// with empty vertices filled in from their neighbours. `None` without ground points.
fn ground_heights(cloud: &PointCloud, min: [f32; 2], max: [f32; 2], n: usize) -> Option<Vec<f32>> {
    let (w, h) = ((max[0] - min[0]).max(1e-6), (max[1] - min[1]).max(1e-6));
    let m = n + 1;
    let mut sum = vec![0f64; m * m];
    let mut cnt = vec![0u32; m * m];
    for (p, &c) in cloud.positions.iter().zip(&cloud.classes) {
        if c != GROUND_CLASS {
            continue;
        }
        let (fx, fy) = ((p[0] - min[0]) / w, (p[1] - min[1]) / h);
        if !(0.0..=1.0).contains(&fx) || !(0.0..=1.0).contains(&fy) {
            continue;
        }
        let k = (fy * n as f32).round() as usize * m + (fx * n as f32).round() as usize;
        sum[k] += p[2] as f64;
        cnt[k] += 1;
    }
    if cnt.iter().all(|&c| c == 0) {
        return None;
    }
    let mut z: Vec<f32> = (0..m * m)
        .map(|k| {
            if cnt[k] > 0 {
                (sum[k] / cnt[k] as f64) as f32
            } else {
                f32::NAN
            }
        })
        .collect();
    loop {
        let prev = z.clone();
        let mut changed = false;
        for iy in 0..m {
            for ix in 0..m {
                let k = iy * m + ix;
                if !prev[k].is_nan() {
                    continue;
                }
                let mut s = 0.0f32;
                let mut c = 0;
                for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                    let (nx, ny) = (ix as i32 + dx, iy as i32 + dy);
                    if nx >= 0 && ny >= 0 && (nx as usize) < m && (ny as usize) < m {
                        let v = prev[ny as usize * m + nx as usize];
                        if !v.is_nan() {
                            s += v;
                            c += 1;
                        }
                    }
                }
                if c > 0 {
                    z[k] = s / c as f32;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    Some(z)
}

/// A `(n+1) x (n+1)` grid mesh with the given vertex heights, texture-mapped over its extent.
fn grid_mesh(min: [f32; 2], max: [f32; 2], n: usize, z: &[f32]) -> ImageMesh {
    let m = n + 1;
    let mut vertices = Vec::with_capacity(m * m);
    for iy in 0..m {
        for ix in 0..m {
            let (u, v) = (ix as f32 / n as f32, iy as f32 / n as f32);
            vertices.push(ImageVertex {
                pos: [
                    min[0] + (max[0] - min[0]) * u,
                    min[1] + (max[1] - min[1]) * v,
                    z[iy * m + ix] - DRAPE_OFFSET,
                ],
                uv: [u, 1.0 - v],
            });
        }
    }
    let mut indices = Vec::with_capacity(n * n * 6);
    for iy in 0..n {
        for ix in 0..n {
            let a = (iy * m + ix) as u32;
            let (b, c, d) = (a + 1, a + m as u32, a + m as u32 + 1);
            indices.extend_from_slice(&[a, b, c, c, b, d]);
        }
    }
    ImageMesh { vertices, indices }
}

pub fn cloud_extent(cloud: &PointCloud) -> Extent {
    Extent {
        min: [
            cloud.origin[0] + cloud.min[0] as f64,
            cloud.origin[1] + cloud.min[1] as f64,
        ],
        max: [
            cloud.origin[0] + cloud.max[0] as f64,
            cloud.origin[1] + cloud.max[1] as f64,
        ],
    }
}

impl ImageryState {
    /// The point cloud's coordinate system, if it could be read.
    pub fn projection(&self) -> Option<&pointsmith_imagery::Projection> {
        self.projection.as_deref()
    }

    /// The coordinate system of `cloud`: `chosen` if given, else what the file says.
    /// Imagery fetched for another system is dropped.
    pub fn set_crs(&mut self, cloud: &PointCloud, chosen: Option<u32>) {
        if let Some(code) = chosen.or(cloud.crs_epsg) {
            self.epsg = service_epsg(code);
        }
        let projection = match chosen {
            Some(code) => pointsmith_imagery::Projection::from_epsg(code),
            None => cloud
                .crs_wkt
                .as_deref()
                .and_then(pointsmith_imagery::Projection::from_wkt)
                .or_else(|| {
                    cloud
                        .crs_epsg
                        .and_then(pointsmith_imagery::Projection::from_epsg)
                }),
        };
        self.projection = projection.map(std::sync::Arc::new);
        self.loaded = None;
        self.area = None;
        self.pending = None;
        self.view_seen = None;
    }

    pub fn on_cloud_loaded(&mut self, cloud: &PointCloud) {
        self.set_crs(cloud, None);
        // Median ground elevation: the starting height for the flat plane. The median, not the
        // mean, so a few stray ground points far above or below the surface do not move it.
        let mut ground: Vec<f32> = cloud
            .positions
            .iter()
            .zip(&cloud.classes)
            .filter(|(_, c)| **c == GROUND_CLASS)
            .map(|(p, _)| p[2])
            .collect();
        let rel = if ground.is_empty() {
            cloud.min[2] as f64
        } else {
            let mid = ground.len() / 2;
            *ground.select_nth_unstable_by(mid, f32::total_cmp).1 as f64
        };
        self.ground_z = cloud.origin[2] + rel;
        self.flat_z = self.ground_z.round();
        self.scene_dirty = true;
    }

    /// `.cache` in the folder the app was started from (the project folder), so cached
    /// images stay with the project. Falls back to the system temp folder.
    pub fn default_cache_dir() -> PathBuf {
        std::env::current_dir()
            .map(|d| d.join(".cache"))
            .unwrap_or_else(|_| std::env::temp_dir().join("lidar-editor-imagery"))
    }

    /// Bit `c` of the result is set when class `c` is drawn.
    pub fn visible_mask(&self) -> [u32; 8] {
        let mut m = [0u32; 8];
        for c in 0..256 {
            if !self.hidden[c] {
                m[c / 32] |= 1 << (c % 32);
            }
        }
        m
    }

    /// Ask for the next frame to start a fetch with the current settings.
    pub fn request_fetch(&mut self) {
        self.fetch_requested = true;
    }

    fn source(&self) -> Option<Source> {
        let url = self.url.trim();
        if url.is_empty() {
            return None;
        }
        Some(match self.kind {
            SourceKind::ArcGis => Source::ArcGis {
                url: url.to_string(),
            },
            SourceKind::Wms => Source::Wms {
                url: url.to_string(),
                layers: self.layers.trim().to_string(),
            },
            SourceKind::Xyz => Source::Xyz {
                template: url.to_string(),
                max_zoom: self.max_zoom,
            },
            SourceKind::GeoTiff => Source::GeoTiff {
                path: url.to_string(),
            },
        })
    }

    fn start(&mut self, ctx: &egui::Context, extent: Extent, size: [u32; 2]) {
        let Some(source) = self.source() else {
            self.status = "Enter a service URL first".into();
            return;
        };
        let req = Request {
            source,
            format: self.format,
            epsg: self.epsg,
            extent,
            size,
            proj: self.projection.clone(),
        };
        let cache_dir = self.cache_dir.clone();
        // GeoTIFF streams can be left uncached; everything else is always cached.
        let use_cache = self.kind != SourceKind::GeoTiff || self.cache_cog;
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let cache = Cache::new(cache_dir);
            let result = pointsmith_imagery::fetch(&req, use_cache.then_some(&cache))
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.status = format!("Fetching {}x{} px...", size[0], size[1]);
        self.pending = Some(Pending { rx, extent });
    }

    /// Called every frame: starts requested fetches, auto-refetches in View
    /// mode, and uploads finished images. `view` is the plan view's extent
    /// (absolute) and `viewport_px` its size, when the plan view is showing.
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        state: &RenderState,
        cloud: &PointCloud,
        view: Option<(Extent, [f32; 2])>,
    ) {
        // Finished download?
        if let Some(p) = &self.pending {
            match p.rx.try_recv() {
                Ok(Ok(img)) => {
                    let extent = p.extent;
                    self.pending = None;
                    self.upload(state, cloud, &img, extent);
                }
                Ok(Err(e)) => {
                    self.pending = None;
                    self.status = format!("Fetch failed: {e}");
                    if std::env::var("LIDAR_IMAGERY_URL").is_ok() {
                        eprintln!("{}", self.status);
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.status = "Fetch failed: worker stopped".into();
                }
            }
        }
        // Rebuild the 3D surface when the image or the 3D settings changed.
        let key = (self.draped, self.flat_z.to_bits());
        if key != self.scene_key {
            self.scene_key = key;
            self.scene_dirty = true;
        }
        if self.scene_dirty
            && let Some(extent) = self.loaded
        {
            self.scene_dirty = false;
            let mesh = self.build_scene_mesh(cloud, extent);
            let mut r = state.renderer.write();
            let renderer: &mut ImageRenderer = r.callback_resources.get_mut().unwrap();
            renderer.set_scene_mesh(&state.device, &mesh);
        }
        if self.pending.is_some() {
            return;
        }

        let gpu_max = ImageRenderer::max_texture_size(&state.device).min(8192);
        let max_px = self.max_px.clamp(256, gpu_max);

        if self.fetch_requested {
            self.fetch_requested = false;
            match self.clip {
                ClipMode::Tile => {
                    let e = cloud_extent(cloud);
                    self.start(ctx, e, e.size_for(max_px));
                }
                ClipMode::Area => match self.area {
                    Some(e) => self.start(ctx, e, e.size_for(max_px)),
                    None => self.status = "Pick an area in the plan view first".into(),
                },
                ClipMode::View => {
                    if let Some((e, vp)) = view {
                        self.start_view(ctx, e, vp, max_px);
                    } else {
                        self.status = "Switch to the Plan view to fetch its extent".into();
                    }
                }
            }
            return;
        }

        // View mode refetches by itself once the view has settled.
        if self.clip == ClipMode::View
            && self.show_plan
            && self.source().is_some()
            && let Some((e, vp)) = view
        {
            let now = ctx.input(|i| i.time);
            if self.view_seen != Some(e) {
                self.view_seen = Some(e);
                self.view_changed_at = now;
            }
            let settled = now - self.view_changed_at > 0.5;
            let covered = self.loaded.is_some_and(|l| l.contains(&e));
            let sharp = self.loaded.is_some_and(|l| {
                // Pixels per unit now vs. what is needed at this zoom.
                let have = self.loaded_px[0] as f64 / l.width().max(1e-9);
                let need = vp[0] as f64 / e.width().max(1e-9);
                have >= 0.7 * need.min(max_px as f64 / e.width().max(1e-9))
            });
            if !(covered && sharp) {
                if settled {
                    self.start_view(ctx, e, vp, max_px);
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(250));
                }
            }
        }
    }

    /// Fetch the plan view's extent plus a margin, so small pans reuse the image.
    fn start_view(&mut self, ctx: &egui::Context, e: Extent, vp: [f32; 2], max_px: u32) {
        let (mx, my) = (e.width() * 0.25, e.height() * 0.25);
        let padded = Extent {
            min: [e.min[0] - mx, e.min[1] - my],
            max: [e.max[0] + mx, e.max[1] + my],
        };
        let w = ((vp[0] * 1.5) as u32).clamp(256, max_px);
        let h = ((vp[1] * 1.5) as u32).clamp(256, max_px);
        // Keep the pixel aspect equal to the extent's so the image is not stretched.
        let size = padded.size_for(w.max(h));
        self.start(ctx, padded, size);
    }

    /// The surface the image is drawn on in 3D: the ground, or a flat plane.
    fn build_scene_mesh(&self, cloud: &PointCloud, e: Extent) -> ImageMesh {
        let rel = |v: f64, a: usize| (v - cloud.origin[a]) as f32;
        let (min, max) = (
            [rel(e.min[0], 0), rel(e.min[1], 1)],
            [rel(e.max[0], 0), rel(e.max[1], 1)],
        );
        if self.draped {
            const N: usize = 160;
            if let Some(z) = ground_heights(cloud, min, max, N) {
                return grid_mesh(min, max, N, &z);
            }
        }
        let z = if self.draped {
            self.ground_z
        } else {
            self.flat_z
        };
        ImageMesh::quad(min, max, (z - cloud.origin[2]) as f32)
    }

    fn upload(&mut self, state: &RenderState, cloud: &PointCloud, img: &Image, extent: Extent) {
        let rel = |v: f64, axis: usize| (v - cloud.origin[axis]) as f32;
        let min = [rel(extent.min[0], 0), rel(extent.min[1], 1)];
        let max = [rel(extent.max[0], 0), rel(extent.max[1], 1)];
        // Plan view: at the lowest point elevation, i.e. behind every point.
        let plan = ImageMesh::quad(min, max, cloud.min[2]);
        {
            let mut r = state.renderer.write();
            let renderer: &mut ImageRenderer = r.callback_resources.get_mut().unwrap();
            renderer.set_image(
                &state.device,
                &state.queue,
                &img.rgba,
                [img.width, img.height],
                &plan,
                None,
            );
        }
        self.scene_dirty = true;
        self.loaded = Some(extent);
        if std::env::var("LIDAR_IMAGERY_URL").is_ok() {
            eprintln!("imagery uploaded: {}x{} px", img.width, img.height);
        }
        self.loaded_px = [img.width, img.height];
        self.status = format!(
            "Showing {}x{} px covering {:.0} x {:.0} units",
            img.width,
            img.height,
            extent.width(),
            extent.height()
        );
        if let Some(w) = &img.warning {
            self.status.push_str(&format!(" - {w}"));
        }
    }

    pub fn clear_image(&mut self, state: &RenderState) {
        let mut r = state.renderer.write();
        let renderer: &mut ImageRenderer = r.callback_resources.get_mut().unwrap();
        renderer.clear();
        self.loaded = None;
        self.status = "Imagery cleared".into();
    }

    /// The settings window. `detected` is the CRS code the LAS file reports.
    pub fn window(
        &mut self,
        ctx: &egui::Context,
        detected: Option<u32>,
        state: Option<&RenderState>,
    ) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        let mut clear_image = false;
        egui::Window::new("Imagery").open(&mut open).default_pos([16.0, 120.0]).resizable(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Service");
                egui::ComboBox::from_id_salt("imagery_kind")
                    .selected_text(match self.kind {
                        SourceKind::ArcGis => "ArcGIS REST (MapServer / ImageServer)",
                        SourceKind::Wms => "WMS",
                        SourceKind::Xyz => "XYZ / WMTS tiles",
                        SourceKind::GeoTiff => "GeoTIFF file",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.kind, SourceKind::ArcGis, "ArcGIS REST (MapServer / ImageServer)");
                        ui.selectable_value(&mut self.kind, SourceKind::Wms, "WMS");
                        ui.selectable_value(&mut self.kind, SourceKind::Xyz, "XYZ / WMTS tiles");
                        ui.selectable_value(&mut self.kind, SourceKind::GeoTiff, "GeoTIFF file");
                    });
            });
            ui.horizontal(|ui| {
                ui.label(if self.kind == SourceKind::GeoTiff { "File or URL" } else { "URL" });
                let hint = match self.kind {
                    SourceKind::Xyz => "https://host/{z}/{x}/{y}.png",
                    SourceKind::GeoTiff => "D:/folder/imagery.tif  or  https://host/cog.tif",
                    _ => "https://.../rest/services/<name>/MapServer",
                };
                ui.add(egui::TextEdit::singleline(&mut self.url).desired_width(300.0).hint_text(hint));
                if self.kind == SourceKind::GeoTiff && ui.button("Browse...").clicked()
                    && let Some(p) = rfd::FileDialog::new().add_filter("GeoTIFF", &["tif", "tiff"]).pick_file() {
                        self.url = p.to_string_lossy().into_owned();
                    }
            });
            if self.kind == SourceKind::GeoTiff && (self.url.starts_with("http://") || self.url.starts_with("https://")) {
                ui.checkbox(&mut self.cache_cog, "Keep downloaded parts in the cache folder").on_hover_text(
                    "On: parts you view are saved, so they load instantly next time and work offline.
Off: stream only; nothing is written to disk (parts are still reused during this session).",
                );
            }
            if self.kind == SourceKind::Xyz {
                ui.weak("Placeholders: {z} {x} {y}, {-y} (flipped row), {s} (a/b/c); WMTS {TileMatrix}/{TileRow}/{TileCol}");
            }
            if self.kind != SourceKind::GeoTiff {
            ui.horizontal(|ui| {
                if ui.small_button("Use Esri World Imagery").on_hover_text("A public basemap served by Esri's export service, handy for testing; check its terms of use").clicked() {
                    self.kind = SourceKind::ArcGis;
                    self.url = "https://services.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer".into();
                }
                if ui.small_button("Esri tiles").on_hover_text("The same imagery as XYZ tiles; check its terms of use").clicked() {
                    self.kind = SourceKind::Xyz;
                    self.url = "https://services.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}".into();
                }
            });
            }
            if self.kind == SourceKind::Wms {
                ui.horizontal(|ui| {
                    ui.label("Layers");
                    ui.text_edit_singleline(&mut self.layers);
                });
            }
            if self.kind == SourceKind::Xyz {
                ui.horizontal(|ui| {
                    ui.label("Max zoom");
                    ui.add(egui::DragValue::new(&mut self.max_zoom).range(1..=22))
                        .on_hover_text("The highest tile level the service has; detail beyond it is stretched");
                    match &self.projection {
                        Some(_) => ui.weak("tiles are reprojected to the point cloud's coordinate system"),
                        None => ui.colored_label(
                            egui::Color32::from_rgb(255, 170, 80),
                            "this file's coordinate system is not supported for tiles",
                        ),
                    };
                });
            } else if self.kind == SourceKind::GeoTiff {
                ui.horizontal(|ui| {
                    match &self.projection {
                        Some(_) => ui.weak("reprojected to the point cloud's coordinate system; a URL is streamed, so only the parts you view are downloaded"),
                        None => ui.colored_label(
                            egui::Color32::from_rgb(255, 170, 80),
                            "this file's coordinate system could not be read; only same-system GeoTIFFs will work",
                        ),
                    };
                });
            } else {
                ui.horizontal(|ui| {
                    ui.label("Format");
                    ui.selectable_value(&mut self.format, Format::Jpeg, "JPEG");
                    ui.selectable_value(&mut self.format, Format::Png, "PNG");
                    ui.label("EPSG");
                    ui.add(egui::DragValue::new(&mut self.epsg).speed(1.0).range(1..=999_999))
                        .on_hover_text("Coordinate system requested from the service (the point cloud's own system, so no reprojection is needed)");
                    if let Some(d) = detected {
                        if service_epsg(d) != self.epsg && ui.small_button(format!("use {}", service_epsg(d))).clicked() {
                            self.epsg = service_epsg(d);
                        }
                        ui.weak(format!("file: {d}"));
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Clip to");
                ui.selectable_value(&mut self.clip, ClipMode::Tile, "Tile")
                    .on_hover_text("The extent of the loaded points, fetched once");
                ui.selectable_value(&mut self.clip, ClipMode::View, "Plan view")
                    .on_hover_text("What the plan view shows; refetched automatically when you pan or zoom out of it");
                ui.selectable_value(&mut self.clip, ClipMode::Area, "Area")
                    .on_hover_text("A rectangle you drag out in the plan view");
            });
            if self.clip == ClipMode::Area {
                ui.horizontal(|ui| {
                    ui.toggle_value(&mut self.picking_area, "Pick area")
                        .on_hover_text("Then drag a rectangle in the Plan view");
                    match self.area {
                        Some(a) => ui.weak(format!("{:.0} x {:.0} units", a.width(), a.height())),
                        None => ui.weak("none"),
                    };
                });
            }
            ui.horizontal(|ui| {
                ui.label("Max size");
                ui.add(egui::DragValue::new(&mut self.max_px).speed(16.0).range(256..=8192).suffix(" px"))
                    .on_hover_text("Longest side of the image requested; services often cap this at 2048-4096");
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.show_plan, "Show in plan");
                ui.add(egui::Slider::new(&mut self.opacity, 0.05..=1.0).text("opacity"));
            });
            ui.add(egui::Slider::new(&mut self.brightness, 0.2..=1.5).text("brightness"));
            ui.horizontal(|ui| {
                ui.label("Draw");
                ui.selectable_value(&mut self.on_top, true, "over points")
                    .on_hover_text("Imagery blended over the points, by the opacity above");
                ui.selectable_value(&mut self.on_top, false, "under points")
                    .on_hover_text("Imagery behind the points; it only shows where there are no points");
                ui.checkbox(&mut self.show_points, "Show points");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.show_3d, "Show in 3D");
                ui.selectable_value(&mut self.draped, true, "draped on ground")
                    .on_hover_text("Follows the ground points; hide the Ground class below to see it");
                ui.selectable_value(&mut self.draped, false, "flat plane");
            });
            if !self.draped {
                ui.horizontal(|ui| {
                    ui.label("Elevation");
                    ui.add(egui::DragValue::new(&mut self.flat_z).speed(1.0));
                    if ui.small_button("ground level").clicked() {
                        self.flat_z = self.ground_z.round();
                    }
                });
            }
            ui.weak("To see draped imagery, hide the Ground class in the Points panel (P).");
            ui.separator();
            ui.horizontal(|ui| {
                let busy = self.pending.is_some();
                if ui.add_enabled(!busy, egui::Button::new("Fetch / refresh")).clicked() {
                    self.fetch_requested = true;
                }
                if ui.button("Remove image").clicked() {
                    clear_image = true;
                }
            });
            ui.separator();
            ui.label("Cache folder (images are kept here so they are not downloaded again)");
            ui.horizontal(|ui| {
                ui.monospace(self.cache_dir.display().to_string());
            });
            ui.horizontal(|ui| {
                if ui.button("Choose folder...").clicked()
                    && let Some(dir) = rfd::FileDialog::new().set_directory(&self.cache_dir).pick_folder() {
                        self.cache_dir = dir;
                    }
                let size = Cache::new(&self.cache_dir).size_bytes();
                if ui
                    .add_enabled(size > 0, egui::Button::new(format!("Clear cached images ({:.1} MB)", size as f64 / 1e6)))
                    .on_hover_text("Deletes only the .img files this app wrote into that folder")
                    .clicked()
                {
                    match Cache::new(&self.cache_dir).clear() {
                        Ok(n) => self.status = format!("Deleted {n} cached images"),
                        Err(e) => self.status = format!("Could not clear cache: {e}"),
                    }
                }
            });
            ui.separator();
            ui.label(&self.status);
        });
        self.open = open;
        if clear_image && let Some(state) = state {
            self.clear_image(state);
        }
    }
}
