//! The Settings window: point classes, coordinate system, background and shortcuts.

use eframe::egui::{self, Color32, RichText};
use eframe::egui_wgpu::RenderState;
use pointsmith_imagery::Projection;

use crate::keys::{Command, Keymap};
use crate::settings::ClassEdit;
use crate::{App, BACKGROUND};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum Tab {
    #[default]
    Classes,
    Coordinates,
    Display,
    Keyboard,
}

/// What the window itself remembers while the app runs.
pub struct Dialog {
    pub open: bool,
    pub tab: Tab,
    /// The command waiting for its new key.
    pub capturing: Option<Command>,
    note: String,
    file_code: String,
    default_code: String,
    new_class: u8,
    new_name: String,
    new_color: [u8; 3],
}

impl Default for Dialog {
    fn default() -> Self {
        Self {
            open: false,
            tab: Tab::default(),
            capturing: None,
            note: String::new(),
            file_code: String::new(),
            default_code: String::new(),
            new_class: 64,
            new_name: String::new(),
            new_color: [240, 160, 40],
        }
    }
}

const SUPPORTED_CODES: &str = "Supported: 3088, 3089 and 6473 (Kentucky Single Zone), \
     32601-32660 and 32701-32760 (WGS 84 UTM), 26901-26923 (NAD83 UTM).";

/// A code the app can convert to and from latitude and longitude.
fn parse_code(text: &str) -> Option<u32> {
    let code = text.trim().parse().ok()?;
    Projection::from_epsg(code).map(|_| code)
}

impl App {
    /// The class table: the defaults and `classes.csv`, then the changes made here.
    pub(crate) fn rebuild_classes(&mut self) {
        self.classes = self.base_classes.clone();
        for (&class, edit) in &self.class_edits {
            let name = edit.name.trim();
            let name = if name.is_empty() {
                self.base_classes.name(class)
            } else {
                name
            };
            self.classes.set(class, name, edit.color);
        }
    }

    /// The code that replaces what the open file says, if any.
    pub(crate) fn chosen_crs(&self) -> Option<u32> {
        let cloud = self.cloud.as_ref()?;
        let file_has_none = cloud.crs_epsg.is_none() && cloud.crs_wkt.is_none();
        self.crs_override
            .or(self.default_epsg.filter(|_| file_has_none))
    }

    /// Hand the coordinate system in use to the imagery, readout and oblique viewer.
    pub(crate) fn apply_crs(&mut self) {
        let code = self.chosen_crs();
        if let Some(cloud) = &self.cloud {
            self.imagery.set_crs(cloud, code);
        }
    }

