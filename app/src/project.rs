//! Projects: the workspace saved in a `.pointsmith` file, to come back to later.
//!
//! A project remembers which file (or which tiles of a `.vpc`) was open, the layout and
//! cameras, the display settings, the look of the grid and the imagery. It does not hold
//! the points or any edit: edits are saved into the LAS/LAZ files, and the marks of the grid
//! stay in the note beside each file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::grid;
use crate::settings::ImagerySettings;
use crate::{App, Layout, Tool, View};

pub const EXT: &str = "pointsmith";
const VERSION: u32 = 1;

/// Whether `path` is a project file.
pub fn is_project(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

/// The 3D camera, in absolute coordinates so it survives a different set of tiles.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Cam3d {
    target: [f64; 3],
    distance: f32,
    yaw: f32,
    pitch: f32,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct CamPlan {
    center: [f64; 2],
    half_h: f32,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    version: u32,
    /// The file or `.vpc`, relative to the project when it is near, else as it was.
    file: String,
    file_abs: String,
    /// Names of the tiles that were loaded, for a `.vpc`.
    pub tiles: Vec<String>,
    split: bool,
    split_ratio: f32,
    profile_left: bool,
    /// "3d" or "plan".
    view: String,
    tool: String,
    cam3d: Option<Cam3d>,
    cam_plan: Option<CamPlan>,
    point_size: f32,
    color_rgb: bool,
    color_intensity: bool,
    edl: bool,
    tile_outlines: bool,
    hidden: Vec<u8>,
    exclude_flags: u8,
    from: Vec<u8>,
    to: u8,
    grid_show: bool,
    grid_size: f64,
    grid_style: grid::Style,
    imagery: ImagerySettings,
}

/// A project read from disk, waiting for its file to finish loading.
pub struct Opened {
    /// The file or `.vpc` it opens.
    pub source: PathBuf,
    pub project: Project,
}

fn tool_id(tool: Tool) -> &'static str {
    match tool {
        Tool::Navigate => "navigate",
        Tool::Identify => "identify",
        Tool::Area => "area",
        Tool::Section => "section",
        Tool::Classify => "classify",
        Tool::Measure => "measure",
    }
}

fn tool_from_id(id: &str) -> Tool {
    [
        Tool::Navigate,
        Tool::Identify,
        Tool::Area,
        Tool::Section,
        Tool::Classify,
        Tool::Measure,
    ]
    .into_iter()
    .find(|t| tool_id(*t) == id)
    .unwrap_or(Tool::Navigate)
}

