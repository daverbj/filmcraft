//! Zorg Drama Studio's update prompt (macOS): a newer release on GitHub is offered at start and from
//! Help ▸ Check for Updates, with its notes; "Update now" downloads, checks and installs it (engine
//! `update.install`), then "Restart now" opens the new version. The suite's own updater stays off
//! in this fork (it only accepts its own signing team). While the app stays open it checks again
//! every hour; a version found then is announced by a notice in the corner (and a bounce of the
//! Dock icon when the app is in the background), not by a window over the user's work.

use egui::vec2;

/// How often a running app checks again, in seconds.
const RECHECK: f64 = 3600.0;
use serde_json::json;

use crate::FilmcraftApp;
use crate::panels::zorg_studio::kit::{self, Pal};

/// The update prompt's own state between frames.
#[derive(Default)]
pub(crate) struct Prompt {
    /// This app updates itself from Zorg Drama Studio's releases (not a Nightly build).
    pub(crate) enabled: bool,
    /// Check once at start (release builds).
    pub(crate) at_start: bool,
    started: bool,
    /// The window shows: a check the user asked for, or a newer version found.
    pub(crate) open: bool,
    /// Asked from the menu: also say when there is nothing new, or the check failed.
    asked: bool,
    /// "Later": not offered again until the next start.
    later: Option<String>,
    /// When "Restart now" appeared: a click must start after it.
    ready_at: Option<f64>,
    /// When the next check is due (seconds since the app started).
    next_check: f64,
    /// The checks after the one at start: what they find is announced by the notice.
    background: bool,
    /// The version the notice announces (once per version).
    noticed: Option<String>,
}

fn exec(app: &mut FilmcraftApp, command: &str, p: serde_json::Value) {
    if let Err(e) = app.session.execute(command, p) {
        app.ui.status = format!("Updates: {e}");
    }
}

/// Help ▸ Check for Updates.
pub(crate) fn check_now(app: &mut FilmcraftApp) {
    app.updates_rt.zorg.asked = true;
    app.updates_rt.zorg.open = true;
    app.updates_rt.zorg.later = None;
    exec(app, "update.check", json!({}));
}

/// Each frame: the check at start, a few seconds in (not to slow the first frames).
pub(crate) fn tick(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let p = &mut app.updates_rt.zorg;
    let now = ctx.input(|i| i.time);
    if p.at_start && !p.started && now > 4.0 {
        p.started = true;
        p.next_check = now + RECHECK;
        exec(app, "update.check", json!({}));
        return;
    }
    if !p.started || now < p.next_check {
        // wake up for the next check even when nothing else repaints
        if p.started {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64((p.next_check - now).max(1.0)));
        }
        return;
    }
    p.next_check = now + RECHECK;
    let busy = {
        let st = filmcraft_engine::zorg_studio::state(&app.session);
        st.update.checking || !st.update.phase.is_empty()
    };
    // not while the window is open or an update is under way
    if !busy && !app.updates_rt.zorg.open {
        app.updates_rt.zorg.background = true;
        exec(app, "update.check", json!({}));
    }
}

