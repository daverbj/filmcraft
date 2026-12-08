//! Retouch Studio panel: ask an AI editor to edit clips, with the selected clip (or, with none
//! selected, the clip it judges the request is about), using editor commands and AI models
//! (Gemini Omni, MiniMax). The engine follows the conversation (`retouch.*`); every frame this panel
//! runs the actions the agent asked for (`retouch.pump`).
//!
//! Automation ids: `retouch.model`, `retouch.model.<id>`, `retouch.new`, `retouch.input`,
//! `retouch.send`, `retouch.stop`, `retouch.result.<n>`; conversations: `retouch.list`,
//! `retouch.session.<n>`, `retouch.session.<n>.rename`, `retouch.session.<n>.delete`,
//! `retouch.title`.

use std::collections::HashSet;

use egui::{Rect, Sense, Stroke, pos2, vec2};
use filmcraft_engine::retouch_studio::RetouchState;
use filmcraft_engine::zorg_studio as zs;
use filmcraft_zorg::retouch::RetouchEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::drama_studio::{Btn, small_button};
use super::zorg_studio::kit::{self, Pal, alpha};
use crate::FilmcraftApp;
use crate::icons::{self, Icon};
use crate::theme::Tokens;

/// What the panel keeps between frames.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RetouchDraft {
    /// The request being typed.
    pub text: String,
    /// The reference whose note is being written, and the note so far.
    #[serde(skip)]
    pub note: Option<(String, String)>,
    /// The ZorgSocial media picker is open; its kind ("" all) and search.
    #[serde(skip)]
    pub library_open: bool,
    #[serde(skip)]
    pub library_kind: String,
    #[serde(skip)]
    pub library_search: String,
    /// The list the previews were last asked for (its length and first file).
    #[serde(skip)]
    pub thumbs_for: String,
    /// The image shown large in the picker (from the library, or one a paid step sends).
    #[serde(skip)]
    pub viewing: Option<filmcraft_zorg::MediaJob>,
    /// The approval whose media previews were asked for.
    #[serde(skip)]
    pub thumbs_for_approval: String,
    #[serde(skip)]
    pub models_asked: bool,
    #[serde(skip)]
    pub error: Option<String>,
    /// The conversation list is showing (instead of the open conversation).
    #[serde(skip)]
    pub list_open: bool,
    #[serde(skip)]
    pub list_asked: bool,
    /// The conversation whose Delete was clicked once (a second click deletes it).
    #[serde(skip)]
    pub confirm_delete: Option<String>,
    /// The conversation being renamed and the name being typed.
    #[serde(skip)]
    pub renaming: Option<(String, String)>,
}

fn exec(app: &mut FilmcraftApp, cmd: &str, p: Value) -> Option<Value> {
    match app.session.execute(cmd, p) {
        Ok(v) => Some(v),
        Err(e) => {
            let mut text = e.to_string();
            if super::drama_studio::unreachable(&text) {
                text = super::drama_studio::unreachable_text("try again");
            }
            app.ui.status = format!("Retouch Studio: {text}");
            app.ui.retouch.error = Some(text);
            None
        }
    }
}

/// A layout with Drama Studio saved before Retouch Studio existed gets it once, beside Drama Studio.
/// That it was added is kept with the saved workspaces, so a user who then closes it keeps it closed;
/// a layout without Drama Studio is left as saved. Called at launch, once the layout is back.
pub fn introduce(app: &mut FilmcraftApp) {
    use crate::dock::{LayoutExt, PanelKind};
    const ID: &str = "RetouchStudio";
    if app.workspaces.introduced.iter().any(|p| p == ID) || !app.ui.dock.contains(&PanelKind::DramaStudio) {
        return;
    }
    if !app.ui.dock.contains(&PanelKind::RetouchStudio) {
        app.ui.dock.open_near(PanelKind::RetouchStudio, PanelKind::DramaStudio);
    }
    let mut next = app.workspaces.clone();
    next.introduced.push(ID.to_string());
    if let Err(e) = app.set_workspaces(next) {
        app.ui.status = e;
    }
}

/// Every frame: load the models once, run the actions the agent asked for, keep drawing while it works.
pub fn follow(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let (signed_in, work, running, resume) = {
        let st = zs::state(&app.session);
        (st.account.signed_in(), st.retouch.has_work(), st.retouch.running, st.retouch.resume)
    };
    if !signed_in {
        return;
    }
    // an opened conversation that is still working: follow it again (its approvals, its actions)
    if resume && !running {
        exec(app, "retouch.resume", json!({}));
    }
    if !app.ui.retouch.models_asked {
        app.ui.retouch.models_asked = true;
        exec(app, "retouch.models", json!({}));
    }
    if work {
        exec(app, "retouch.pump", json!({}));
    }
    if running || work {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    if zs::available()
        && crate::account::gate(
            app,
            ui,
            rect,
            "Retouch Studio",
            "Edit your clips with an AI editor: trims, effects, sound, and AI edits with Gemini Omni, MiniMax and lip sync.",
            "retouch",
        )
    {
        return;
    }
    let pal = Pal::new(&app.tokens);
    ui.painter().rect_filled(rect, 0.0, pal.bg);
    let (signed_in, st) = {
        let s = zs::state(&app.session);
        (s.account.signed_in(), s.retouch.clone())
    };
    let inner = rect.shrink(12.0);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    let wide = inner.width() >= SIDEBAR_W + 600.0;
    header(app, &mut ui, &pal, &st, wide);
    if !signed_in {
        ui.add_space(12.0);
        ui.label(egui::RichText::new("Sign in to ZorgSocial (the account button at the top right) to use Retouch Studio.").color(pal.dim));
        return;
    }
    // the conversations, as in Direct Studio: a sidebar beside the conversation when the panel is wide,
    // a drawer over it when narrow (it closes on a pick, New, or a click outside)
    let body = Rect::from_min_max(pos2(inner.min.x, ui.cursor().min.y + 4.0), inner.max);
    let list = app.ui.retouch.list_open;
    let main_rect = if list && wide { Rect::from_min_max(pos2(body.min.x + SIDEBAR_W + 12.0, body.min.y), body.max) } else { body };
    {
        let mut mui = ui.new_child(egui::UiBuilder::new().max_rect(main_rect).id_salt("retouch-main").layout(egui::Layout::top_down(egui::Align::Min)));
        main(app, &mut mui, &pal, &st);
    }
    if list && wide {
        let side = Rect::from_min_size(body.min, vec2(SIDEBAR_W, body.height()));
        list_box(app, &mut ui, side, &pal, &st, false);
    } else if list {
        // a drawer over a dimmed conversation
        let backdrop = ui.interact(body, egui::Id::unique("retouch-drawer-backdrop"), Sense::click());
        ui.painter().rect_filled(body, 10.0, alpha(egui::Color32::BLACK, if pal.light { 0.25 } else { 0.5 }));
        let dw = (body.width() - 40.0).min(SIDEBAR_W + 40.0);
        let drawer = Rect::from_min_size(body.min, vec2(dw, body.height()));
        list_box(app, &mut ui, drawer, &pal, &st, true);
        if backdrop.clicked() && !ui.input(|i| i.pointer.interact_pos().is_some_and(|q| drawer.contains(q))) {
            app.ui.retouch.list_open = false;
        }
    }
}

/// Width of the conversations sidebar (as Direct Studio's sessions).
const SIDEBAR_W: f32 = 260.0;

/// The conversations list in its box (sidebar or drawer).
fn list_box(app: &mut FilmcraftApp, ui: &mut egui::Ui, r: Rect, pal: &Pal, st: &RetouchState, drawer: bool) {
    let p = ui.painter().clone();
    p.rect_filled(r, 12.0, kit::lerp(pal.bg, pal.card, 0.8));
    p.rect_stroke(r, 12.0, Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    // a click inside the list is not a click on the backdrop
    let _ = ui.interact(r, egui::Id::unique("retouch-list-bg"), Sense::click());
    let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(8.0)).id_salt("retouch-list").layout(egui::Layout::top_down(egui::Align::Min)));
    lui.set_clip_rect(r.intersect(ui.clip_rect()));
    conversations(app, &mut lui, pal, st, drawer);
}

/// The open conversation: the clip chip, the feed, proposed cuts and the composer.
fn main(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState) {
    let pal = *pal;
    ui.add_space(4.0);
    target_chip(app, ui, &pal);
    if let Some(e) = app.ui.retouch.error.clone().or_else(|| st.error.clone()) {
        let r = ui.label(egui::RichText::new(e).color(pal.danger).size(11.0));
        if r.clicked() {
            app.ui.retouch.error = None;
        }
    }
    ui.add_space(6.0);
    // the conversation gets what the proposed cuts and the composer leave, at the heights they really
    // took on the last frame (nothing is guessed, so nothing overlaps or is pushed out)
    let key = egui::Id::unique("retouch-bottom-heights");
    let (cuts_h, composer_h) = ui.ctx().data(|d| d.get_temp::<(f32, f32)>(key)).unwrap_or((0.0, 96.0));
    let cards = !st.cuts.is_empty() || !st.approvals.is_empty();
    let cuts_h = if cards { cuts_h.max(if st.cuts.is_empty() { 90.0 } else { 120.0 }) + 6.0 } else { 0.0 };
    let feed_h = (ui.available_height() - composer_h - cuts_h - 6.0).max(60.0);
    let mut place = None;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), feed_h), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_min_height(feed_h);
        place = feed(ui, &pal, st);
    });
    if let Some(url) = place {
        exec(app, "drama.use", json!({"url": url, "name": "Retouch Studio edit", "then": "play"}));
    }
    let mut measured_cuts = 0.0;
    // a paid AI step waiting for the user's go-ahead comes first: the agent is stopped on it
    if let Some(a) = st.approvals.first() {
        ui.add_space(6.0);
        measured_cuts += approval_card(app, ui, &pal, a, st) + 6.0;
    }
    if !st.cuts.is_empty() {
        ui.add_space(6.0);
        measured_cuts += cuts_card(app, ui, &pal, st);
    }
    ui.add_space(6.0);
    let measured_composer = composer(app, ui, &pal, st);
    library_picker(app, &ui.ctx().clone(), &pal, st);
    let now = (measured_cuts, measured_composer);
    if ui.ctx().data(|d| d.get_temp::<(f32, f32)>(key)) != Some(now) {
        ui.ctx().data_mut(|d| d.insert_temp(key, now));
        ui.ctx().request_repaint();
    }
}

