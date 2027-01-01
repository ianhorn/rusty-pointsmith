// Release builds are a plain Windows GUI app: no console window behind it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod camera;
mod chrome;
mod export_ui;
mod feedback;
mod grid;
mod image_renderer;
mod imagery_ui;
mod keys;
mod oblique;
mod online_ui;
mod open_file;
mod panes;
mod profile_line;
mod project;
mod readout;
mod renderer;
mod selection;
mod settings;
mod settings_ui;
mod shapes;
mod update;
mod vpc_ui;

use camera::{InputMode, OrbitCamera, OrthoCamera};
use eframe::egui::{self, Color32, Stroke};
use eframe::egui_wgpu::RenderState;
use image_renderer::ImageRenderer;
use imagery_ui::ImageryState;
use pointsmith_core::{ClassTable, EditRecord, PointCloud, ProfileData, Section, Side};
use pointsmith_imagery::Extent;
use renderer::{ColorBy, PointRenderer, Vertex};
use settings::Settings;

const BACKGROUND: Color32 = Color32::from_rgb(18, 20, 26);

/// The app's name; also names its per-user settings folder.
const APP_ID: &str = "Rusty Pointsmith";

fn main() -> eframe::Result {
    let path = std::env::args().nth(1);
    eframe::run_native(
        APP_ID,
        eframe::NativeOptions {
            renderer: eframe::Renderer::Wgpu,
            viewport: dev_viewport(),
            depth_buffer: 32,
            ..Default::default()
        },
        Box::new(move |cc| Ok(Box::new(App::new(cc, path)))),
    )
}

/// One view filling the window, or the map view beside the profile.
#[derive(PartialEq, Clone, Copy)]
enum Layout {
    Single,
    Split,
}

#[derive(PartialEq, Clone, Copy)]
enum View {
    Scene,
    Plan,
    Profile,
}

#[derive(PartialEq, Clone, Copy)]
enum WidthMode {
    /// Swath width comes from the half-width box.
    Fixed,
    /// After drawing the line, a second click sets the width.
    Click,
}

/// What a left-drag or click does.
#[derive(PartialEq, Clone, Copy)]
enum Tool {
    /// Move the view.
    Navigate,
    /// Click a point to see its attributes.
    Identify,
    /// Draw an area on the map; only the points inside the box it makes are shown.
    Area,
    /// Draw a section line (3D and Plan).
    Section,
    /// Draw the classify line in the profile.
    Classify,
    /// Draw reference lines in the profile; never classifies.
    Measure,
}

/// Things the UI asks for during a frame, done after the panels are built.
#[derive(Default)]
struct Requests {
    action: Option<Action>,
    open: bool,
    save: bool,
    save_as: bool,
}

enum Action {
    MakeProfile,
    /// Cut the profile if needed and switch to it.
    ShowProfile,
    /// Rotate the section about its midpoint to this azimuth (degrees clockwise from north).
    SetAzimuth(f32),
    /// Slide the section sideways by this many units.
    MoveSection(f32),
    /// Re-cut the open profile (after its width changed).
    RefreshProfile,
    /// Remove the profile and the cut line.
    CloseProfile,
    /// Reclassify the points selected with the Classify tool in 3D or Plan.
    ApplySelection,
    /// The cut was moved by hand; re-cut the profile (keeping its lines if the shape is unchanged).
    SectionEdited {
        keep_poly: bool,
    },
    Apply,
    Undo,
}

/// The crop box: a polygon on the ground (relative coordinates) and an elevation range.
struct Crop {
    poly: Vec<[f32; 2]>,
    zmin: f32,
    zmax: f32,
    /// Show only the points inside (off: keep the box but show everything).
    on: bool,
    /// Show only the points outside the area (with `on`).
    invert: bool,
}

/// What a drag on the section grabs.
#[derive(Clone, Copy, PartialEq, Debug)]
enum GrabKind {
    /// The whole cut: slide it.
    Move,
    /// One end: move only that end.
    Start,
    End,
    /// One corner of the swath, numbered as in `App::section_quad`: changes the length
    /// from that end, and the width.
    Corner(usize),
}

/// A cut being moved by hand: what is held, and the last cursor position on the ground.
struct Grab {
    kind: GrabKind,
    last: [f32; 2],
}

/// The point shown in the Identify window.
struct Identified {
    index: usize,
    info: Result<pointsmith_core::PointInfo, String>,
}

struct ProfileState {
    /// The section this profile was cut from: line ends and half-width.
    key: ([f32; 2], [f32; 2], f32),
    data: ProfileData,
    cam: OrthoCamera,
    /// The classification line.
    poly: profile_line::ProfileLine,
    /// The vertex of it being dragged.
    poly_drag: Option<usize>,
    /// Reference (measuring) lines, in click order. They never classify anything.
    refs: Vec<Vec<[f32; 2]>>,
    /// The last reference line is still accepting vertices.
    ref_open: bool,
}

struct App {
    camera: OrbitCamera,
    plan_cam: OrthoCamera,
    view: View,
    last_view: View,
    /// The active tool in the rail: the tool of the active pane (`view`).
    tool: Tool,
    /// Each pane's own tool (3D, Plan, Profile). The active pane's lives in `tool`;
    /// the others keep theirs here until the mouse comes back to them.
    pane_tools: [Tool; 3],
    /// Where each pane was drawn last frame, to tell which one the mouse is over.
    pane_rects: [Option<egui::Rect>; 3],
    /// The pane the mouse has moved into but not yet stayed in long enough to take over,
    /// and the time it arrived.
    hover_pane: Option<(View, f64)>,
    show_help: bool,
    /// Color behind the points in every view.
    background: [u8; 3],
    keymap: keys::Keymap,
    /// Class names and colors before the changes made in Settings.
    base_classes: ClassTable,
    class_edits: std::collections::BTreeMap<u8, settings::ClassEdit>,
    /// Coordinate system chosen for the open file, and for files that have none.
    crs_override: Option<u32>,
    default_epsg: Option<u32>,
    dialog: settings_ui::Dialog,
    /// The tiles of a `.vpc` waiting to be chosen.
    vpc_pick: Option<vpc_ui::VpcPick>,
    /// Every tile of the open `.vpc`, for the Layers panel.
    vpc_list: Option<(std::path::PathBuf, Vec<pointsmith_core::vpc::VpcTile>)>,
    /// A tile being loaded or unloaded from the Layers panel.
    tile_job: Option<vpc_ui::TileJob>,
    /// Draw a box and name around each tile of a `.vpc`.
    tile_outlines: bool,
    /// A grid over the points, to mark areas done.
    grid: grid::Grid,
    /// The project file the workspace was opened from or last saved to.
    project_path: Option<std::path::PathBuf>,
    /// A project read from disk, waiting for its file to load.
    pending_project: Option<project::Opened>,
    /// Points with any of these flag bits are hidden in the plan and 3D views.
    exclude_flags: u8,
    /// Corners of the outline being drawn with the Classify tool (relative coordinates).
    cls_draft: Vec<[f32; 3]>,
    /// A rectangle being dragged out in the plan view with the Classify tool.
    cls_drag: Option<([f32; 2], [f32; 2])>,
    /// The finished outline (kept for reference) and the points it selected.
    cls_poly: Vec<[f32; 3]>,
    selection: Vec<u32>,
    /// Bumped whenever the selection changes, to know when the cached count is stale.
    sel_gen: u32,
    /// The view the current selection outline was drawn in.
    sel_view: View,
    /// Limit the selection to a height range (absolute elevations).
    sel_limit_z: bool,
    sel_zlo: f64,
    sel_zhi: f64,
    /// Cached count of selected points that pass From and the height limit.
    sel_count: usize,
    sel_key: Option<(u32, Vec<u8>, bool, u64, u64)>,
    /// The finished crop box, if any.
    crop: Option<Crop>,
    /// Corners clicked so far for an area still being drawn.
    crop_draft: Vec<[f32; 2]>,
    /// A rectangle being dragged out in the plan view (opposite corners).
    crop_drag: Option<([f32; 2], [f32; 2])>,
    /// The cut is being dragged by hand.
    grab: Option<Grab>,
    /// The view and tool in use just before the profile was opened.
    tool_before_profile: Option<(View, Tool)>,
    /// How many points carry each flag bit (synthetic, key-point, withheld, overlap).
    flag_counts: [usize; 4],
    layout: Layout,
    /// Which of 3D / Plan fills the left pane in the split layout.
    map_view: View,
    split_ratio: f32,
    /// In the split layout, the profile is on the left and Plan or 3D on the right.
    profile_left: bool,
    points_open: bool,
    layers_open: bool,
    /// Look for a newer release at startup.
    export: export_ui::ExportState,
    check_updates: bool,
    update: update::UpdateState,
    feedback: feedback::FeedbackState,
    online: online_ui::OnlineState,
    /// Width over height of the 3D or Plan pane as last drawn.
    map_aspect: f32,
    /// The web file the open cloud is a clip of, if it came from one.
    online_source: Option<online_ui::OnlineSource>,
    /// How the Classify tool picks points in the 3D and Plan views.
    shape: shapes::Shape,
    /// Radius of the brush, stamp and circle cursor, in screen pixels.
    brush_px: f32,
    /// The brush and stamp are square rather than round.
    brush_square: bool,
    /// Brush and stamp apply as soon as the mouse is released.
    auto_apply: bool,
    shape_drag: Option<(egui::Pos2, egui::Pos2)>,
    brush_path: Vec<egui::Pos2>,
    /// How the Area box tool draws: polygon, rectangle or circle.
    area_shape: shapes::AreaShape,
    area_drag_scr: Option<(egui::Pos2, egui::Pos2)>,
    /// The corner of the area box being dragged (Plan).
    crop_grab: Option<usize>,
    /// The height of the handle being dragged in 3D.
    crop_grab_z: f32,
    /// How far Grow and Shrink move the edges, in map units.
    area_margin: f32,
    /// Oblique viewer link template, with `{lat}` and `{lon}` (View menu).
    oblique_url: String,
    /// O was pressed this frame; the pane under the mouse (or the view centre) answers it.
    oblique_key: bool,
    /// Height of each view's pane (3D, Plan, Profile) when last drawn, for its scale.
    pane_heights: [f32; 3],
    profile_crop_sig: u64,
    /// A tile waiting for "discard unsaved edits?" to be answered.
    pending_open: Option<String>,
    /// A tile to open this frame (confirmed, or nothing to lose).
    open_now: Option<String>,
    /// Bottom-right corner of the layers icon, where the Layers window opens.
    layers_anchor: egui::Pos2,
    identified: Option<Identified>,
    width_mode: WidthMode,
    /// Snap reference-line vertices to the nearest point (Alt inverts).
    ref_snap: bool,
    imagery: ImageryState,
    dev_frames: u32,
    dev_close_at: Option<u32>,
    /// A section line is drawn and the next click sets its width.
    awaiting_width: bool,
    /// In-progress 3D section drag: screen start and the 3D point picked there.
    drag3d: Option<(egui::Pos2, Option<[f32; 3]>)>,
    /// Elevations of the section line endpoints, for drawing it in 3D.
    line_z: [f32; 2],
    cloud: Option<PointCloud>,
    section_line: Option<([f32; 2], [f32; 2])>,
    half_width: f32,
    profile: Option<ProfileState>,
    /// The point under the cursor in each pane, for the coordinate readout.
    lookups: [readout::PointLookup; 3],
    side: Side,
    /// Classes the classify action takes points from; empty means any class.
    from: Vec<u8>,
    to: u8,
    undo: Vec<EditRecord>,
    classes: ClassTable,
    input: InputMode,
    point_size: f32,
    /// Color points by the file's own RGB instead of by class.
    color_rgb: bool,
    /// Color by return intensity. At most one of this and `color_rgb` is on.
    color_intensity: bool,
    /// What the profile's points are colored by, separately from Plan and 3D.
    profile_color: ColorBy,
    /// The intensities drawn as black and as white.
    intensity_range: (u16, u16),
    /// Eye-dome lighting in the 3D view, and how strong it is.
    edl: bool,
    edl_strength: f32,
    status: String,
    class_counts: Vec<(u8, usize)>,
}

