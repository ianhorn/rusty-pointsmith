//! Help > Send feedback: report an issue on GitHub (a pre-filled "new issue" page opened in the
//! browser, which needs a GitHub account) or send a message straight to the author through a
//! Formspree form, with no account and no address shown in the app.

use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};

use crate::App;

const REPO_URL: &str = "https://github.com/ianhorn/rusty-pointsmith";
/// The Formspree form that receives messages (the part after `/f/` in its address).
const FORM_ID: &str = "xvkrvonr";
const DOCS_URL: &str = "https://ianhorn.github.io/rusty-pointsmith/";

#[derive(Default)]
pub(crate) struct FeedbackState {
    open: bool,
    /// The message form is showing, not the two choices.
    writing: bool,
    message: String,
    email: String,
    pending: Option<Receiver<Result<(), String>>>,
    /// What happened to the last send.
    result: Option<Result<(), String>>,
}

/// "Rusty Pointsmith 0.6.0 | windows x86_64": what a bug report needs first.
fn environment() -> String {
    format!(
        "Rusty Pointsmith {} | {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// `text` with everything but letters, digits and `-_.~` written as %XX, for a web address.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn issue_url() -> String {
    let body = format!(
        "**What happened?**\n\n\n**What did you expect?**\n\n\n**Steps to reproduce**\n1. \n\n---\nEnvironment: {}",
        environment()
    );
    format!("{REPO_URL}/issues/new?body={}", percent_encode(&body))
}

fn send(message: &str, email: &str) -> Result<(), String> {
    let text = format!(
        "{}\n\n---\nEnvironment: {}",
        message.trim_end(),
        environment()
    );
    let mut payload = serde_json::json!({
        "message": text,
        "_subject": "Rusty Pointsmith feedback",
        // A hidden field real forms leave empty; bots tend to fill every field.
        "_gotcha": "",
    });
    if !email.trim().is_empty() {
        payload["_replyto"] = email.trim().into();
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = agent
        .post(format!("https://formspree.io/f/{FORM_ID}"))
        .header("Accept", "application/json")
        // Formspree expects submissions to come from a page; the project's page is the nearest thing.
        .header("Referer", DOCS_URL)
        .header("User-Agent", "rusty-pointsmith")
        .content_type("application/json")
        .send(payload.to_string())
        .map_err(|e| e.to_string())?;
    if response.status().is_success() {
        return Ok(());
    }
    let code = response.status().as_u16();
    let body = response.body_mut().read_to_string().unwrap_or_default();
    Err(format!("Formspree returned {code}: {}", first_error(&body)))
}

/// The first error message in Formspree's reply, or the reply itself.
fn first_error(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["errors"][0]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.to_string())
}

impl App {
    pub(crate) fn open_documentation(&mut self) {
        if let Err(e) = crate::oblique::open_in_browser(DOCS_URL) {
            self.status = format!("Could not open the browser ({e}). Read the guide at {DOCS_URL}");
        }
    }

    pub(crate) fn open_feedback(&mut self) {
        self.feedback = FeedbackState {
            open: true,
            ..Default::default()
        };
    }

    /// Once a frame: collect a finished send and show the window.
    pub(crate) fn feedback_window(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.feedback.pending {
            match rx.try_recv() {
                Ok(r) => {
                    self.feedback.pending = None;
                    if r.is_ok() {
                        self.feedback.message.clear();
                    }
                    self.feedback.result = Some(r);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.feedback.pending = None;
                    self.feedback.result = Some(Err("the send stopped unexpectedly".into()));
                }
            }
        }
        if !self.feedback.open {
            return;
        }
        let mut close = false;
        let mut open_issue = false;
        let mut start_send = false;
        let f = &mut self.feedback;
        egui::Modal::new(egui::Id::NULL.with("feedback")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Send feedback");
            ui.add_space(6.0);
            let sent = matches!(f.result, Some(Ok(())));
            if sent {
                ui.label(RichText::new("Thanks, your feedback was sent.").color(Color32::from_rgb(60, 170, 90)));
                ui.add_space(8.0);
                close |= ui.button("Close").clicked();
            } else if !f.writing {
                ui.label("Report a bug or ask for a feature on GitHub (needs a GitHub account), or send a message without one.");
                ui.add_space(8.0);
                if ui
                    .button("Report an issue on GitHub")
                    .on_hover_text("Opens a new issue in your browser, with your version already filled in")
                    .clicked()
                {
                    open_issue = true;
                }
                ui.add_enabled_ui(!FORM_ID.is_empty(), |ui| {
                    if ui
                        .button("Send feedback directly")
                        .on_hover_text("Goes straight to the author. No account needed.")
                        .on_disabled_hover_text("Not set up yet")
                        .clicked()
                    {
                        f.writing = true;
                    }
                });
                ui.add_space(8.0);
                close |= ui.button("Cancel").clicked();
            } else {
                ui.label("Your message");
                ui.add_enabled(
                    f.pending.is_none(),
                    egui::TextEdit::multiline(&mut f.message)
                        .desired_rows(6)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);
                ui.label("Your email, if you'd like a reply (optional)");
                ui.add_enabled(
                    f.pending.is_none(),
                    egui::TextEdit::singleline(&mut f.email).desired_width(f32::INFINITY),
                );
                ui.label(
                    RichText::new(format!("Sent with it: {}", environment())).weak().small(),
                );
                if let Some(Err(e)) = &f.result {
                    ui.colored_label(Color32::from_rgb(220, 80, 80), format!("Couldn't send that: {e}"));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = f.pending.is_none() && !f.message.trim().is_empty();
                    if ui.add_enabled(ready, egui::Button::new("Send")).clicked() {
                        start_send = true;
                    }
                    if f.pending.is_some() {
                        ui.spinner();
                        ui.label("Sending...");
                    } else {
                        if ui.button("Back").clicked() {
                            f.writing = false;
                            f.result = None;
                        }
                        close |= ui.button("Cancel").clicked();
                    }
                });
            }
            close |= f.pending.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape));
        });
        if start_send && !FORM_ID.is_empty() {
            let (message, email) = (self.feedback.message.clone(), self.feedback.email.clone());
            let (tx, rx) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(send(&message, &email));
                ctx.request_repaint();
            });
            self.feedback.pending = Some(rx);
            self.feedback.result = None;
        }
        if open_issue {
            let url = issue_url();
            match crate::oblique::open_in_browser(&url) {
                Ok(()) => close = true,
                Err(e) => {
                    self.status = format!(
                        "Could not open the browser ({e}). Report issues at {REPO_URL}/issues"
                    );
                    close = true;
                }
            }
        }
        if close {
            self.feedback.open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_for_a_web_address() {
        assert_eq!(percent_encode("a b&c\n\u{e9}"), "a%20b%26c%0A%C3%A9");
        assert_eq!(percent_encode("Az09-_.~"), "Az09-_.~");
    }

    #[test]
    fn the_issue_link_carries_the_version() {
        let url = issue_url();
        assert!(url.starts_with("https://github.com/ianhorn/rusty-pointsmith/issues/new?body="));
        assert!(url.contains(&percent_encode(env!("CARGO_PKG_VERSION"))));
        assert!(!url.contains(' ') && !url.contains('\n'));
    }

    #[test]
    fn reads_formspree_errors() {
        assert_eq!(
            first_error(r#"{"errors":[{"message":"bad form"}]}"#),
            "bad form"
        );
        assert_eq!(first_error("plain"), "plain");
    }
}