/// A paid AI step the agent wants to run: what it does and its estimated credits, approved or declined
/// by the user before anything is spent. Steps on this computer (editor commands, Clean Voice) never ask.
/// What a paid step sends, to check before approving: the prompt in full (selectable) and each piece
/// of media with its preview; a click shows a picture large, or plays a video or sound in full.
fn sent_detail(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, a: &filmcraft_zorg::retouch::Approval, st: &RetouchState) {
    if !a.prompt.is_empty() {
        ui.label(egui::RichText::new("Prompt sent to the AI").color(pal.dim).size(10.5).strong());
        egui::Frame::new().fill(pal.well).corner_radius(6.0).inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt(("retouch-approval-prompt", &a.action)).max_height(110.0).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&a.prompt).color(pal.text).size(11.0)).wrap().selectable(true));
            });
        });
    }
    if a.media.is_empty() {
        return;
    }
    // previews of what is sent: fetched once per approval
    if app.ui.retouch.thumbs_for_approval != a.action {
        app.ui.retouch.thumbs_for_approval = a.action.clone();
        exec(app, "retouch.libraryThumbs", json!({}));
    }
    ui.label(egui::RichText::new(format!("Media sent ({})", a.media.len())).color(pal.dim).size(10.5).strong());
    let ctx = ui.ctx().clone();
    let mut budget = 4u32;
    let mut open: Option<&filmcraft_zorg::retouch::SentMedia> = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for (n, m) in a.media.iter().enumerate() {
            let (tile, resp) = ui.allocate_exact_size(vec2(132.0, 104.0), Sense::click());
            let p = ui.painter();
            p.rect_filled(tile, 6.0, if resp.hovered() { alpha(pal.brand, 0.10) } else { pal.well });
            let pic = Rect::from_min_size(tile.min + vec2(6.0, 6.0), vec2(120.0, 62.0));
            let tex = (m.kind != "audio")
                .then(|| st.library_thumbs.get(&m.url))
                .flatten()
                .and_then(|path| super::zorg_studio::thumb_texture(app, &ctx, path, None, &mut budget));
            match tex {
                Some(t) => {
                    let sz = t.size_vec2();
                    let fit = (pic.width() / sz.x).min(pic.height() / sz.y);
                    p.image(t.id(), Rect::from_center_size(pic.center(), sz * fit), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
                }
                None => icons::paint(p, Rect::from_center_size(pic.center(), vec2(18.0, 18.0)), kind_icon(&m.kind), pal.dim),
            }
            if m.kind != "image" {
                icons::paint(p, Rect::from_center_size(pic.center(), vec2(22.0, 22.0)), Icon::Play, egui::Color32::from_white_alpha(220));
            }
            let title = if m.name.is_empty() { m.label.clone() } else { format!("{} · {}", m.label, m.name) };
            kit::text_line(p, pos2(tile.min.x + 6.0, tile.min.y + 80.0), egui::Align2::LEFT_CENTER, &title, Tokens::ui(10.5), pal.text, 120.0);
            if !m.note.is_empty() {
                kit::text_line(
                    p,
                    pos2(tile.min.x + 6.0, tile.min.y + 95.0),
                    egui::Align2::LEFT_CENTER,
                    &format!("“{}”", m.note),
                    Tokens::ui(9.5),
                    pal.dim,
                    120.0,
                );
            }
            let what = format!("{title}, {}; open it", m.kind);
            let resp = resp.on_hover_text(if m.kind == "image" { "See the whole picture" } else { "Play it in full in the Source monitor" });
            kit::a11y(&resp, egui::Role::Button, true, &what);
            app.auto.add(&format!("retouch.approval.media.{n}"), tile, &what);
            if resp.clicked() {
                open = Some(m);
            }
        }
    });
    if let Some(m) = open {
        let kind = filmcraft_zorg::MediaKind::parse(&m.kind).unwrap_or(filmcraft_zorg::MediaKind::Image);
        let name = if m.name.is_empty() { m.label.clone() } else { m.name.clone() };
        if kind == filmcraft_zorg::MediaKind::Image {
            app.ui.retouch.viewing =
                Some(filmcraft_zorg::MediaJob { job: String::new(), name, kind, url: m.url.clone(), thumb: Some(m.url.clone()), created: String::new() });
            app.ui.retouch.library_open = true;
        } else if exec(app, "zorg.importAssets", json!({"assets": [{"url": m.url, "name": name, "kind": kind.id()}], "then": "play"})).is_some() {
            app.ui.status = "Retouch Studio: playing it in the Source monitor".into();
        }
    }
}

fn approval_card(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, a: &filmcraft_zorg::retouch::Approval, st: &RetouchState) -> f32 {
    let frame = egui::Frame::new().fill(alpha(pal.amber, 0.08)).stroke(Stroke::new(1.0, alpha(pal.amber, 0.55))).corner_radius(10.0).inner_margin(10.0);
    let cost = a.credits.map_or_else(|| "cost not estimated".to_string(), |c| format!("~{c} credits"));
    let short = a.balance.zip(a.credits).is_some_and(|(b, c)| b < c as f64);
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Approve this AI step?").color(pal.text).size(12.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(&cost).color(pal.amber).size(11.5).strong());
            });
        });
        ui.add(egui::Label::new(egui::RichText::new(&a.what).color(pal.text).size(11.5)).wrap());
        let mut detail = if a.basis.is_empty() { String::new() } else { format!("Estimate for {}", a.basis) };
        if let Some(b) = a.balance {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(&format!("balance {b:.0} credits"));
        }
        if !detail.is_empty() {
            ui.label(egui::RichText::new(detail).color(pal.dim).size(10.5));
        }
        if short {
            ui.label(egui::RichText::new("Not enough credits for this step: top up or decline.").color(pal.danger).size(10.5));
        }
        sent_detail(app, ui, pal, a, st);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let yes = small_button(ui, pal, &format!("Approve · {cost}"), Some(Icon::Sparkle), !short, Btn::Primary)
                .on_hover_text("Run this step; the credits it really uses are charged");
            app.auto.add("retouch.approve", yes.rect.intersect(ui.clip_rect()), "Approve");
            if yes.clicked() {
                exec(app, "retouch.approve", json!({"action": a.action, "approved": true}));
            }
            let no = small_button(ui, pal, "Decline", Some(Icon::Close), true, Btn::Quiet)
                .on_hover_text("Do not run it; the agent stops and asks what to do instead");
            app.auto.add("retouch.decline", no.rect.intersect(ui.clip_rect()), "Decline");
            if no.clicked() {
                exec(app, "retouch.approve", json!({"action": a.action, "approved": false}));
            }
        });
    });
    shown.response.rect.height()
}

/// Cuts the agent proposes: marked in red on the timeline; the user unticks any to keep, then applies
/// the rest (one undo step) or discards them all. A row moves the playhead to its cut.
fn cuts_card(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState) -> f32 {
    let ticked: Vec<_> = st.cuts.iter().filter(|c| !c.keep).collect();
    let shorter: f64 = ticked.iter().map(|c| c.seconds()).sum();
    let frame = egui::Frame::new().fill(alpha(pal.danger, 0.06)).stroke(Stroke::new(1.0, alpha(pal.danger, 0.45))).corner_radius(10.0).inner_margin(10.0);
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("{} · {} cuts proposed", st.cuts_title, st.cuts.len())).color(pal.text).size(12.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(format!("−{shorter:.1} s")).color(pal.danger).size(11.5).strong());
            });
        });
        ui.label(egui::RichText::new("Marked in red on the timeline. Untick any you want to keep, then apply.").color(pal.dim).size(10.5));
        let mut toggle = None;
        let mut seek = None;
        egui::ScrollArea::vertical().id_salt("retouch-cuts").max_height(150.0).show(ui, |ui| {
            for (n, c) in st.cuts.iter().enumerate() {
                ui.horizontal(|ui| {
                    let mut on = !c.keep;
                    let b = ui.checkbox(&mut on, "");
                    kit::a11y(&b, egui::Role::CheckBox, true, &format!("Cut {}", c.label));
                    app.auto.add(&format!("retouch.cut.{n}"), b.rect.intersect(ui.clip_rect()), "Cut");
                    if b.changed() {
                        toggle = Some(n);
                    }
                    let at = format!("{} – {}", clock(c.start), clock(c.end));
                    let color = if c.keep { pal.faint } else { pal.text };
                    let r = ui
                        .add(egui::Label::new(egui::RichText::new(format!("{at}   {}", c.label)).color(color).size(11.5)).sense(Sense::click()))
                        .on_hover_text("Show this cut on the timeline");
                    if r.clicked() {
                        seek = Some(c.start);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(format!("{:.1} s", c.seconds())).color(pal.faint).size(10.5));
                    });
                });
            }
        });
        if let Some(n) = toggle {
            exec(app, "retouch.toggleCut", json!({"index": n}));
        }
        if let Some(t) = seek {
            app.session.set_playhead(filmcraft_time::Tick(t as i64));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let label = if ticked.is_empty() { "Apply (nothing ticked)".to_string() } else { format!("Apply {} cuts", ticked.len()) };
            let a = small_button(ui, pal, &label, Some(Icon::Sparkle), true, Btn::Primary)
                .on_hover_text("Make the ticked cuts; the timeline closes up (one undo step)");
            app.auto.add("retouch.cuts.apply", a.rect.intersect(ui.clip_rect()), "Apply cuts");
            if a.clicked() {
                exec(app, "retouch.applyCuts", json!({}));
            }
            let d = small_button(ui, pal, "Discard", Some(Icon::Close), true, Btn::Quiet).on_hover_text("Keep the timeline as it is and remove the markers");
            app.auto.add("retouch.cuts.discard", d.rect.intersect(ui.clip_rect()), "Discard cuts");
            if d.clicked() {
                exec(app, "retouch.discardCuts", json!({}));
            }
        });
    });
    shown.response.rect.height()
}

