//! File > Export surface: pick what to grid, then write it on a background thread.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::{self, RichText};
use pointsmith_core::export::{self, Format, Georef};
use pointsmith_core::surface::{Area, Job, Kind, Options};

use crate::App;

#[derive(Default, Clone, Copy, PartialEq)]
enum Choice {
    #[default]
    BareEarth,
    Highest,
    Classes,
    Height,
}

impl Choice {
    const ALL: [(Choice, &str, &str); 4] = [
        (
            Choice::BareEarth,
            "Bare earth (DEM)",
            "Ground points (class 2), interpolated across gaps",
        ),
        (
            Choice::Highest,
            "Surface model (DSM)",
            "The highest point in each cell: roofs, canopy, wires. Noise (7, 18) is left out",
        ),
        (
            Choice::Classes,
            "Chosen classes",
            "The highest point in each cell among the classes you tick",
        ),
        (
            Choice::Height,
            "Height above ground (HAG)",
            "Surface model minus bare earth",
        ),
    ];

    fn suffix(self) -> &'static str {
        match self {
            Choice::BareEarth => "dem",
            Choice::Highest => "dsm",
            Choice::Classes => "classes",
            Choice::Height => "hag",
        }
    }
}

pub(crate) struct ExportState {
    open: bool,
    choice: Choice,
    classes: [bool; 256],
    /// Classes in the open tile when the window was opened.
    present: Vec<u8>,
    /// Cell size in the file's units; 0 until first opened.
    cell: f64,
    fill: [bool; 4],
    whole_tile: bool,
    format: Format,
    running: Option<Receiver<Result<String, String>>>,
}

impl Default for ExportState {
    fn default() -> Self {
        let mut classes = [false; 256];
        classes[2] = true;
        Self {
            open: false,
            choice: Choice::default(),
            classes,
            present: Vec::new(),
            cell: 0.0,
            // Gaps are filled by default only where the surface is meant to be continuous.
            fill: [true, true, false, true],
            whole_tile: false,
            format: Format::Cog,
            running: None,
        }
    }
}

impl App {
    fn unit_metres(&self) -> Option<f64> {
        self.imagery.projection().map(|p| p.unit_metres())
    }

    pub(crate) fn open_export(&mut self) {
        let Some(cloud) = &self.cloud else { return };
        let mut seen = [false; 256];
        cloud.classes.iter().for_each(|&c| seen[c as usize] = true);
        self.export.present = (0..=255u8).filter(|&c| seen[c as usize]).collect();
        if self.export.cell == 0.0 {
            // 2 ft, or 1 m for metric files.
            self.export.cell = if self.unit_metres().is_some_and(|u| u < 0.9) {
                2.0
            } else {
                1.0
            };
        }
        self.export.open = true;
    }

    /// The options as the window has them.
    fn export_options(&self) -> Options {
        let e = &self.export;
        let area = self.crop.as_ref().filter(|_| !e.whole_tile).map(|c| Area {
            poly: c.poly.clone(),
            zmin: c.zmin,
            zmax: c.zmax,
            invert: c.invert,
        });
        let kind = match e.choice {
            Choice::BareEarth => Kind::BareEarth,
            Choice::Highest => Kind::HighestPoints,
            Choice::Classes => Kind::Classes(Box::new(e.classes)),
            Choice::Height => Kind::HeightAboveGround,
        };
        Options {
            kind,
            cell: e.cell,
            fill_gaps: e.fill[e.choice as usize],
            area,
        }
    }