/// Keep the per-class point counts (sorted by class) in step with an edit, given each moved
/// point's `(from, to)` class. A class that empties is dropped from the list unless its
/// points are hidden, so a hidden class can still be switched back on.
fn move_counts(
    counts: &mut Vec<(u8, usize)>,
    moves: impl Iterator<Item = (u8, u8)>,
    hidden: &[bool; 256],
) {
    let mut n = [0i64; 256];
    for &(c, k) in counts.iter() {
        n[c as usize] = k as i64;
    }
    let listed: Vec<u8> = counts.iter().map(|&(c, _)| c).collect();
    for (from, to) in moves {
        n[from as usize] -= 1;
        n[to as usize] += 1;
    }
    *counts = (0u8..=255)
        .filter(|&c| n[c as usize] > 0 || (hidden[c as usize] && listed.contains(&c)))
        .map(|c| (c, n[c as usize].max(0) as usize))
        .collect();
}

fn with_renderer<R>(state: &RenderState, f: impl FnOnce(&mut PointRenderer) -> R) -> R {
    let mut r = state.renderer.write();
    f(r.callback_resources.get_mut().unwrap())
}

/// Point `i`'s intensity as a gray level, stretched over `range`.
fn gray(cloud: &PointCloud, i: usize, (lo, hi): (u16, u16)) -> u8 {
    let v = cloud.intensity.get(i).copied().unwrap_or(0);
    let t = v.saturating_sub(lo) as f32 / hi.saturating_sub(lo).max(1) as f32;
    (t.min(1.0) * 255.0).round() as u8
}

fn profile_vertices(
    cloud: &PointCloud,
    data: &ProfileData,
    table: &ClassTable,
    range: (u16, u16),
    outside: impl Fn(usize) -> bool,
) -> Vec<Vertex> {
    (0..data.len())
        .map(|k| {
            let i = data.indices[k] as usize;
            let class = cloud.classes[i];
            let v = Vertex::new(
                [data.s[k], data.offset[k], data.z[k]],
                table.color(class),
                class,
                cloud.flags[i],
                cloud.color(i),
                gray(cloud, i, range),
            );
            if outside(i) {
                v.flagged(OUTSIDE_BOX)
            } else {
                v
            }
        })
        .collect()
}

/// Vertex flag marking points outside the area box (the profile hides them with the exclude mask).
const OUTSIDE_BOX: u32 = 0x10;

impl App {
    fn new(cc: &eframe::CreationContext<'_>, path: Option<String>) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let wgpu_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("wgpu backend required");
        wgpu_state
            .renderer
            .write()
            .callback_resources
            .insert(PointRenderer::new(wgpu_state));
        wgpu_state
            .renderer
            .write()
            .callback_resources
            .insert(ImageRenderer::new(wgpu_state));

        let mut app = Self {
            camera: OrbitCamera::default(),
            plan_cam: OrthoCamera::new(true),
            view: View::Scene,
            last_view: View::Scene,
            tool: Tool::Navigate,
            pane_tools: [Tool::Navigate, Tool::Navigate, Tool::Classify],
            pane_rects: [None; 3],
            hover_pane: None,
            show_help: false,
            exclude_flags: 0,
            cls_draft: Vec::new(),
            cls_drag: None,
            cls_poly: Vec::new(),
            selection: Vec::new(),
            sel_gen: 0,
            sel_view: View::Plan,
            sel_limit_z: false,
            sel_zlo: 0.0,
            sel_zhi: 0.0,
            sel_count: 0,
            sel_key: None,
            crop: None,
            crop_draft: Vec::new(),
            crop_drag: None,
            grab: None,
            tool_before_profile: None,
            flag_counts: [0; 4],
            layout: Layout::Single,
            map_view: View::Scene,
            split_ratio: 0.5,
            profile_left: false,
            points_open: false,
            layers_open: false,
            export: Default::default(),
            check_updates: true,
            update: Default::default(),
            feedback: Default::default(),
            online: Default::default(),
            map_aspect: 1.6,
            online_source: None,
            shape: shapes::Shape::Outline,
            brush_px: 24.0,
            brush_square: false,
            auto_apply: true,
            shape_drag: None,
            brush_path: Vec::new(),
            area_shape: shapes::AreaShape::Polygon,
            area_drag_scr: None,
            crop_grab: None,
            crop_grab_z: 0.0,
            area_margin: 10.0,
            oblique_url: oblique::DEFAULT_URL.to_string(),
            oblique_key: false,
            pane_heights: [0.0; 3],
            profile_crop_sig: 0,
            pending_open: None,
            open_now: None,
            layers_anchor: egui::Pos2::ZERO,
            identified: None,
            width_mode: WidthMode::Click,
            ref_snap: true,
            imagery: ImageryState::default(),
            dev_frames: 0,
            dev_close_at: None,
            awaiting_width: false,
            drag3d: None,
            line_z: [0.0; 2],
            cloud: None,
            section_line: None,
            half_width: 5.0,
            profile: None,
            lookups: Default::default(),
            side: Side::Above,
            from: Vec::new(),
            to: 6,
            undo: Vec::new(),
            classes: load_class_table(),
            background: [BACKGROUND.r(), BACKGROUND.g(), BACKGROUND.b()],
            keymap: Default::default(),
            base_classes: load_class_table(),
            class_edits: Default::default(),
            crs_override: None,
            default_epsg: None,
            dialog: Default::default(),
            vpc_pick: None,
            vpc_list: None,
            tile_outlines: false,
            grid: grid::Grid::new(false, grid::DEFAULT_SIZE, Default::default()),
            project_path: None,
            pending_project: None,
            tile_job: None,
            input: InputMode::Touchpad,
            point_size: 3.0,
            color_rgb: false,
            color_intensity: false,
            profile_color: ColorBy::Class,
            intensity_range: (0, u16::MAX),
            edl: false,
            edl_strength: 0.5,
            status: "Pass a .las path as the first argument, or use File > Open".into(),
            class_counts: Vec::new(),
        };
        Settings::load(cc.storage).apply(&mut app);
        if let Some(p) = path {
            app.open(wgpu_state, &p);
        }
        // Developer hooks for testing without clicking through the UI.
        if let Ok(url) = std::env::var("LIDAR_IMAGERY_URL") {
            app.imagery.url = url;
            app.imagery.open = true;
            if let Ok(dir) = std::env::var("LIDAR_IMAGERY_CACHE") {
                app.imagery.cache_dir = dir.into();
            }
            app.imagery.request_fetch();
        }
        if std::env::var("LIDAR_IMAGERY_KIND").as_deref() == Ok("geotiff") {
            app.imagery.kind = imagery_ui::SourceKind::GeoTiff;
        }
        if std::env::var("LIDAR_IMAGERY_KIND").as_deref() == Ok("xyz") {
            app.imagery.kind = imagery_ui::SourceKind::Xyz;
        }
        if std::env::var("LIDAR_LAYOUT").as_deref() == Ok("split") {
            app.layout = Layout::Split;
        }
        if let Ok(s) = std::env::var("LIDAR_DEMO_SHAPE") {
            app.shape = match s.as_str() {
                "rect" => shapes::Shape::Rectangle,
                "brush" => shapes::Shape::Brush,
                "stamp" => shapes::Shape::Stamp,
                _ => shapes::Shape::Circle,
            };
            app.tool = Tool::Classify;
            app.auto_apply = false;
        }
        if std::env::var("LIDAR_SHOW_LAYERS").is_ok() {
            app.layers_open = true;
            app.imagery.show_points =
                std::env::var("LIDAR_SHOW_LAYERS").as_deref() != Ok("nopoints");
        }
        if let Ok(tab) = std::env::var("LIDAR_SETTINGS") {
            app.dialog.open = true;
            app.dialog.tab = match tab.as_str() {
                "crs" => settings_ui::Tab::Coordinates,
                "display" => settings_ui::Tab::Display,
                "keys" => settings_ui::Tab::Keyboard,
                _ => settings_ui::Tab::Classes,
            };
        }
        if let Ok(url) = std::env::var("LIDAR_ONLINE_URL") {
            app.open_online_window();
            app.online.start_with(url);
        }
        if std::env::var("LIDAR_SHOW_HELP").is_ok() {
            app.show_help = true;
        }
        if let Ok(v) = std::env::var("LIDAR_EXCLUDE") {
            app.exclude_flags = v.parse().unwrap_or(0);
            app.points_open = true;
        }
        if std::env::var("LIDAR_NO_POINTS").is_ok() {
            app.imagery.show_points = false;
        }
        if std::env::var("LIDAR_HIDE_GROUND").is_ok() {
            app.imagery.hidden[2] = true;
        }
        if std::env::var("LIDAR_FLAT").is_ok() {
            app.imagery.draped = false;
        }
        if std::env::var("LIDAR_START_VIEW").as_deref() == Ok("plan") {
            app.view = View::Plan;
        }
        app
    }