pub(crate) fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let u = filmcraft_engine::zorg_studio::state(&app.session).update.clone();
    let p = &mut app.updates_rt.zorg;
    // a newer version found by the check at start opens the window, unless skipped or put off
    let offered = u.latest.as_ref().filter(|r| !u.skipped && p.later.as_deref() != Some(r.version.as_str()));
    // ... once no other dialog is up (the recovery prompt at start comes first)
    let other_dialog = ctx.memory(|m| m.top_modal_layer()).is_some();
    if !p.open && !p.asked && u.phase.is_empty() {
        match announce(p.background, p.noticed.as_deref(), offered.map(|r| r.version.as_str()), other_dialog) {
            Announce::Window => p.open = true,
            Announce::Notice(version) => {
                // found while the user works: a notice, and the Dock icon bounces if they are elsewhere
                p.noticed = Some(version);
                if !ctx.input(|i| i.focused) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                }
            }
            Announce::Nothing => {}
        }
    }
    if !p.open {
        if let Some(r) = offered.filter(|r| p.noticed.as_deref() == Some(r.version.as_str())) {
            let version = r.version.clone();
            notice(app, &ctx, &version);
        }
        return;
    }
    let working = matches!(u.phase.as_str(), "downloading" | "verifying" | "installing");
    if u.phase == "ready" {
        if p.ready_at.is_none() {
            p.ready_at = Some(ctx.input(|i| i.time));
        }
    } else {
        p.ready_at = None;
    }
    if working {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
    let pal = Pal::new(&app.tokens());
    let mut action: Option<&str> = None;
    let modal = egui::Modal::new(egui::Id::unique("zorg-update")).show(&ctx, |ui| {
        ui.set_width(460.0);
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let current = filmcraft_engine::app_update::CURRENT;
        match (&u.latest, u.checking) {
            (_, true) => {
                ui.label(egui::RichText::new("Checking for updates…").color(pal.text).size(15.0).strong());
                ui.add(egui::Spinner::new());
            }
            (None, false) => {
                let (title, body) = match &u.error {
                    Some(e) => ("Could not check for updates", e.clone()),
                    None => ("You're up to date", format!("Zorg Drama Studio {current} is the latest version.")),
                };
                ui.label(egui::RichText::new(title).color(pal.text).size(15.0).strong());
                ui.add(egui::Label::new(egui::RichText::new(body).color(pal.dim).size(11.5)).wrap());
                button(app, ui, "update.close", "OK", true, &mut action, "close");
            }
            (Some(r), false) => {
                let title = match u.phase.as_str() {
                    "ready" => "Update installed".to_string(),
                    "failed" => "The update did not install".to_string(),
                    _ => format!("Zorg Drama Studio {} is available", r.version),
                };
                ui.label(egui::RichText::new(title).color(pal.text).size(15.0).strong());
                ui.label(egui::RichText::new(format!("You have {current}.")).color(pal.dim).size(11.5));
                match u.phase.as_str() {
                    "ready" => {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("Restart to start using {}. Save your work first if you want to keep it.", r.version))
                                    .color(pal.text)
                                    .size(12.0),
                            )
                            .wrap(),
                        );
                    }
                    "failed" => {
                        ui.add(egui::Label::new(egui::RichText::new(u.error.clone().unwrap_or_default()).color(pal.danger).size(11.5)).wrap());
                    }
                    "downloading" => {
                        ui.add(egui::ProgressBar::new(u.progress).show_percentage().text(format!("Downloading… {:.0}%", u.progress * 100.0)));
                    }
                    "verifying" => {
                        ui.add(egui::ProgressBar::new(1.0).text("Checking the download and its signature…"));
                    }
                    "installing" => {
                        ui.add(egui::ProgressBar::new(1.0).text("Installing…"));
                    }
                    _ => {}
                }
                if !r.notes.trim().is_empty() && u.phase != "ready" {
                    ui.label(egui::RichText::new("What's new").color(pal.dim).size(11.0).strong());
                    egui::Frame::new().fill(pal.well).corner_radius(6.0).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                            crate::panels::drama_studio::markdown(ui, &r.notes, pal.text, 11.5);
                        });
                    });
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| match u.phase.as_str() {
                    "ready" => {
                        button(app, ui, "update.restart", "Restart now", true, &mut action, "restart");
                        button(app, ui, "update.later", "Later", true, &mut action, "close");
                    }
                    "downloading" | "verifying" | "installing" => {
                        ui.label(egui::RichText::new("You can keep working while it installs.").color(pal.faint).size(10.5));
                    }
                    "failed" => {
                        button(app, ui, "update.retry", "Try again", true, &mut action, "install");
                        if !r.page.is_empty() {
                            button(app, ui, "update.page", "Download from GitHub", true, &mut action, "page");
                        }
                        button(app, ui, "update.close", "Close", true, &mut action, "close");
                    }
                    _ => {
                        button(app, ui, "update.install", "Update now", true, &mut action, "install");
                        button(app, ui, "update.later", "Later", true, &mut action, "later");
                        button(app, ui, "update.skip", "Skip this version", true, &mut action, "skip");
                    }
                });
            }
        }
    });
    if modal.should_close() && !working && action.is_none() {
        action = Some(if u.latest.is_some() && u.phase.is_empty() { "later" } else { "close" });
    }
    let version = u.latest.as_ref().map(|r| r.version.clone()).unwrap_or_default();
    match action {
        Some("install") => exec(app, "update.install", json!({})),
        Some("later") => {
            app.updates_rt.zorg.later = Some(version);
            app.updates_rt.zorg.open = false;
            app.updates_rt.zorg.asked = false;
        }
        Some("skip") => {
            exec(app, "update.skip", json!({"version": version}));
            app.updates_rt.zorg.open = false;
            app.updates_rt.zorg.asked = false;
        }
        Some("page") => {
            if let Some(url) = u.latest.as_ref().map(|r| r.page.clone()) {
                crate::links::open(app, &ctx, &url);
            }
        }
        Some("restart") => {
            // only a click made on the button itself, not one still under way when it appeared
            let fresh = app.updates_rt.zorg.ready_at.is_some_and(|t| ctx.input(|i| i.time) - t > 0.4);
            if let (true, Some(path)) = (fresh, u.installed.clone()) {
                restart_into(app, &ctx, &path);
            }
        }
        Some(_) => {
            app.updates_rt.zorg.open = false;
            app.updates_rt.zorg.asked = false;
        }
        None => {}
    }
}

