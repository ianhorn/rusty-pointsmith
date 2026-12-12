//! Checking GitHub for a newer release: from Help > Check for updates, and
//! quietly at startup (which can be turned off). Nothing is downloaded or
//! installed; the release page is opened in the browser.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use eframe::egui::{self, RichText};

use crate::App;

/// The latest published release (drafts and pre-releases are skipped by GitHub).
const LATEST_API: &str = "https://api.github.com/repos/ianhorn/rusty-pointsmith/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/ianhorn/rusty-pointsmith/releases";

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Release {
    pub version: String,
    pub url: String,
}

#[derive(Default)]
pub(crate) struct UpdateState {
    /// Set once the startup check has been started (or skipped).
    started: bool,
    pending: Option<Receiver<Result<Release, String>>>,
    /// The running check was asked for, so its result is shown whatever it is.
    manual: bool,
    /// A newer release, if one was found: shown as a button in the top bar.
    pub newer: Option<Release>,
    /// The result window: the latest release, or why it couldn't be checked.
    window: Option<Result<Release, String>>,
}

/// This build's version. `LIDAR_VERSION` pretends to be another one, to try the
/// "newer release" path.
fn current_version() -> String {
    std::env::var("LIDAR_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
}

/// "v1.2.3" or "1.2" as numbers that compare correctly; None for anything else.
fn parse_version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.trim().trim_start_matches(['v', 'V']).split('.');
    let mut out = [0u32; 3];
    out[0] = parts.next()?.parse().ok()?;
    for slot in out.iter_mut().skip(1) {
        let Some(p) = parts.next() else { break };
        *slot = p.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn is_newer(latest: &str, current: &str) -> bool {
    matches!((parse_version(latest), parse_version(current)), (Some(l), Some(c)) if l > c)
}

/// The release described by GitHub's reply.
fn parse_release(json: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let tag = v["tag_name"]
        .as_str()
        .ok_or("GitHub's reply has no version tag")?;
    if parse_version(tag).is_none() {
        return Err(format!(
            "The latest release's tag \"{tag}\" isn't a version number"
        ));
    }
    Ok(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        url: v["html_url"].as_str().unwrap_or(RELEASES_PAGE).to_string(),
    })
}

fn fetch_latest() -> Result<Release, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let body = agent
        .get(LATEST_API)
        .header("User-Agent", "rusty-pointsmith") // GitHub rejects requests without one
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    parse_release(&body)
}

impl App {
    /// Ask GitHub on a background thread; `manual` shows the answer in a window.
    pub(crate) fn check_for_updates(&mut self, ctx: &egui::Context, manual: bool) {
        self.update.manual |= manual;
        if self.update.pending.is_some() {
            return;
        }
        if manual {
            self.status = "Checking for updates...".into();
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch_latest());
            ctx.request_repaint();
        });
        self.update.pending = Some(rx);
    }

    /// Once a frame: start the startup check, collect results and show the window.
    pub(crate) fn update_checks(&mut self, ctx: &egui::Context) {
        if !self.update.started {
            self.update.started = true;
            if std::env::var("LIDAR_CHECK_UPDATE").is_ok() {
                self.check_for_updates(ctx, true);
            } else if self.check_updates {
                self.check_for_updates(ctx, false);
            }
        }
        if let Some(rx) = &self.update.pending {
            let result = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("the check stopped unexpectedly".to_string()))
                }
            };
            if let Some(result) = result {
                self.update.pending = None;
                if let Ok(r) = &result {
                    self.update.newer = is_newer(&r.version, &current_version()).then(|| r.clone());
                }
                // A failed or "up to date" startup check says nothing.
                if std::mem::take(&mut self.update.manual) {
                    if self.status == "Checking for updates..." {
                        self.status.clear();
                    }
                    self.update.window = Some(result);
                }
            }
        }
        self.update_window(ctx);
    }

    /// Show the window for the newer release already found (the top bar button).
    pub(crate) fn show_newer_release(&mut self) {
        self.update.window = self.update.newer.clone().map(Ok);
    }

    fn update_window(&mut self, ctx: &egui::Context) {
        let Some(result) = self.update.window.clone() else {
            return;
        };
        let current = current_version();
        let mut open_url: Option<String> = None;
        let mut close = false;
        egui::Modal::new(egui::Id::NULL.with("update_check")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            match &result {
                Ok(r) if is_newer(&r.version, &current) => {
                    ui.heading("A newer version is available");
                    ui.add_space(4.0);
                    ui.label(format!("Installed: {current}\nLatest: {}", r.version));
                    ui.label(
                        RichText::new("Save your edits and close the app before installing it.")
                            .weak(),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Open the download page").clicked() {
                            open_url = Some(r.url.clone());
                        }
                        close |= ui.button("Later").clicked();
                    });
                }
                Ok(_) => {
                    ui.heading("You're up to date");
                    ui.add_space(4.0);
                    ui.label(format!("Rusty Pointsmith {current} is the latest release."));
                    ui.add_space(8.0);
                    close |= ui.button("Close").clicked();
                }
                Err(e) => {
                    ui.heading("Couldn't check for updates");
                    ui.add_space(4.0);
                    ui.label(e);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Open the releases page").clicked() {
                            open_url = Some(RELEASES_PAGE.to_string());
                        }
                        close |= ui.button("Close").clicked();
                    });
                }
            }
            close |= ui.input(|i| i.key_pressed(egui::Key::Escape));
        });
        if let Some(url) = open_url {
            if let Err(e) = crate::oblique::open_in_browser(&url) {
                self.status = format!("Could not open the browser ({e}). Link: {url}");
            }
            close = true;
        }
        if close {
            self.update.window = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_as_numbers() {
        assert!(is_newer("v0.1.10", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("v0.1.2", "0.1.2"));
        assert!(!is_newer("0.1.1", "0.1.2"));
        assert!(!is_newer("nightly", "0.1.2"));
        assert_eq!(parse_version("1.2.3.4"), None);
    }

    #[test]
    fn reads_githubs_reply() {
        let r =
            parse_release(r#"{"tag_name":"v0.2.0","html_url":"https://example.test/r"}"#).unwrap();
        assert_eq!(
            r,
            Release {
                version: "0.2.0".into(),
                url: "https://example.test/r".into()
            }
        );
        assert!(parse_release(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_release(r#"{"tag_name":"latest"}"#).is_err());
    }
}
