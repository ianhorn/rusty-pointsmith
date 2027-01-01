//! Settings remembered between sessions (stored by eframe in the user's app-data folder).

use pointsmith_imagery::Format;
use serde::{Deserialize, Serialize};

use crate::camera::InputMode;
use crate::imagery_ui::{ClipMode, ImageryState, SourceKind};
use crate::keys::Keymap;
use crate::{App, BACKGROUND, Layout, WidthMode};

const KEY: &str = "settings_v1";

/// A class name and color changed or added in the Settings window.
#[derive(Clone, Serialize, Deserialize)]
pub struct ClassEdit {
    pub name: String,
    pub color: [u8; 3],
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct ImagerySettings {
    open: bool,
    wms: bool,
    xyz: bool,
    tiff: bool,
    max_zoom: u8,
    cache_cog: bool,
    url: String,
    layers: String,
    png: bool,
    epsg: u32,
    /// 0 = tile, 1 = plan view, 2 = area.
    clip: u8,
    max_px: u32,
    show_plan: bool,
    on_top: bool,
    show_points: bool,
    show_3d: bool,
    draped: bool,
    opacity: f32,
    brightness: f32,
    cache_dir: Option<String>,
}

impl Default for ImagerySettings {
    fn default() -> Self {
        Self {
            open: false,
            wms: false,
            xyz: false,
            tiff: false,
            max_zoom: 19,
            cache_cog: true,
            url: String::new(),
            layers: String::new(),
            png: false,
            epsg: 3089,
            clip: 0,
            max_px: 4096,
            show_plan: true,
            on_top: true,
            show_points: true,
            show_3d: true,
            draped: true,
            opacity: 0.6,
            brightness: 1.0,
            cache_dir: None,
        }
    }
}

impl ImagerySettings {
    /// The imagery choices, as saved.
    pub(crate) fn capture(i: &ImageryState) -> Self {
        Self {
            open: i.open,
            wms: i.kind == SourceKind::Wms,
            xyz: i.kind == SourceKind::Xyz,
            tiff: i.kind == SourceKind::GeoTiff,
            max_zoom: i.max_zoom,
            cache_cog: i.cache_cog,
            url: i.url.clone(),
            layers: i.layers.clone(),
            png: i.format == Format::Png,
            epsg: i.epsg,
            clip: match i.clip {
                ClipMode::Tile => 0,
                ClipMode::View => 1,
                ClipMode::Area => 2,
            },
            max_px: i.max_px,
            show_plan: i.show_plan,
            on_top: i.on_top,
            show_points: i.show_points,
            show_3d: i.show_3d,
            draped: i.draped,
            opacity: i.opacity,
            brightness: i.brightness,
            // Only remember a folder the user chose; the default follows the project folder.
            cache_dir: (i.cache_dir != ImageryState::default_cache_dir())
                .then(|| i.cache_dir.to_string_lossy().into_owned()),
        }
    }

    /// Put the choices back.
    pub(crate) fn apply(&self, app: &mut App) {
        let s = self;
        let i = &mut app.imagery;
        i.open = s.open;
        i.kind = if s.tiff {
            SourceKind::GeoTiff
        } else if s.xyz {
            SourceKind::Xyz
        } else if s.wms {
            SourceKind::Wms
        } else {
            SourceKind::ArcGis
        };
        i.max_zoom = s.max_zoom.clamp(1, 22);
        i.cache_cog = s.cache_cog;
        i.url = s.url.clone();
        i.layers = s.layers.clone();
        i.format = if s.png { Format::Png } else { Format::Jpeg };
        i.epsg = s.epsg;
        i.clip = match s.clip {
            1 => ClipMode::View,
            2 => ClipMode::Area,
            _ => ClipMode::Tile,
        };
        i.max_px = s.max_px.clamp(256, 8192);
        i.show_plan = s.show_plan;
        i.on_top = s.on_top;
        i.show_points = true; // never start with the points hidden
        i.show_3d = s.show_3d;
        i.draped = s.draped;
        i.opacity = s.opacity.clamp(0.05, 1.0);
        i.brightness = s.brightness.clamp(0.2, 1.5);
        if let Some(dir) = &s.cache_dir {
            // Older versions saved the old temp-folder default; that counts as "not chosen".
            let legacy = std::env::temp_dir().join("lidar-editor-imagery");
            if std::path::Path::new(dir) != legacy {
                i.cache_dir = dir.into();
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    touchpad: bool,
    point_size: f32,
    width_click: bool,
    half_width: f32,
    ref_snap: bool,
    to_class: u8,
    split: bool,
    split_ratio: f32,
    profile_left: bool,
    oblique_url: String,
    /// Set once the link is the user's own choice, so it is never replaced again.
    oblique_url_chosen: bool,
    check_updates: bool,
    color_rgb: bool,
    color_intensity: bool,
    edl: bool,
    edl_strength: f32,
    tile_outlines: bool,
    grid_show: bool,
    grid_size: f64,
    grid_style: crate::grid::Style,
    background: [u8; 3],
    /// Shortcuts that differ from the defaults.
    keys: Vec<(String, String)>,
    classes: Vec<(u8, ClassEdit)>,
    /// Coordinate system for files that have none.
    default_epsg: Option<u32>,
    imagery: ImagerySettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            touchpad: true,
            point_size: 3.0,
            width_click: true,
            half_width: 5.0,
            ref_snap: true,
            to_class: 6,
            split: false,
            split_ratio: 0.5,
            profile_left: false,
            oblique_url: crate::oblique::DEFAULT_URL.to_string(),
            oblique_url_chosen: false,
            check_updates: true,
            color_rgb: false,
            color_intensity: false,
            edl: false,
            edl_strength: 0.5,
            tile_outlines: false,
            grid_show: false,
            grid_size: crate::grid::DEFAULT_SIZE,
            grid_style: Default::default(),
            background: [BACKGROUND.r(), BACKGROUND.g(), BACKGROUND.b()],
            keys: Vec::new(),
            classes: Vec::new(),
            default_epsg: None,
            imagery: ImagerySettings::default(),
        }
    }
}

impl Settings {
    /// Load from eframe's storage; defaults if nothing was saved or it cannot be read.
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        storage
            .and_then(|s| s.get_string(KEY))
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn store(app: &App, storage: &mut dyn eframe::Storage) {
        if let Ok(json) = serde_json::to_string(&Self::capture(app)) {
            storage.set_string(KEY, json);
        }
    }