/// Sequence time as m:ss.s.
fn clock(ticks: u64) -> String {
    let s = ticks as f64 / 254_016_000_000.0;
    format!("{}:{:04.1}", (s / 60.0).floor() as u64, s % 60.0)
}

fn header(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState, wide: bool) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(18.0, 22.0), Sense::hover());
        icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(15.0, 15.0)), Icon::Sparkle, pal.brand);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(egui::RichText::new("Retouch Studio").font(Tokens::semibold(15.0)).color(pal.text));
            let title = st.session.as_ref().map(|c| c.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| "New conversation".into());
            ui.add(egui::Label::new(egui::RichText::new(title).color(pal.faint).size(10.5)).truncate());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let r = small_button(ui, pal, "New", Some(Icon::Plus), !st.running, Btn::Quiet).on_hover_text("Start a new conversation");
            app.auto.add("retouch.new", r.rect.intersect(ui.clip_rect()), "New conversation");
            if r.clicked() && exec(app, "retouch.new", json!({})).is_some() {
                app.ui.retouch.error = None;
                // the new conversation shows at once: a drawer over it closes (a sidebar stays beside it)
                if !wide {
                    app.ui.retouch.list_open = false;
                }
            }
            model_menu(app, ui, pal, st);
            let open = app.ui.retouch.list_open;
            let r = small_button(ui, pal, "", Some(Icon::ListView), true, if open { Btn::Accent } else { Btn::Quiet }).on_hover_text(if open {
                "Back to the conversation"
            } else {
                "Your conversations"
            });
            kit::a11y(&r, egui::Role::Button, true, if open { "Back to the conversation" } else { "Your conversations" });
            app.auto.add("retouch.list", r.rect.intersect(ui.clip_rect()), "Conversations");
            if r.clicked() {
                let d = &mut app.ui.retouch;
                d.list_open = !open;
                d.confirm_delete = None;
                d.renaming = None;
                if d.list_open {
                    // fresh each time it opens (another device may have added some)
                    d.list_asked = false;
                }
            }
        });
    });
}

/// The user's conversations: open one to carry on, rename it, or delete it (two clicks).
fn conversations(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState, drawer: bool) {
    if !app.ui.retouch.list_asked {
        app.ui.retouch.list_asked = true;
        exec(app, "retouch.sessions", json!({}));
    }
    ui.add_space(6.0);
    ui.label(egui::RichText::new("Your conversations").color(pal.dim).size(11.0));
    let Some(list) = st.sessions.clone() else {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(12.0).color(pal.brand));
            ui.label(egui::RichText::new("Loading…").color(pal.dim).size(11.0));
        });
        return;
    };
    if list.is_empty() {
        ui.label(egui::RichText::new("No conversations yet. Ask for an edit to start one.").color(pal.faint).size(11.5));
        return;
    }
    let current = st.session.as_ref().map(|c| c.id.clone());
    let mut open = None;
    let mut delete = None;
    let mut rename = None;
    egui::ScrollArea::vertical().id_salt("retouch-sessions").auto_shrink([false, false]).show(ui, |ui| {
        for (n, c) in list.iter().enumerate() {
            let here = current.as_deref() == Some(c.id.as_str());
            let frame = egui::Frame::new()
                .fill(if here { alpha(pal.brand, 0.10) } else { pal.card })
                .stroke(Stroke::new(1.0, if here { alpha(pal.brand, 0.5) } else { pal.border }))
                .corner_radius(8.0)
                .inner_margin(8.0);
            let resp = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                let editing = app.ui.retouch.renaming.as_ref().filter(|(id, _)| *id == c.id).is_some();
                if editing {
                    ui.horizontal(|ui| {
                        let text = &mut app.ui.retouch.renaming.as_mut().map(|(_, t)| t);
                        if let Some(t) = text {
                            let r = ui.add(egui::TextEdit::singleline(*t).desired_width(ui.available_width() - 120.0));
                            r.request_focus();
                            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let save = small_button(ui, pal, "Save", None, true, Btn::Primary);
                            let cancel = small_button(ui, pal, "Cancel", None, true, Btn::Quiet);
                            if enter || save.clicked() {
                                rename = Some((c.id.clone(), t.trim().to_string()));
                            }
                            if cancel.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                rename = Some((String::new(), String::new()));
                            }
                        }
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    let title = if c.title.is_empty() { "Untitled conversation" } else { c.title.as_str() };
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 150.0).max(80.0));
                        ui.add(egui::Label::new(egui::RichText::new(title).color(pal.text).size(12.5)).truncate());
                        let model = st.models.iter().find(|m| m.id == c.model).map_or(c.model.as_str(), |m| m.name.as_str());
                        ui.label(egui::RichText::new(format!("{} · {}", when(&c.updated_at), model)).color(pal.faint).size(10.5));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let asking = app.ui.retouch.confirm_delete.as_deref() == Some(c.id.as_str());
                        let d = small_button(ui, pal, if asking { "Delete?" } else { "" }, Some(Icon::Trash), !(here && st.running), Btn::Quiet)
                            .on_hover_text(if asking { "Click again to delete this conversation for good" } else { "Delete" });
                        kit::a11y(&d, egui::Role::Button, true, if asking { "Confirm delete" } else { "Delete conversation" });
                        app.auto.add(&format!("retouch.session.{n}.delete"), d.rect.intersect(ui.clip_rect()), "Delete");
                        if d.clicked() {
                            if asking {
                                delete = Some(c.id.clone());
                            } else {
                                app.ui.retouch.confirm_delete = Some(c.id.clone());
                            }
                        }
                        let r = small_button(ui, pal, "Rename", None, true, Btn::Quiet);
                        app.auto.add(&format!("retouch.session.{n}.rename"), r.rect.intersect(ui.clip_rect()), "Rename");
                        if r.clicked() {
                            app.ui.retouch.renaming = Some((c.id.clone(), c.title.clone()));
                        }
                    });
                });
            });
            let row = resp.response.rect;
            app.auto.add(&format!("retouch.session.{n}"), row.intersect(ui.clip_rect()), "Open conversation");
            let click = ui.interact(row, ui.scope_id().with(("retouch-session", n)), Sense::click());
            if click.clicked() && app.ui.retouch.renaming.is_none() && !st.running {
                open = Some(c.id.clone());
            }
            if click.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.add_space(4.0);
        }
    });
    if let Some((id, title)) = rename {
        app.ui.retouch.renaming = None;
        if !id.is_empty() && !title.is_empty() {
            exec(app, "retouch.rename", json!({"id": id, "title": title}));
        }
    }
    if let Some(id) = delete {
        app.ui.retouch.confirm_delete = None;
        exec(app, "retouch.delete", json!({"id": id}));
    }
    if let Some(id) = open
        && exec(app, "retouch.open", json!({"id": id})).is_some()
    {
        // as in Direct Studio: a drawer closes on a pick, a sidebar stays open beside the conversation
        if drawer {
            app.ui.retouch.list_open = false;
        }
        app.ui.retouch.error = None;
    }
}

/// When a conversation last changed, from its ISO time: "3 Dec 2026, 08:19 UTC".
fn when(iso: &str) -> String {
    let parsed =
        chrono::DateTime::parse_from_rfc3339(iso).map(|t| t.naive_utc()).or_else(|_| chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f"));
    parsed.map(|t| t.format("%-d %b %Y, %H:%M UTC").to_string()).unwrap_or_default()
}

/// The model the conversation runs on: a dropdown of the frontier models the service lists.
fn model_menu(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState) {
    let shown = st
        .models
        .iter()
        .find(|m| m.id == st.model)
        .map_or_else(|| if st.model.is_empty() { "Model".to_string() } else { st.model.clone() }, |m| m.name.clone());
    let r = small_button(ui, pal, &shown, Some(Icon::ChevronDown), !st.running && !st.models.is_empty(), Btn::Quiet)
        .on_hover_text("The AI model that plans and makes the edits");
    kit::a11y(&r, egui::Role::ComboBox, !st.running, &format!("Model, {shown}"));
    app.auto.add("retouch.model", r.rect.intersect(ui.clip_rect()), "Model");
    let mut chosen = None;
    egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClick).show(|ui| {
        for m in &st.models {
            let label = format!("{}  ·  {}", m.name, m.maker);
            let picked = ui.selectable_label(m.id == st.model, egui::RichText::new(label).color(pal.text));
            if picked.clicked() {
                chosen = Some(m.id.clone());
            }
        }
    });
    if let Some(id) = chosen {
        exec(app, "retouch.setModel", json!({"model": id}));
    }
}