    /// Open a LAS or LAZ file, or list the tiles of a `.vpc` to choose from.
    fn open(&mut self, state: &RenderState, path: &str) {
        if project::is_project(std::path::Path::new(path)) {
            self.open_project(path);
            return;
        }
        // Another file than the project's: the project no longer applies.
        if self
            .pending_project
            .as_ref()
            .is_some_and(|p| !project::same_file(&p.source, std::path::Path::new(path)))
        {
            self.pending_project = None;
        }
        if self.pending_project.is_none() {
            self.project_path = None;
        }
        if open_file::is_vpc(std::path::Path::new(path)) {
            self.choose_tiles(path);
            return;
        }
        let start = std::time::Instant::now();
        let loaded = PointCloud::load_las(path);
        // A view-only fetch is read into memory and its temporary file removed at once.
        if self
            .online_source
            .as_ref()
            .is_some_and(|s| s.view_only && s.path == path)
        {
            let _ = std::fs::remove_file(path);
        }
        match loaded {
            Ok(cloud) => self.show_cloud(state, cloud, path, start),
            Err(e) => self.status = format!("Failed to open {path}: {e}"),
        }
    }

    /// Make a freshly loaded cloud the one being edited.
    /// Swap in a finer cloud of the same file (same origin), keeping the camera, view and tool.
    /// Anything that refers to points by number starts over.
    pub(crate) fn replace_cloud_in_place(&mut self, state: &RenderState, cloud: PointCloud) {
        if self.profile.is_some() {
            self.close_profile(state);
        }
        self.plan_cam.depth_z = Some((cloud.min[2], cloud.max[2]));
        self.cloud = Some(cloud);
        self.upload_points(state);
        self.section_line = None;
        self.awaiting_width = false;
        self.undo.clear();
        self.clear_selection();
        self.identified = None;
    }

    /// Opened from a web address for viewing: nothing is saved and nothing can be edited.
    pub(crate) fn is_view_only(&self) -> bool {
        self.online_source.as_ref().is_some_and(|s| s.view_only)
    }

    fn show_cloud(
        &mut self,
        state: &RenderState,
        cloud: PointCloud,
        path: &str,
        start: std::time::Instant,
    ) {
        self.camera.request_frame(cloud.min, cloud.max);
        self.plan_cam.depth_z = Some((cloud.min[2], cloud.max[2]));
        self.plan_cam
            .request_fit([cloud.min[0], cloud.min[1]], [cloud.max[0], cloud.max[1]]);
        // Only the clip just fetched is a piece of a web file; any other file is not.
        if self.online_source.as_ref().is_some_and(|s| s.path != path)
            && let Some(old) = self.online_source.take()
            && old.temp_backed
        {
            // The copy that lived in a temporary file is no longer needed.
            let _ = std::fs::remove_file(&old.path);
        }
        // A clip fetched earlier says where it came from in a note beside it.
        if self.online_source.is_none()
            && let Some(url) = online_ui::read_source_note(path)
        {
            self.online_source = Some(online_ui::OnlineSource {
                url,
                path: path.to_string(),
                file: None,
                view_only: false,
                temp_backed: false,
                area: None,
                spacing: None,
            });
        }
        self.status = format!(
            "{path}: {} points loaded in {:.1}s",
            cloud.len(),
            start.elapsed().as_secs_f32()
        );
        match &self.online_source {
            Some(s) if s.view_only => {
                self.status = format!(
                    "{} points from a web file, view only: editing and saving are off",
                    cloud.len()
                );
            }
            Some(s) if s.temp_backed => {
                self.status = format!(
                    "{} points of a web file, as a copy in memory: edit now, and use Save as to keep it",
                    cloud.len()
                );
            }
            Some(_) => self
                .status
                .push_str(". A clip of a web file: edits are saved here, never online"),
            None => {}
        }
        self.crs_override = None;
        self.imagery.on_cloud_loaded(&cloud);
        // The grid marks saved beside the file (a web file open for viewing has none).
        let marks_file = if self.is_view_only() {
            None
        } else {
            cloud.source_path().map(|p| p.to_path_buf())
        };
        self.grid.load_for(marks_file.as_deref());
        self.cloud = Some(cloud);
        self.upload_points(state);
        // Start with everything except ground, the usual thing to reclassify.
        self.from = self
            .class_counts
            .iter()
            .map(|&(c, _)| c)
            .filter(|&c| c != 2)
            .collect();
        self.lookups = Default::default();
        // For a file without a coordinate system, the saved choice.
        self.apply_crs();
        self.section_line = None;
        self.awaiting_width = false;
        self.profile = None;
        self.undo.clear();
        self.imagery.clear_image(state);
        self.clear_selection();
        self.crop = None;
        self.crop_draft.clear();
        self.identified = None;
        self.view = View::Scene;
        // A project being opened puts the rest of its workspace back now.
        self.finish_project();
    }

    /// Send the cloud's points to the GPU and count its classes and flags.
    fn upload_points(&mut self, state: &RenderState) {
        let Some(cloud) = &self.cloud else { return };
        self.intensity_range = cloud.intensity_range();
        let range = self.intensity_range;
        let vertices: Vec<Vertex> = cloud
            .positions
            .iter()
            .zip(&cloud.classes)
            .zip(&cloud.flags)
            .enumerate()
            .map(|(i, ((p, &c), &f))| {
                Vertex::new(
                    *p,
                    self.classes.color(c),
                    c,
                    f,
                    cloud.color(i),
                    gray(cloud, i, range),
                )
            })
            .collect();
        with_renderer(state, |r| r.set_points(&state.device, &vertices));
        let mut h = [0usize; 256];
        for &k in &cloud.classes {
            h[k as usize] += 1;
        }
        self.class_counts = (0u8..=255)
            .map(|k| (k, h[k as usize]))
            .filter(|(_, n)| *n > 0)
            .collect();
        self.flag_counts = [0; 4];
        for &f in &cloud.flags {
            for (bit, n) in self.flag_counts.iter_mut().enumerate() {
                *n += ((f >> bit) & 1) as usize;
            }
        }
    }

