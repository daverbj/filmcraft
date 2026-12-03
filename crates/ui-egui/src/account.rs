//! The ZorgSocial account, in one place: the header's account control (Sign in, or the signed-in
//! user's initial with their email and Sign out), the sign-in dialog, and the card the AI panels
//! (Direct Studio, Drama Studio, Retouch Studio) show while signed out. The rest of the editor needs
//! no account.
//!
//! Automation ids: `header.account`, `account.signOut`, `account.signIn.email`,
//! `account.signIn.password`, `account.signIn.token`, `account.signIn.useToken`,
//! `account.signIn.submit`, `account.signIn.cancel`, `<panel>.signIn` (a panel's Sign in button).

use egui::{Align2, Color32, Rect, Sense, Stroke, pos2, vec2};
use filmcraft_engine::zorg_studio as zs;
use serde_json::json;

use crate::FilmcraftApp;
use crate::icons::{self, Icon};
use crate::panels::zorg_studio::kit::{self, Pal, alpha, lerp};
use crate::theme::Tokens;

/// The signed-in user's email ("" for a token sign-in), or None when signed out.
pub fn signed_in(app: &FilmcraftApp) -> Option<String> {
    let st = zs::state(&app.session);
    st.account.signed_in().then(|| st.account.email.clone())
}

/// Open the sign-in dialog.
pub fn ask_sign_in(app: &mut FilmcraftApp) {
    app.ui.zorg.sign_in_open = true;
}

/// The header's account control, drawn with its right edge at `right`; returns its rectangle.
pub fn header_control(app: &mut FilmcraftApp, ui: &mut egui::Ui, right: f32, mid_y: f32) -> Rect {
    let pal = Pal::new(&app.tokens);
    let p = ui.painter().clone();
    match signed_in(app) {
        None => {
            let label = "Sign in";
            let g = p.layout_no_wrap(label.to_string(), Tokens::semibold(12.0), pal.text);
            let r = Rect::from_min_max(pos2(right - g.size().x - 22.0, mid_y - 12.0), pos2(right, mid_y + 12.0));
            let resp = ui.interact(r, egui::Id::unique("hdr-account"), Sense::click()).on_hover_text("Sign in to ZorgSocial to use the AI studios");
            kit::a11y(&resp, egui::Role::Button, true, "Sign in");
            app.auto.add("header.account", r, "Sign in");
            p.rect_filled(r, 12.0, if resp.hovered() { pal.card_hover } else { pal.card });
            p.rect_stroke(r, 12.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
            p.galley(pos2(r.min.x + 11.0, mid_y - g.size().y / 2.0), g, pal.text);
            if resp.clicked() {
                ask_sign_in(app);
            }
            r
        }
        Some(email) => {
            let c = pos2(right - 13.0, mid_y);
            let r = Rect::from_center_size(c, vec2(28.0, 28.0));
            let resp = ui.interact(r, egui::Id::unique("hdr-account"), Sense::click());
            kit::a11y(&resp, egui::Role::Button, true, "Account");
            app.auto.add("header.account", r, "Account");
            let initial = email.chars().next().map_or("Z".to_string(), |ch| ch.to_uppercase().to_string());
            kit::gradient_circle(&p, c, 12.0, lerp(pal.brand, pal.card, 0.25), lerp(pal.brand2, pal.card, 0.25));
            if resp.hovered() {
                p.circle_stroke(c, 13.5, Stroke::new(1.5, pal.brand));
            }
            p.text(c, Align2::CENTER_CENTER, initial, Tokens::semibold(11.0), Color32::WHITE);
            let env = filmcraft_zorg::Environment::current();
            let col = if env == filmcraft_zorg::Environment::Production { pal.success } else { pal.amber };
            p.circle_filled(c + vec2(9.0, 9.0), 4.0, pal.bg);
            p.circle_filled(c + vec2(9.0, 9.0), 2.8, col);
            let mut out = false;
            egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.set_min_width(220.0);
                ui.label(egui::RichText::new(if email.is_empty() { "Signed in with a token" } else { email.as_str() }).color(pal.text).strong());
                ui.label(egui::RichText::new(format!("{} · {}", env.label(), filmcraft_zorg::BASE_URL)).color(pal.faint).size(10.5));
                ui.separator();
                let b = ui.button("Sign out");
                app.auto.add("account.signOut", b.rect, "Sign out");
                if b.clicked() {
                    out = true;
                    ui.close();
                }
            });
            if out {
                sign_out(app);
            }
            r
        }
    }
}