/// What the request applies to: the selected clips, or the agent's choice, as a chip.
fn target_chip(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal) {
    let mut names: Vec<String> = {
        let s = &app.session;
        let seq = s.active_sequence();
        s.state
            .selection
            .iter()
            .filter_map(|c| seq.and_then(|q| q.video_tracks.iter().chain(&q.audio_tracks).flat_map(|t| &t.items).find(|x| x.id == *c)))
            .filter_map(|clip| s.project.item(clip.item).map(|i| i.name.clone()))
            .collect()
    };
    // a video clip and its linked sound are one clip to the user
    names.dedup();
    let (label, color, tip) = match names.as_slice() {
        [] => {
            ("Auto: the AI picks the clip".to_string(), pal.dim, "No clip selected: the AI works on the clip your request names, else the one at the playhead")
        }
        [one] => (short(one, 48), pal.brand, "The selected clip"),
        [first, rest @ ..] => (format!("{} +{}", short(first, 36), rest.len()), pal.brand, "The selected clips"),
    };
    let g = ui.painter().layout_no_wrap(label.clone(), Tokens::ui(11.0), color);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 30.0, 22.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 11.0, alpha(color, 0.10));
    p.rect_stroke(r, 11.0, Stroke::new(1.0, alpha(color, 0.35)), egui::StrokeKind::Inside);
    icons::paint(
        p,
        Rect::from_center_size(egui::pos2(r.min.x + 12.0, r.center().y), vec2(10.0, 10.0)),
        if names.is_empty() { Icon::Sparkle } else { Icon::Film },
        color,
    );
    p.galley(egui::pos2(r.min.x + 22.0, r.center().y - g.size().y / 2.0), g, color);
    resp.on_hover_text(tip);
}

/// "Copy" under a message: its whole text to the clipboard (a drag over the text copies a part).
fn copy_button(ui: &mut egui::Ui, pal: &Pal, text: &str, seq: u64, right: bool) {
    let layout = if right { egui::Layout::right_to_left(egui::Align::Min) } else { egui::Layout::left_to_right(egui::Align::Min) };
    ui.with_layout(layout, |ui| {
        if !right {
            ui.add_space(30.0);
        }
        let copied_key = egui::Id::unique(("retouch-copied", seq));
        let now = ui.input(|i| i.time);
        let copied = ui.ctx().data(|d| d.get_temp::<f64>(copied_key)).is_some_and(|t| now - t < 1.5);
        let label = if copied { "Copied" } else { "Copy" };
        let b = ui.add(egui::Button::new(egui::RichText::new(label).size(10.5).color(if copied { pal.success } else { pal.faint })).frame(false));
        let b = b.on_hover_text("Copy this message");
        kit::a11y(&b, egui::Role::Button, true, "Copy message");
        if b.clicked() {
            ui.ctx().copy_text(text.to_string());
            ui.ctx().data_mut(|d| d.insert_temp(copied_key, now));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(1600));
        }
    });
}

fn kind_icon(kind: &str) -> Icon {
    match kind {
        "image" => Icon::Image,
        "audio" => Icon::Audio,
        _ => Icon::Film,
    }
}

/// "+ Reference": attach one of the user's ZorgSocial files, or a file of this computer.
fn reference_menu(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState) {
    let room = st.references.len() < filmcraft_engine::retouch_studio::MAX_REFERENCES;
    let r = small_button(ui, pal, "Reference", Some(Icon::Plus), room, Btn::Quiet)
        .on_hover_text("Attach images, videos or audio from your ZorgSocial media or this computer; the AI uses them in its edits when they help");
    kit::a11y(&r, egui::Role::Button, room, "Add reference");
    app.auto.add("retouch.addReference", r.rect.intersect(ui.clip_rect()), "Add reference");
    let (mut library, mut computer) = (false, false);
    let auto = &mut app.auto;
    egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClick).show(|ui| {
        ui.set_min_width(220.0);
        let b = ui.button("From my ZorgSocial media…");
        auto.add("retouch.reference.library", b.rect.intersect(ui.clip_rect()), "From my ZorgSocial media");
        library = b.clicked();
        let b = ui.button("From this computer…");
        auto.add("retouch.reference.computer", b.rect.intersect(ui.clip_rect()), "From this computer");
        computer = b.clicked();
    });
    if library {
        app.ui.retouch.library_open = true;
        let kind = app.ui.retouch.library_kind.clone();
        let search = app.ui.retouch.library_search.clone();
        exec(app, "retouch.library", json!({"kind": kind, "search": search}));
    }
    if computer {
        let exts = ["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "m4v", "avi", "mp3", "wav", "ogg", "m4a", "aac"];
        app.pick_ui(crate::native_dialogs::FileDialog::OpenFiles { exts: exts.iter().map(|e| e.to_string()).collect() }, move |app, paths| {
            for path in paths {
                exec(app, "retouch.addReference", json!({"path": path}));
            }
        });
    }
}