    fn capture(app: &App) -> Self {
        let i = &app.imagery;
        Self {
            touchpad: app.input == InputMode::Touchpad,
            point_size: app.point_size,
            width_click: app.width_mode == WidthMode::Click,
            half_width: app.half_width,
            ref_snap: app.ref_snap,
            to_class: app.to,
            split: app.layout == Layout::Split,
            split_ratio: app.split_ratio,
            profile_left: app.profile_left,
            oblique_url: app.oblique_url.clone(),
            oblique_url_chosen: true,
            check_updates: app.check_updates,
            color_rgb: app.color_rgb,
            color_intensity: app.color_intensity,
            edl: app.edl,
            edl_strength: app.edl_strength,
            tile_outlines: app.tile_outlines,
            grid_show: app.grid.show,
            grid_size: app.grid.size,
            grid_style: app.grid.style.clone(),
            background: app.background,
            keys: app.keymap.to_saved(),
            classes: app
                .class_edits
                .iter()
                .map(|(&class, edit)| (class, edit.clone()))
                .collect(),
            default_epsg: app.default_epsg,
            imagery: ImagerySettings::capture(i),
        }
    }

    pub fn apply(&self, app: &mut App) {
        app.input = if self.touchpad {
            InputMode::Touchpad
        } else {
            InputMode::Mouse
        };
        app.point_size = self.point_size.clamp(1.0, 12.0);
        app.width_mode = if self.width_click {
            WidthMode::Click
        } else {
            WidthMode::Fixed
        };
        app.half_width = self.half_width.clamp(0.1, 500.0);
        app.ref_snap = self.ref_snap;
        app.to = self.to_class;
        app.layout = if self.split {
            Layout::Split
        } else {
            Layout::Single
        };
        app.split_ratio = self.split_ratio.clamp(0.2, 0.8);
        app.profile_left = self.profile_left;
        app.check_updates = self.check_updates;
        app.color_rgb = self.color_rgb;
        app.color_intensity = self.color_intensity && !self.color_rgb;
        app.edl = self.edl;
        app.edl_strength = self.edl_strength.clamp(0.05, 2.0);
        app.tile_outlines = self.tile_outlines;
        app.grid = crate::grid::Grid::new(self.grid_show, self.grid_size, self.grid_style.clone());
        app.background = self.background;
        app.keymap = Keymap::from_saved(&self.keys);
        app.class_edits = self.classes.iter().cloned().collect();
        app.rebuild_classes();
        app.default_epsg = self.default_epsg;
        // An empty link, or one an earlier version filled in, becomes the current default.
        let url = self.oblique_url.trim();
        let filled_in = !self.oblique_url_chosen && crate::oblique::OLD_DEFAULT_URLS.contains(&url);
        app.oblique_url = if url.is_empty() || filled_in {
            crate::oblique::DEFAULT_URL.to_string()
        } else {
            url.to_string()
        };
        self.imagery.apply(app);
    }
}