pub fn sign_out(app: &mut FilmcraftApp) {
    if let Err(e) = app.session.execute("zorg.signOut", json!({})) {
        app.ui.status = e.to_string();
    }
    let d = &mut app.ui.zorg;
    d.models_asked.clear();
    d.assets_asked = false;
    d.sessions_asked = false;
    d.media_for.clear();
    d.account_open = false;
    d.selected.clear();
    d.thumbs_for.clear();
    app.ui.status = "Signed out of ZorgSocial".into();
}

fn submit(app: &mut FilmcraftApp) {
    let d = &app.ui.zorg;
    let p = if d.use_token { json!({"token": d.token.trim()}) } else { json!({"email": d.email.trim(), "password": d.password}) };
    let use_token = d.use_token;
    match app.session.execute("zorg.signIn", p) {
        Ok(r) => {
            let d = &mut app.ui.zorg;
            d.sign_in_job = r["job"].as_u64();
            d.sign_in_error = None;
            if use_token {
                d.token.clear();
            }
        }
        Err(e) => app.ui.zorg.sign_in_error = Some(e.to_string()),
    }
}

/// The sign-in dialog (while asked for); it closes by itself once signed in.
pub fn dialog(app: &mut FilmcraftApp, ctx: &egui::Context) {
    if !app.ui.zorg.sign_in_open {
        return;
    }
    if signed_in(app).is_some() {
        let d = &mut app.ui.zorg;
        d.sign_in_open = false;
        d.password.clear();
        d.models_asked.clear();
        d.assets_asked = false;
        app.ui.status = "Signed in to ZorgSocial".into();
        return;
    }
    let pal = Pal::new(&app.tokens);
    let busy = app.ui.zorg.sign_in_job.is_some();
    let mut close = false;
    let mut go = false;
    egui::Modal::new(egui::Id::unique("account-sign-in")).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let (hero, _) = ui.allocate_exact_size(vec2(340.0, 70.0), Sense::hover());
        let p = ui.painter();
        kit::logo(p, pos2(hero.center().x, hero.min.y + 22.0), 18.0);
        p.text(pos2(hero.center().x, hero.min.y + 56.0), Align2::CENTER_CENTER, "Sign in to ZorgSocial", Tokens::semibold(16.0), pal.text);
        ui.label(egui::RichText::new("Direct Studio, Drama Studio and Retouch Studio use your ZorgSocial account and credits.").color(pal.dim).size(11.5));
        let env = filmcraft_zorg::Environment::current();
        let col = if env == filmcraft_zorg::Environment::Production { pal.success } else { pal.amber };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(8.0, 14.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 3.0, col);
            ui.label(egui::RichText::new(format!("{} · {}", env.label(), filmcraft_zorg::BASE_URL)).color(pal.faint).size(10.5));
        });
        let d = &mut app.ui.zorg;
        if d.use_token {
            let f = kit::Field { id: "account-token", name: "Access token", hint: "Paste a Zorg access token", icon: Some(Icon::Lock), password: true };
            let r = kit::field(ui, &pal, &f, &mut d.token);
            app.auto.add("account.signIn.token", r.rect, "Access token");
        } else {
            let f = kit::Field { id: "account-email", name: "Email", hint: "you@company.com", icon: Some(Icon::Chat), password: false };
            let r = kit::field(ui, &pal, &f, &mut d.email);
            app.auto.add("account.signIn.email", r.rect, "Email");
            let f = kit::Field { id: "account-password", name: "Password", hint: "Password", icon: Some(Icon::Lock), password: true };
            let r = kit::field(ui, &pal, &f, &mut d.password);
            app.auto.add("account.signIn.password", r.rect, "Password");
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = true;
            }
        }
        if let Some(e) = &app.ui.zorg.sign_in_error {
            ui.label(egui::RichText::new(e).color(pal.danger).size(11.0));
        }
        let d = &app.ui.zorg;
        let ready = if d.use_token { !d.token.trim().is_empty() } else { d.email.contains('@') && !d.password.is_empty() };
        let label = if busy {
            "Signing in…"
        } else if d.use_token {
            "Continue with token"
        } else {
            "Sign in"
        };
        let r = kit::primary_button(ui, &pal, vec2(340.0, 38.0), label, None, ready && !busy, busy);
        app.auto.add("account.signIn.submit", r.rect, "Sign in");
        if r.clicked() {
            go = true;
        }
        ui.horizontal(|ui| {
            let other = if app.ui.zorg.use_token { "Use email and password instead" } else { "Signed up with Google? Use an access token" };
            let l = ui.link(egui::RichText::new(other).size(11.0));
            app.auto.add("account.signIn.useToken", l.rect, other);
            if l.clicked() {
                app.ui.zorg.use_token = !app.ui.zorg.use_token;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let c = ui.button("Cancel");
                app.auto.add("account.signIn.cancel", c.rect, "Cancel");
                if c.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        });
    });
    if go && !busy {
        let d = &app.ui.zorg;
        let ready = if d.use_token { !d.token.trim().is_empty() } else { d.email.contains('@') && !d.password.is_empty() };
        if ready {
            submit(app);
        }
    }
    if close {
        let d = &mut app.ui.zorg;
        d.sign_in_open = false;
        d.password.clear();
        d.sign_in_error = None;
    }
}

