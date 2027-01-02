//! The window chrome: top bar, tool rail, context bar, status bar, and help.

use eframe::egui::{self, Color32, RichText};
use pointsmith_core::{FLAG_KEY_POINT, FLAG_OVERLAP, FLAG_SYNTHETIC, FLAG_WITHHELD, Side};

use crate::camera::InputMode;
use crate::keys::Command;
use crate::renderer::ColorBy;
use crate::settings_ui::Tab;
use crate::{Action, App, Layout, Requests, Tool, View, WidthMode};

pub(crate) const ACCENT: Color32 = Color32::from_rgb(90, 190, 255);
const AMBER: Color32 = Color32::from_rgb(255, 200, 80);

/// The tools offered in each view, in rail order.
pub fn tools_for(view: View) -> &'static [Tool] {
    match view {
        View::Scene | View::Plan => &[
            Tool::Navigate,
            Tool::Identify,
            Tool::Classify,
            Tool::Section,
            Tool::Area,
        ],
        View::Profile => &[
            Tool::Navigate,
            Tool::Identify,
            Tool::Classify,
            Tool::Measure,
        ],
    }
}

impl Tool {
    pub fn label(self) -> &'static str {
        match self {
            Tool::Navigate => "Navigate",
            Tool::Identify => "Identify",
            Tool::Area => "Area box",
            Tool::Section => "Section",
            Tool::Classify => "Classify",
            Tool::Measure => "Measure",
        }
    }

    /// The shortcut that selects the tool; which key that is can be changed in Settings.
    pub fn command(self) -> Command {
        match self {
            Tool::Navigate => Command::Navigate,
            Tool::Identify => Command::Identify,
            Tool::Area => Command::Area,
            Tool::Section => Command::Section,
            Tool::Classify => Command::Classify,
            Tool::Measure => Command::Measure,
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Tool::Navigate => {
                "Move around the view. In 3D, drag orbits; in Plan and Profile, drag pans."
            }
            Tool::Identify => "Click a point to see all of its attributes.",
            Tool::Area => {
                "Draw an area on the map; only the points inside the box it makes are shown."
            }
            Tool::Section => "Draw a cut line across the points to open a profile of it.",
            Tool::Classify => {
                "Change the class of points: draw an outline on the map, or a line in the profile."
            }
            Tool::Measure => {
                "Draw reference lines to measure length, rise and slope. They never change classes."
            }
        }
    }
}

impl App {
    /// Switch tools if the current view offers `tool`.
    pub fn set_tool(&mut self, tool: Tool) {
        if tools_for(self.view).contains(&tool) {
            self.tool = tool;
            self.awaiting_width = false;
            // Choosing a tool ends marking grid cells, so the tool gets the clicks again.
            self.grid.marking = false;
        }
    }

    /// Make `view` the active pane (the one the keys and the tool rail act on), giving it
    /// back its own tool. Each pane keeps the tool it last had, so changing tool in one
    /// never changes another. Unlike a change of view through the tabs or 1/2/3, nothing
    /// is reset or synced: both panes are already on screen.
    pub fn focus_pane(&mut self, view: View) {
        if view == self.view {
            return;
        }
        self.pane_tools[crate::view_slot(self.view)] = self.tool;
        self.view = view;
        self.last_view = view;
        self.tool = self.pane_tools[crate::view_slot(view)];
        if !tools_for(view).contains(&self.tool) {
            self.tool = Tool::Navigate;
        }
        self.awaiting_width = false;
    }