/// `to` written relative to the folder `from`, or `None` when they share no root (for
/// example, different drives).
fn relative(from: &Path, to: &Path) -> Option<PathBuf> {
    let a: Vec<_> = from.components().collect();
    let b: Vec<_> = to.components().collect();
    let shared = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if shared == 0 {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in shared..a.len() {
        out.push("..");
    }
    for c in &b[shared..] {
        out.push(c.as_os_str());
    }
    Some(out)
}

/// Whether two paths are the same file.
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

impl Project {
    /// The workspace as it is now, for a project saved in the folder `dir`.
    fn capture(app: &App, dir: &Path) -> Option<Self> {
        let cloud = app.cloud.as_ref()?;
        let source = cloud.source_path()?;
        let abs = std::path::absolute(source).unwrap_or_else(|_| source.to_path_buf());
        let file = relative(dir, &abs)
            .unwrap_or_else(|| abs.clone())
            .to_string_lossy()
            .replace('\\', "/");
        let tiles = cloud
            .vpc_path()
            .and_then(|p| pointsmith_core::vpc::read(p).ok())
            .map(|all| {
                all.iter()
                    .enumerate()
                    .filter(|(i, _)| cloud.loaded_tile(*i).is_some())
                    .map(|(_, t)| t.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let o = cloud.origin;
        let c = &app.camera;
        let p = &app.plan_cam;
        let hidden = (0..=255u8)
            .filter(|&k| app.imagery.hidden[k as usize])
            .collect();
        Some(Self {
            version: VERSION,
            file,
            file_abs: abs.to_string_lossy().into_owned(),
            tiles,
            split: app.layout == Layout::Split,
            split_ratio: app.split_ratio,
            profile_left: app.profile_left,
            view: if app.view == View::Scene {
                "3d"
            } else {
                "plan"
            }
            .into(),
            tool: tool_id(app.tool).into(),
            cam3d: c.is_placed().then_some(Cam3d {
                target: std::array::from_fn(|i| o[i] + f64::from(c.target[i])),
                distance: c.distance,
                yaw: c.yaw,
                pitch: c.pitch,
            }),
            cam_plan: p.is_placed().then_some(CamPlan {
                center: [o[0] + f64::from(p.center[0]), o[1] + f64::from(p.center[1])],
                half_h: p.half_h,
            }),
            point_size: app.point_size,
            color_rgb: app.color_rgb,
            color_intensity: app.color_intensity,
            edl: app.edl,
            tile_outlines: app.tile_outlines,
            hidden,
            exclude_flags: app.exclude_flags,
            from: app.from.clone(),
            to: app.to,
            grid_show: app.grid.show,
            grid_size: app.grid.size,
            grid_style: app.grid.style.clone(),
            imagery: ImagerySettings::capture(&app.imagery),
        })
    }

    /// Where the file of the project is now: beside the project as it was, else where it was.
    fn resolve(&self, dir: &Path) -> Option<PathBuf> {
        let near = dir.join(&self.file);
        if near.exists() {
            return Some(near);
        }
        let abs = PathBuf::from(&self.file_abs);
        abs.exists().then_some(abs)
    }

    /// Put the workspace back, once the file is on screen.
    fn apply(self, app: &mut App) {
        let Some(cloud) = &app.cloud else { return };
        let (o, has_rgb, has_intensity) = (cloud.origin, cloud.has_rgb(), cloud.has_intensity());
        app.layout = if self.split {
            Layout::Split
        } else {
            Layout::Single
        };
        if self.split_ratio > 0.0 {
            app.split_ratio = self.split_ratio.clamp(0.2, 0.8);
        }
        app.profile_left = self.profile_left;
        if self.point_size > 0.0 {
            app.point_size = self.point_size.clamp(1.0, 12.0);
        }
        app.color_rgb = self.color_rgb && has_rgb;
        app.color_intensity = self.color_intensity && has_intensity && !app.color_rgb;
        app.edl = self.edl;
        app.tile_outlines = self.tile_outlines;
        app.imagery.hidden = [false; 256];
        for &k in &self.hidden {
            app.imagery.hidden[k as usize] = true;
        }
        app.exclude_flags = self.exclude_flags;
        app.from = self.from;
        app.to = self.to;
        // Marks saved beside the file keep the size and shape they were made in.
        let marked = app.grid.has_marks();
        let shape = app.grid.style.shape;
        app.grid.show = self.grid_show;
        app.grid.style = self.grid_style;
        if marked {
            app.grid.style.shape = shape;
        } else if self.grid_size >= 1.0 {
            app.grid.size = self.grid_size;
        }
        self.imagery.apply(app);
        app.view = if self.view == "plan" {
            View::Plan
        } else {
            View::Scene
        };
        app.last_view = app.view;
        app.set_tool(tool_from_id(&self.tool));
        if let Some(c) = &self.cam3d {
            let target = std::array::from_fn(|i| (c.target[i] - o[i]) as f32);
            app.camera.restore(target, c.distance, c.yaw, c.pitch);
        }
        if let Some(c) = &self.cam_plan {
            let centre = [(c.center[0] - o[0]) as f32, (c.center[1] - o[1]) as f32];
            app.plan_cam.restore(centre, c.half_h);
        }
    }
}

impl App {
    /// Open the project at `path`: its file, then the rest of the workspace.
    pub(crate) fn open_project(&mut self, path: &str) {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                self.status = format!("Failed to open {path}: {e}");
                return;
            }
        };
        let Ok(project) = serde_json::from_str::<Project>(&text) else {
            self.status = format!("{path} is not a Rusty Pointsmith project");
            return;
        };
        let dir = Path::new(path).parent().unwrap_or(Path::new("."));
        let Some(source) = project.resolve(dir) else {
            self.status = format!(
                "The project's file was not found: {} (moved or deleted?)",
                project.file
            );
            return;
        };
        self.project_path = Some(PathBuf::from(path));
        // Whatever needed confirming, the open project file has been.
        self.open_now = Some(source.to_string_lossy().into_owned());
        self.pending_project = Some(Opened { source, project });
    }

    /// Finish opening a project, when the file it was waiting for is on screen.
    pub(crate) fn finish_project(&mut self) {
        if let Some(opened) = self.pending_project.take()
            && self
                .cloud
                .as_ref()
                .and_then(|c| c.source_path())
                .is_some_and(|s| same_file(s, &opened.source))
        {
            let name = self
                .project_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            opened.project.apply(self);
            self.status = format!("Opened project {name}");
        }
    }

    /// Save the workspace as a project: to the project already open, unless `ask`.
    pub(crate) fn save_project(&mut self, ask: bool) {
        if self
            .online_source
            .as_ref()
            .is_some_and(|s| s.view_only || s.temp_backed)
        {
            self.status = "A web file open for viewing, or a copy in memory, cannot be in a \
                           project. Save a clip or the copy to a file first."
                .into();
            return;
        }
        let Some(source) = self
            .cloud
            .as_ref()
            .and_then(|c| c.source_path())
            .map(Path::to_path_buf)
        else {
            self.status = "Open a file first".into();
            return;
        };
        let path = match (&self.project_path, ask) {
            (Some(p), false) => p.clone(),
            _ => {
                let stem = source.file_stem().unwrap_or_default().to_string_lossy();
                let mut dialog = rfd::FileDialog::new()
                    .add_filter("Rusty Pointsmith project", &[EXT])
                    .set_file_name(format!("{stem}.{EXT}"));
                if let Some(dir) = self
                    .project_path
                    .as_deref()
                    .and_then(Path::parent)
                    .or(source.parent())
                {
                    dialog = dialog.set_directory(dir);
                }
                let Some(mut p) = dialog.save_file() else {
                    return;
                };
                if !is_project(&p) {
                    p.set_extension(EXT);
                }
                p
            }
        };
        let dir = path.parent().unwrap_or(Path::new("."));
        let Some(project) = Project::capture(self, dir) else {
            return;
        };
        let result = serde_json::to_string_pretty(&project)
            .map_err(|e| e.to_string())
            .and_then(|json| std::fs::write(&path, json).map_err(|e| e.to_string()));
        match result {
            Ok(()) => {
                let unsaved = self.cloud.as_ref().map_or(0, |c| c.unsaved_count());
                self.status = format!("Saved project {}", path.display());
                if unsaved > 0 {
                    self.status.push_str(&format!(
                        ". The {unsaved} unsaved edit(s) are not in it: save them with Ctrl+S"
                    ));
                }
                self.project_path = Some(path);
            }
            Err(e) => self.status = format!("Failed to save the project: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_near_the_project_is_written_relative() {
        let rel = relative(
            Path::new("/data/jobs/a"),
            Path::new("/data/jobs/a/tiles/x.las"),
        );
        assert_eq!(rel, Some(PathBuf::from("tiles/x.las")));
        let up = relative(Path::new("/data/jobs/a"), Path::new("/data/raw/x.las"));
        assert_eq!(up, Some(PathBuf::from("../../raw/x.las")));
    }

    #[test]
    fn project_files_are_recognised() {
        assert!(is_project(Path::new("a/b.pointsmith")));
        assert!(is_project(Path::new("b.POINTSMITH")));
        assert!(!is_project(Path::new("b.las")));
    }

    #[test]
    fn every_tool_round_trips() {
        for t in [
            Tool::Navigate,
            Tool::Identify,
            Tool::Area,
            Tool::Section,
            Tool::Classify,
            Tool::Measure,
        ] {
            assert!(tool_from_id(tool_id(t)) == t);
        }
        assert!(tool_from_id("nonsense") == Tool::Navigate);
    }

    #[test]
    fn a_project_from_a_newer_version_still_reads() {
        // Unknown fields are ignored and missing ones take their defaults.
        let p: Project =
            serde_json::from_str(r#"{"version":9,"file":"a.las","future_thing":true}"#).unwrap();
        assert_eq!(p.file, "a.las");
        assert!(p.tiles.is_empty());
    }
}