/// How a version on offer is announced.
#[derive(Debug, PartialEq)]
enum Announce {
    Nothing,
    /// The update window (the check at start found it).
    Window,
    /// A new corner notice for this version (a later check found it while the user works).
    Notice(String),
}

/// `offered`: the version on offer (not skipped, not put off); `noticed`: the one the notice shows.
fn announce(background: bool, noticed: Option<&str>, offered: Option<&str>, other_dialog: bool) -> Announce {
    match offered {
        None => Announce::Nothing,
        Some(v) if background => {
            if noticed == Some(v) {
                Announce::Nothing
            } else {
                Announce::Notice(v.to_string())
            }
        }
        Some(_) if other_dialog => Announce::Nothing,
        Some(_) => Announce::Window,
    }
}

/// The corner notice of a version found while the app was open: see it (the update window), or later.
fn notice(app: &mut FilmcraftApp, ctx: &egui::Context, version: &str) {
    let pal = Pal::new(&app.tokens());
    let mut action: Option<&str> = None;
    let title = format!("Zorg Drama Studio {version} is available");
    egui::Area::new(egui::Id::unique("zorg-update-notice")).anchor(egui::Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0)).order(egui::Order::Foreground).show(
        ctx,
        |ui| {
            egui::Frame::popup(ui.style()).fill(pal.card).stroke(egui::Stroke::new(1.0, pal.border)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                ui.set_max_width(300.0);
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                let t = ui.label(egui::RichText::new(&title).color(pal.text).size(13.0).strong());
                kit::a11y(&t, egui::Role::Label, true, &title);
                ui.label(egui::RichText::new("A new version is ready to install.").color(pal.dim).size(11.5));
                ui.horizontal(|ui| {
                    button(app, ui, "update.notice.open", "See update", true, &mut action, "open");
                    button(app, ui, "update.notice.later", "Later", true, &mut action, "later");
                });
            });
        },
    );
    match action {
        Some("open") => {
            app.updates_rt.zorg.noticed = None;
            app.updates_rt.zorg.open = true;
        }
        Some(_) => {
            app.updates_rt.zorg.noticed = None;
            app.updates_rt.zorg.later = Some(version.to_string());
        }
        None => {}
    }
}

fn button(app: &mut FilmcraftApp, ui: &mut egui::Ui, id: &str, label: &str, enabled: bool, action: &mut Option<&'static str>, does: &'static str) {
    // its own id: "Restart now" takes the place of "Update now", and with a shared (positional) id
    // the click that started the update would also count for it
    let b = ui.push_id(id, |ui| ui.add_enabled(enabled, egui::Button::new(label).min_size(vec2(96.0, 30.0)))).inner;
    kit::a11y(&b, egui::Role::Button, enabled, label);
    app.auto.add(id, b.rect, label);
    if b.clicked() {
        *action = Some(does);
    }
}

/// Open the new version once this one has quit, then quit (the usual close: unsaved work is asked
/// about first; if the user cancels, the new version starts next time).
fn restart_into(app: &mut FilmcraftApp, ctx: &egui::Context, path: &str) {
    let pid = std::process::id();
    let script = format!("while /bin/kill -0 {pid} 2>/dev/null; do /bin/sleep 0.5; done; /usr/bin/open \"$0\"");
    match std::process::Command::new("/bin/sh").args(["-c", &script, path]).spawn() {
        Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        Err(e) => app.ui.status = format!("Updates: could not restart ({e}); quit and open Zorg Drama Studio again"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Announce, announce};

    #[test]
    fn a_version_found_while_working_is_a_notice_once_and_at_start_a_window() {
        // at start: the window, once no other dialog is up
        assert_eq!(announce(false, None, Some("0.22.0"), false), Announce::Window);
        assert_eq!(announce(false, None, Some("0.22.0"), true), Announce::Nothing);
        // later: a notice instead of a window over the work, announced once per version
        assert_eq!(announce(true, None, Some("0.22.0"), false), Announce::Notice("0.22.0".into()));
        assert_eq!(announce(true, Some("0.22.0"), Some("0.22.0"), false), Announce::Nothing);
        assert_eq!(announce(true, Some("0.22.0"), Some("0.23.0"), false), Announce::Notice("0.23.0".into()));
        assert_eq!(announce(true, None, None, false), Announce::Nothing);
    }
}
