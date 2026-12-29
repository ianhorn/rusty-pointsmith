//! File > Open from a web address: read a COPC file that lives on a web server, fetch only the
//! area you choose, and save it as a local file that is then opened like any other.
//!
//! The online file is only ever read. Edits are made to, and saved in, the local clip.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, RichText};
use pointsmith_core::online::{OnlineFile, OnlineInfo, was_cancelled};

use crate::App;
use crate::chrome::group;

/// The most points one clip may hold: they are all in memory while the clip is written.
const MAX_POINTS: u64 = 20_000_000;

/// The plain statement of what editing an online file means, shown before anything is fetched.
const EDITING_NOTE: &str = "The online file is read-only. Pointsmith fetches only the area you choose and saves it as a new file on this computer. You edit and save that file: nothing is uploaded, and the online file never changes. To edit, save the area locally; the new file holds only the area you chose, not the whole online file. To just look, view it without saving anything.";

/// A web file that the open cloud is a clip of.
pub(crate) struct OnlineSource {
    pub url: String,
    pub path: String,
    /// Fetched only to look at: no clip is kept and editing is off.
    pub view_only: bool,
}

enum Msg {
    Opened(Result<(Arc<Mutex<OnlineFile>>, OnlineInfo), String>),
    Estimate(Key, Result<u64, String>),
    Fetched(Result<(PathBuf, u64), String>),
}

/// The area and detail an estimate was made for.
type Key = ([i64; 4], Option<i64>);

#[derive(Default, PartialEq, Clone, Copy)]
enum Stage {
    #[default]
    Address,
    Checking,
    Choose,
    Fetching,
}

pub(crate) struct OnlineState {
    open: bool,
    stage: Stage,
    url: String,
    error: Option<String>,
    file: Option<Arc<Mutex<OnlineFile>>>,
    info: Option<OnlineInfo>,
    /// Center of the area, as a fraction of the file's width and height (north is up).
    center: [f64; 2],
    /// Side of the square area, as a percentage of the file's longer side.
    side_pct: f64,
    /// 0 is full detail; n is the spacing of the nth level of the file's index.
    detail: u32,
    /// The estimate for `estimated_for`, if one has come back.
    estimate: Option<Result<u64, String>>,
    estimated_for: Option<Key>,
    asking: Option<Key>,
    rx: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    auto_read: bool,
    auto_fetch: bool,
    /// The fetch in progress is for viewing only.
    viewing: bool,
    fetch_when_ready: bool,
}

impl Default for OnlineState {
    fn default() -> Self {
        Self {
            open: false,
            stage: Stage::Address,
            url: String::new(),
            error: None,
            file: None,
            info: None,
            center: [0.5, 0.5],
            side_pct: 10.0,
            detail: 0,
            estimate: None,
            estimated_for: None,
            asking: None,
            rx: None,
            cancel: Arc::default(),
            auto_read: false,
            auto_fetch: false,
            viewing: false,
            fetch_when_ready: false,
        }
    }
}

impl OnlineState {
    /// For trying the window: show it with this address already being read.
    pub(crate) fn start_with(&mut self, url: String) {
        self.url = url;
        self.auto_read = true;
        self.auto_fetch = std::env::var("LIDAR_ONLINE_FETCH").is_ok();
        self.viewing = std::env::var("LIDAR_ONLINE_FETCH").is_ok_and(|v| v == "view");
    }

    /// The spacing asked for, or None for everything.
    fn spacing(&self) -> Option<f64> {
        let info = self.info.as_ref()?;
        (self.detail > 0).then(|| info.spacing / f64::from(1u32 << (self.detail - 1)))
    }

    /// `[min_x, min_y, max_x, max_y]`, kept inside the file.
    fn area(&self) -> Option<[f64; 4]> {
        let info = self.info.as_ref()?;
        let (w, h) = (info.max[0] - info.min[0], info.max[1] - info.min[1]);
        let side = self.side_pct / 100.0 * w.max(h);
        let (cx, cy) = (
            info.min[0] + self.center[0] * w,
            info.min[1] + self.center[1] * h,
        );
        Some([
            (cx - side / 2.0).max(info.min[0]),
            (cy - side / 2.0).max(info.min[1]),
            (cx + side / 2.0).min(info.max[0]),
            (cy + side / 2.0).min(info.max[1]),
        ])
    }