/// The user's ZorgSocial media, to attach as references (a click attaches; it stays open for more).
fn library_picker(app: &mut FilmcraftApp, ctx: &egui::Context, pal: &Pal, st: &RetouchState) {
    if !app.ui.retouch.library_open {
        return;
    }
    let attached: HashSet<&str> = st.references.iter().filter_map(|r| r.url.as_deref()).collect();
    // previews: downloaded in the background as the list grows, drawn as they arrive
    let listed = format!("{}|{}", st.library.len(), st.library.first().map_or("", |m| m.url.as_str()));
    if app.ui.retouch.thumbs_for != listed {
        app.ui.retouch.thumbs_for = listed;
        exec(app, "retouch.libraryThumbs", json!({}));
    }
    let mut budget = 6u32;
    let mut pictures: std::collections::HashMap<&str, egui::TextureHandle> = std::collections::HashMap::new();
    for m in &st.library {
        if let Some(path) = m.thumb.as_deref().and_then(|u| st.library_thumbs.get(u))
            && let Some(t) = super::zorg_studio::thumb_texture(app, ctx, path, None, &mut budget)
        {
            pictures.insert(m.url.as_str(), t);
        }
    }
    if st.library_thumbs_busy {
        ctx.request_repaint_after(std::time::Duration::from_millis(300));
    }
    let mut close = false;
    let mut list: Option<Value> = None;
    let mut add: Vec<Value> = Vec::new();
    // a window, not a dialog: a video or sound plays in the Source monitor beside it
    let mut open = true;
    let viewing = app.ui.retouch.viewing.clone();
    let big = viewing
        .as_ref()
        .and_then(|m| m.thumb.as_deref())
        .and_then(|u| st.library_full.get(u).or_else(|| st.library_thumbs.get(u)))
        .and_then(|path| big_texture(app, ctx, path));
    let mut back = false;
    let mut preview: Option<&filmcraft_zorg::MediaJob> = None;
    egui::Window::new("Your ZorgSocial media")
        .id(egui::Id::unique("retouch-library-window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size(vec2(560.0, 640.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            // one image large: the whole picture, to attach or go back
            if let Some(m) = &viewing {
                // only the library's files are attached from here
                let on = attached.contains(m.url.as_str()) || m.job.is_empty();
                ui.horizontal(|ui| {
                    let b = ui.button("← All media");
                    app.auto.add("retouch.library.back", b.rect, "All media");
                    back = b.clicked();
                    ui.label(egui::RichText::new(short(&m.name, 50)).color(pal.text).size(13.0).strong());
                });
                let area = vec2(ui.available_width(), (ui.available_height() - 48.0).max(240.0));
                let (rect, _) = ui.allocate_exact_size(area, Sense::hover());
                ui.painter().rect_filled(rect, 6.0, pal.well);
                match &big {
                    Some(t) => {
                        let sz = t.size_vec2();
                        let fit = (rect.width() / sz.x).min(rect.height() / sz.y).min(2.0);
                        ui.painter().image(
                            t.id(),
                            Rect::from_center_size(rect.center(), sz * fit),
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    }
                    None => {
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "Loading the picture…", Tokens::ui(12.0), pal.dim);
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                    }
                }
                ui.horizontal(|ui| {
                    let made = when(&m.created);
                    let about = if made.is_empty() { m.kind.label().to_string() } else { format!("{} · {made}", m.kind.label()) };
                    ui.label(egui::RichText::new(about).color(pal.faint).size(10.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if m.job.is_empty() {
                            return;
                        }
                        let b = ui.add_enabled(!on, egui::Button::new(if on { "Attached ✓" } else { "Attach" }).min_size(vec2(96.0, 30.0)));
                        app.auto.add("retouch.library.viewer.attach", b.rect, "Attach");
                        if b.clicked() {
                            add.push(json!({"url": m.url, "name": m.name, "kind": m.kind.id()}));
                        }
                    });
                });
                return;
            }
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            ui.label(egui::RichText::new("Your ZorgSocial media").color(pal.text).size(15.0).strong());
            ui.label(egui::RichText::new("Pick images, videos or audio for the AI to follow. They go with your next request.").color(pal.dim).size(11.0));
            ui.horizontal(|ui| {
                for (k, label) in [("", "All"), ("image", "Images"), ("video", "Videos"), ("audio", "Audio")] {
                    let on = app.ui.retouch.library_kind == k;
                    let b = ui.selectable_label(on, label);
                    app.auto.add(&format!("retouch.library.kind.{}", if k.is_empty() { "all" } else { k }), b.rect, label);
                    if b.clicked() && !on {
                        app.ui.retouch.library_kind = k.to_string();
                        list = Some(json!({}));
                    }
                }
            });
            let te = egui::TextEdit::singleline(&mut app.ui.retouch.library_search).hint_text("Search by name or prompt").desired_width(f32::INFINITY);
            let t = crate::widgets::accessible_name(ui.add(te), "Search your media");
            app.auto.add("retouch.library.search", t.rect, "Search your media");
            if t.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                list = Some(json!({}));
            }
            egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                if st.library.is_empty() {
                    ui.label(egui::RichText::new("Nothing here yet (or still loading).").color(pal.faint).size(11.0));
                }
                for (n, m) in st.library.iter().enumerate() {
                    let on = attached.contains(m.url.as_str());
                    let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
                    let p = ui.painter();
                    if resp.hovered() || on {
                        p.rect_filled(row, 6.0, alpha(pal.brand, if on { 0.12 } else { 0.07 }));
                    }
                    // the preview: a picture, a frame of the video, or the kind's mark
                    let pic = Rect::from_min_size(row.min + vec2(4.0, 4.0), vec2(80.0, 48.0));
                    p.rect_filled(pic, 4.0, pal.well);
                    match pictures.get(m.url.as_str()) {
                        Some(t) => {
                            let sz = t.size_vec2();
                            let fit = (pic.width() / sz.x).min(pic.height() / sz.y);
                            let r = Rect::from_center_size(pic.center(), sz * fit);
                            p.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
                        }
                        None => icons::paint(p, Rect::from_center_size(pic.center(), vec2(16.0, 16.0)), kind_icon(m.kind.id()), pal.dim),
                    }
                    if m.kind != filmcraft_zorg::MediaKind::Image {
                        icons::paint(p, Rect::from_min_size(pic.min + vec2(3.0, 3.0), vec2(10.0, 10.0)), kind_icon(m.kind.id()), pal.brand);
                    }
                    let x = pic.max.x + 10.0;
                    let name = format!("{}{}", if on { "✓ " } else { "" }, short(&m.name, 36));
                    p.text(pos2(x, row.min.y + 19.0), egui::Align2::LEFT_CENTER, name, Tokens::ui(12.0), if on { pal.dim } else { pal.text });
                    let sub = format!("{} · {}", m.kind.label(), when(&m.created));
                    p.text(pos2(x, row.min.y + 37.0), egui::Align2::LEFT_CENTER, sub, Tokens::ui(10.0), pal.faint);
                    // a big Preview button: the whole image, or the video or sound played in full
                    let pv = Rect::from_min_size(pos2(row.max.x - 104.0, row.center().y - 16.0), vec2(96.0, 32.0));
                    let label = if m.kind == filmcraft_zorg::MediaKind::Image { "🔍  View" } else { "▶  Play" };
                    let b = ui.put(pv, egui::Button::new(egui::RichText::new(label).size(12.5)).min_size(pv.size()));
                    let b = b.on_hover_text(if m.kind == filmcraft_zorg::MediaKind::Image {
                        "See the whole picture"
                    } else {
                        "Play it in full, with sound, in the Source monitor"
                    });
                    kit::a11y(&b, egui::Role::Button, true, &format!("Preview {}", m.name));
                    app.auto.add(&format!("retouch.library.preview.{n}"), pv, "Preview");
                    if b.clicked() {
                        preview = Some(m);
                    }
                    let resp = resp.on_hover_text(&m.name);
                    kit::a11y(&resp, egui::Role::Button, !on, &format!("Attach {}, {}", m.name, m.kind.id()));
                    app.auto.add(&format!("retouch.library.item.{n}"), row, &m.name);
                    if resp.clicked() && !b.clicked() {
                        // the picture previews; the rest of the row attaches
                        if pic.contains(resp.interact_pointer_pos().unwrap_or_default()) {
                            preview = Some(m);
                        } else if !on {
                            add.push(json!({"url": m.url, "name": m.name, "kind": m.kind.id()}));
                        }
                    }
                }
                if st.library_more {
                    let b = ui.button("Load more");
                    app.auto.add("retouch.library.more", b.rect, "Load more");
                    if b.clicked() {
                        list = Some(json!({"more": true}));
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("{} attached", st.references.len())).color(pal.dim).size(11.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b = ui.button("Done");
                    app.auto.add("retouch.library.done", b.rect, "Done");
                    close = b.clicked();
                });
            });
        });
    if !open {
        close = true;
    }
    if back {
        app.ui.retouch.viewing = None;
    }
    // the big preview: an image here, large; a video or sound plays in full in the Source monitor
    if let Some(m) = preview {
        if m.kind == filmcraft_zorg::MediaKind::Image {
            app.ui.retouch.viewing = Some(m.clone());
        } else if exec(app, "zorg.importAssets", json!({"assets": [{"url": m.url, "name": m.name, "kind": m.kind.id()}], "then": "play"})).is_some() {
            app.ui.status = format!("Retouch Studio: {} opens in the Source monitor (Space plays it)", short(&m.name, 40));
        }
    }
    for p in add {
        exec(app, "retouch.addReference", p);
    }
    if let Some(mut p) = list {
        p["kind"] = json!(app.ui.retouch.library_kind);
        p["search"] = json!(app.ui.retouch.library_search);
        exec(app, "retouch.library", p);
    }
    if close {
        app.ui.retouch.library_open = false;
        app.ui.retouch.viewing = None;
    }
}

/// A picture at up to 1600 px wide, for a large view (cached per file; Drama Studio uses it too).
pub(crate) fn big_texture(app: &FilmcraftApp, ctx: &egui::Context, path: &str) -> Option<egui::TextureHandle> {
    let key = egui::Id::unique(("retouch-big", path));
    if let Some(t) = ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return t;
    }
    let tex = app.session.media.open_file(path, &*app.session.services).ok().and_then(|src| {
        let width = src.info().video.as_ref().map_or(1600, |v| v.width).max(1);
        let scale = (1600.0 / f64::from(width)).clamp(0.02, 1.0) as f32;
        let f = src.video_frame(filmcraft_media::FrameRequest { time: filmcraft_time::Tick(0), scale }).ok()?;
        let img = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.to_rgba8());
        Some(ctx.load_texture(format!("retouch-big-{path}"), img, egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    tex
}

/// The references attached to the next request: a chip each (open it to say what it is for).
fn reference_chips(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState) {
    let mut remove: Option<String> = None;
    let mut note: Option<(String, String)> = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        for r in &st.references {
            let label = short(&r.name, 28);
            let named = if r.note.is_empty() { label.clone() } else { format!("{label} · “{}”", short(&r.note, 24)) };
            let g = ui.painter().layout_no_wrap(named.clone(), Tokens::ui(11.0), pal.text);
            let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 48.0, 22.0), Sense::click());
            let p = ui.painter();
            p.rect_filled(rect, 11.0, alpha(pal.brand, if resp.hovered() { 0.16 } else { 0.10 }));
            p.rect_stroke(rect, 11.0, Stroke::new(1.0, alpha(pal.brand, 0.35)), egui::StrokeKind::Inside);
            icons::paint(p, Rect::from_center_size(egui::pos2(rect.min.x + 12.0, rect.center().y), vec2(11.0, 11.0)), kind_icon(&r.kind), pal.brand);
            p.galley(egui::pos2(rect.min.x + 22.0, rect.center().y - g.size().y / 2.0), g, pal.text);
            let what = format!("Reference {}, {} from {}", r.name, r.kind, if r.url.is_some() { "ZorgSocial" } else { "this computer" });
            kit::a11y(&resp, egui::Role::Button, true, &what);
            app.auto.add(&format!("retouch.reference.{}", r.id), rect, &what);
            // ×: remove
            let x = Rect::from_center_size(egui::pos2(rect.max.x - 12.0, rect.center().y), vec2(16.0, 16.0));
            let xr = ui.interact(x, ui.scope_id().with(("ref-remove", &r.id)), Sense::click());
            icons::paint(ui.painter(), x.shrink(3.0), Icon::Close, if xr.hovered() { pal.text } else { pal.dim });
            kit::a11y(&xr, egui::Role::Button, true, &format!("Remove reference {}", r.name));
            app.auto.add(&format!("retouch.reference.{}.remove", r.id), x, "Remove reference");
            if xr.clicked() {
                remove = Some(r.id.clone());
                continue;
            }
            let resp = resp.on_hover_text("Say what it is for");
            if resp.clicked() {
                app.ui.retouch.note = Some((r.id.clone(), r.note.clone()));
            }
            // the note, written in a popup under the chip
            if app.ui.retouch.note.as_ref().is_some_and(|(id, _)| *id == r.id) {
                let mut open = true;
                egui::Popup::from_response(&resp).open(true).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                    ui.set_min_width(240.0);
                    ui.label(egui::RichText::new("What is this reference for?").color(pal.dim).size(11.0));
                    if let Some((_, text)) = app.ui.retouch.note.as_mut() {
                        let te = egui::TextEdit::singleline(text).hint_text("e.g. her jacket, this voice, this camera move").desired_width(240.0);
                        let t = crate::widgets::accessible_name(ui.add(te), "Reference note");
                        app.auto.add("retouch.reference.note", t.rect, "Reference note");
                        if t.lost_focus() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            open = false;
                        }
                    }
                });
                if (!open || ui.input(|i| i.key_pressed(egui::Key::Escape)))
                    && let Some((id, text)) = app.ui.retouch.note.take()
                {
                    note = Some((id, text));
                }
            }
        }
    });
    if let Some(id) = remove {
        exec(app, "retouch.removeReference", json!({"id": id}));
    }
    if let Some((id, text)) = note {
        exec(app, "retouch.noteReference", json!({"id": id, "note": text}));
    }
}

fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max { text.to_string() } else { format!("{}…", text.chars().take(max - 1).collect::<String>()) }
}

/// A step the agent took, in plain words.
fn step_label(e: &RetouchEvent) -> String {
    let command = e.data["command"].as_str().unwrap_or_default();
    let kind = e.data["kind"].as_str().unwrap_or_default();
    match (kind, command) {
        ("upload", _) => "Uploading the clip for the AI edit".into(),
        ("apply", _) => match e.data["how"].as_str() {
            Some("replace") => "Putting the edit in place of the clip".into(),
            Some("above") => "Placing the edit above the clip".into(),
            Some("after") => "Placing the edit after the clip".into(),
            _ => "Importing the edit".into(),
        },
        (_, "sequence.inspect") => "Reading the timeline".into(),
        (_, "project.inspect") => "Reading the project".into(),
        (_, "effects.list") => "Looking at the available effects".into(),
        (_, "essentialSound.inspect") => "Reading the audio settings".into(),
        (_, "essentialSound.setType") => match e.data["params"]["type"].as_str() {
            Some("music") => "Marking the music".into(),
            Some("dialogue") => "Marking the dialogue".into(),
            Some(t) => format!("Marking the audio as {t}"),
            None => "Marking the audio type".into(),
        },
        (_, "essentialSound.set") => "Setting how much the music dips".into(),
        (_, "essentialSound.generateDucking") => "Lowering the music under the speech".into(),
        (_, "essentialSound.autoMatch") => "Matching loudness".into(),
        (_, "effects.apply") => match e.data["params"]["effect"].as_str() {
            Some(name) => format!("Adding {}", name.replace('_', " ")),
            None => "Adding an effect".into(),
        },
        (_, "effects.setParam" | "effects.setKeyframe" | "effects.addKeyframe") => match e.data["params"]["param"].as_str() {
            Some(p) => format!("Adjusting {}", p.replace('_', " ")),
            None => "Adjusting an effect".into(),
        },
        (_, "effects.remove") => "Removing an effect".into(),
        (_, "effects.reset") => "Resetting an effect".into(),
        (_, "effects.toggleEnabled") => "Turning an effect on or off".into(),
        (_, "timeline.razor") => "Splitting the clip".into(),
        (_, "timeline.trim") => "Trimming the clip".into(),
        (_, "timeline.move") => "Moving the clip".into(),
        (_, "timeline.delete") => "Removing the clip".into(),
        (_, "timeline.place") => "Placing a clip".into(),
        (_, "timeline.select") => "Selecting clips".into(),
        (_, "timeline.slip" | "timeline.slide" | "timeline.roll") => "Fine-tuning the edit".into(),
        (_, "timeline.rateStretch" | "clip.speedDuration") => "Changing the speed".into(),
        (_, "clip.audioGain") => "Changing the volume".into(),
        (_, "clip.rename") => "Renaming the clip".into(),
        (_, "clip.enable") => "Turning the clip on or off".into(),
        (_, "clip.frameHold") => "Holding a frame".into(),
        (_, "clip.replaceFromBin") => "Replacing the clip".into(),
        (_, "sequence.lift" | "sequence.extract") => "Taking out a section".into(),
        (_, "sequence.closeGap") => "Closing the gap".into(),
        (_, "transcript.inspect") => "Reading the transcript".into(),
        (_, "transcript.search") => "Finding the words".into(),
        (_, "transcript.set") => "Attaching the transcript to the clip".into(),
        (_, "transcript.removePauses") => "Cutting out the pauses".into(),
        (_, "transcript.removeFillers") => "Cutting out filler words".into(),
        (_, "transcript.select") => "Marking the words".into(),
        (_, "transcript.extract" | "transcript.lift") => "Cutting the words out".into(),
        (_, "transcript.createCaptions") => "Making captions".into(),
        (_, "retouch.proposeCuts") => "Marking the proposed cuts on the timeline".into(),
        _ => e.message.clone(),
    }
}

/// One thing the feed shows.
enum Item<'a> {
    Event(&'a RetouchEvent),
    /// The steps of one request: label and how it stands.
    Steps(Vec<(String, Step)>),
}

/// How one step of a request stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Running,
    Done,
    Failed,
    /// A paid step the user declined or answered in words: nothing ran, and it is not a failure.
    NotApproved,
}

impl Step {
    fn ended(ok: bool) -> Step {
        if ok { Step::Done } else { Step::Failed }
    }
}

/// The log as the user reads it: each action and its outcome as one step, a request's steps together.
fn items(events: &[RetouchEvent]) -> Vec<Item<'_>> {
    let mut out: Vec<Item> = Vec::new();
    let mut index: std::collections::HashMap<String, (usize, usize)> = std::collections::HashMap::new();
    for e in events {
        let id = e.data["action_id"].as_str().map(str::to_string);
        match e.kind.as_str() {
            "action" | "ai" => {
                let label = if e.kind == "ai" { e.message.trim_end_matches('…').to_string() } else { step_label(e) };
                if !matches!(out.last(), Some(Item::Steps(_))) {
                    out.push(Item::Steps(Vec::new()));
                }
                let at = out.len() - 1;
                if let Some(Item::Steps(steps)) = out.last_mut() {
                    steps.push((label, Step::Running));
                    let key = id.unwrap_or_else(|| format!("ai-{}", e.seq));
                    index.insert(key, (at, steps.len() - 1));
                }
            }
            "action_done" | "action_failed" => {
                let ok = e.kind == "action_done";
                match id.and_then(|i| index.get(&i).copied()) {
                    Some((at, n)) => {
                        if let Some(Item::Steps(steps)) = out.get_mut(at)
                            && let Some(step) = steps.get_mut(n)
                        {
                            if ok && e.data["declined"].as_bool() == Some(true) {
                                // said in words too, so colour is not the only sign
                                step.0 = format!("Not approved: {}", step.0.trim_start_matches("Asking to approve: "));
                                step.1 = Step::NotApproved;
                            } else {
                                step.1 = Step::ended(ok);
                            }
                        }
                        if !ok {
                            out.push(Item::Event(e));
                        }
                    }
                    None if !ok => out.push(Item::Event(e)),
                    None => {}
                }
            }
            "ai_failed" => {
                // the last AI step under way failed
                for item in out.iter_mut().rev() {
                    if let Item::Steps(steps) = item
                        && let Some(step) = steps.iter_mut().rev().find(|s| s.1 == Step::Running)
                    {
                        step.1 = Step::Failed;
                        break;
                    }
                }
                out.push(Item::Event(e));
            }
            "result" => {
                for item in out.iter_mut().rev() {
                    if let Item::Steps(steps) = item
                        && let Some(step) = steps.iter_mut().rev().find(|s| s.1 == Step::Running)
                    {
                        step.1 = Step::Done;
                        break;
                    }
                }
                out.push(Item::Event(e));
            }
            // a transcript is the transcribing step's outcome
            "transcript" => {
                finish_last(&mut out, true);
                out.push(Item::Event(e));
            }
            // the agent is done: nothing it started is still under way
            "done" | "stopped" | "failed" => {
                for item in &mut out {
                    if let Item::Steps(steps) = item {
                        for step in steps.iter_mut().filter(|s| s.1 == Step::Running) {
                            step.1 = Step::ended(e.kind == "done");
                        }
                    }
                }
                if e.kind != "done" {
                    out.push(Item::Event(e));
                }
            }
            "thought" => {}
            _ => out.push(Item::Event(e)),
        }
    }
    out
}

/// Mark the last step still under way as done (true) or failed (false).
fn finish_last(out: &mut [Item<'_>], ok: bool) {
    for item in out.iter_mut().rev() {
        if let Item::Steps(steps) = item
            && let Some(step) = steps.iter_mut().rev().find(|s| s.1 == Step::Running)
        {
            step.1 = Step::ended(ok);
            return;
        }
    }
}

/// What the agent is doing now, from the last thing it logged.
fn status(st: &RetouchState) -> &'static str {
    match st.events.last().map(|e| e.kind.as_str()) {
        None | Some("user") => "Looking at your timeline…",
        Some("action") => "Working in the editor…",
        Some("ai") => "The AI model is making the edit (this can take a few minutes)…",
        Some("result") => "Bringing the edit in…",
        Some("say") => "Finishing…",
        _ => "Choosing the next step…",
    }
}

/// The conversation; returns a finished edit's URL the user asked to open.
fn feed(ui: &mut egui::Ui, pal: &Pal, st: &RetouchState) -> Option<String> {
    let mut place = None;
    // text can be selected and copied (the theme turns that off elsewhere)
    egui::ScrollArea::vertical().id_salt("retouch-feed").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        // never wider than the panel: one long line must wrap or shorten, not widen every card
        ui.set_max_width(ui.available_width());
        ui.style_mut().interaction.selectable_labels = true;
        ui.spacing_mut().item_spacing.y = 8.0;
        if st.events.is_empty() {
            empty_state(ui, pal);
        }
        for item in items(&st.events) {
            match item {
                Item::Steps(steps) => steps_card(ui, pal, &steps),
                Item::Event(e) => {
                    if let Some(url) = row(ui, pal, e) {
                        place = Some(url);
                    }
                }
            }
        }
        if st.running {
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                ui.add(egui::Spinner::new().size(12.0).color(pal.brand));
                ui.label(egui::RichText::new(status(st)).color(pal.dim).size(11.0).italics());
            });
        }
        ui.add_space(4.0);
    });
    place
}