    /// The point the user sees under `cursor`: of all points within a few
    /// pixels, the one nearest the camera. `None` if there is none.
    fn pick(&self, cursor: egui::Pos2, rect: egui::Rect) -> Option<[f32; 3]> {
        self.pick_index(cursor, rect)
            .map(|i| self.cloud.as_ref().unwrap().positions[i])
    }

    /// Like `pick`, but returns the point's index.
    fn pick_index(&self, cursor: egui::Pos2, rect: egui::Rect) -> Option<usize> {
        let cloud = self.cloud.as_ref()?;
        let m = self.camera.view_proj(rect.width() / rect.height().max(1.0));
        let rad = (self.point_size * 0.5 + 4.0).max(5.0);
        let (hw, hh) = (rect.width() * 0.5, rect.height() * 0.5);
        let (cx, cy) = (cursor.x - rect.center().x, cursor.y - rect.center().y);
        let mut best: Option<(f32, usize)> = None;
        for (i, p) in cloud.positions.iter().enumerate() {
            if self.imagery.hidden[cloud.classes[i] as usize]
                || cloud.flags[i] & self.exclude_flags != 0
                || self.outside_crop(*p)
            {
                continue;
            }
            let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
            if w <= 1e-6 || best.is_some_and(|(bw, _)| w >= bw) {
                continue;
            }
            let x = (m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0]) / w * hw;
            let y = -(m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1]) / w * hh;
            let (dx, dy) = (x - cx, y - cy);
            if dx * dx + dy * dy <= rad * rad {
                best = Some((w, i));
            }
        }
        best.map(|(_, i)| i)
    }

    /// The topmost visible point under `cursor` in the plan view.
    fn pick_plan(&self, cursor: egui::Pos2, rect: egui::Rect) -> Option<usize> {
        let cloud = self.cloud.as_ref()?;
        let w = self.plan_cam.screen_to_world(cursor, rect);
        let rad_px = (self.point_size * 0.5 + 4.0).max(5.0);
        let r = rad_px * 2.0 * self.plan_cam.half_h / rect.height().max(1.0);
        let mut best: Option<(f32, usize)> = None;
        for (i, p) in cloud.positions.iter().enumerate() {
            if (p[0] - w[0]).abs() > r || (p[1] - w[1]).abs() > r {
                continue;
            }
            if self.imagery.hidden[cloud.classes[i] as usize]
                || cloud.flags[i] & self.exclude_flags != 0
                || self.outside_crop(*p)
            {
                continue;
            }
            if best.is_none_or(|(z, _)| p[2] > z) {
                best = Some((p[2], i));
            }
        }
        best.map(|(_, i)| i)
    }

    /// Read the clicked point's full record (from the file) and show it.
    fn identify_at(&mut self, index: usize) {
        let Some(cloud) = &self.cloud else { return };
        let info = cloud.point_info(index).map_err(|e| e.to_string());
        self.identified = Some(Identified { index, info });
    }
    fn make_profile(&mut self, state: &RenderState) {
        let (Some(cloud), Some((a, b))) = (&self.cloud, self.section_line) else {
            self.status = "Draw a section line in the Plan view first".into();
            return;
        };
        let section = Section {
            a,
            b,
            half_width: self.half_width,
        };
        let data = section.extract(cloud);
        if data.is_empty() {
            self.status = "No points inside that section".into();
            return;
        }
        let v = profile_vertices(cloud, &data, &self.classes, self.intensity_range, |i| {
            self.outside_crop(cloud.positions[i])
        });
        with_renderer(state, |r| r.set_profile(&state.device, &v));
        let zmin = data.z.iter().cloned().fold(f32::MAX, f32::min);
        let zmax = data.z.iter().cloned().fold(f32::MIN, f32::max);
        let mut cam = OrthoCamera::new(false);
        cam.request_fit([0.0, zmin], [section.length(), zmax]);
        self.status = format!(
            "Profile: {} points, {:.1} long, {:.1} wide",
            data.len(),
            section.length(),
            2.0 * self.half_width
        );
        self.profile = Some(ProfileState {
            data,
            cam,
            poly: Default::default(),
            poly_drag: None,
            refs: Vec::new(),
            ref_open: false,
            key: (a, b, self.half_width),
        });
        // In the split layout the profile appears beside the map; otherwise it takes over.
        if self.layout == Layout::Single {
            self.view = View::Profile;
        }
    }

    /// The open profile was cut from the section as it is now, so showing it again
    /// needs no recut (and keeps the classify and reference lines).
    fn profile_is_current(&self) -> bool {
        match (&self.profile, self.section_line) {
            (Some(p), Some((a, b))) => p.key == (a, b, self.half_width),
            _ => false,
        }
    }

    /// Remove the profile and the cut line, and go back to the map view.
    fn close_profile(&mut self, state: &RenderState) {
        self.profile = None;
        self.section_line = None;
        self.awaiting_width = false;
        with_renderer(state, |r| r.set_profile(&state.device, &[]));
        if self.view == View::Profile {
            self.view = self.map_view;
        }
        self.layout = Layout::Single;
        self.status = "Profile closed".into();
    }

    /// Fit the active 3D or Plan view to the crop box (the other view keeps its own zoom).
    pub(crate) fn zoom_to_crop(&mut self) {
        let Some(c) = &self.crop else { return };
        let (lo, hi) = c
            .poly
            .iter()
            .fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), p| {
                (
                    [lo[0].min(p[0]), lo[1].min(p[1])],
                    [hi[0].max(p[0]), hi[1].max(p[1])],
                )
            });
        match self.view {
            View::Scene => self
                .camera
                .request_frame([lo[0], lo[1], c.zmin], [hi[0], hi[1], c.zmax]),
            View::Plan => self.plan_cam.request_fit(lo, hi),
            View::Profile => {}
        }
    }

    /// Add a corner to the area being drawn, unless it repeats the previous one (`min_dist` apart).
    pub(crate) fn add_crop_corner(&mut self, w: [f32; 2], min_dist: f32) {
        if self.crop_draft.len() >= renderer::MAX_CROP_VERTICES {
            self.status = format!(
                "An area can have at most {} corners",
                renderer::MAX_CROP_VERTICES
            );
            return;
        }
        if let Some(last) = self.crop_draft.last()
            && (last[0] - w[0]).hypot(last[1] - w[1]) < min_dist
        {
            return;
        }
        self.crop_draft.push(w);
    }

    /// Double-click or Enter closes the area, Backspace removes the last corner, Esc cancels.
    pub(crate) fn crop_keys(&mut self, ui: &egui::Ui, response: &egui::Response, active: bool) {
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
            && self.crop_draft.len() >= 3
        {
            self.finish_new_crop();
        }
        if backspace {
            self.crop_draft.pop();
        }
    }

    /// The crop box as the shader wants it (none when there is no area or it is switched off).
    pub(crate) fn crop_uniform(&self) -> renderer::CropUniform {
        match &self.crop {
            Some(c) if c.on => {
                let mut u = renderer::CropUniform::new(&c.poly, c.zmin, c.zmax);
                u.invert = c.invert;
                u
            }
            _ => renderer::CropUniform::none(),
        }
    }

    /// Whether point `p` (relative coordinates) is hidden by the crop box.
    pub(crate) fn outside_crop(&self, p: [f32; 3]) -> bool {
        let Some(c) = self.crop.as_ref().filter(|c| c.on) else {
            return false;
        };
        let inside = p[2] >= c.zmin && p[2] <= c.zmax && point_in_polygon([p[0], p[1]], &c.poly);
        inside == c.invert
    }

    /// Close the area being drawn: the box height is fitted to the points inside it.
    /// Close a newly drawn area box and hand over to Navigate, so the view can be
    /// turned and inspected straight away.
    pub(crate) fn finish_new_crop(&mut self) {
        if self.finish_crop() {
            self.set_tool(Tool::Navigate);
        }
    }

    /// Returns whether a box was made.
    pub(crate) fn finish_crop(&mut self) -> bool {
        let poly = std::mem::take(&mut self.crop_draft);
        if poly.len() < 3 {
            return false;
        }
        let Some(cloud) = &self.cloud else {
            return false;
        };
        let (mut zmin, mut zmax) = (f32::MAX, f32::MIN);
        let (lo, hi) = poly
            .iter()
            .fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), p| {
                (
                    [lo[0].min(p[0]), lo[1].min(p[1])],
                    [hi[0].max(p[0]), hi[1].max(p[1])],
                )
            });
        let mut inside = 0usize;
        for p in &cloud.positions {
            if p[0] < lo[0] || p[0] > hi[0] || p[1] < lo[1] || p[1] > hi[1] {
                continue;
            }
            if point_in_polygon([p[0], p[1]], &poly) {
                zmin = zmin.min(p[2]);
                zmax = zmax.max(p[2]);
                inside += 1;
            }
        }
        if inside == 0 {
            self.status = "No points inside that area".into();
            return false;
        }
        self.status = format!("Area box: {} points inside", inside);
        let invert = self.crop.as_ref().is_some_and(|c| c.invert);
        self.crop = Some(Crop {
            poly,
            zmin: zmin - 0.5,
            zmax: zmax + 0.5,
            on: true,
            invert,
        });
        self.zoom_to_crop();
        true
    }

    /// The corners of the cut's swath in plan, or None without a line.
    pub(crate) fn section_quad(&self) -> Option<[[f32; 2]; 4]> {
        let (a, b) = self.section_line?;
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        if len < 1e-6 {
            return None;
        }
        let d = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
        let n = [-d[1] * self.half_width, d[0] * self.half_width];
        Some([
            [a[0] + n[0], a[1] + n[1]],
            [b[0] + n[0], b[1] + n[1]],
            [b[0] - n[0], b[1] - n[1]],
            [a[0] - n[0], a[1] - n[1]],
        ])
    }

    /// Move what is grabbed to follow the cursor (`world` is its position on the ground).
    /// Returns whether the profile's lines still apply (sliding keeps them; moving an
    /// end changes the cut's length and direction, so they do not).
    pub(crate) fn apply_grab(&mut self, world: [f32; 2]) -> Option<bool> {
        let kind = self.grab.as_ref()?.kind;
        let last = self.grab.as_ref()?.last;
        let d = [world[0] - last[0], world[1] - last[1]];
        self.grab.as_mut()?.last = world;
        if d == [0.0, 0.0] {
            return None;
        }
        let (a, b) = self.section_line?;
        let add = |p: [f32; 2]| [p[0] + d[0], p[1] + d[1]];
        let (na, nb, keep) = match kind {
            GrabKind::Move => (add(a), add(b), true),
            GrabKind::Start => (add(a), b, false),
            GrabKind::End => (a, add(b), false),
            GrabKind::Corner(k) => {
                let len = (b[0] - a[0]).hypot(b[1] - a[1]);
                if len < 1e-6 {
                    return None;
                }
                // The cut keeps its direction: movement along it changes the length,
                // movement across it the width, evenly on both sides.
                let u = [(b[0] - a[0]) / len, (b[1] - a[1]) / len];
                let along = d[0] * u[0] + d[1] * u[1];
                let across = d[1] * u[0] - d[0] * u[1];
                let side = if k < 2 { 1.0 } else { -1.0 };
                self.half_width = (self.half_width + side * across).clamp(0.1, 500.0);
                let at_b = k == 1 || k == 2;
                let grow = if at_b { along } else { -along }.max(0.1 - len);
                if at_b {
                    (a, [b[0] + u[0] * grow, b[1] + u[1] * grow], true)
                } else {
                    (
                        [a[0] - u[0] * grow, a[1] - u[1] * grow],
                        b,
                        grow.abs() < 1e-6,
                    )
                }
            }
        };

        self.section_line = Some((na, nb));
        Some(keep)
    }

    /// Azimuth of the section line in degrees clockwise from north.
    fn section_azimuth(&self) -> Option<f32> {
        let (a, b) = self.section_line?;
        Some(
            (b[0] - a[0])
                .atan2(b[1] - a[1])
                .to_degrees()
                .rem_euclid(360.0),
        )
    }

    /// Arrow keys adjust the section line: Left/Right rotate it (1 degree, 5 with
    /// Shift); Up/Down slide it away from / toward the viewer (1 unit, 5 with
    /// Shift). `forward` is the horizontal direction the viewer looks; `None`
    /// means looking along the section's own left side, as the profile view does.
    fn section_key_action(&self, ui: &egui::Ui, forward: Option<[f32; 2]>) -> Option<Action> {
        let (a, b) = self.section_line?;
        if ui.ctx().egui_wants_keyboard_input() {
            return None;
        }
        let (turn, slide, shift) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowRight) as i32
                    - i.key_pressed(egui::Key::ArrowLeft) as i32,
                i.key_pressed(egui::Key::ArrowUp) as i32
                    - i.key_pressed(egui::Key::ArrowDown) as i32,
                i.modifiers.shift,
            )
        });
        let step = if shift { 5.0 } else { 1.0 };
        if turn != 0 {
            let az = self.section_azimuth()?;
            return Some(Action::SetAzimuth(
                (az + turn as f32 * step).rem_euclid(360.0),
            ));
        }
        if slide != 0 {
            let len = (b[0] - a[0]).hypot(b[1] - a[1]);
            if len < 1e-6 {
                return None;
            }
            // Unit normal on the left of the direction of travel (the profile's "into the screen").
            let n = [-(b[1] - a[1]) / len, (b[0] - a[0]) / len];
            let sign = match forward {
                Some(f) if n[0] * f[0] + n[1] * f[1] < 0.0 => -1.0,
                _ => 1.0,
            };
            return Some(Action::MoveSection(sign * slide as f32 * step));
        }
        None
    }

    /// Slide the section sideways by `delta` along its left-hand normal.
    /// The classification line is kept, since the cut has the same shape.
    fn move_section(&mut self, state: &RenderState, delta: f32) {
        let Some((a, b)) = self.section_line else {
            return;
        };
        let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-6);
        let n = [-(b[1] - a[1]) / len * delta, (b[0] - a[0]) / len * delta];
        self.section_line = Some(([a[0] + n[0], a[1] + n[1]], [b[0] + n[0], b[1] + n[1]]));
        self.recut_profile(state, true);
    }

    /// Re-cut the open profile from the current section line and width.
    /// The classification line is cleared, since its distances no longer apply.
    fn refresh_profile(&mut self, state: &RenderState) {
        self.recut_profile(state, false);
    }

    fn recut_profile(&mut self, state: &RenderState, keep_poly: bool) {
        let (Some(cloud), Some((a, b)), Some(p)) =
            (&self.cloud, self.section_line, self.profile.as_mut())
        else {
            return;
        };
        let section = Section {
            a,
            b,
            half_width: self.half_width,
        };
        p.data = section.extract(cloud);
        p.key = (a, b, self.half_width);
        if !keep_poly {
            p.poly.clear();
            p.refs.clear();
            p.ref_open = false;
        }
        let crop = self.crop.as_ref().filter(|c| c.on);
        let v = profile_vertices(cloud, &p.data, &self.classes, self.intensity_range, |i| {
            crop.is_some_and(|c| {
                let q = cloud.positions[i];
                let inside =
                    q[2] >= c.zmin && q[2] <= c.zmax && point_in_polygon([q[0], q[1]], &c.poly);
                inside == c.invert
            })
        });
        with_renderer(state, |r| r.set_profile(&state.device, &v));
        self.status = format!(
            "Profile: {} points, azimuth {:.1}\u{b0}, {:.1} wide",
            p.data.len(),
            self.section_azimuth().unwrap_or(0.0),
            2.0 * self.half_width
        );
    }

    /// Rotate the section about its midpoint so it points along `az_deg`.
    fn set_azimuth(&mut self, state: &RenderState, az_deg: f32) {
        let Some((a, b)) = self.section_line else {
            return;
        };
        let c = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
        let half = 0.5 * (b[0] - a[0]).hypot(b[1] - a[1]);
        let r = az_deg.to_radians();
        let d = [r.sin(), r.cos()];
        self.section_line = Some((
            [c[0] - d[0] * half, c[1] - d[1] * half],
            [c[0] + d[0] * half, c[1] + d[1] * half],
        ));
        let z = 0.5 * (self.line_z[0] + self.line_z[1]);
        self.line_z = [z, z];
        self.refresh_profile(state);
    }

    /// Redraw the points of a class, after its color changes.
    fn recolor_class(&mut self, state: &RenderState, class: u8) {
        let Some(cloud) = &self.cloud else { return };
        let indices: Vec<u32> = (0..cloud.len() as u32)
            .filter(|&i| cloud.classes[i as usize] == class)
            .collect();
        if indices.is_empty() {
            return;
        }
        self.recolor(state, &indices);
        if self.profile.is_some() {
            self.recut_profile(state, true);
        }
    }

    fn recolor(&self, state: &RenderState, indices: &[u32]) {
        let Some(cloud) = &self.cloud else { return };
        if indices.len() <= 20_000 {
            with_renderer(state, |r| {
                for &i in indices {
                    let c = cloud.classes[i as usize];
                    r.recolor(&state.queue, i as usize, self.classes.color(c), c);
                }
            });
        } else {
            // Many points: rewrite whole chunks instead of one point at a time.
            let chunks: std::collections::BTreeSet<usize> = indices
                .iter()
                .map(|&i| i as usize / PointRenderer::CHUNK)
                .collect();
            for c in chunks {
                let lo = c * PointRenderer::CHUNK;
                let hi = (lo + PointRenderer::CHUNK).min(cloud.len());
                let verts: Vec<Vertex> = (lo..hi)
                    .map(|i| {
                        let class = cloud.classes[i];
                        Vertex::new(
                            cloud.positions[i],
                            self.classes.color(class),
                            class,
                            cloud.flags[i],
                            cloud.color(i),
                            gray(cloud, i, self.intensity_range),
                        )
                    })
                    .collect();
                with_renderer(state, |r| r.rewrite_chunk(&state.queue, c, &verts));
            }
        }
        if let Some(p) = &self.profile {
            let v = profile_vertices(cloud, &p.data, &self.classes, self.intensity_range, |i| {
                self.outside_crop(cloud.positions[i])
            });
            with_renderer(state, |r| r.set_profile(&state.device, &v));
        }
    }

    /// Draw points in the file's own colors: wanted, and the file has them.
    /// What the points in `view` are colored by: the mode chosen for it, if the file has it.
    pub(crate) fn color_by(&self, view: View) -> ColorBy {
        let chosen = match view {
            View::Profile => self.profile_color,
            _ if self.color_rgb => ColorBy::Rgb,
            _ if self.color_intensity => ColorBy::Intensity,
            _ => ColorBy::Class,
        };
        match &self.cloud {
            Some(c) if chosen == ColorBy::Rgb && c.has_rgb() => ColorBy::Rgb,
            Some(c) if chosen == ColorBy::Intensity && c.has_intensity() => ColorBy::Intensity,
            _ => ColorBy::Class,
        }
    }

    /// Eye-dome lighting settings for the 3D view, when it is on.
    pub(crate) fn edl_params(&self) -> Option<renderer::EdlParams> {
        let (near, far) = self.camera.near_far();
        self.edl.then_some(renderer::EdlParams {
            strength: self.edl_strength,
            near,
            far,
        })
    }

    fn matching_points(&self) -> Vec<u32> {
        let (Some(cloud), Some(p)) = (&self.cloud, &self.profile) else {
            return Vec::new();
        };
        if p.poly.points().len() < 2 {
            return Vec::new();
        }
        p.data
            .matching(p.poly.points(), self.side, &cloud.classes, &self.from)
            .into_iter()
            .map(|k| p.data.indices[k])
            .filter(|&i| !self.point_hidden(i as usize))
            .collect()
    }

    fn apply(&mut self, state: &RenderState) {
        let global = self.matching_points();
        self.apply_indices(state, &global);
    }

    /// Reclassify `global` to the current target class, with Undo.
    pub(crate) fn apply_indices(&mut self, state: &RenderState, global: &[u32]) {
        if self.is_view_only() {
            self.offer_copy();
            return;
        }
        let Some(cloud) = self.cloud.as_mut() else {
            return;
        };
        let rec = cloud.reclassify(global, self.to);
        if rec.indices.is_empty() {
            self.status = "Nothing to change".into();
            return;
        }
        self.status = format!(
            "Reclassified {} points to {} ({})",
            rec.indices.len(),
            self.to,
            self.classes.name(self.to)
        );
        let indices = rec.indices.clone();
        move_counts(
            &mut self.class_counts,
            rec.old.iter().map(|&c| (c, rec.new)),
            &self.imagery.hidden,
        );
        self.undo.push(rec);
        self.recolor(state, &indices);
    }

    fn save(&mut self) {
        if self.is_view_only() {
            self.offer_copy();
            return;
        }
        // A copy still in a temporary file has nowhere to save to yet.
        if self.online_source.as_ref().is_some_and(|s| s.temp_backed) {
            self.save_as();
            return;
        }
        let Some(cloud) = self.cloud.as_mut() else {
            return;
        };
        self.status = match cloud.save() {
            Ok(0) => "Nothing to save".to_string(),
            Ok(n) => format!(
                "Saved {n} changed points to {}",
                cloud
                    .source_path()
                    .map_or(String::new(), |p| p.display().to_string())
            ),
            Err(e) => format!("Save failed: {e}"),
        };
    }

    fn save_as(&mut self) {
        if self.is_view_only() {
            self.offer_copy();
            return;
        }
        let Some(cloud) = self.cloud.as_mut() else {
            return;
        };
        if cloud.vpc_path().is_some() {
            // Several tiles: copies of all of them, and of the list, go into one folder.
            let Some(folder) = rfd::FileDialog::new()
                .set_title("Save copies of the loaded tiles in an empty folder")
                .pick_folder()
            else {
                return;
            };
            self.status = match cloud.save_copies(&folder) {
                Ok((n, vpc)) => format!(
                    "Saved copies with {n} changed points; now editing {}",
                    vpc.display()
                ),
                Err(e) => format!("Save failed: {e}"),
            };
            return;
        }
        let ext = if cloud.source_is_compressed() {
            "laz"
        } else {
            "las"
        };
        let default_name = cloud
            .source_path()
            .and_then(|p| p.file_stem())
            .map_or("edited".to_string(), |s| {
                format!("{}_edited", s.to_string_lossy())
            });
        let Some(dest) = rfd::FileDialog::new()
            .add_filter("LAS / LAZ point cloud", &["las", "laz"])
            .set_file_name(format!("{default_name}.{ext}"))
            .save_file()
        else {
            return;
        };
        let dest = if dest.extension().is_none() {
            dest.with_extension(ext)
        } else {
            dest
        };
        let saved = cloud.save_as(&dest);
        let ok = saved.is_ok();
        self.status = match saved {
            Ok(n) => format!(
                "Saved copy with {n} changed points to {}; now editing the copy",
                dest.display()
            ),
            Err(e) => format!("Save failed: {e}"),
        };
        if ok {
            self.copy_was_saved_as(&dest);
        }
    }

    fn undo(&mut self, state: &RenderState) {
        let (Some(cloud), Some(rec)) = (self.cloud.as_mut(), self.undo.pop()) else {
            return;
        };
        cloud.undo(&rec);
        move_counts(
            &mut self.class_counts,
            rec.old.iter().map(|&c| (rec.new, c)),
            &self.imagery.hidden,
        );
        self.status = format!("Undid reclassification of {} points", rec.indices.len());
        self.sel_key = None;
        self.recolor(state, &rec.indices);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // An edited copy that was never saved lives in a temporary file; remove it.
        if let Some(s) = &self.online_source
            && s.temp_backed
        {
            let _ = std::fs::remove_file(&s.path);
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        Settings::store(self, storage);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.dev_screenshot(ui.ctx());
        let state = frame.wgpu_render_state().cloned();
        let mut req = Requests::default();

        // Developer hooks: start with RGB color, or eye-dome lighting (value = strength).
        if self.dev_frames == 1 {
            self.color_rgb |= std::env::var("LIDAR_DEMO_RGB").is_ok();
            if let Ok(v) = std::env::var("LIDAR_DEMO_EDL") {
                self.edl = true;
                self.edl_strength = v.parse().unwrap_or(self.edl_strength);
            }
        }

        // Developer hook: open a demo profile across the middle of the tile.
        if self.dev_frames == 30
            && std::env::var("LIDAR_DEMO_PROFILE").is_ok()
            && let Some(c) = &self.cloud
        {
            let m = c.center();
            self.section_line = Some(([m[0] - 600.0, m[1]], [m[0] + 600.0, m[1]]));
            self.line_z = [m[2]; 2];
            self.half_width = 40.0;
            req.action = Some(Action::MakeProfile);
        }

        if self.dev_frames == 30 && std::env::var("LIDAR_DEMO_SHAPE").is_ok() {
            self.set_tool(Tool::Classify);
        }
        // Developer hook: select a rectangle in Plan with the Classify tool and apply it.
        if self.dev_frames == 30
            && std::env::var("LIDAR_DEMO_CLASSIFY").is_ok()
            && let Some(m) = self.cloud.as_ref().map(|c| c.center())
        {
            self.set_tool(Tool::Classify);
            self.cls_draft = vec![
                [m[0] - 400.0, m[1] - 250.0, 0.0],
                [m[0] + 400.0, m[1] - 250.0, 0.0],
                [m[0] + 400.0, m[1] + 250.0, 0.0],
                [m[0] - 400.0, m[1] + 250.0, 0.0],
            ];
            self.finish_selection(View::Plan, egui::Rect::NOTHING);
            self.from = vec![2];
            self.to = 17;
        }
        if self.dev_frames == 20 {
            self.dev_grid();
        }
        // Developer hook: press O (with LIDAR_OBLIQUE_DRY the link is shown, not opened).
        if self.dev_frames == 60 && std::env::var("LIDAR_DEMO_OBLIQUE").is_ok() {
            self.oblique_key = true;
        }
        // Developer hook: export a surface to this file.
        if self.dev_frames == 60
            && let Ok(p) = std::env::var("LIDAR_DEMO_EXPORT")
        {
            self.demo_export(ui.ctx(), p.into());
        }
        // Developer hook: save the workspace as a project at this path.
        if self.dev_frames == 70
            && let Ok(p) = std::env::var("LIDAR_PROJECT_SAVE")
        {
            self.project_path = Some(p.into());
            self.save_project(false);
        }
        // Developer hook: ask to open another tile, as a drop or File > Open would.
        if self.dev_frames == 60
            && let Ok(p) = std::env::var("LIDAR_DEMO_OPEN")
        {
            self.request_open(p);
        }
        if self.dev_frames == 40 && std::env::var("LIDAR_DEMO_CLASSIFY").is_ok() {
            req.action = Some(Action::ApplySelection);
        }

        // Developer hook: crop to a sample four-sided area near the middle of the tile.
        if self.dev_frames == 30
            && std::env::var("LIDAR_DEMO_AREA").is_ok()
            && let Some(m) = self.cloud.as_ref().map(|c| c.center())
        {
            self.crop_draft = vec![
                [m[0] - 500.0, m[1] - 300.0],
                [m[0] + 500.0, m[1] - 300.0],
                [m[0] + 600.0, m[1] + 400.0],
                [m[0] - 400.0, m[1] + 300.0],
            ];
            self.finish_crop();
        }
        if self.dev_frames == 40 && std::env::var("LIDAR_DEMO_AREA").is_ok() {
            self.set_tool(Tool::Area);
            if let Some(c) = &mut self.crop {
                c.invert = std::env::var("LIDAR_AREA_INVERT").is_ok();
                if let Some(d) = std::env::var("LIDAR_AREA_GROW")
                    .ok()
                    .and_then(|v| v.parse::<f32>().ok())
                {
                    c.poly = shapes::offset_polygon(&c.poly, d);
                }
            }
        }

        // Developer hook: identify a sample point and open the Points panel.
        if self.dev_frames == 30
            && std::env::var("LIDAR_DEMO_IDENTIFY").is_ok()
            && let Some(n) = self.cloud.as_ref().map(|c| c.len())
        {
            self.set_tool(Tool::Identify);
            self.identify_at(n / 2);
            self.points_open = true;
            self.imagery.hidden[2] = true;
        }

        if matches!(self.view, View::Scene | View::Plan) {
            self.map_view = self.view;
        }
        // In the split layout the pane under the mouse is the one the keys and rail act on.
        self.follow_pointer(ui.ctx());
        self.handle_shortcuts(ui, &mut req);
        self.top_bar(ui, &mut req);

        // Keep 3D and Plan looking at the same spot when switching between them. Only the
        // centre follows: each keeps its own zoom. The profile is never synced to either.
        if self.view != self.last_view {
            match (self.last_view, self.view) {
                (View::Scene, View::Plan) => {
                    self.plan_cam
                        .sync_center([self.camera.target[0], self.camera.target[1]]);
                }
                (View::Plan, View::Scene) => {
                    self.camera.sync_center(self.plan_cam.center);
                }
                _ => {}
            }
            let from = self.last_view;
            // The pane being left keeps its tool for when the mouse returns to it.
            self.pane_tools[view_slot(from)] = self.tool;
            // Remember the tool in use before the profile opens, to give it back on return.
            if self.view == View::Profile {
                self.tool_before_profile = Some((from, self.tool));
            }
            self.last_view = self.view;
            self.awaiting_width = false;
            self.tool_for_new_view();
            // Coming back from the profile: the same view, with the tool you left (e.g. Section).
            if from == View::Profile
                && let Some((v, t)) = self.tool_before_profile
                && v == self.view
                && chrome::tools_for(self.view).contains(&t)
            {
                self.tool = t;
            }
        }

        self.context_bar(ui, &mut req);
        self.status_bar(ui);
        self.tool_rail(ui);

        let detected_epsg = self
            .chosen_crs()
            .or_else(|| self.cloud.as_ref().and_then(|c| c.crs_epsg));
        self.imagery.window(ui.ctx(), detected_epsg, state.as_ref());
        self.help_window(ui.ctx());
        self.settings_window(ui.ctx(), state.as_ref());
        self.points_window(ui.ctx());
        self.grid_window(ui.ctx());
        self.layers_window(ui.ctx());
        self.identify_window(ui.ctx());
        self.handle_dropped_files(ui.ctx());
        self.confirm_open_window(ui.ctx());
        self.vpc_window(ui.ctx(), state.as_ref());
        self.tile_job_window(ui.ctx(), state.as_ref());
        self.export_window(ui.ctx());
        self.update_checks(ui.ctx());
        self.feedback_window(ui.ctx());
        self.online_window(ui.ctx(), state.as_ref());

        // The central area: one view filling it, or the map view beside the profile.
        egui::CentralPanel::default().show(ui, |ui| {
            let full = ui.available_rect_before_wrap();
            let mut imagery_view: Option<(Extent, [f32; 2])> = None;
            match self.layout {
                Layout::Single => {
                    let view = self.view;
                    let full = if view == View::Profile {
                        self.cut_bar(ui, full, &mut req)
                    } else {
                        full
                    };
                    imagery_view = self.draw_pane(ui, full, view, &mut req);
                    if view != View::Profile {
                        self.map_icons(ui, full);
                    }
                    self.home_icon(ui, full, view);
                }
                Layout::Split => {
                    const HEADER: f32 = 26.0;
                    const GAP: f32 = 6.0;
                    const FOOTER: f32 = 32.0;
                    let footer = egui::Rect::from_min_max(
                        egui::pos2(full.min.x, full.max.y - FOOTER),
                        full.max,
                    );
                    let full = egui::Rect::from_min_max(full.min, footer.right_top());
                    let total = full.width() - GAP;
                    // `split_ratio` is the map's share, whichever side it is on.
                    let share = if self.profile_left {
                        1.0 - self.split_ratio
                    } else {
                        self.split_ratio
                    };
                    let left_w = (total * share).clamp(240.0, (total - 240.0).max(240.0));
                    let left =
                        egui::Rect::from_min_size(full.min, egui::vec2(left_w, full.height()));
                    let right = egui::Rect::from_min_max(
                        egui::pos2(left.max.x + GAP, full.min.y),
                        full.max,
                    );
                    // Draggable divider.
                    let divider = egui::Rect::from_min_max(
                        egui::pos2(left.max.x, full.min.y),
                        egui::pos2(left.max.x + GAP, full.max.y),
                    );
                    let drag = ui.interact(
                        divider,
                        egui::Id::unique("split_divider"),
                        egui::Sense::drag(),
                    );
                    if drag.dragged() {
                        let share = ((left_w + drag.drag_delta().x) / total).clamp(0.2, 0.8);
                        self.split_ratio = if self.profile_left {
                            1.0 - share
                        } else {
                            share
                        };
                    }
                    if drag.hovered() || drag.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                    ui.painter()
                        .rect_filled(divider, 0.0, Color32::from_gray(42));
                    let (map_pane, profile_pane) = if self.profile_left {
                        (right, left)
                    } else {
                        (left, right)
                    };
                    for (pane, view) in [(map_pane, self.map_view), (profile_pane, View::Profile)] {
                        let head =
                            egui::Rect::from_min_size(pane.min, egui::vec2(pane.width(), HEADER));
                        let body =
                            egui::Rect::from_min_max(pane.min + egui::vec2(0.0, HEADER), pane.max);
                        self.pane_header(ui, head, view);
                        let body = if view == View::Profile {
                            self.cut_bar(ui, body, &mut req)
                        } else {
                            body
                        };
                        let drawn = self.draw_pane(ui, body, view, &mut req);
                        if view != View::Profile {
                            self.map_icons(ui, body);
                        }
                        self.home_icon(ui, body, view);
                        if let Some(v) = drawn {
                            imagery_view = Some(v);
                        }
                    }
                    let button =
                        egui::Rect::from_center_size(footer.center(), egui::vec2(130.0, 24.0));
                    if ui
                        .put(button, egui::Button::new("Switch sides"))
                        .on_hover_text("Put the profile on the other side")
                        .clicked()
                    {
                        self.profile_left = !self.profile_left;
                    }
                }
            }
            // O with the mouse outside the panes: the middle of the active view.
            if std::mem::take(&mut self.oblique_key)
                && let Some(spot) = self.oblique_view_center()
            {
                self.open_oblique(spot);
            }
            // Imagery: finish downloads, upload textures, refetch in View mode.
            if let (Some(state), Some(cloud)) = (&state, self.cloud.as_ref()) {
                self.imagery.update(ui.ctx(), state, cloud, imagery_view);
            }
            // Arrow keys adjust the section line in every view.
            let forward = match self.view {
                View::Scene => Some([-self.camera.yaw.sin(), self.camera.yaw.cos()]),
                View::Plan => Some([0.0, 1.0]),
                View::Profile => None,
            };
            if let Some(a) = self.section_key_action(ui, forward) {
                req.action = Some(a);
            }
            if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
                req.action = Some(Action::Undo);
            }
            if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S)) {
                req.save = true;
            }
        });

        if req.save {
            self.save();
        }
        if req.save_as {
            self.save_as();
        }
        if req.open
            && let Some(path) = pick_las()
        {
            self.request_open(path);
        }
        if let (Some(path), Some(state)) = (self.open_now.take(), &state) {
            self.open(state, &path);
        }
        if let Some(state) = &state {
            // The area box changed: the profile hides points outside it.
            let sig = self.crop.as_ref().filter(|c| c.on).map_or(0u64, |c| {
                let mut h = c.poly.len() as u64
                    ^ c.zmin.to_bits() as u64
                    ^ ((c.zmax.to_bits() as u64) << 20);
                for p in &c.poly {
                    h = h.rotate_left(7) ^ p[0].to_bits() as u64 ^ ((p[1].to_bits() as u64) << 13);
                }
                h ^ if c.invert { 0x5555 } else { 0 } | 1
            });
            if sig != self.profile_crop_sig {
                self.profile_crop_sig = sig;
                if self.profile.is_some() {
                    self.refresh_profile(state);
                }
            }
            match req.action.take() {
                Some(Action::MakeProfile) => {
                    // A new cut opens beside the view it was drawn in.
                    self.layout = Layout::Split;
                    self.make_profile(state);
                }
                Some(Action::ShowProfile) => {
                    if !self.profile_is_current() {
                        self.make_profile(state);
                    }
                    if self.profile.is_some() {
                        self.view = View::Profile;
                    }
                }
                Some(Action::SetAzimuth(az)) => self.set_azimuth(state, az),
                Some(Action::MoveSection(d)) => self.move_section(state, d),
                Some(Action::RefreshProfile) => self.refresh_profile(state),
                Some(Action::CloseProfile) => self.close_profile(state),
                Some(Action::ApplySelection) => self.apply_selection(state),
                Some(Action::SectionEdited { keep_poly }) => self.recut_profile(state, keep_poly),
                Some(Action::Apply) => self.apply(state),
                Some(Action::Undo) => self.undo(state),
                None => {}
            }
        }
    }
}