    /// In the split layout, make the pane under the mouse the active one. A key press
    /// takes effect on the pane the mouse is over at once. Moving across a pane on the
    /// way to the tool rail does not: the mouse has to rest there for a moment, so a
    /// click on the rail still goes to the pane it came from.
    pub fn follow_pointer(&mut self, ctx: &egui::Context) {
        /// How long the mouse rests in another pane before it takes over, in seconds.
        const DWELL: f64 = 0.25;
        // Where the panes were last frame; this frame's drawing fills it in again.
        let rects = std::mem::take(&mut self.pane_rects);
        // A change of view made last frame (a tab, 1/2/3) is settled by the main loop first.
        if self.layout != Layout::Split || self.view != self.last_view {
            self.hover_pane = None;
            return;
        }
        let over_a_pane = ctx.input(|i| i.pointer.hover_pos()).filter(|&pos| {
            // Not through a window or menu floating above the panes.
            ctx.layer_id_at(pos)
                .is_none_or(|l| l.order == egui::Order::Background)
        });
        let hovered = over_a_pane.and_then(|pos| {
            [View::Scene, View::Plan, View::Profile]
                .into_iter()
                .find(|&v| rects[crate::view_slot(v)].is_some_and(|r| r.contains(pos)))
        });
        let Some(view) = hovered.filter(|&v| v != self.view) else {
            self.hover_pane = None;
            return;
        };
        let now = ctx.input(|i| i.time);
        let since = match self.hover_pane {
            Some((v, t)) if v == view => t,
            _ => {
                self.hover_pane = Some((view, now));
                now
            }
        };
        let key_pressed = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        });
        if key_pressed || now - since >= DWELL {
            self.hover_pane = None;
            self.focus_pane(view);
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(DWELL - (now - since)));
        }
    }

    /// Pick a sensible tool when the view changes.
    pub fn tool_for_new_view(&mut self) {
        let allowed = tools_for(self.view);
        self.tool = match self.view {
            View::Scene => Tool::Navigate,
            View::Plan if self.section_line.is_none() => Tool::Section,
            View::Profile => Tool::Classify,
            _ if allowed.contains(&self.tool) => self.tool,
            _ => Tool::Navigate,
        };
    }

    /// Keyboard shortcuts for tools and help. Ignored while typing in a text box.
    /// A pane's title strip in the split layout: which view it shows, and a
    /// button to make it fill the window.
    pub fn pane_header(&mut self, ui: &mut egui::Ui, rect: egui::Rect, view: View) {
        let active = view == self.view;
        let fill = if active {
            Color32::from_rgb(26, 42, 58)
        } else {
            Color32::from_gray(28)
        };
        ui.painter().rect_filled(rect, 0.0, fill);
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(6.0, 2.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    match view {
                        View::Profile => {
                            let color = if active {
                                ACCENT
                            } else {
                                Color32::from_gray(150)
                            };
                            ui.label(RichText::new("Profile").strong().color(color));
                        }
                        _ => {
                            for (v, name) in [(View::Scene, "3D"), (View::Plan, "Plan")] {
                                if ui.selectable_label(view == v, name).clicked() {
                                    self.view = v;
                                    self.map_view = v;
                                }
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Full screen")
                            .on_hover_text("Make this view fill the window")
                            .clicked()
                        {
                            self.layout = Layout::Single;
                            self.view = view;
                        }
                    });
                });
            },
        );
    }

    /// Esc backs out one level at a time: first whatever is half done (an area being drawn,
    /// the width step, an open reference line), then the identified point, then the profile,
    /// then the area box.
    fn handle_escape(&mut self, ui: &egui::Ui, req: &mut Requests) {
        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        if self.grid.marking {
            self.grid.marking = false;
        } else if !self.cls_draft.is_empty()
            || self.cls_drag.is_some()
            || self.shape_drag.is_some()
            || !self.brush_path.is_empty()
        {
            self.shape_drag = None;
            self.brush_path.clear();
            self.cls_draft.clear();
            self.cls_drag = None;
        } else if !self.crop_draft.is_empty()
            || self.crop_drag.is_some()
            || self.area_drag_scr.is_some()
        {
            self.area_drag_scr = None;
            self.crop_draft.clear();
            self.crop_drag = None;
        } else if self.awaiting_width {
            self.awaiting_width = false;
            self.status = "Cancelled; the section line is kept, drag again to redraw".into();
        } else if self.view == View::Profile
            && self.tool == Tool::Measure
            && self.profile.as_ref().is_some_and(|p| p.ref_open)
        {
            if let Some(p) = &mut self.profile {
                p.ref_open = false;
            }
        } else if self.identified.is_some() {
            self.identified = None;
        } else if !self.selection.is_empty() && self.view != View::Profile {
            self.clear_selection();
            self.status = "Selection cleared".into();
        } else if self.profile.is_some()
            && (self.view == View::Profile || self.layout == Layout::Split)
        {
            // Back to the view (and tool) the profile was opened from, full screen.
            req.action = Some(Action::CloseProfile);
        } else if self.crop.is_some() {
            self.crop = None;
            if self.tool == Tool::Area {
                self.tool = Tool::Navigate;
            }
            self.status = "Area box cleared".into();
        }
    }

    pub fn handle_shortcuts(&mut self, ui: &egui::Ui, req: &mut Requests) {
        // While Settings waits for a new key, that key press is not a shortcut.
        if ui.ctx().egui_wants_keyboard_input() || self.dialog.capturing.is_some() {
            return;
        }
        // Second keys for save and undo, within reach of the right hand. They are consumed
        // so that Enter and Backspace do not also act on a drawing.
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
            req.save = true;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Backspace)) {
            req.action = Some(Action::Undo);
        }
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Comma)) {
            self.dialog.open = !self.dialog.open;
        }
        let pressed = |ui: &egui::Ui, k: egui::Key| {
            ui.input(|i| i.key_pressed(k) && !i.modifiers.command && !i.modifiers.alt)
        };
        let keymap = self.keymap.clone();
        let hit = |ui: &egui::Ui, command: Command| pressed(ui, keymap.key(command));
        for tool in [
            Tool::Navigate,
            Tool::Identify,
            Tool::Area,
            Tool::Section,
            Tool::Classify,
            Tool::Measure,
        ] {
            if hit(ui, tool.command()) {
                self.set_tool(tool);
            }
        }
        if hit(ui, Command::View3d) {
            self.view = View::Scene;
        }
        if hit(ui, Command::ViewPlan) {
            self.view = View::Plan;
        }
        if hit(ui, Command::ViewProfile) && self.section_line.is_some() {
            req.action = Some(Action::ShowProfile);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Delete))
            && self.view == View::Profile
            && self.profile.is_some()
            && matches!(self.tool, Tool::Navigate | Tool::Identify)
        {
            req.action = Some(Action::CloseProfile);
        }
        if hit(ui, Command::SwitchLayout) {
            self.layout = if self.layout == Layout::Single {
                Layout::Split
            } else {
                Layout::Single
            };
        }
        if hit(ui, Command::Imagery) {
            self.imagery.open = !self.imagery.open;
        }
        if hit(ui, Command::Layers) {
            self.layers_open = !self.layers_open;
        }
        if hit(ui, Command::Oblique) && self.cloud.is_some() {
            self.oblique_key = true;
        }
        if hit(ui, Command::Points) {
            self.points_open = !self.points_open;
        }
        for (command, mode) in [
            (Command::Rgb, ColorBy::Rgb),
            (Command::Intensity, ColorBy::Intensity),
        ] {
            if hit(ui, command) {
                let shift = ui.input(|i| i.modifiers.shift);
                self.toggle_color(mode, shift);
                if !shift && self.layout == Layout::Single && self.view == View::Profile {
                    let key = self.keymap.label(command);
                    self.status =
                        format!("{key} colors Plan and 3D; Shift+{key} colors the profile");
                }
            }
        }
        if hit(ui, Command::EyeDome) {
            self.edl = !self.edl;
        }
        if hit(ui, Command::Grid) {
            self.toggle_grid_panel();
        }
        if hit(ui, Command::Settings) {
            self.dialog.open = !self.dialog.open;
        }
        self.handle_escape(ui, req);
        if ui.input(|i| i.key_pressed(egui::Key::F1)) || pressed(ui, egui::Key::Questionmark) {
            self.show_help = !self.show_help;
        }
    }

    /// Color by `mode`, or by class if it is already on. The profile has its own choice;
    /// Plan and 3D share one.
    fn toggle_color(&mut self, mode: ColorBy, profile: bool) {
        let Some(cloud) = &self.cloud else { return };
        let missing = match mode {
            ColorBy::Rgb if !cloud.has_rgb() => Some("This file has no RGB colors"),
            ColorBy::Intensity if !cloud.has_intensity() => {
                Some("This file has no intensity values")
            }
            _ => None,
        };
        if let Some(why) = missing {
            self.status = why.into();
            return;
        }
        let view = if profile { View::Profile } else { View::Scene };
        let next = if self.color_by(view) == mode {
            ColorBy::Class
        } else {
            mode
        };
        if profile {
            self.profile_color = next;
        } else {
            self.color_rgb = next == ColorBy::Rgb;
            self.color_intensity = next == ColorBy::Intensity;
        }
    }

    /// Menus, view tabs, undo and save.
    pub fn top_bar(&mut self, ui: &mut egui::Ui, req: &mut Requests) {
        let unsaved = self.cloud.as_ref().map_or(0, |c| c.unsaved_count());
        egui::Panel::top("top_bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui
                        .button("Open LAS / LAZ / VPC / project...")
                        .on_hover_text("A project (.pointsmith) brings back a saved workspace")
                        .clicked()
                    {
                        req.open = true;
                        ui.close();
                    }
                    if ui
                        .button("Open from a web address...")
                        .on_hover_text("Fetch an area of a COPC file on a web server. It is saved as a new local file; the online file is never changed.")
                        .clicked()
                    {
                        self.open_online_window();
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(self.cloud.is_some(), egui::Button::new("Save project"))
                        .on_hover_text("Remember this workspace in a .pointsmith file: the open file or tiles, layout and cameras, display settings, grid and imagery. Edits are not part of it: save them with Save.")
                        .clicked()
                    {
                        self.save_project(false);
                        ui.close();
                    }
                    if ui
                        .add_enabled(self.cloud.is_some(), egui::Button::new("Save project as..."))
                        .clicked()
                    {
                        self.save_project(true);
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(self.cloud.is_some(), egui::Button::new("Save").shortcut_text("Ctrl+S"))
                        .on_hover_text("Write edits into the open file. LAS: only the changed class bytes are patched. LAZ: the file is rewritten (a few seconds for large tiles).")
                        .clicked()
                    {
                        req.save = true;
                        ui.close();
                    }
                    if ui
                        .add_enabled(self.cloud.is_some(), egui::Button::new("Save a copy as..."))
                        .on_hover_text("Copy the file, write the edits into the copy, and keep editing the copy")
                        .clicked()
                    {
                        req.save_as = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(self.cloud.is_some(), egui::Button::new("Export surface..."))
                        .on_hover_text("DEM, DSM or height above ground, as a Cloud-Optimized GeoTIFF or other format")
                        .clicked()
                    {
                        self.open_export();
                        ui.close();
                    }
                });
                ui.menu_button("View", |ui| {
                    self.point_size_control(ui);
                    ui.separator();
                    ui.label("Mouse or touchpad");
                    ui.radio_value(&mut self.input, InputMode::Touchpad, "Touchpad")
                        .on_hover_text("Two-finger scroll pans, pinch zooms");
                    ui.radio_value(&mut self.input, InputMode::Mouse, "Mouse")
                        .on_hover_text("Wheel zooms, right or middle drag pans");
                    ui.separator();
                    ui.checkbox(&mut self.imagery.open, "Imagery panel")
                        .on_hover_text(format!("Shortcut: {}", self.keymap.label(Command::Imagery)));
                    ui.separator();
                    ui.label(format!("Oblique viewer link ({})", self.keymap.label(Command::Oblique)));
                    ui.add(egui::TextEdit::singleline(&mut self.oblique_url).desired_width(360.0).hint_text("https://your.viewer/?ll={lat},{lon}"))
                        .on_hover_text("Opened in the browser by the oblique viewer key. {lat} and {lon} are replaced with the spot under the mouse (pin= opens the oblique photo there), {look} with the compass direction the 3D camera faces, and {zoom} with the web-map zoom level that matches the current view.");
                    if !crate::oblique::DEFAULT_URL.is_empty() && self.oblique_url != crate::oblique::DEFAULT_URL && ui.small_button("Reset to default").clicked() {
                        self.oblique_url = crate::oblique::DEFAULT_URL.to_string();
                    }
                });
                ui.menu_button("Help", |ui| {
                    if ui.button("Documentation").clicked() {
                        self.open_documentation();
                        ui.close();
                    }
                    if ui.button("Keyboard shortcuts").clicked() {
                        self.show_help = true;
                        ui.close();
                    }
                    if ui.button("Send feedback...").clicked() {
                        self.open_feedback();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Check for updates...").clicked() {
                        self.check_for_updates(ui.ctx(), true);
                        ui.close();
                    }
                    ui.checkbox(&mut self.check_updates, "Check for updates at startup")
                        .on_hover_text("Asks GitHub for the latest release. Nothing is downloaded or installed.");
                    ui.weak(concat!("Version ", env!("CARGO_PKG_VERSION")));
                });
                ui.separator();
                // View tabs and the layout switch.
                let scene = self.keymap.label(Command::View3d);
                let plan = self.keymap.label(Command::ViewPlan);
                let side = self.keymap.label(Command::ViewProfile);
                let layout = self.keymap.label(Command::SwitchLayout);
                ui.selectable_value(&mut self.view, View::Scene, format!("3D  {scene}"))
                    .on_hover_text(format!("The 3D view ({scene})"));
                ui.selectable_value(&mut self.view, View::Plan, format!("Plan  {plan}"))
                    .on_hover_text(format!("The top-down view ({plan})"));
                let has_section = self.section_line.is_some();
                if ui
                    .add_enabled(has_section, egui::Button::new(format!("Profile  {side}")).selected(self.view == View::Profile))
                    .on_hover_text(format!("The side view of the cut ({side})"))
                    .on_disabled_hover_text(format!(
                        "Draw a cut first: choose the Section tool ({}) and drag across the points",
                        self.keymap.label(Command::Section)
                    ))
                    .clicked()
                {
                    req.action = Some(Action::ShowProfile);
                }
                ui.separator();
                ui.selectable_value(&mut self.layout, Layout::Single, "Single")
                    .on_hover_text(format!("One view fills the window ({layout})"));
                ui.selectable_value(&mut self.layout, Layout::Split, "Split")
                    .on_hover_text(format!("The map view beside the profile, linked ({layout})"));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Rightmost, when the startup check found a newer release.
                    let newer = self.update.newer.as_ref().map(|r| format!("Update to {}", r.version));
                    if let Some(label) = newer
                        && ui.button(RichText::new(label).color(ACCENT)).on_hover_text("A newer version is available").clicked()
                    {
                        self.show_newer_release();
                    }
                    let save_label = if unsaved > 0 { format!("Save ({unsaved})") } else { "Save".to_string() };
                    let clip_of = self
                        .online_source
                        .as_ref()
                        .map(|s| (s.url.clone(), s.view_only, s.temp_backed));
                    let text = if unsaved > 0 { RichText::new(save_label).color(AMBER) } else { RichText::new(save_label) };
                    if ui
                        .add_enabled(self.cloud.is_some() && unsaved > 0, egui::Button::new(text))
                        .on_hover_text("Ctrl+S. Writes your reclassifications into the file.")
                        .clicked()
                    {
                        req.save = true;
                    }
                    if ui
                        .add_enabled(
                            !self.undo.is_empty(),
                            egui::Button::new(format!("Undo ({})", self.undo.len())),
                        )
                        .on_hover_text("Ctrl+Z")
                        .clicked()
                    {
                        req.action = Some(Action::Undo);
                    }
                    if let Some((url, view_only, temp)) = clip_of {
                        let (label, note) = if temp {
                            (
                                "Web file: copy in memory",
                                "A copy you can edit. It is not saved yet: use File > Save as to keep it. Undo works as usual.",
                            )
                        } else if view_only {
                            (
                                "Web file: view only",
                                "Only the area you fetched is here, and nothing is saved on this computer. Editing and saving are off.",
                            )
                        } else {
                            (
                                "Clip of a web file",
                                "Only the area you fetched is here. Edits are saved in this local file; nothing is sent to the web address.",
                            )
                        };
                        ui.label(RichText::new(label).color(ACCENT))
                            .on_hover_text(format!("{url}\n\n{note}"));
                        if view_only && self.online_source.as_ref().is_some_and(|s| s.file.is_some()) {
                            let busy = self.is_refining();
                            let text = if busy { "Fetching..." } else { "More detail here" };
                            if ui
                                .add_enabled(!busy, egui::Button::new(text))
                                .on_hover_text("Fetch finer points for the area you are looking at, straight from the web file")
                                .clicked()
                            {
                                self.refine_online(ui.ctx());
                            }
                        }
                        if view_only
                            && ui
                                .button("Edit a copy...")
                                .on_hover_text("Download what you are looking at as a copy you can edit, on disk or in memory")
                                .clicked()
                        {
                            self.offer_copy();
                        }
                    }
                });
            });
        });
    }

    /// Options for the active tool.
    pub fn context_bar(&mut self, ui: &mut egui::Ui, req: &mut Requests) {
        let classes = self
            .classes
            .menu_classes(self.class_counts.iter().map(|(c, _)| *c));
        let preview = if self.view == View::Profile && self.tool == Tool::Classify {
            self.matching_points().len()
        } else {
            0
        };
        egui::Panel::top("context_bar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(self.tool.label()).strong().color(ACCENT));
                ui.separator();
                match (self.view, self.tool) {
                    (_, Tool::Navigate) => {
                        ui.weak(match self.view {
                            View::Scene => "Orbit, pan and zoom the 3D view",
                            View::Plan => "Pan and zoom the plan view",
                            View::Profile => "Pan and zoom the profile",
                        });
                    }
                    (_, Tool::Identify) => match &self.identified {
                        Some(id) => {
                            if let Some(cloud) = &self.cloud {
                                let class = cloud.classes[id.index];
                                let z = cloud.origin[2] + cloud.positions[id.index][2] as f64;
                                ui.label(format!(
                                    "Point {}   class {}   elevation {:.2}",
                                    group(id.index as u64),
                                    self.classes.label(class),
                                    z
                                ));
                            }
                            ui.weak("details in the Identify window; Esc clears");
                        }
                        None => {
                            ui.weak("Click a point to see all of its attributes");
                        }
                    },
                    (View::Scene | View::Plan, Tool::Section) => self.section_options(ui, req),
                    (View::Scene | View::Plan, Tool::Area) => self.area_options(ui),
                    (View::Scene | View::Plan, Tool::Classify) => {
                        self.classify_area_options(ui, req, &classes)
                    }
                    (View::Profile, Tool::Classify)
                        if self.shape != crate::shapes::Shape::Outline =>
                    {
                        self.classify_area_options(ui, req, &classes)
                    }
                    (View::Profile, Tool::Classify) => {
                        self.shape_picker(ui);
                        ui.separator();
                        ui.selectable_value(&mut self.side, Side::Above, "Above");
                        ui.selectable_value(&mut self.side, Side::Below, "Below");
                        ui.label("the line");
                        self.class_pickers(ui, &classes);
                        ui.separator();
                        if ui
                            .add_enabled(
                                preview > 0,
                                egui::Button::new(format!("Apply to {preview} points")),
                            )
                            .on_hover_text("Enter")
                            .clicked()
                        {
                            req.action = Some(Action::Apply);
                        }
                        if ui.button("Clear line").clicked()
                            && let Some(p) = &mut self.profile
                        {
                            p.poly.clear();
                        }
                    }
                    (View::Profile, Tool::Measure) => {
                        ui.checkbox(&mut self.ref_snap, "Snap to points")
                            .on_hover_text("Hold Alt to flip this for one click");
                        if ui.button("Start new line").on_hover_text("Esc").clicked()
                            && let Some(p) = &mut self.profile
                        {
                            p.ref_open = false;
                        }
                        if ui.button("Clear all").clicked()
                            && let Some(p) = &mut self.profile
                        {
                            p.refs.clear();
                            p.ref_open = false;
                        }
                    }
                    _ => {}
                }
            });
        });
    }

    /// Direction, width and Close for the open cut, as a strip along the top of the profile
    /// view. Returns what is left of `rect` for the profile itself.
    pub(crate) fn cut_bar(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        req: &mut Requests,
    ) -> egui::Rect {
        let Some(mut az) = self.section_azimuth().filter(|_| self.profile.is_some()) else {
            return rect;
        };
        let builder = egui::UiBuilder::new().max_rect(rect);
        let bar = ui.scope_builder(builder, |ui| {
            egui::Frame::new()
                .fill(Color32::from_gray(28))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Direction");
                        if ui
                            .add(egui::DragValue::new(&mut az).speed(0.5).suffix("\u{b0}"))
                            .on_hover_text("Azimuth, degrees clockwise from north. Left/Right arrows nudge it.")
                            .changed()
                        {
                            req.action = Some(Action::SetAzimuth(az.rem_euclid(360.0)));
                        }
                        if ui
                            .button("Rotate 90\u{b0}")
                            .on_hover_text("Turn the cut a quarter turn about its center")
                            .clicked()
                        {
                            req.action = Some(Action::SetAzimuth((az + 90.0).rem_euclid(360.0)));
                        }
                        ui.label("Half-width");
                        if ui
                            .add(egui::DragValue::new(&mut self.half_width).speed(0.1).range(0.1..=500.0))
                            .on_hover_text("How far each side of the line is included.\nUp/Down arrows slide the cut sideways (Shift = bigger steps).")
                            .changed()
                        {
                            req.action = Some(Action::RefreshProfile);
                        }
                        ui.separator();
                        if ui
                            .button("Close profile")
                            .on_hover_text("Remove the profile and the cut line (Delete, in the Navigate or Identify tool)")
                            .clicked()
                        {
                            req.action = Some(Action::CloseProfile);
                        }
                    });
                });
        });
        egui::Rect::from_min_max(egui::pos2(rect.min.x, bar.response.rect.max.y), rect.max)
    }

    /// "from [classes] to [class]": the same pickers for every kind of classify.
    fn class_pickers(&mut self, ui: &mut egui::Ui, classes: &[u8]) {
        let label = |c: u8| self.classes.label(c);
        ui.label("from");
        // Every class that is in the file, except ground, reads as "non-ground".
        let covers = |skip_ground: bool| {
            let mut all = self.class_counts.iter().map(|&(c, _)| c);
            all.all(|c| (skip_ground && c == 2) || self.from.contains(&c))
        };
        let summary = if self.from.is_empty() {
            "any class".to_string()
        } else if self.from.len() == 1 {
            label(self.from[0])
        } else if !self.from.contains(&2) && covers(true) {
            "non-ground".to_string()
        } else if covers(false) {
            "all classes".to_string()
        } else if self.from.len() <= 4 {
            format!(
                "{} classes: {}",
                self.from.len(),
                self.from
                    .iter()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            format!(
                "{} classes: {}, ...",
                self.from.len(),
                self.from
                    .iter()
                    .take(3)
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        egui::ComboBox::from_id_salt("from")
            .selected_text(summary)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Select all").clicked() {
                        self.from = classes.to_vec();
                        self.from.sort_unstable();
                    }
                    if ui
                        .button("Deselect all")
                        .on_hover_text("Same as any class")
                        .clicked()
                    {
                        self.from.clear();
                    }
                    if ui
                        .button("Non-ground")
                        .on_hover_text("Every class except 2 Ground")
                        .clicked()
                    {
                        self.from = classes.iter().copied().filter(|&c| c != 2).collect();
                        self.from.sort_unstable();
                    }
                });
                ui.separator();
                for &c in classes {
                    let mut on = self.from.contains(&c);
                    if ui.checkbox(&mut on, label(c)).changed() {
                        if on {
                            self.from.push(c);
                            self.from.sort_unstable();
                        } else {
                            self.from.retain(|&x| x != c);
                        }
                    }
                }
            });
        ui.label("to");
        egui::ComboBox::from_id_salt("to")
            .selected_text(label(self.to))
            .show_ui(ui, |ui| {
                for &c in classes {
                    ui.selectable_value(&mut self.to, c, label(c));
                }
            });
        ui.add(egui::DragValue::new(&mut self.to).range(0..=255))
            .on_hover_text("Type any class number 0-255");
    }

    /// The shape buttons of the Classify tool. In the profile, "Outline" is the line.
    fn shape_picker(&mut self, ui: &mut egui::Ui) {
        for s in crate::shapes::Shape::ALL {
            let label = if s == crate::shapes::Shape::Outline && self.view == View::Profile {
                "Line"
            } else {
                s.label()
            };
            let tip = if s == crate::shapes::Shape::Outline && self.view == View::Profile {
                "Draw a line, then classify the points above or below it"
            } else {
                s.tip()
            };
            if ui
                .selectable_value(&mut self.shape, s, label)
                .on_hover_text(tip)
                .clicked()
            {
                self.shape_drag = None;
                self.brush_path.clear();
            }
        }
    }

    /// Classify in the 3D and Plan views: draw an outline, then From / To / Apply.
    fn classify_area_options(&mut self, ui: &mut egui::Ui, req: &mut Requests, classes: &[u8]) {
        if !self.cls_draft.is_empty() {
            ui.label(format!("{} corners placed", self.cls_draft.len()));
            ui.weak("Enter or double-click to close; Backspace removes the last");
            if ui.button("Cancel").on_hover_text("Esc").clicked() {
                self.cls_draft.clear();
            }
            return;
        }
        use crate::shapes::Shape;
        self.shape_picker(ui);
        if self.shape.uses_brush_size() {
            ui.separator();
            ui.selectable_value(&mut self.brush_square, false, "Round")
                .on_hover_text("Round brush and stamp (])");
            ui.selectable_value(&mut self.brush_square, true, "Square")
                .on_hover_text("Square brush and stamp, lined up with the screen ([)");
            ui.label("Size");
            if ui
                .add(egui::Button::new("-").min_size(egui::vec2(24.0, 0.0)))
                .on_hover_text("Smaller (Shift+[)")
                .clicked()
            {
                self.brush_px = (self.brush_px - 4.0).max(2.0);
            }
            ui.add(
                egui::DragValue::new(&mut self.brush_px)
                    .speed(0.0)
                    .range(2.0..=300.0)
                    .max_decimals(0)
                    .suffix(" px"),
            )
            .on_hover_text("From the center to the edge, on the screen. Click to type a size.");
            if ui
                .add(egui::Button::new("+").min_size(egui::vec2(24.0, 0.0)))
                .on_hover_text("Larger (Shift+])")
                .clicked()
            {
                self.brush_px = (self.brush_px + 4.0).min(300.0);
            }
            ui.checkbox(&mut self.auto_apply, "Apply on release")
                .on_hover_text("On: each stroke or click changes the points right away (Ctrl+Z undoes it).\nOff: strokes add up until you press Apply.");
        }
        ui.separator();
        if self.auto_apply && self.shape.can_auto_apply() {
            self.class_pickers(ui, classes);
            return;
        }
        if self.selection.is_empty() {
            ui.weak(if self.shape != Shape::Outline {
                self.shape.tip()
            } else if self.view == View::Plan {
                "Drag a rectangle, or click corners, around the points to change"
            } else {
                "Click corners around the points to change; Enter or double-click closes"
            });
            return;
        }
        ui.label(format!("{} selected", group(self.selection.len() as u64)));
        self.class_pickers(ui, classes);
        ui.checkbox(&mut self.sel_limit_z, "Height")
            .on_hover_text("Only points between these elevations");
        if self.sel_limit_z {
            ui.add(egui::DragValue::new(&mut self.sel_zlo).speed(0.5));
            ui.label("to");
            ui.add(egui::DragValue::new(&mut self.sel_zhi).speed(0.5));
        }
        ui.separator();
        let count = self.selection_count();
        if ui
            .add_enabled(
                count > 0,
                egui::Button::new(format!("Apply to {} points", group(count as u64))),
            )
            .on_hover_text("Enter")
            .clicked()
        {
            req.action = Some(Action::ApplySelection);
        }
        if ui.button("Clear selection").on_hover_text("Esc").clicked() {
            self.clear_selection();
        }
    }

    /// Options for the Area box tool: finishing a polygon, or adjusting the box.
    fn area_options(&mut self, ui: &mut egui::Ui) {
        if !self.crop_draft.is_empty() {
            ui.label(format!("{} corners placed", self.crop_draft.len()));
            if ui
                .add_enabled(self.crop_draft.len() >= 3, egui::Button::new("Finish"))
                .on_hover_text("Enter")
                .clicked()
            {
                self.finish_new_crop();
            }
            if ui.button("Cancel").on_hover_text("Esc").clicked() {
                self.crop_draft.clear();
            }
            return;
        }
        use crate::shapes::{AreaShape, offset_polygon};
        for s in AreaShape::ALL {
            ui.selectable_value(&mut self.area_shape, s, s.label())
                .on_hover_text(s.tip());
        }
        ui.separator();
        let oz = self.cloud.as_ref().map_or(0.0, |c| c.origin[2]);
        let z_range = self.cloud.as_ref().map(|c| (c.min[2], c.max[2]));
        let mut refit = false;
        let mut zoom = false;
        let mut clear = false;
        let mut full_height = false;
        let mut grow: Option<f32> = None;
        match &mut self.crop {
            None => {
                ui.weak(match self.area_shape {
                    AreaShape::Polygon => "Drag a rectangle in Plan, or click corners (Plan or 3D)",
                    AreaShape::Rectangle => "Drag from one corner to the opposite one",
                    AreaShape::Circle => "Drag from the center out to the edge",
                });
            }
            Some(c) => {
                // Which points to show: inside the box, outside it, or everything.
                let mut mode = if !c.on {
                    0
                } else if c.invert {
                    2
                } else {
                    1
                };
                ui.label("Show");
                ui.selectable_value(&mut mode, 1, "Inside")
                    .on_hover_text("Only the points inside the box");
                ui.selectable_value(&mut mode, 2, "Outside")
                    .on_hover_text("Everything except the points inside the box");
                ui.selectable_value(&mut mode, 0, "All")
                    .on_hover_text("Keep the box but show every point");
                c.on = mode != 0;
                c.invert = mode == 2;
                ui.separator();
                ui.label("Elevation");
                let mut lo = c.zmin as f64 + oz;
                let mut hi = c.zmax as f64 + oz;
                if ui
                    .add(egui::DragValue::new(&mut lo).speed(0.5))
                    .on_hover_text("Bottom of the box")
                    .changed()
                {
                    c.zmin = (lo - oz) as f32;
                }
                ui.label("to");
                if ui
                    .add(egui::DragValue::new(&mut hi).speed(0.5))
                    .on_hover_text("Top of the box")
                    .changed()
                {
                    c.zmax = (hi - oz) as f32;
                }
                refit = ui
                    .button("Fit to points")
                    .on_hover_text("Set the box height from the points inside")
                    .clicked();
                full_height = ui
                    .button("Full height")
                    .on_hover_text(
                        "Stretch the box from the lowest to the highest point of the tile",
                    )
                    .clicked();
                ui.separator();
                ui.label("Margin");
                ui.add(
                    egui::DragValue::new(&mut self.area_margin)
                        .speed(0.0)
                        .range(0.1..=10000.0)
                        .max_decimals(1),
                )
                .on_hover_text(
                    "How far Grow and Shrink move the edges, in map units. Click to type.",
                );
                if ui
                    .button("Grow")
                    .on_hover_text("Move every edge outward by the margin")
                    .clicked()
                {
                    grow = Some(self.area_margin);
                }
                if ui
                    .button("Shrink")
                    .on_hover_text("Move every edge inward by the margin")
                    .clicked()
                {
                    grow = Some(-self.area_margin);
                }
                ui.separator();
                if ui.button("Zoom to area").clicked() {
                    zoom = true;
                }
                clear = ui.button("Clear area").clicked();
            }
        }
        if let Some(d) = grow
            && let Some(c) = &mut self.crop
        {
            c.poly = offset_polygon(&c.poly, d);
        }
        if full_height && let (Some(c), Some((lo, hi))) = (&mut self.crop, z_range) {
            c.zmin = lo - 0.5;
            c.zmax = hi + 0.5;
        }
        if refit && let Some(c) = &self.crop {
            self.crop_draft = c.poly.clone();
            self.finish_crop();
        }
        if zoom {
            self.zoom_to_crop();
        }
        if clear {
            self.crop = None;
        }
    }

    /// Step-by-step options for drawing a section.
    fn section_options(&mut self, ui: &mut egui::Ui, req: &mut Requests) {
        let step = if self.section_line.is_none() {
            1
        } else if self.awaiting_width {
            2
        } else {
            3
        };
        let chip = |ui: &mut egui::Ui, n: u32, text: &str| {
            let t = format!("{n}  {text}");
            if n == step {
                ui.label(RichText::new(t).strong().color(ACCENT));
            } else if n < step {
                ui.label(RichText::new(t).color(Color32::from_rgb(140, 200, 140)));
            } else {
                ui.weak(t);
            }
        };
        chip(ui, 1, "Draw the line");
        ui.weak(">");
        chip(ui, 2, "Set the width");
        ui.weak(">");
        chip(ui, 3, "Profile opens");
        ui.separator();
        ui.label("Width:");
        ui.selectable_value(&mut self.width_mode, WidthMode::Click, "click to set")
            .on_hover_text(
                "After drawing the line, move the cursor to the width you want and click",
            );
        ui.selectable_value(&mut self.width_mode, WidthMode::Fixed, "fixed")
            .on_hover_text("Use the half-width number");
        if self.width_mode == WidthMode::Fixed {
            ui.add(
                egui::DragValue::new(&mut self.half_width)
                    .speed(0.1)
                    .range(0.1..=500.0)
                    .suffix(" each side"),
            );
        }
        ui.separator();
        if ui
            .add_enabled(self.section_line.is_some(), egui::Button::new("Clear line"))
            .clicked()
        {
            self.section_line = None;
            self.awaiting_width = false;
        }
        if ui
            .add_enabled(
                self.section_line.is_some(),
                egui::Button::new("Open profile"),
            )
            .clicked()
        {
            req.action = Some(Action::MakeProfile);
        }
    }

    /// Tool buttons down the left edge.
    pub fn tool_rail(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("tool_rail")
            .resizable(false)
            .exact_size(100.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                for &tool in tools_for(self.view) {
                    let selected = self.tool == tool;
                    let key = self.keymap.label(tool.command());
                    let text = RichText::new(format!("{}  {key}", tool.label()));
                    if ui
                        .add_sized([88.0, 32.0], egui::Button::new(text).selected(selected))
                        .on_hover_text(format!("{} ({key})", tool.tip()))
                        .clicked()
                    {
                        self.set_tool(tool);
                    }
                }
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                if ui
                    .add_sized(
                        [88.0, 32.0],
                        egui::Button::new(format!(
                            "Imagery  {}",
                            self.keymap.label(Command::Imagery)
                        ))
                        .selected(self.imagery.open),
                    )
                    .on_hover_text(format!(
                        "Background imagery from a web service, clipped and cached ({})",
                        self.keymap.label(Command::Imagery)
                    ))
                    .clicked()
                {
                    self.imagery.open = !self.imagery.open;
                }
                if ui
                    .add_sized(
                        [88.0, 32.0],
                        egui::Button::new(format!(
                            "Points  {}",
                            self.keymap.label(Command::Points)
                        ))
                        .selected(self.points_open),
                    )
                    .on_hover_text(format!(
                        "Turn classes on and off ({})",
                        self.keymap.label(Command::Points)
                    ))
                    .clicked()
                {
                    self.points_open = !self.points_open;
                }
                let has_rgb = self.cloud.as_ref().is_some_and(|c| c.has_rgb());
                if ui
                    .add_enabled_ui(has_rgb, |ui| {
                        ui.add_sized(
                            [88.0, 32.0],
                            egui::Button::new(format!("RGB  {}", self.keymap.label(Command::Rgb)))
                                .selected(self.color_by(self.view) == ColorBy::Rgb),
                        )
                    })
                    .inner
                    .on_hover_text(format!(
                        "Color points with the RGB stored in the file, instead of by class.\n{0} for Plan and 3D, Shift+{0} for the profile",
                        self.keymap.label(Command::Rgb)
                    ))
                    .on_disabled_hover_text("Open a file with RGB colors")
                    .clicked()
                {
                    self.toggle_color(ColorBy::Rgb, self.view == View::Profile);
                }
                let has_intensity = self.cloud.as_ref().is_some_and(|c| c.has_intensity());
                if ui
                    .add_enabled_ui(has_intensity, |ui| {
                        ui.add_sized(
                            [88.0, 32.0],
                            egui::Button::new(format!(
                                "Intensity  {}",
                                self.keymap.label(Command::Intensity)
                            ))
                            .selected(self.color_by(self.view) == ColorBy::Intensity),
                        )
                    })
                    .inner
                    .on_hover_text(format!(
                        "Color points by the strength of the laser return, dark to light, instead of by class.\n{0} for Plan and 3D, Shift+{0} for the profile",
                        self.keymap.label(Command::Intensity)
                    ))
                    .on_disabled_hover_text("Open a file with intensity values")
                    .clicked()
                {
                    self.toggle_color(ColorBy::Intensity, self.view == View::Profile);
                }
                if ui
                    .add_sized(
                        [88.0, 32.0],
                        egui::Button::new(format!(
                            "Eye-dome  {}",

                            self.keymap.label(Command::EyeDome)
                        ))
                        .selected(self.edl),
                    )
                    .on_hover_text(format!(
                        "Eye-dome lighting: shades the 3D view by depth ({}). Strength is in Settings > Display.",
                        self.keymap.label(Command::EyeDome)
                    ))
                    .clicked()
                {
                    self.edl = !self.edl;
                }
                if ui
                    .add_sized(
                        [88.0, 32.0],
                        egui::Button::new(format!(
                            "Settings  {}",
                            self.keymap.label(Command::Settings)
                        ))
                        .selected(self.dialog.open),
                    )
                    .on_hover_text(
                        "Point classes, coordinate system, background and shortcuts (also Ctrl+,)",
                    )
                    .clicked()
                {
                    self.dialog.open = !self.dialog.open;
                }
                if ui
                    .add_sized([88.0, 32.0], egui::Button::new("Help  F1"))
                    .on_hover_text("Keyboard shortcuts")
                    .clicked()
                {
                    self.show_help = true;
                }
                if ui
                    .add_sized([88.0, 32.0], egui::Button::new("Docs"))
                    .on_hover_text("Open the Pointsmith documentation in your browser")
                    .clicked()
                {
                    self.open_documentation();
                }
                if ui
                    .add_sized([88.0, 32.0], egui::Button::new("Feedback"))
                    .on_hover_text("Send feedback directly or report an issue on GitHub")
                    .clicked()
                {
                    self.open_feedback();
                }
            });
    }

    /// What to do next, given the active tool and what has been drawn.
    fn key_hints(&self) -> &'static str {
        match (self.view, self.tool) {
            (View::Scene, Tool::Navigate) => {
                "Drag: orbit   Two-finger scroll or Shift+drag: pan   Pinch: zoom   Ctrl+drag: draw a section"
            }
            (View::Plan, Tool::Navigate) => "Drag: pan   Pinch or scroll: zoom",
            (View::Scene | View::Plan, Tool::Section) if self.awaiting_width => {
                "Move to set the width, click to confirm   Esc: cancel"
            }
            (View::Scene, Tool::Section) if self.section_line.is_none() => {
                "Drag from the start to the end of the cut, on the points"
            }
            (View::Plan, Tool::Section) if self.section_line.is_none() => {
                "Drag from the start to the end of the cut"
            }
            (View::Scene | View::Plan, Tool::Section) => {
                "Drag the cut to move it, an end to adjust it, a corner to widen it   Left/Right: rotate   Up/Down: slide   Drag elsewhere: redraw"
            }
            (_, Tool::Identify) => {
                "Click a point: show its attributes   Drag: move the view   Esc: clear"
            }
            (View::Plan, Tool::Area) if self.crop_draft.is_empty() => {
                "Drag a rectangle, or click corners   Enter or double-click: close the area"
            }
            (View::Scene, Tool::Area) if self.crop_draft.is_empty() => {
                "Click corners on the points   Enter or double-click: close the area"
            }
            (_, Tool::Area) => {
                "Click more corners   Backspace: remove the last   Enter or double-click: close   Esc: cancel"
            }
            (View::Scene | View::Plan | View::Profile, Tool::Classify)
                if self.shape != crate::shapes::Shape::Outline && self.shape.uses_brush_size() =>
            {
                "Brush or stamp: paint or click over the points   [ ]: square, round   Shift+[ ]: size   Shift or Space + drag: pan   Alt + drag: orbit (3D)   Esc: clear"
            }
            (View::Scene | View::Plan | View::Profile, Tool::Classify)
                if self.shape != crate::shapes::Shape::Outline =>
            {
                "Drag to draw the shape   Enter: apply   Shift or Space + drag: pan   Alt + drag: orbit (3D)   Esc: clear"
            }
            (View::Plan, Tool::Classify)
                if self.cls_draft.is_empty() && self.selection.is_empty() =>
            {
                "Drag a rectangle, or click corners, around the points to change   Enter or double-click: close"
            }
            (View::Scene, Tool::Classify)
                if self.cls_draft.is_empty() && self.selection.is_empty() =>
            {
                "Click corners around the points to change   Enter or double-click: close"
            }
            (View::Scene | View::Plan, Tool::Classify) if !self.cls_draft.is_empty() => {
                "Click more corners   Backspace: remove the last   Enter or double-click: close   Esc: cancel"
            }
            (View::Scene | View::Plan, Tool::Classify) => {
                "Choose From and To, then Apply (Enter)   Esc: clear the selection   Ctrl+Z: undo"
            }
            (View::Profile, Tool::Navigate) => "Drag: pan   Pinch or scroll: zoom",
            (View::Profile, Tool::Classify) => {
                "Click: add a vertex   Drag a vertex: move it   Backspace: remove the last   Delete: start over   Enter: apply   Ctrl+Z: undo"
            }
            (View::Profile, Tool::Measure) => {
                "Click: place a vertex   Alt: toggle snap   Esc: end the line   Backspace: remove the last   Delete: clear all"
            }
            _ => "",
        }
    }

    pub fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.weak("F1: all shortcuts");
                    ui.separator();
                    ui.weak(self.key_hints());
                });
            });
        });
    }

    /// Point size as - / number / + : click the number to type a size.
    fn point_size_control(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Point size");
            if ui
                .add(egui::Button::new("-").min_size(egui::vec2(24.0, 0.0)))
                .on_hover_text("Smaller")
                .clicked()
            {
                self.point_size = (self.point_size - 0.5).max(1.0);
            }
            ui.add(
                egui::DragValue::new(&mut self.point_size)
                    .speed(0.0)
                    .range(1.0..=12.0)
                    .max_decimals(1),
            )
            .on_hover_text("Click to type a size, 1 to 12");
            if ui
                .add(egui::Button::new("+").min_size(egui::vec2(24.0, 0.0)))
                .on_hover_text("Larger")
                .clicked()
            {
                self.point_size = (self.point_size + 0.5).min(12.0);
            }
        });
    }

    /// Layers and Grid controls in the top left corner of a map pane.
    pub fn map_icons(&mut self, ui: &mut egui::Ui, pane: egui::Rect) {
        let rect =
            egui::Rect::from_min_size(pane.min + egui::vec2(10.0, 10.0), egui::vec2(34.0, 34.0));
        self.layers_anchor = egui::pos2(rect.min.x, rect.max.y + 6.0);
        let resp = ui
            .interact(
                rect,
                ui.scope_id().with("layers_icon"),
                egui::Sense::click(),
            )
            .on_hover_text(format!(
                "Layers: turn points and imagery on and off ({})",
                self.keymap.label(Command::Layers)
            ));
        if resp.clicked() {
            self.layers_open = !self.layers_open;
        }
        Self::paint_icon_background(ui, rect, self.layers_open, resp.hovered());
        let p = ui.painter();
        let grid = rect.translate(egui::vec2(40.0, 0.0));
        let response = ui
            .interact(grid, ui.scope_id().with("grid_icon"), egui::Sense::click())
            .on_hover_text(format!("Grid panel ({})", self.keymap.label(Command::Grid)));
        if response.clicked() {
            self.toggle_grid_panel();
        }
        Self::paint_icon_background(ui, grid, self.grid.show, response.hovered());
        let center = grid.center();
        let stroke = egui::Stroke::new(1.5, Color32::from_gray(225));
        for offset in [-9.0, -3.0, 3.0, 9.0] {
            p.hline(center.x - 9.0..=center.x + 9.0, center.y + offset, stroke);
            p.vline(center.x + offset, center.y - 9.0..=center.y + 9.0, stroke);
        }

        // Three stacked diamonds, like the usual "layers" glyph.
        let c = rect.center();
        let ink = Color32::from_gray(225);
        for (k, dy) in [(0, 7.0f32), (1, 0.0), (2, -7.0)] {
            let top = c + egui::vec2(0.0, dy - 5.0);
            let pts = vec![
                top,
                top + egui::vec2(10.0, 5.0),
                top + egui::vec2(0.0, 10.0),
                top + egui::vec2(-10.0, 5.0),
            ];
            if k == 2 {
                p.add(egui::Shape::convex_polygon(
                    pts,
                    ink,
                    egui::Stroke::new(1.0, ink),
                ));
            } else {
                p.add(egui::Shape::closed_line(pts, egui::Stroke::new(1.5, ink)));
            }
        }
    }

    fn paint_icon_background(ui: &egui::Ui, rect: egui::Rect, active: bool, hovered: bool) {
        let fill = if active {
            Color32::from_rgb(20, 90, 130)
        } else if hovered {
            Color32::from_gray(70)
        } else {
            Color32::from_rgba_unmultiplied(40, 40, 46, 220)
        };
        let p = ui.painter();
        p.rect_filled(rect, 6.0, fill);
        p.rect_stroke(
            rect,
            6.0,
            egui::Stroke::new(1.0, Color32::from_gray(90)),
            egui::StrokeKind::Inside,
        );
    }

    /// A house icon in the top right corner of a pane; zooms that view to all its points.
    pub fn home_icon(&mut self, ui: &mut egui::Ui, pane: egui::Rect, view: View) {
        let has_points = match view {
            View::Profile => self.profile.is_some(),
            _ => self.cloud.is_some(),
        };
        if !has_points {
            return;
        }
        let rect = egui::Rect::from_min_size(
            pane.right_top() + egui::vec2(-44.0, 10.0),
            egui::vec2(34.0, 34.0),
        );
        let resp = ui
            .interact(
                rect,
                ui.scope_id().with(("home_icon", crate::view_slot(view))),
                egui::Sense::click(),
            )
            .on_hover_text("Zoom to all");
        if resp.clicked() {
            self.zoom_to_all(view);
        }
        let fill = if resp.hovered() {
            Color32::from_gray(70)
        } else {
            Color32::from_rgba_unmultiplied(40, 40, 46, 220)
        };
        let p = ui.painter();
        p.rect_filled(rect, 6.0, fill);
        p.rect_stroke(
            rect,
            6.0,
            egui::Stroke::new(1.0, Color32::from_gray(90)),
            egui::StrokeKind::Inside,
        );
        let c = rect.center();
        let ink = egui::Stroke::new(1.8, Color32::from_gray(225));
        let at = |x: f32, y: f32| c + egui::vec2(x, y);
        // Roof, walls, door.
        p.add(egui::Shape::line(
            vec![at(-11.0, -0.5), at(0.0, -10.5), at(11.0, -0.5)],
            ink,
        ));
        p.add(egui::Shape::line(
            vec![at(-7.5, -2.5), at(-7.5, 10.0), at(7.5, 10.0), at(7.5, -2.5)],
            ink,
        ));
        p.add(egui::Shape::line(
            vec![at(-2.5, 10.0), at(-2.5, 3.0), at(2.5, 3.0), at(2.5, 10.0)],
            ink,
        ));
    }

    /// Fit everything visible into `view`. The 3D view keeps its viewing angle.
    fn zoom_to_all(&mut self, view: View) {
        let Some(cloud) = &self.cloud else { return };
        let mut min = [f32::MAX; 3];
        let mut max = [f32::MIN; 3];
        let mut take = |p: [f32; 3]| {
            for k in 0..3 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        };
        match view {
            View::Profile => {
                let Some(profile) = &self.profile else { return };
                for (k, &i) in profile.data.indices.iter().enumerate() {
                    let i = i as usize;
                    // The profile shows hidden classes, but not filtered or cropped points.
                    if cloud.flags[i] & self.exclude_flags == 0
                        && !self.outside_crop(cloud.positions[i])
                    {
                        take([profile.data.s[k], profile.data.z[k], 0.0]);
                    }
                }
            }
            _ => {
                for (i, p) in cloud.positions.iter().enumerate() {
                    if !self.point_hidden(i) {
                        take(*p);
                    }
                }
            }
        }
        if min[0] > max[0] {
            self.status = "No points are visible to zoom to".into();
            return;
        }
        match view {
            View::Scene => self.camera.request_frame(min, max),
            View::Plan => self
                .plan_cam
                .request_fit([min[0], min[1]], [max[0], max[1]]),
            View::Profile => {
                if let Some(profile) = &mut self.profile {
                    profile.cam.request_fit([min[0], min[1]], [max[0], max[1]]);
                }
            }
        }
    }

    /// Quick on/off switches for what is drawn (key Y).
    pub fn layers_window(&mut self, ctx: &egui::Context) {
        if !self.layers_open {
            return;
        }
        let mut open = self.layers_open;
        let has_image = self.imagery.loaded.is_some();
        let anchor = if self.layers_anchor == egui::Pos2::ZERO {
            ctx.content_rect().left_top() + egui::vec2(10.0, 54.0)
        } else {
            self.layers_anchor
        };
        egui::Window::new("Layers")
            .open(&mut open)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(anchor)
            .resizable(false)
            .show(ctx, |ui| {
                ui.checkbox(&mut self.imagery.show_points, "Points")
                    .on_hover_text("Plan and 3D views");
                ui.add_enabled_ui(has_image, |ui| {
                    ui.checkbox(&mut self.imagery.show_plan, "Imagery in plan");
                    ui.checkbox(&mut self.imagery.show_3d, "Imagery in 3D");
                    ui.horizontal(|ui| {
                        ui.label("Opacity");
                        ui.add(
                            egui::Slider::new(&mut self.imagery.opacity, 0.0..=1.0)
                                .show_value(true),
                        );
                    });
                });
                if !has_image {
                    ui.weak(format!(
                        "No imagery loaded. Press {} to add some.",
                        self.keymap.label(Command::Imagery)
                    ));
                }
                self.tile_layers(ui);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .button("Classes...")
                        .on_hover_text(format!(
                            "Turn individual classes on and off ({})",
                            self.keymap.label(Command::Points)
                        ))
                        .clicked()
                    {
                        self.points_open = true;
                    }
                    if ui
                        .button("Imagery...")
                        .on_hover_text(format!(
                            "Choose the imagery source ({})",
                            self.keymap.label(Command::Imagery)
                        ))
                        .clicked()
                    {
                        self.imagery.open = true;
                    }
                });
            });
        self.layers_open = open;
    }

    /// Turn classes on and off. Applies to the plan and 3D views; the profile always
    /// shows every point so a classify action never touches points you cannot see.
    pub fn points_window(&mut self, ctx: &egui::Context) {
        if !self.points_open {
            return;
        }
        let mut open = self.points_open;
        egui::Window::new("Points")
            .open(&mut open)
            .default_pos([120.0, 120.0])
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("All on").clicked() {
                        self.imagery.hidden = [false; 256];
                    }
                    if ui.button("All off").clicked() {
                        for &(c, _) in &self.class_counts {
                            self.imagery.hidden[c as usize] = true;
                        }
                    }
                    if ui.button("Hide ground").on_hover_text("Class 2").clicked() {
                        self.imagery.hidden[2] = true;
                    }
                });
                self.point_size_control(ui);
                ui.separator();
                if self.class_counts.is_empty() {
                    ui.weak("Open a file to list its classes");
                }
                let mut only: Option<u8> = None;
                egui::Grid::new("points_grid")
                    .num_columns(4)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        for &(class, n) in &self.class_counts {
                            let [r, g, b] = self.classes.color(class);
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                            ui.painter()
                                .rect_filled(rect, 2.0, Color32::from_rgb(r, g, b));
                            let mut visible = !self.imagery.hidden[class as usize];
                            if ui
                                .checkbox(&mut visible, self.classes.label(class))
                                .changed()
                            {
                                self.imagery.hidden[class as usize] = !visible;
                            }
                            ui.weak(group(n as u64));
                            if ui
                                .small_button("only")
                                .on_hover_text("Show just this class")
                                .clicked()
                            {
                                only = Some(class);
                            }
                            ui.end_row();
                        }
                    });
                if let Some(keep) = only {
                    for &(c, _) in &self.class_counts {
                        self.imagery.hidden[c as usize] = c != keep;
                    }
                }
                ui.separator();
                egui::CollapsingHeader::new(RichText::new("Exclude flagged points").strong())
                    .default_open(false)
                    .show(ui, |ui| {
                        for (bit, idx, name, tip) in [
                            (
                                FLAG_OVERLAP,
                                3usize,
                                "Overlap",
                                "The overlap flag (LAS 1.4), or class 12 in older files",
                            ),
                            (FLAG_WITHHELD, 2, "Withheld", "Points marked as deleted"),
                            (
                                FLAG_SYNTHETIC,
                                0,
                                "Synthetic",
                                "Points not from the lidar collection itself",
                            ),
                            (
                                FLAG_KEY_POINT,
                                1,
                                "Key-point",
                                "Points marked as model key-points",
                            ),
                        ] {
                            let n = self.flag_counts[idx];
                            let mut on = self.exclude_flags & bit != 0;
                            if ui
                                .checkbox(&mut on, format!("{name}  ({})", group(n as u64)))
                                .on_hover_text(tip)
                                .changed()
                            {
                                if on {
                                    self.exclude_flags |= bit;
                                } else {
                                    self.exclude_flags &= !bit;
                                }
                            }
                        }
                    });
                ui.weak("Applies to the 3D, plan and profile views, and to what Apply can change.");
            });
        self.points_open = open;
    }

    /// All attributes of the clicked point.
    pub fn identify_window(&mut self, ctx: &egui::Context) {
        let Some(id) = &self.identified else { return };
        let (Some(cloud), index) = (&self.cloud, id.index) else {
            return;
        };
        let class = cloud.classes[index];
        let mut rows: Vec<(String, String)> = Vec::new();
        if cloud.vpc_path().is_some()
            && let Some((tile, _)) = cloud.locate(index)
        {
            let name = tile
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            rows.push(("Tile".into(), name));
        }
        match &id.info {
            Ok(i) => {
                rows.push(("X".into(), format!("{:.3}", i.x)));
                rows.push(("Y".into(), format!("{:.3}", i.y)));
                rows.push(("Z".into(), format!("{:.3}", i.z)));
                let mut c = self.classes.label(class);
                if class != i.class_on_disk {
                    c.push_str(&format!(
                        "   (file has {}; unsaved change)",
                        self.classes.label(i.class_on_disk)
                    ));
                }
                rows.push(("Class".into(), c));
                rows.push(("Intensity".into(), i.intensity.to_string()));
                rows.push((
                    "Return".into(),
                    format!("{} of {}", i.return_number, i.number_of_returns),
                ));
                rows.push(("Scan angle".into(), format!("{:.1}\u{b0}", i.scan_angle)));
                rows.push((
                    "Scan direction".into(),
                    if i.scan_direction_right {
                        "left to right"
                    } else {
                        "right to left"
                    }
                    .into(),
                ));
                if i.edge_of_flight_line {
                    rows.push(("Edge of flight line".into(), "yes".into()));
                }
                rows.push(("Point source ID".into(), i.point_source_id.to_string()));
                rows.push(("User data".into(), i.user_data.to_string()));
                if let Some(t) = i.gps_time {
                    rows.push(("GPS time".into(), format!("{t:.6}")));
                }
                if let Some([r, g, b]) = i.rgb {
                    rows.push(("RGB".into(), format!("{r}, {g}, {b}")));
                }
                if let Some(n) = i.nir {
                    rows.push(("NIR".into(), n.to_string()));
                }
                let flags: Vec<&str> = [
                    (i.synthetic, "synthetic"),
                    (i.key_point, "key point"),
                    (i.withheld, "withheld"),
                    (i.overlap, "overlap"),
                ]
                .iter()
                .filter(|(on, _)| *on)
                .map(|(_, n)| *n)
                .collect();
                if !flags.is_empty() {
                    rows.push(("Flags".into(), flags.join(", ")));
                }
                if i.scanner_channel != 0 {
                    rows.push(("Scanner channel".into(), i.scanner_channel.to_string()));
                }
            }
            Err(e) => {
                // No file record available: show what is in memory.
                let p = cloud.positions[index];
                rows.push(("X".into(), format!("{:.3}", cloud.origin[0] + p[0] as f64)));
                rows.push(("Y".into(), format!("{:.3}", cloud.origin[1] + p[1] as f64)));
                rows.push(("Z".into(), format!("{:.3}", cloud.origin[2] + p[2] as f64)));
                rows.push(("Class".into(), self.classes.label(class)));
                rows.push(("Note".into(), format!("other attributes unavailable: {e}")));
            }
        }
        let text: String = rows.iter().map(|(k, v)| format!("{k}\t{v}\n")).collect();
        let mut open = true;
        let mut copy = false;
        let mut oblique = false;
        let spot = [cloud.positions[index][0], cloud.positions[index][1]];
        egui::Window::new("Identify")
            .open(&mut open)
            .default_pos([ctx.content_rect().right() - 330.0, 110.0])
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(format!("Point {}", group(index as u64)))
                        .strong()
                        .color(ACCENT),
                );
                ui.add_space(2.0);
                egui::Grid::new("identify_grid")
                    .num_columns(2)
                    .spacing([16.0, 3.0])
                    .show(ui, |ui| {
                        for (k, v) in &rows {
                            ui.weak(k);
                            ui.monospace(v);
                            ui.end_row();
                        }
                    });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .button("Copy")
                        .on_hover_text("Copy these values to the clipboard")
                        .clicked()
                    {
                        copy = true;
                    }
                    if ui
                        .button("Oblique viewer")
                        .on_hover_text("Open the oblique viewer at this point (O over any spot)")
                        .clicked()
                    {
                        oblique = true;
                    }
                });
            });
        if copy {
            ctx.copy_text(text);
        }
        if oblique {
            self.open_oblique(self.spot_in_active_view(spot));
        }
        if !open {
            self.identified = None;
        }
    }

    pub fn help_window(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        let mut open = self.show_help;
        // Tall content scrolls; the window can also be resized.
        let max_h = (ctx.content_rect().height() - 140.0).max(240.0);
        use Command::*;
        let key = |command| self.keymap.label(command);
        let views = [View3d, ViewPlan, ViewProfile].map(key).join(" / ");
        let tools = [Navigate, Identify, Area, Section, Classify, Measure]
            .map(key)
            .join(" / ");
        let profile = format!("3D, Plan, Profile ({} needs a cut)", key(ViewProfile));
        let settings = format!("{} or Ctrl+,", key(Settings));
        let mut change_keys = false;
        egui::Window::new("Keyboard shortcuts").open(&mut open).resizable(true).default_width(640.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Use the mouse with your left hand?");
                change_keys |= ui.button("Switch the keys in Settings").clicked();
            });
            ui.add_space(6.0);
            let section = |ui: &mut egui::Ui, title: &str, rows: &[(&str, &str)]| {
                ui.label(RichText::new(title).strong().color(ACCENT));
                egui::Grid::new(title).num_columns(2).spacing([24.0, 3.0]).show(ui, |ui| {
                    for (k, d) in rows {
                        ui.monospace(*k);
                        ui.label(*d);
                        ui.end_row();
                    }
                });
                ui.add_space(6.0);
            };
            section(ui, "Everywhere", &[
                (&views, &profile),
                (key(SwitchLayout), "Switch between one full-window view and the split layout"),
                (&tools, "Tools: Navigate, Identify, Area box, Section, Classify, Measure. In split view each pane keeps its own tool, and the keys act on the pane under the mouse"),
                (key(Layers), "Layers: turn points and imagery on and off"),
                (key(Oblique), "Open the oblique viewer at the spot under the mouse (enter your own link in the View menu first)"),
                (key(Points), "Points panel: turn classes on and off"),
                (key(Imagery), "Imagery panel"),
                (key(Rgb), "RGB or class colors in Plan and 3D (with Shift: in the profile)"),
                (key(Intensity), "Intensity or class colors in Plan and 3D (with Shift: in the profile)"),
                (key(EyeDome), "Eye-dome lighting in the 3D view (strength in Settings)"),
                (key(Grid), "Grid panel: choose Mark or Mark for later, then click cells. Closing the panel keeps the tool active. Esc stops marking."),
                (&settings, "Settings, including changing the shortcuts above"),
                ("Esc", "Step back: cancel, clear the point, close the profile and split view, clear the area box"),
                ("Delete", "Profile: clear the lines (Classify, Measure) or close it (Navigate, Identify)"),
                ("F1 or ?", "This window"),
                ("Drop a file", "Drag a .las, .laz or .vpc file onto the window to open it (asks first if there are unsaved edits)"),
                ("Ctrl+Z or Ctrl+Backspace", "Undo the last reclassification"),
                ("Ctrl+S or Ctrl+Enter", "Save"),
                ("Shift or Space + drag", "Pan (any tool)"),
                ("Pinch, or Ctrl + scroll", "Zoom"),
            ]);
            section(ui, "Any view", &[
                ("Switch sides", "In split view: put the profile on the other side"),
                ("Home icon, top right", "Zoom to all the visible points"),
            ]);
            section(ui, "3D view", &[
                ("Drag", "Orbit (Navigate tool)"),
                ("Ctrl + drag", "Draw a section without switching tools"),
            ]);
            section(ui, "Section (3D and Plan)", &[
                ("Drag", "Draw the cut line"),
                ("Drag the cut", "Slide it by hand; drag an end to move just that end, or a corner to change the width"),
                ("Click", "Confirm the width (when width is set by click)"),
                ("Esc", "Cancel the width step"),
                ("Left / Right", "Rotate the cut 1 degree (Shift: 5)"),
                ("Up / Down", "Slide the cut sideways 1 unit (Shift: 5)"),
            ]);
            section(ui, "Area box (3D and Plan)", &[
                ("Drag (Plan)", "Draw a rectangle"),
                ("Click", "Place a corner of a polygon"),
                ("Enter / double-click", "Close the area; only points inside are shown"),
                ("Backspace / Esc", "Remove the last corner / cancel"),
                ("Rectangle / Circle", "Pick the shape in the bar, then drag (3D: on the ground at the view height)"),
                ("Drag a corner handle", "Reshape an existing area box (Plan: on the map; 3D: on the top or bottom ring)"),
                ("Show: Inside / Outside / All", "Keep what is inside the box, hide it, or show everything"),
                ("Grow / Shrink", "Move every edge out or in by the margin"),
            ]);
            section(ui, "Classify (3D and Plan)", &[
                ("Drag (Plan)", "Draw a rectangle around the points to change"),
                ("Click", "Place a corner of an outline, on the points or in empty space"),
                ("Enter / double-click", "Close the outline and select the points under it"),
                ("Enter", "Then apply the class change to the selection"),
                ("Esc", "Cancel the outline, then clear the selection"),
            ]);
            section(ui, "Classify shapes (3D and Plan)", &[
                ("Rectangle / Circle", "Drag: corner to corner, or center to edge; then Apply"),
                ("Brush", "Paint over the points; strokes add up until applied"),
                ("Stamp", "Click: everything inside a circle or square of the brush size"),
                ("[  and  ]", "Square / round brush and stamp"),
                ("Shift+[  and  Shift+]", "Smaller / larger brush and stamp"),
                ("Shift or Space + drag", "Pan while a shape tool is active (Plan and 3D)"),
                ("Alt + drag", "Orbit the 3D view while a shape tool is active"),
                ("Apply on release", "Brush and stamp change the points as soon as you let go"),
            ]);
            section(ui, "Profile: Classify", &[
                ("Click", "Add a vertex to the classify line, which runs left to right"),
                ("Drag a vertex", "Move it"),
                ("Backspace", "Remove the vertex you clicked last"),
                ("Delete", "Clear the whole classify line"),
                ("Enter", "Apply the class change"),
            ]);
            section(ui, "Profile: Measure", &[
                ("Click", "Place a vertex of a reference line"),
                ("Alt", "Flip point snapping for one click"),
                ("Esc", "End the current line"),
                ("Backspace", "Remove the last vertex"),
                ("Delete", "Clear all reference lines"),
            ]);
            });
        });
        self.show_help = open && !change_keys;
        if change_keys {
            self.dialog.open = true;
            self.dialog.tab = Tab::Keyboard;
        }
    }
}

/// `1234567` as `1,234,567`.
pub fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