fn empty_state(ui: &mut egui::Ui, pal: &Pal) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new("What should change?").color(pal.text).size(13.0).strong());
    ui.label(egui::RichText::new("Select a clip (or let the AI pick one) and describe the edit.").color(pal.dim).size(11.0));
    ui.add_space(4.0);
    for (tip, how) in [
        ("Fade the music down when she speaks", "editor"),
        ("Make this clip warmer and slow it to 80%", "editor"),
        ("Remove the coffee cup from the table", "Gemini Omni"),
        ("Extend the last shot by 4 seconds as she walks away", "Gemini Omni"),
        ("Re-shoot this moment with a slow push-in", "MiniMax"),
    ] {
        let frame = egui::Frame::new().fill(pal.card).stroke(Stroke::new(1.0, pal.border)).corner_radius(8.0).inner_margin(egui::Margin::symmetric(10, 6));
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("“{tip}”")).color(pal.text).size(11.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(how).color(pal.faint).size(10.0));
                });
            });
        });
    }
}

/// The steps of one request, one line each, in a quiet card.
fn steps_card(ui: &mut egui::Ui, pal: &Pal, steps: &[(String, Step)]) {
    let frame = egui::Frame::new().fill(alpha(pal.card, 0.6)).stroke(Stroke::new(1.0, pal.border)).corner_radius(8.0).inner_margin(egui::Margin {
        left: 10,
        right: 10,
        top: 6,
        bottom: 6,
    });
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        let done = steps.iter().filter(|s| matches!(s.1, Step::Done | Step::NotApproved)).count();
        ui.label(egui::RichText::new(format!("{done} of {} steps", steps.len())).color(pal.faint).size(10.0));
        for (label, state) in steps {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
                match state {
                    Step::Running => {
                        ui.put(r, egui::Spinner::new().size(10.0).color(pal.brand));
                    }
                    Step::Done => {
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "✓", Tokens::semibold(11.0), pal.success);
                    }
                    Step::Failed => {
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "✕", Tokens::semibold(11.0), pal.danger);
                    }
                    Step::NotApproved => {
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "–", Tokens::semibold(11.0), pal.amber);
                    }
                }
                let color = if *state == Step::Running { pal.text } else { pal.dim };
                // one line each, shortened to the card; the whole step on hover
                ui.add(egui::Label::new(egui::RichText::new(label).color(color).size(11.5)).truncate()).on_hover_text(label.as_str());
            });
        }
    });
}

/// A reply's Markdown: tables as grids whose cells wrap to the card's width (the Markdown renderer
/// keeps table rows on one line, so a wide table scrolls sideways and hides its first column), the rest
/// as Drama Studio renders it.
fn rich(ui: &mut egui::Ui, pal: &Pal, text: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let is_row = |l: &str| l.trim_start().starts_with('|');
    let is_rule = |l: &str| {
        let t = l.trim();
        t.starts_with('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
    };
    let mut prose = String::new();
    let mut i = 0;
    while i < lines.len() {
        if is_row(lines[i]) && lines.get(i + 1).is_some_and(|l| is_rule(l)) {
            if !prose.trim().is_empty() {
                super::drama_studio::markdown(ui, &prose, pal.text, 12.5);
            }
            prose.clear();
            let mut rows: Vec<Vec<String>> = vec![cells(lines[i])];
            i += 2;
            while i < lines.len() && is_row(lines[i]) {
                rows.push(cells(lines[i]));
                i += 1;
            }
            table(ui, pal, &rows);
            continue;
        }
        prose.push_str(lines[i]);
        prose.push('\n');
        i += 1;
    }
    if !prose.trim().is_empty() {
        super::drama_studio::markdown(ui, &prose, pal.text, 12.5);
    }
}

/// The cells of a Markdown table row, without their bold / code marks.
fn cells(line: &str) -> Vec<String> {
    let t = line.trim().trim_start_matches('|').trim_end_matches('|');
    t.split('|').map(|c| c.trim().trim_matches('*').trim_matches('`').to_string()).collect()
}

fn table(ui: &mut egui::Ui, pal: &Pal, rows: &[Vec<String>]) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let frame = egui::Frame::new().stroke(Stroke::new(1.0, pal.border)).corner_radius(6.0).inner_margin(egui::Margin::symmetric(8, 6));
    frame.show(ui, |ui| {
        ui.vertical(|ui| {
            // widths from this frame's width only (nothing remembered from earlier, narrower passes): a
            // short first column (times, numbers) at its text's width up to 40%, the others share the rest
            let width = ui.available_width().max(40.0);
            let gap = 10.0;
            let longest = rows.iter().filter_map(|r| r.first()).map(|c| c.chars().count()).max().unwrap_or(4) as f32;
            let first = if cols == 1 { width } else { (longest * 7.0 + 8.0).min(width * 0.4).max(32.0) };
            let rest = if cols == 1 { 0.0 } else { ((width - first - gap * (cols - 1) as f32) / (cols - 1) as f32).max(32.0) };
            for (n, row) in rows.iter().enumerate() {
                let bg = if n == 0 {
                    None
                } else if n % 2 == 0 {
                    Some(alpha(pal.border, 0.25))
                } else {
                    None
                };
                let rowframe = egui::Frame::new().fill(bg.unwrap_or(egui::Color32::TRANSPARENT)).inner_margin(egui::Margin::symmetric(0, 2));
                rowframe.show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for c in 0..cols {
                            let w = if c == 0 { first } else { rest };
                            let text = row.get(c).map_or("", String::as_str);
                            let rt = egui::RichText::new(text).size(12.0).color(if n == 0 { pal.dim } else { pal.text });
                            let rt = if n == 0 { rt.strong() } else { rt };
                            ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.set_width(w);
                                ui.add(egui::Label::new(rt).wrap());
                            });
                        }
                    });
                });
                if n == 0 {
                    ui.separator();
                }
            }
        })
    });
}

/// A request, a reply, a finished edit or a failure; returns a finished edit's URL to open.
fn row(ui: &mut egui::Ui, pal: &Pal, e: &RetouchEvent) -> Option<String> {
    let w = ui.available_width();
    match e.kind.as_str() {
        "user" => {
            // the user's request on the right
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let frame = egui::Frame::new()
                    .fill(alpha(pal.brand, 0.14))
                    .corner_radius(egui::CornerRadius { nw: 12, ne: 12, sw: 12, se: 4 })
                    .inner_margin(egui::Margin::symmetric(12, 8));
                frame.show(ui, |ui| {
                    ui.set_max_width(w * 0.82);
                    // stacked: the frame sits in a right-to-left row, where lines would go side by side
                    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(&e.message).color(pal.text).size(12.5)).wrap().selectable(true));
                        // the media sent with it
                        for r in e.data["references"].as_array().into_iter().flatten() {
                            let mut line = format!("Reference: {} ({})", r["name"].as_str().unwrap_or("media"), r["kind"].as_str().unwrap_or("media"));
                            if let Some(n) = r["note"].as_str().filter(|n| !n.is_empty()) {
                                line.push_str(&format!(" · “{n}”"));
                            }
                            ui.add(egui::Label::new(egui::RichText::new(line).color(pal.dim).size(10.5)).wrap());
                        }
                    });
                });
            });
            copy_button(ui, pal, &e.message, e.seq, true);
        }
        "say" => {
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 11.0, alpha(pal.brand, 0.15));
                icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(11.0, 11.0)), Icon::Sparkle, pal.brand);
                let frame = egui::Frame::new()
                    .fill(pal.card)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(egui::CornerRadius { nw: 4, ne: 12, sw: 12, se: 12 })
                    .inner_margin(egui::Margin::symmetric(12, 8));
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width() - 2.0);
                    // stacked: the card sits in a row beside the avatar, and a frame inherits its parent's
                    // layout (left horizontal, a table's rows would line up side by side)
                    ui.vertical(|ui| {
                        // the agent writes Markdown (headings, tables, lists, code)
                        rich(ui, pal, &e.message);
                    });
                });
            });
            copy_button(ui, pal, &e.message, e.seq, false);
        }
        "result" => {
            let url = e.data["url"].as_str().unwrap_or_default().to_string();
            let mut wanted = None;
            let frame = egui::Frame::new()
                .fill(alpha(pal.success, 0.08))
                .stroke(Stroke::new(1.0, alpha(pal.success, 0.4)))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(10, 6));
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
                    icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(12.0, 12.0)), Icon::Sparkle, pal.success);
                    // the button keeps its room on the right; the text wraps in what is left
                    let button = if url.is_empty() { 0.0 } else { 70.0 };
                    let text_w = (ui.available_width() - button).max(40.0);
                    ui.allocate_ui_with_layout(vec2(text_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(text_w);
                        ui.add(egui::Label::new(egui::RichText::new(&e.message).color(pal.success).size(11.5)).wrap());
                    });
                    if !url.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            let b = small_button(ui, pal, "Open", Some(Icon::Plus), true, Btn::Quiet).on_hover_text("Open this edit in the Source monitor");
                            if b.clicked() {
                                wanted = Some(url.clone());
                            }
                        });
                    }
                });
            });
            return wanted;
        }
        "action_failed" | "ai_failed" | "failed" => {
            ui.add(egui::Label::new(egui::RichText::new(&e.message).color(pal.danger).size(11.0)).wrap());
        }
        "stopped" => {
            // the agent says why when it was not the user (it restarted mid-request)
            let said = if e.message.trim().is_empty() { "Stopped" } else { e.message.as_str() };
            ui.add(egui::Label::new(egui::RichText::new(said).color(pal.amber).size(11.0)).wrap());
        }
        "transcript" => {
            // what was heard, and the pauses found (media time)
            let frame = egui::Frame::new().fill(pal.card).stroke(Stroke::new(1.0, pal.border)).corner_radius(8.0).inner_margin(egui::Margin::symmetric(10, 6));
            frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new(&e.message).color(pal.dim).size(10.5));
                if let Some(text) = e.data["text"].as_str().filter(|t| !t.is_empty()) {
                    ui.add(egui::Label::new(egui::RichText::new(format!("“{}”", short(text, 280))).color(pal.text).size(11.5).italics()).wrap());
                }
            });
        }
        _ => {}
    }
    None
}