fn pick_las() -> Option<String> {
    rfd::FileDialog::new()
        .add_filter(
            "Point cloud or project (LAS, LAZ, VPC, pointsmith)",
            &["las", "laz", "vpc", "pointsmith"],
        )
        .pick_file()
        .map(|p| p.to_string_lossy().into_owned())
}

/// The per-user folder for this app's own files, e.g. `%APPDATA%\Rusty Pointsmith`
/// on Windows (eframe keeps its settings in a `data` folder inside it).
pub(crate) fn user_folder() -> Option<std::path::PathBuf> {
    let dir = eframe::storage_dir(APP_ID)?;
    Some(if dir.ends_with("data") {
        dir.parent()?.to_path_buf()
    } else {
        dir
    })
}

/// LP360-style defaults, plus overrides from the first `classes.csv` found in
/// the working directory, the per-user folder ([`user_folder`]), or next to the
/// executable (`id,name,r,g,b` per line). Installed copies use the per-user one.
fn load_class_table() -> ClassTable {
    let mut table = ClassTable::default();
    let mut candidates = vec![std::path::PathBuf::from("classes.csv")];
    if let Some(dir) = user_folder() {
        candidates.push(dir.join("classes.csv"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("classes.csv"));
    }
    for path in candidates {
        if table.load_csv(&path).is_ok() {
            break;
        }
    }
    table
}

/// Perpendicular distance in plan from point `q` to the line through `a` and `b`.
fn perp_distance(a: [f32; 2], b: [f32; 2], q: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy).max(1e-6);
    (((q[0] - a[0]) * -dy + (q[1] - a[1]) * dx) / len).abs()
}