    pub(crate) fn settings_window(&mut self, ctx: &egui::Context, state: Option<&RenderState>) {
        if !self.dialog.open {
            self.dialog.capturing = None;
            return;
        }
        let mut open = true;
        let max_h = (ctx.content_rect().height() - 180.0).max(240.0);
        egui::Window::new("Settings")
            .open(&mut open)
            .resizable(true)
            .default_width(520.0)
            .default_height(max_h.min(620.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for (tab, name) in [
                        (Tab::Classes, "Point classes"),
                        (Tab::Coordinates, "Coordinate system"),
                        (Tab::Display, "Display"),
                        (Tab::Keyboard, "Keyboard"),
                    ] {
                        if ui
                            .selectable_value(&mut self.dialog.tab, tab, name)
                            .clicked()
                        {
                            self.dialog.note.clear();
                            self.dialog.capturing = None;
                        }
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(max_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match self.dialog.tab {
                        Tab::Classes => self.classes_tab(ui, state),
                        Tab::Coordinates => self.coordinates_tab(ui),
                        Tab::Display => self.display_tab(ui),
                        Tab::Keyboard => self.keyboard_tab(ui),
                    });
                if !self.dialog.note.is_empty() {
                    ui.separator();
                    ui.colored_label(Color32::from_rgb(255, 200, 90), &self.dialog.note);
                }
            });
        self.dialog.open = open;
    }

    fn classes_tab(&mut self, ui: &mut egui::Ui, state: Option<&RenderState>) {
        let present = self.class_counts.iter().map(|&(c, _)| c);
        let extra: Vec<u8> = present.chain(self.class_edits.keys().copied()).collect();
        let mut changed = false;
        let mut recolor = None;

        ui.weak(
            "Changes are saved for you; classes.csv is left as it is. Classes above 31 can \
             only be saved in LAS 1.4 files with point format 6 or higher.",
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("New class");
            ui.add(egui::DragValue::new(&mut self.dialog.new_class));
            ui.color_edit_button_srgb(&mut self.dialog.new_color);
            ui.add(
                egui::TextEdit::singleline(&mut self.dialog.new_name)
                    .hint_text("Name, e.g. Trains")
                    .desired_width(180.0),
            );
            let name = self.dialog.new_name.trim();
            let class = self.dialog.new_class;
            if ui
                .add_enabled(!name.is_empty(), egui::Button::new("Add"))
                .clicked()
            {
                if self.classes.menu_classes([]).contains(&class) {
                    self.dialog.note = format!(
                        "Class {class} is already {}; change it in the list below.",
                        self.classes.name(class)
                    );
                    return;
                }
                self.dialog.note.clear();
                let edit = ClassEdit {
                    name: name.to_string(),
                    color: self.dialog.new_color,
                };
                self.class_edits.insert(class, edit);
                self.dialog.new_name.clear();
                changed = true;
                recolor = Some(class);
            }
        });
        ui.separator();

        egui::Grid::new("classes")
            .num_columns(4)
            .striped(true)
            .show(ui, |ui| {
                for class in self.classes.menu_classes(extra) {
                    ui.monospace(format!("{class:>3}"));
                    let mut edit = self.class_edits.get(&class).cloned().unwrap_or(ClassEdit {
                        name: self.classes.name(class).to_string(),
                        color: self.classes.color(class),
                    });
                    let color = ui.color_edit_button_srgb(&mut edit.color).changed();
                    let name = ui
                        // A grid column would otherwise squeeze the box to a few letters.
                        .add_sized([240.0, 20.0], egui::TextEdit::singleline(&mut edit.name))
                        .changed();
                    if color || name {
                        self.class_edits.insert(class, edit);
                        changed = true;
                        recolor = recolor.or(color.then_some(class));
                    }
                    if self.class_edits.contains_key(&class) {
                        if ui.small_button("Reset").clicked() {
                            self.class_edits.remove(&class);
                            changed = true;
                            recolor = Some(class);
                        }
                    } else {
                        ui.label("");
                    }
                    ui.end_row();
                }
            });

        if changed {
            self.rebuild_classes();
        }
        if let (Some(class), Some(state)) = (recolor, state) {
            self.recolor_class(state, class);
        }
    }