    /// Gather the points now and grid and write them in the background.
    fn start_export(&mut self, ctx: &egui::Context, path: PathBuf) {
        let Some(cloud) = &self.cloud else { return };
        // Height above ground isn't an elevation, so it gets no height system.
        let vertical_epsg = (self.export.choice != Choice::Height)
            .then(|| {
                cloud
                    .crs_wkt
                    .as_deref()
                    .and_then(pointsmith_core::crs::vertical_epsg_from_wkt)
            })
            .flatten();
        // A system chosen in Settings replaces the file's.
        let chosen = self.chosen_crs();
        let georef = Georef {
            vertical_epsg,
            epsg: chosen.or(cloud.crs_epsg),
            wkt: cloud.crs_wkt.clone().filter(|_| chosen.is_none()),
            unit_metres: self.unit_metres().unwrap_or(1.0),
        };
        let format = self.export.format;
        let job = Job::new(cloud, self.export_options());
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = job.build().map_err(|e| e.to_string()).and_then(|s| {
                export::write(&path, &s, format, &georef).map_err(|e| e.to_string())?;
                let note = if georef.epsg.is_none() && georef.wkt.is_none() {
                    " (the tile has no coordinate system, so none was written)"
                } else {
                    ""
                };
                Ok(format!(
                    "Exported a {} x {} surface to {}{note}",
                    s.cols,
                    s.rows,
                    path.display()
                ))
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.export.running = Some(rx);
        self.status = "Exporting the surface...".into();
    }

    /// Ask where to save, then export.
    fn choose_export_file(&mut self, ctx: &egui::Context) {
        let format = self.export.format;
        let source = self.cloud.as_ref().and_then(|c| c.source_path());
        let stem = source
            .and_then(|p| p.file_stem())
            .map_or("surface".into(), |s| s.to_string_lossy().into_owned());
        let mut dialog = rfd::FileDialog::new()
            .set_title("Export surface")
            .add_filter(format.label(), &[format.extension()])
            .set_file_name(format!(
                "{stem}_{}.{}",
                self.export.choice.suffix(),
                format.extension()
            ));
        if let Some(dir) = source.and_then(|p| p.parent()) {
            dialog = dialog.set_directory(dir);
        }
        if let Some(mut path) = dialog.save_file() {
            if path.extension().is_none() {
                path.set_extension(format.extension());
            }
            self.start_export(ctx, path);
        }
    }

    /// Developer hook: export to `path` (format from its extension) without dialogs.
    pub(crate) fn demo_export(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.open_export();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        self.export.format = Format::ALL
            .into_iter()
            .find(|f| f.extension() == ext)
            .unwrap_or(Format::Cog);
        self.export.choice = match std::env::var("LIDAR_DEMO_SURFACE").as_deref() {
            Ok("dsm") => Choice::Highest,
            Ok("hag") => Choice::Height,
            _ => Choice::BareEarth,
        };
        self.start_export(ctx, path);
    }

    pub(crate) fn export_window(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.export.running {
            let result = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("the export stopped unexpectedly".to_string()))
                }
            };
            if let Some(result) = result {
                self.export.running = None;
                self.status = result.unwrap_or_else(|e| format!("Export failed: {e}"));
            }
        }
        if !self.export.open || self.cloud.is_none() {
            return;
        }
        let unit = match self.unit_metres() {
            Some(u) if u < 0.9 => "ft",
            Some(_) => "m",
            None => "units",
        };
        let has_area = self.crop.is_some();
        let present: Vec<(u8, String)> = self
            .export
            .present
            .iter()
            .map(|&c| (c, self.classes.label(c)))
            .collect();
        let running = self.export.running.is_some();
        let mut open = true;
        let mut go = false;
        egui::Window::new("Export surface").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            let e = &mut self.export;
            for (choice, name, hint) in Choice::ALL {
                ui.radio_value(&mut e.choice, choice, name).on_hover_text(hint);
            }
            if e.choice == Choice::Classes {
                ui.indent("export_classes", |ui| {
                    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        for (c, label) in &present {
                            ui.checkbox(&mut e.classes[*c as usize], label);
                        }
                    });
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Cell size");
                ui.add(egui::DragValue::new(&mut e.cell).speed(0.05).range(0.1..=1000.0).suffix(format!(" {unit}")));
            });
            ui.checkbox(&mut e.fill[e.choice as usize], "Fill gaps")
                .on_hover_text("Interpolate cells that have no points, within the points' outer edge");
            if has_area {
                ui.radio_value(&mut e.whole_tile, false, "Inside the area box");
                ui.radio_value(&mut e.whole_tile, true, "Whole tile");
            } else {
                ui.weak("Whole tile (draw an area box, A, to export only part)");
            }
            ui.separator();
            egui::ComboBox::from_label("Format").selected_text(e.format.label()).show_ui(ui, |ui| {
                for f in Format::ALL {
                    ui.selectable_value(&mut e.format, f, f.label());
                }
            });
            if e.format.is_mesh() {
                ui.label(RichText::new("A mesh of a whole tile is very large; use a bigger cell size or an area box.").weak());
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = !running && (e.choice != Choice::Classes || present.iter().any(|(c, _)| e.classes[*c as usize]));
                go = ui.add_enabled(ready, egui::Button::new("Export...")).clicked();
                if running {
                    ui.spinner();
                    ui.weak("Exporting...");
                }
            });
        });
        self.export.open = open;
        if go {
            self.choose_export_file(ctx);
        }
    }
}