/// Nearest profile point to world position `w` (distance along section, elevation)
/// within `radius`, if any.
fn snap_to_points(data: &ProfileData, w: [f32; 2], radius: f32) -> Option<[f32; 2]> {
    let r2 = radius * radius;
    let mut best: Option<(f32, [f32; 2])> = None;
    for k in 0..data.len() {
        let (dx, dz) = (data.s[k] - w[0], data.z[k] - w[1]);
        if dx.abs() > radius || dz.abs() > radius {
            continue;
        }
        let d = dx * dx + dz * dz;
        if d <= r2 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, [data.s[k], data.z[k]]));
        }
    }
    best.map(|(_, p)| p)
}

impl App {
    /// Developer hook: with LIDAR_SCREENSHOT=path set, save a screenshot of the
    /// app's own window after a few seconds and exit.
    fn dev_screenshot(&mut self, ctx: &egui::Context) {
        let Ok(path) = std::env::var("LIDAR_SCREENSHOT") else {
            return;
        };
        ctx.request_repaint();
        self.dev_frames += 1;
        let wait: u32 = std::env::var("LIDAR_SCREENSHOT_FRAMES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(200);
        if self.dev_close_at == Some(self.dev_frames) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.dev_frames == wait {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                egui::ScreenshotCallback::new(move |img| {
                    let [w, h] = img.resolution();
                    let _ = image::save_buffer(
                        &path,
                        img.as_raw(),
                        w as u32,
                        h as u32,
                        image::ColorType::Rgba8,
                    );
                    eprintln!("screenshot saved to {path}");
                    // Closing the window properly (to try what happens on exit) or just stopping.
                    if std::env::var("LIDAR_SCREENSHOT_CLOSE").is_err() {
                        std::process::exit(0);
                    }
                }),
            ));
            if std::env::var("LIDAR_SCREENSHOT_CLOSE").is_ok() {
                self.dev_close_at = Some(self.dev_frames + 30);
            }
        }
    }
}