    fn key(&self) -> Option<Key> {
        let a = self.area()?;
        Some((
            [
                (a[0] * 100.0) as i64,
                (a[1] * 100.0) as i64,
                (a[2] * 100.0) as i64,
                (a[3] * 100.0) as i64,
            ],
            self.spacing().map(|s| (s * 1000.0) as i64),
        ))
    }
}

/// A file name for the clip: the web file's name and where the area starts.
fn clip_name(url: &str, area: [f64; 4]) -> String {
    let file = url
        .split(['?', '#'])
        .next()
        .and_then(|u| u.rsplit('/').next())
        .unwrap_or("online");
    let lower = file.to_ascii_lowercase();
    let stem = ["copc.laz", "laz", "las"]
        .iter()
        .find_map(|e| lower.strip_suffix(&format!(".{e}")).map(str::len))
        .map_or(file, |n| &file[..n]);
    let stem: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{stem}_clip_{:.0}_{:.0}", area[0], area[1])
}

/// Where clips go: a folder under the app's own folder, so they are easy to find again.
fn clips_folder() -> Option<PathBuf> {
    let dir = crate::user_folder()?.join("Online clips");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn unused_path(folder: &std::path::Path, name: &str) -> PathBuf {
    let mut path = folder.join(format!("{name}.laz"));
    let mut n = 2;
    while path.exists() {
        path = folder.join(format!("{name}_{n}.laz"));
        n += 1;
    }
    path
}

impl App {
    pub(crate) fn open_online_window(&mut self) {
        let url = std::mem::take(&mut self.online.url);
        self.online = OnlineState {
            open: true,
            url,
            ..Default::default()
        };
    }

    /// Once a frame: collect finished work and show the window.
    pub(crate) fn online_window(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.online.auto_read) {
            self.online_check(ctx);
        }
        let mut messages = Vec::new();
        if let Some(rx) = &self.online.rx {
            loop {
                match rx.try_recv() {
                    Ok(m) => messages.push(m),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        if messages.is_empty()
                            && matches!(self.online.stage, Stage::Fetching | Stage::Checking)
                        {
                            messages.push(Msg::Fetched(Err(
                                "the transfer stopped unexpectedly".into()
                            )));
                        }
                        self.online.rx = None;
                        break;
                    }
                }
            }
        }
        for m in messages {
            self.online_message(ctx, m);
        }
        if !self.online.open {
            return;
        }

        let mut close = false;
        let mut check = false;
        let mut fetch = false;
        let mut view = false;
        let mut stop = false;
        let st = &mut self.online;
        let busy = matches!(st.stage, Stage::Checking | Stage::Fetching);
        egui::Modal::new(egui::Id::NULL.with("online_open")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Open from a web address");
            ui.add_space(4.0);
            egui::Frame::new()
                .fill(Color32::from_rgb(52, 46, 28))
                .corner_radius(4.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.label(RichText::new(EDITING_NOTE).color(Color32::from_rgb(240, 220, 160)));
                });
            ui.add_space(6.0);
            match st.stage {
                Stage::Address | Stage::Checking => {
                    ui.label("Address of a COPC file (ends in .copc.laz). The server must allow partial downloads.");
                    let edit = ui.add_enabled(
                        !busy,
                        egui::TextEdit::singleline(&mut st.url)
                            .hint_text("https://example.com/data/area.copc.laz")
                            .desired_width(f32::INFINITY),
                    );
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if st.stage == Stage::Address {
                        edit.request_focus();
                    }
                    if let Some(e) = &st.error {
                        ui.colored_label(Color32::from_rgb(220, 80, 80), e);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if busy {
                            ui.spinner();
                            ui.label("Reading the file's header...");
                        } else if (ui.add_enabled(!st.url.trim().is_empty(), egui::Button::new("Read the file")).clicked() || enter)
                            && !st.url.trim().is_empty()
                        {
                            check = true;
                        }
                        close |= ui.button("Cancel").clicked();
                    });
                }
                Stage::Choose | Stage::Fetching => {
                    let Some(info) = st.info.clone() else { return };
                    let fetching = st.stage == Stage::Fetching;
                    ui.label(format!(
                        "{} points. Pick the area to fetch: click or drag on the sketch to move it.",
                        group(info.points)
                    ));
                    // The file's extent, with the chosen area in it. North is up.
                    let (w, h) = (info.max[0] - info.min[0], info.max[1] - info.min[1]);
                    // As large as fits in 440 by 260, with the file's own proportions.
                    let fit = (440.0 / w.max(1e-9)).min(260.0 / h.max(1e-9)) as f32;
                    let (box_w, box_h) = (
                        (w as f32 * fit).clamp(60.0, 440.0),
                        (h as f32 * fit).clamp(60.0, 260.0),
                    );
                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(box_w, box_h),
                        if fetching { egui::Sense::hover() } else { egui::Sense::click_and_drag() },
                    );
                    if !fetching
                        && (resp.clicked() || resp.dragged())
                        && let Some(p) = resp.interact_pointer_pos()
                    {
                        st.center = [
                            f64::from(((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0)),
                            f64::from((1.0 - (p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0)),
                        ];
                    }
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 2.0, Color32::from_gray(30));
                    if let Some(a) = st.area() {
                        let to_screen = |x: f64, y: f64| {
                            egui::pos2(
                                rect.min.x + ((x - info.min[0]) / w.max(1e-9)) as f32 * rect.width(),
                                rect.max.y - ((y - info.min[1]) / h.max(1e-9)) as f32 * rect.height(),
                            )
                        };
                        let sel = egui::Rect::from_two_pos(to_screen(a[0], a[1]), to_screen(a[2], a[3]));
                        painter.rect_filled(sel, 0.0, Color32::from_rgba_unmultiplied(80, 170, 255, 60));
                        painter.rect_stroke(
                            sel,
                            0.0,
                            egui::Stroke::new(1.5, Color32::from_rgb(120, 200, 255)),
                            egui::StrokeKind::Inside,
                        );
                    }
                    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, Color32::from_gray(90)), egui::StrokeKind::Inside);
                    ui.add_enabled_ui(!fetching, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Size of the area");
                            ui.add(
                                egui::Slider::new(&mut st.side_pct, 1.0..=100.0)
                                    .logarithmic(true)
                                    .suffix("% of the file"),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Detail");
                            let label = |d: u32| {
                                if d == 0 {
                                    "Everything (full detail)".to_string()
                                } else {
                                    format!("About one point per {:.1}", info.spacing / f64::from(1u32 << (d - 1)))
                                }
                            };
                            egui::ComboBox::from_id_salt("online_detail")
                                .selected_text(label(st.detail))
                                .show_ui(ui, |ui| {
                                    for d in 0..=8 {
                                        ui.selectable_value(&mut st.detail, d, label(d));
                                    }
                                });
                        });
                    });
                    ui.add_space(4.0);
                    // The estimate for exactly what is chosen now.
                    let current = st.key();
                    let estimate = st.estimated_for.zip(current).filter(|(a, b)| a == b).and(st.estimate.clone());
                    let too_many = matches!(estimate, Some(Ok(n)) if n > MAX_POINTS);
                    match &estimate {
                        Some(Ok(n)) if too_many => {
                            ui.colored_label(
                                Color32::from_rgb(220, 140, 60),
                                format!("Up to {} points: too many to open at once (the limit is {}). Choose a smaller area or less detail.", group(*n), group(MAX_POINTS)),
                            );
                        }
                        Some(Ok(n)) => {
                            ui.label(format!("Up to {} points will be fetched.", group(*n)));
                        }
                        Some(Err(e)) => {
                            ui.colored_label(Color32::from_rgb(220, 80, 80), format!("Couldn't check the size: {e}"));
                        }
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Checking how many points that is...");
                            });
                        }
                    }
                    if let Some(e) = &st.error {
                        ui.colored_label(Color32::from_rgb(220, 80, 80), e);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if fetching {
                            ui.spinner();
                            ui.label("Fetching the points...");
                            stop |= ui.button("Stop").clicked();
                        } else {
                            let ready = matches!(estimate, Some(Ok(_))) && !too_many;
                            if ui
                                .add_enabled(ready, egui::Button::new("Save area locally and edit"))
                                .on_hover_text("Saves the area as a new file on this computer, then opens it for editing")
                                .clicked()
                            {
                                fetch = true;
                            }
                            if ui
                                .add_enabled(ready, egui::Button::new("View / stream"))
                                .on_hover_text("Look at the area straight from the web. Nothing is saved on this computer, and editing and saving are switched off")
                                .clicked()
                            {
                                view = true;
                            }
                            if ui.button("Other file").clicked() {
                                st.stage = Stage::Address;
                                st.info = None;
                                st.file = None;
                                st.error = None;
                            }
                            close |= ui.button("Cancel").clicked();
                        }
                    });
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                if st.stage == Stage::Fetching {
                    stop = true;
                } else {
                    close = true;
                }
            }
        });

        if stop {
            self.online.cancel.store(true, Ordering::Relaxed);
        }
        if close {
            self.online.open = false;
            self.online.rx = None;
        }
        if check {
            self.online_check(ctx);
        }
        if fetch || view {
            self.online.viewing = view;
            self.online_fetch(ctx);
        }
        self.online_estimate(ctx);
    }

    fn online_check(&mut self, ctx: &egui::Context) {
        let st = &mut self.online;
        let url = st.url.trim().to_string();
        st.error = None;
        st.stage = Stage::Checking;
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = OnlineFile::open(&url)
                .map(|f| {
                    let info = f.info().clone();
                    (Arc::new(Mutex::new(f)), info)
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Opened(result));
            ctx.request_repaint();
        });
        st.rx = Some(rx);
    }

    /// Ask for the size of what is chosen, when the choice has settled.
    fn online_estimate(&mut self, ctx: &egui::Context) {
        let st = &mut self.online;
        if !st.open || st.stage != Stage::Choose || st.asking.is_some() {
            return;
        }
        let (Some(key), Some(area), Some(file)) = (st.key(), st.area(), st.file.clone()) else {
            return;
        };
        if st.estimated_for == Some(key) || ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        let spacing = st.spacing();
        st.asking = Some(key);
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match file.lock() {
                Ok(mut f) => f.estimate(area, spacing).map_err(|e| e.to_string()),
                Err(_) => Err("the earlier request failed".into()),
            };
            let _ = tx.send(Msg::Estimate(key, result));
            ctx.request_repaint();
        });
        st.rx = Some(rx);
    }

    fn online_fetch(&mut self, ctx: &egui::Context) {
        let st = &mut self.online;
        let (Some(area), Some(file)) = (st.area(), st.file.clone()) else {
            return;
        };
        let folder = clips_folder();
        if folder.is_none() && !st.viewing {
            st.error = Some("Couldn't make a folder for the new file".into());
            return;
        }
        let folder = folder.unwrap_or_default();
        let dest = if st.viewing {
            // Read into memory and deleted at once, so nothing of it is kept.
            std::env::temp_dir().join(format!("pointsmith-view-{}.laz", std::process::id()))
        } else {
            unused_path(&folder, &clip_name(&st.url, area))
        };
        let spacing = st.spacing();
        st.error = None;
        st.stage = Stage::Fetching;
        st.cancel = Arc::default();
        let cancel = st.cancel.clone();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match file.lock() {
                Ok(mut f) => f
                    .fetch_clip(area, spacing, &dest, &cancel)
                    .map(|n| (dest, n))
                    .map_err(|e| {
                        if was_cancelled(&e) {
                            "Stopped".to_string()
                        } else {
                            e.to_string()
                        }
                    }),
                Err(_) => Err("the earlier request failed".into()),
            };
            let _ = tx.send(Msg::Fetched(result));
            ctx.request_repaint();
        });
        st.rx = Some(rx);
    }

    fn online_message(&mut self, ctx: &egui::Context, m: Msg) {
        let st = &mut self.online;
        match m {
            Msg::Opened(Ok((file, info))) => {
                st.center = [0.5, 0.5];
                st.file = Some(file);
                st.info = Some(info);
                st.estimate = None;
                st.estimated_for = None;
                st.asking = None;
                st.stage = Stage::Choose;
                st.fetch_when_ready = std::mem::take(&mut st.auto_fetch);
            }
            Msg::Opened(Err(e)) => {
                st.error = Some(e);
                st.stage = Stage::Address;
            }
            Msg::Estimate(key, r) => {
                st.asking = None;
                st.estimated_for = Some(key);
                st.estimate = Some(r);
                if std::mem::take(&mut st.fetch_when_ready) {
                    self.online_fetch(ctx);
                }
            }
            Msg::Fetched(Ok((path, n))) => {
                let viewing = st.viewing;
                st.open = false;
                st.stage = Stage::Address;
                let path = path.to_string_lossy().into_owned();
                self.online_source = Some(OnlineSource {
                    url: st.url.trim().to_string(),
                    path: path.clone(),
                    view_only: viewing,
                });
                self.status = if viewing {
                    format!("Fetched {} points for viewing", group(n))
                } else {
                    format!("Fetched {} points to {path}", group(n))
                };
                self.request_open(path);
            }
            Msg::Fetched(Err(e)) => {
                st.error = (e != "Stopped").then_some(e);
                st.stage = if st.info.is_some() {
                    Stage::Choose
                } else {
                    Stage::Address
                };
            }
        }
    }
}