fn composer(app: &mut FilmcraftApp, ui: &mut egui::Ui, pal: &Pal, st: &RetouchState) -> f32 {
    let frame = egui::Frame::new().fill(pal.well).stroke(Stroke::new(1.0, pal.border)).corner_radius(10.0).inner_margin(8.0);
    let mut send = false;
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        if !st.references.is_empty() {
            reference_chips(app, ui, pal, st);
        }
        let te = egui::TextEdit::multiline(&mut app.ui.retouch.text)
            .id_salt("retouch-input")
            .frame(egui::Frame::NONE)
            .hint_text(
                egui::RichText::new(if st.approvals.is_empty() {
                    "What should change? e.g. \"remove the logo on the cup\""
                } else {
                    "Approve above, or reply instead, e.g. \"do it at 720p\" or \"skip that, just trim it\""
                })
                .color(pal.faint),
            )
            .font(Tokens::ui(12.5))
            .text_color(pal.text)
            .desired_width(ui.available_width())
            .desired_rows(2);
        let r = crate::widgets::accessible_name(ui.add(te), "Edit request");
        app.auto.add("retouch.input", r.rect.intersect(ui.clip_rect()), "Edit request");
        // Cmd/Ctrl+Enter sends
        if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command) {
            send = true;
        }
        ui.horizontal(|ui| {
            reference_menu(app, ui, pal, st);
            ui.label(egui::RichText::new("AI edits use your ZorgSocial credits.").color(pal.faint).size(10.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // while a paid step waits for approval the user can answer in words instead
                let replying = !st.approvals.is_empty();
                if replying {
                    let ok = !app.ui.retouch.text.trim().is_empty();
                    let r = small_button(ui, pal, "Reply", Some(Icon::Chat), ok, Btn::Primary).on_hover_text("Answer instead of approving (⌘↩)");
                    app.auto.add("retouch.send", r.rect.intersect(ui.clip_rect()), "Reply");
                    if r.clicked() && ok {
                        send = true;
                    }
                }
                if st.running {
                    let r = small_button(ui, pal, "Stop", Some(Icon::Square), true, Btn::Quiet).on_hover_text("Stop after the current step");
                    app.auto.add("retouch.stop", r.rect.intersect(ui.clip_rect()), "Stop");
                    if r.clicked() {
                        exec(app, "retouch.stop", json!({}));
                    }
                } else {
                    let ok = !app.ui.retouch.text.trim().is_empty();
                    let r = small_button(ui, pal, "Send", Some(Icon::Sparkle), ok, Btn::Primary).on_hover_text("Send (⌘↩)");
                    app.auto.add("retouch.send", r.rect.intersect(ui.clip_rect()), "Send");
                    if r.clicked() && ok {
                        send = true;
                    }
                }
            });
        });
    });
    if send && (!st.running || !st.approvals.is_empty()) {
        let text = app.ui.retouch.text.trim().to_string();
        if !text.is_empty() && exec(app, "retouch.send", json!({"text": text})).is_some() {
            app.ui.retouch.text.clear();
            app.ui.retouch.error = None;
        }
    }
    shown.response.rect.height()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: u64, kind: &str, data: Value) -> RetouchEvent {
        RetouchEvent { seq, kind: kind.into(), message: format!("{kind} {seq}"), data }
    }

    #[test]
    fn a_reply_with_a_table_stays_inside_the_feed() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, &crate::theme::Tokens::for_kind(crate::theme::ThemeKind::Dark));
        let pal = Pal::new(&crate::theme::Tokens::for_kind(crate::theme::ThemeKind::Dark));
        let text = "I found **4 short silences** and marked them:\n\n| Cut | Timeline range |\n|---|---|\n| 1 | 00:07.48–00:07.70 |\n| 2 | 00:13.93–00:14.28 |\n\nNothing was cut. You can review, apply, or discard the proposals in Retouch Studio.";
        let st = RetouchState { events: vec![RetouchEvent { seq: 1, kind: "say".into(), message: text.into(), data: json!({}) }], ..Default::default() };
        for _ in 0..3 {
            let mut used = Rect::NOTHING;
            let mut out =
                ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 500.0))), ..Default::default() }, |ui| {
                    let r = ui.allocate_ui_with_layout(vec2(600.0, 400.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        feed(ui, &pal, &st);
                    });
                    used = r.response.rect;
                });
            out.textures_delta.clear();
            assert!(used.width() <= 601.0, "the feed grew to {} px", used.width());
        }
    }

    #[test]
    fn long_steps_and_results_stay_inside_the_feed() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, &crate::theme::Tokens::for_kind(crate::theme::ThemeKind::Dark));
        let pal = Pal::new(&crate::theme::Tokens::for_kind(crate::theme::ThemeKind::Dark));
        let long = "Keeping only The main foreground speaker's voice, closest to the microphone. Keep that voice only; exclude background chatter, secondary voices or commentary, music, and ambient noise. (Seed Audio)";
        let e = |seq, kind: &str, msg: &str, data: Value| RetouchEvent { seq, kind: kind.into(), message: msg.into(), data };
        let st = RetouchState {
            events: vec![
                e(1, "user", "first clear all the background noise", json!({})),
                e(2, "ai", long, json!({"tool": "seed_audio_separate"})),
                e(3, "result", &format!("{long}: ready"), json!({"url": "https://x/voice.wav"})),
                e(4, "action_failed", &format!("The editor did not answer: {long}"), json!({})),
                e(
                    5,
                    "say",
                    "I isolated the main speaker's voice and replaced the audio on the selected clip, filtering out background chatter, commentary, and ambient noise.",
                    json!({}),
                ),
            ],
            ..Default::default()
        };
        for _ in 0..3 {
            let mut used = Rect::NOTHING;
            let mut out =
                ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(420.0, 500.0))), ..Default::default() }, |ui| {
                    let r = ui.allocate_ui_with_layout(vec2(420.0, 400.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        feed(ui, &pal, &st);
                    });
                    used = r.response.rect;
                });
            out.textures_delta.clear();
            assert!(used.width() <= 421.0, "the feed grew to {} px", used.width());
        }
    }

    #[test]
    fn a_table_draws_in_any_width_even_a_very_narrow_one() {
        let ctx = egui::Context::default();
        let tokens = crate::theme::Tokens::for_kind(crate::theme::ThemeKind::Dark);
        let pal = Pal::new(&tokens);
        let rows =
            vec![vec!["Timeline time".to_string(), "Transcript".to_string()], vec!["00:00.00–00:06.32".to_string(), "Okay, so here is one more".to_string()]];
        for width in [10.0, 50.0, 77.0, 600.0] {
            let mut out =
                ctx.run_ui(egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 400.0))), ..Default::default() }, |ui| {
                    table(ui, &pal, &rows);
                });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn a_table_row_becomes_its_cells_without_marks() {
        assert_eq!(cells("| **00:00.00–00:06.32** | `Okay, so here is one` |"), ["00:00.00–00:06.32", "Okay, so here is one"]);
        assert_eq!(cells("|a|b|c|").len(), 3);
    }

    #[test]
    fn each_step_is_one_line_in_plain_words_and_a_requests_steps_stay_together() {
        let log = vec![
            ev(1, "user", json!({})),
            ev(2, "action", json!({"action_id": "a", "kind": "command", "command": "essentialSound.setType", "params": {"type": "music"}})),
            ev(3, "action_done", json!({"action_id": "a"})),
            ev(4, "action", json!({"action_id": "b", "kind": "command", "command": "essentialSound.generateDucking", "params": {}})),
            ev(5, "ai", json!({"tool": "gemini_omni_video"})),
            ev(6, "result", json!({"url": "https://x/e.mp4"})),
            ev(7, "say", json!({})),
            ev(8, "done", json!({})),
        ];
        let shown = items(&log);
        assert_eq!(shown.len(), 4, "request, steps, result, reply");
        let Item::Steps(steps) = &shown[1] else { panic!("steps second") };
        assert_eq!(steps[0], ("Marking the music".to_string(), Step::Done));
        assert_eq!(steps[1], ("Lowering the music under the speech".to_string(), Step::Done), "done once the agent is done");
        assert_eq!(steps[2].1, Step::Done, "the AI step is done once its result is in");
    }

    #[test]
    fn a_paid_step_the_user_did_not_approve_reads_as_not_approved_not_as_done() {
        let ask = |seq, id: &str| RetouchEvent {
            seq,
            kind: "action".into(),
            message: "Asking to approve: Gemini Omni".into(),
            data: json!({"action_id": id, "kind": "approval"}),
        };
        let log = vec![
            ask(1, "p1"),
            ev(2, "action_done", json!({"action_id": "p1", "declined": true})),
            ask(3, "p2"),
            ev(4, "action_done", json!({"action_id": "p2"})),
        ];
        let shown = items(&log);
        let Item::Steps(steps) = &shown[0] else { panic!("steps first") };
        assert_eq!(steps[0].1, Step::NotApproved);
        assert!(steps[0].0.starts_with("Not approved"), "said in words, not by colour alone: {}", steps[0].0);
        assert_eq!(steps[1].1, Step::Done, "an approved step is done");
    }
}