/// Ring around the identified point.
fn draw_marker(painter: &egui::Painter, pos: egui::Pos2) {
    painter.circle_stroke(pos, 11.0, Stroke::new(3.0, Color32::BLACK));
    painter.circle_stroke(pos, 11.0, Stroke::new(1.5, Color32::from_rgb(255, 235, 80)));
}

/// Index (into the profile) of the point nearest world position `w` within `radius`.
fn nearest_profile_point(data: &ProfileData, w: [f32; 2], radius: f32) -> Option<usize> {
    let r2 = radius * radius;
    let mut best: Option<(f32, usize)> = None;
    for k in 0..data.len() {
        let (dx, dz) = (data.s[k] - w[0], data.z[k] - w[1]);
        if dx.abs() > radius || dz.abs() > radius {
            continue;
        }
        let d = dx * dx + dz * dz;
        if d <= r2 && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, k));
        }
    }
    best.map(|(_, k)| k)
}

/// Even-odd point-in-polygon test.
fn point_in_polygon(p: [f32; 2], poly: &[[f32; 2]]) -> bool {
    let mut inside = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (vi, vj) = (poly[i], poly[j]);
        if (vi[1] > p[1]) != (vj[1] > p[1])
            && p[0] < (vj[0] - vi[0]) * (p[1] - vi[1]) / (vj[1] - vi[1]) + vi[0]
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Said when an edit or save is tried on a file opened from the web for viewing only.
pub(crate) const VIEW_ONLY_NOTE: &str =
    "This web file is open for viewing only. Use Edit a copy to download a copy you can edit.";

/// The app icon, for the window title bar, taskbar and dock.
fn app_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../icons/256x256.png"))
        .ok()?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

/// The main window: maximized with the app icon; `LIDAR_WINDOW=WxH` opens a
/// fixed-size window instead (for testing).
fn dev_viewport() -> egui::ViewportBuilder {
    let base = match app_icon() {
        Some(icon) => egui::ViewportBuilder::default()
            .with_icon(std::sync::Arc::new(icon))
            .with_drag_and_drop(true),
        None => egui::ViewportBuilder::default().with_drag_and_drop(true),
    };
    let size = std::env::var("LIDAR_WINDOW").ok().and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])
    });
    match size {
        Some(s) => base.with_inner_size(s),
        None => base.with_maximized(true),
    }
}