/// While signed out, an AI panel shows this instead of itself: what it does and a Sign in button.
/// Returns true when the panel is gated (the caller draws nothing else).
pub fn gate(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect, panel: &str, what: &str, id: &str) -> bool {
    if signed_in(app).is_some() {
        return false;
    }
    let pal = Pal::new(&app.tokens);
    ui.painter().rect_filled(rect, 0.0, pal.bg);
    let w = (rect.width() - 32.0).min(360.0);
    let card = Rect::from_center_size(pos2(rect.center().x, rect.min.y + (rect.height() * 0.4).max(130.0)), vec2(w, 200.0));
    let p = ui.painter();
    p.rect_filled(card, 12.0, pal.card);
    p.rect_stroke(card, 12.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    for (r, a) in [(34.0, 0.04), (26.0, 0.07)] {
        p.circle_filled(pos2(card.center().x, card.min.y + 40.0), r, alpha(pal.brand, a));
    }
    icons::paint(p, Rect::from_center_size(pos2(card.center().x, card.min.y + 40.0), vec2(22.0, 22.0)), Icon::Lock, pal.brand);
    p.text(pos2(card.center().x, card.min.y + 84.0), Align2::CENTER_CENTER, format!("Sign in to use {panel}"), Tokens::semibold(14.0), pal.text);
    let mut job = egui::text::LayoutJob::simple(what.to_string(), Tokens::ui(11.5), pal.dim, w - 40.0);
    job.halign = egui::Align::Center;
    let g = p.layout_job(job);
    p.galley(pos2(card.center().x, card.min.y + 100.0), g, pal.dim);
    let br = Rect::from_center_size(pos2(card.center().x, card.max.y - 30.0), vec2(160.0, 34.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(br));
    let r = kit::primary_button(&mut child, &pal, br.size(), "Sign in", Some(Icon::Lock), true, false);
    app.auto.add(&format!("{id}.signIn"), r.rect, "Sign in");
    if r.clicked() {
        ask_sign_in(app);
    }
    true
}