    fn coordinates_tab(&mut self, ui: &mut egui::Ui) {
        ui.weak(
            "Tells the app where the points are, for imagery, latitude and longitude, the \
             oblique viewer and exports. The points are not reprojected and the file's own \
             coordinate system is not rewritten.",
        );
        ui.add_space(6.0);
        if let Some(cloud) = &self.cloud {
            let file = match (cloud.crs_epsg, &cloud.crs_wkt) {
                (Some(code), _) => format!("The file says EPSG {code}."),
                (None, Some(_)) => "The file describes its system without an EPSG code.".into(),
                (None, None) => "The file has no coordinate system.".into(),
            };
            ui.label(file);
            match self.chosen_crs() {
                Some(code) => ui.label(RichText::new(format!("In use: EPSG {code}")).strong()),
                None => ui.label("In use: what the file says."),
            };
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Use EPSG for this file");
                ui.add(egui::TextEdit::singleline(&mut self.dialog.file_code).desired_width(80.0));
                if ui.button("Apply").clicked() {
                    match parse_code(&self.dialog.file_code) {
                        Some(code) => {
                            self.crs_override = Some(code);
                            self.dialog.note.clear();
                            self.apply_crs();
                        }
                        None => self.dialog.note = "That code is not supported.".into(),
                    }
                }
                if ui
                    .add_enabled(self.crs_override.is_some(), egui::Button::new("Undo"))
                    .clicked()
                {
                    self.crs_override = None;
                    self.apply_crs();
                }
            });
        } else {
            ui.label("Open a file to set its coordinate system.");
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("For files with none, use EPSG");
            ui.add(egui::TextEdit::singleline(&mut self.dialog.default_code).desired_width(80.0));
            if ui.button("Save").clicked() {
                let text = self.dialog.default_code.trim();
                match (text.is_empty(), parse_code(text)) {
                    (false, None) => self.dialog.note = "That code is not supported.".into(),
                    (_, code) => {
                        self.default_epsg = code;
                        self.dialog.note.clear();
                        self.apply_crs();
                    }
                }
            }
            if let Some(code) = self.default_epsg {
                ui.weak(format!("saved: {code}"));
            }
        });
        ui.add_space(6.0);
        ui.weak(SUPPORTED_CODES);
    }

    fn display_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Background");
            ui.color_edit_button_srgb(&mut self.background);
        });
        ui.horizontal(|ui| {
            for (name, color) in [
                ("Default", [BACKGROUND.r(), BACKGROUND.g(), BACKGROUND.b()]),
                ("Black", [0, 0, 0]),
                ("Gray", [110, 110, 110]),
            ] {
                if ui.button(name).clicked() {
                    self.background = color;
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Eye-dome lighting strength");
            ui.add(egui::Slider::new(&mut self.edl_strength, 0.05..=2.0).show_value(false));
        });
    }

    fn keyboard_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("I use the mouse with my:");
            for (name, map, tip) in [
                (
                    "Right hand",
                    Keymap::default(),
                    "Shortcuts on the left side of the keyboard. Replaces any keys you changed.",
                ),
                (
                    "Left hand",
                    Keymap::left_hand_mouse(),
                    "Shortcuts on the right side of the keyboard. Replaces any keys you changed.",
                ),
            ] {
                if ui
                    .selectable_label(self.keymap == map, name)
                    .on_hover_text(tip)
                    .clicked()
                {
                    self.keymap = map;
                    self.dialog.capturing = None;
                    self.dialog.note.clear();
                }
            }
        });
        ui.separator();
        ui.weak("Click a key, then press the new one. Esc cancels.");
        if let Some(command) = self.dialog.capturing {
            let pressed = ui.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if !modifiers.command && !modifiers.alt => Some(*key),
                    _ => None,
                })
            });
            if let Some(key) = pressed {
                self.dialog.capturing = None;
                self.dialog.note.clear();
                if key != egui::Key::Escape {
                    match self.keymap.bind(command, key) {
                        Ok(Some(other)) => {
                            let name = Keymap::commands()
                                .find(|&(c, _)| c == other)
                                .map_or("", |(_, name)| name);
                            self.dialog.note =
                                format!("{name} is now {}.", self.keymap.label(other));
                        }
                        Ok(None) => {}
                        Err(()) => {
                            self.dialog.note = "That key already has a fixed job.".into();
                        }
                    }
                }
            }
        }
        egui::Grid::new("keys")
            .num_columns(2)
            .striped(true)
            .spacing([24.0, 4.0])
            .show(ui, |ui| {
                for (command, name) in Keymap::commands() {
                    ui.label(name);
                    let waiting = self.dialog.capturing == Some(command);
                    let text = if waiting {
                        "press a key..."
                    } else {
                        self.keymap.label(command)
                    };
                    let button = egui::Button::new(text)
                        .selected(waiting)
                        .min_size(egui::vec2(110.0, 0.0));
                    if ui.add(button).clicked() {
                        self.dialog.capturing = Some(command);
                    }
                    ui.end_row();
                }
            });
    }
}