/// Index of a view in per-view arrays: 3D, Plan, Profile.
pub(crate) fn view_slot(view: View) -> usize {
    match view {
        View::Scene => 0,
        View::Plan => 1,
        View::Profile => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::move_counts;

    #[test]
    fn counts_follow_an_edit_and_its_undo() {
        let none = [false; 256];
        let mut counts = vec![(1u8, 10usize), (2, 20)];
        // Three class 1 points and one class 2 point become class 7 (noise).
        let moves = [(1u8, 7u8), (1, 7), (1, 7), (2, 7)];
        move_counts(&mut counts, moves.iter().copied(), &none);
        assert_eq!(counts, vec![(1, 7), (2, 19), (7, 4)]);
        // Undo moves them back; class 7 empties and leaves the list.
        let back = [(7u8, 1u8), (7, 1), (7, 1), (7, 2)];
        move_counts(&mut counts, back.iter().copied(), &none);
        assert_eq!(counts, vec![(1, 10), (2, 20)]);
    }

    #[test]
    fn an_emptied_hidden_class_stays_listed() {
        let mut hidden = [false; 256];
        hidden[1] = true;
        let mut counts = vec![(1u8, 2usize), (2, 5)];
        move_counts(&mut counts, [(1u8, 2u8), (1, 2)].into_iter(), &hidden);
        assert_eq!(counts, vec![(1, 0), (2, 7)]);
    }
}
