//! Drama Studio panel: ZorgSocial's autopilot micro-drama agent, followed live.
//!
//! - **Dramas** (sidebar): the account's dramas, persisted at Zorg, each with its status and a
//!   progress bar; a click opens one and streams its production log.
//! - **New drama**: a brief, the format (aspect, length, language), autopilot (or stop for plan
//!   approval), music and a credit budget.
//! - **The open drama**: a header with the phase, a progress bar, shots and scenes done, credits
//!   spent of the budget, time left and whether the live stream is connected, with Approve,
//!   Resume, Stop and Budget. Below, the feed: the user's messages and the producer's replies,
//!   what the agent remembered, each agent's thinking (live while it streams, folded when saved),
//!   tool activity, takes with their review, scene cuts and the final cut (Play / Add to timeline).
//!   The composer at the bottom steers the agent while it works.
//! - **Memory**: what Drama Studio remembers about the user's taste across dramas, editable.
//!
//! Every action is a `drama.*` command ([`filmcraft_engine::drama_studio`]); the account is
//! Direct Studio's (sign in there). [`follow`] runs every frame: it finishes the panel's jobs,
//! starts following a drama after it is opened or acted on, refreshes the record when the log
//! says it changed and keeps repainting while the stream is live.
//!
//! Automation ids: `drama.toggleList`, `drama.refreshList`, `drama.memory`, `drama.new`, `drama.list.<n>`,
//! `drama.brief`, `drama.aspect.<value>`, `drama.seconds.<value>`, `drama.autopilot`, `drama.music`,
//! `drama.budget`, `drama.create`, `drama.approve`, `drama.resume`, `drama.stop`,
//! `drama.setBudget`, `drama.budget.set`, `drama.plan`, `drama.planCard.<seq>`, `drama.revise`, `drama.replan`,
//! `drama.plan.close`, `drama.note`, `drama.send`, `drama.thought.<seq>`, `drama.media.<seq>.<preview|play|place>`,
//! `drama.final.<play|place>`, `drama.memory.add`, `drama.memory.<n>.forget`.

use std::collections::{BTreeSet, HashMap};

use egui::{Align2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_engine::drama_studio::{DramaState, LiveText};
use filmcraft_engine::zorg_studio as zs;
use filmcraft_zorg::MediaKind;
use filmcraft_zorg::drama::{Event, Progress, Summary};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::zorg_studio::kit::{self, Pal, alpha};
use super::zorg_studio::{job_outcome, thumb_texture};
use crate::FilmcraftApp;
use crate::icons::{self, Icon};
use crate::theme::Tokens;

const PAD: f32 = 12.0;
const SIDEBAR_W: f32 = 230.0;
const MAX_FEED: f32 = 760.0;
const LOADS_PER_FRAME: u32 = 2;

const ASPECTS: [&str; 3] = ["9:16", "16:9", "1:1"];
const LENGTHS: [u32; 5] = [30, 60, 90, 120, 180];

/// What the panel is editing (UI state; serde so agents can read it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DramaDraft {
    pub brief: String,
    pub aspect: String,
    pub seconds: u32,
    pub language: String,
    pub autopilot: bool,
    pub music: bool,
    /// Credit budget, as typed.
    pub budget: String,
    /// Direction for the open drama, as typed.
    pub note: String,
    pub sidebar: bool,
    pub memory_open: bool,
    pub memory_text: String,
    /// Saved thoughts shown in full.
    pub expanded: BTreeSet<u64>,
    /// The plan view is open (it opens by itself when a plan waits for approval).
    pub plan_open: bool,
    /// What to change in the plan, as typed (Revise plan).
    pub revise: String,
    /// The drama whose waiting plan the user closed (it does not reopen by itself).
    #[serde(skip)]
    pub plan_closed_for: Option<String>,
    #[serde(skip)]
    pub budget_edit: Option<String>,
    #[serde(skip)]
    pub list_job: Option<u64>,
    #[serde(skip)]
    pub open_job: Option<u64>,
    #[serde(skip)]
    pub act_job: Option<u64>,
    #[serde(skip)]
    pub note_job: Option<u64>,
    #[serde(skip)]
    pub refresh_job: Option<u64>,
    #[serde(skip)]
    pub memory_job: Option<u64>,
    #[serde(skip)]
    pub list_asked: bool,
    #[serde(skip)]
    pub memory_asked: bool,
    #[serde(skip)]
    pub media_key: String,
    /// The panel is too narrow for the list beside the drama: the list takes the whole panel.
    #[serde(skip)]
    pub narrow: bool,
    /// The feed length last frame and when it last changed (egui time), for "working for 1m 20s".
    #[serde(skip)]
    pub seen: (usize, f64),
}

impl Default for DramaDraft {
    fn default() -> Self {
        DramaDraft {
            brief: String::new(),
            aspect: "9:16".into(),
            seconds: 60,
            language: "English".into(),
            autopilot: true,
            music: true,
            budget: "6000".into(),
            note: String::new(),
            sidebar: true,
            memory_open: false,
            memory_text: String::new(),
            expanded: BTreeSet::new(),
            plan_open: false,
            revise: String::new(),
            plan_closed_for: None,
            budget_edit: None,
            list_job: None,
            open_job: None,
            act_job: None,
            note_job: None,
            refresh_job: None,
            memory_job: None,
            list_asked: false,
            memory_asked: false,
            media_key: String::new(),
            narrow: false,
            seen: (0, 0.0),
        }
    }
}

enum Action {
    LoadList,
    Open(String),
    New,
    Create,
    Approve,
    Replan,
    OpenPlan,
    ClosePlan(String),
    Resume,
    Stop,
    SetBudget(i64),
    Note,
    Use(String, &'static str),
    ToggleList,
    ToggleMemory,
    Remember,
    Forget(String),
    ToggleThought(u64),
}

fn exec(app: &mut FilmcraftApp, cmd: &str, p: Value) -> Option<Value> {
    match app.session.execute(cmd, p) {
        Ok(v) => Some(v),
        Err(e) => {
            app.ui.status = format!("Drama Studio: {e}");
            None
        }
    }
}

fn job_of(v: Option<Value>) -> Option<u64> {
    v.and_then(|v| v["job"].as_u64())
}

/// Every frame: finish the panel's jobs, follow the open drama, refresh it when it changed.
pub fn follow(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let d = &app.ui.drama;
    let jobs = [d.list_job, d.open_job, d.act_job, d.note_job, d.refresh_job, d.memory_job];
    let mut follow_now = false;
    for id in jobs.into_iter().flatten() {
        let Some(r) = job_outcome(app, id) else { continue };
        let d = &mut app.ui.drama;
        // after these the drama may stream again (a run, or the producer's reply to a note)
        let opened = d.open_job == Some(id) || d.act_job == Some(id) || d.note_job == Some(id);
        for slot in [&mut d.list_job, &mut d.open_job, &mut d.act_job, &mut d.note_job, &mut d.refresh_job, &mut d.memory_job] {
            if *slot == Some(id) {
                *slot = None;
            }
        }
        match r {
            Ok(()) => follow_now |= opened,
            Err(e) => app.ui.status = format!("Drama Studio: {e}"),
        }
    }
    let (open, stale, following) = {
        let st = zs::state(&app.session);
        (st.drama.open.is_some(), st.drama.stale, st.drama.following.is_some())
    };
    if follow_now && open {
        exec(app, "drama.follow", json!({}));
    }
    if open && stale && app.ui.drama.refresh_job.is_none() && app.ui.drama.open_job.is_none() {
        app.ui.drama.refresh_job = job_of(exec(app, "drama.refresh", json!({})));
    }
    let d = &app.ui.drama;
    if following || [d.list_job, d.open_job, d.act_job, d.note_job, d.refresh_job, d.memory_job].iter().any(Option::is_some) {
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
    }
}

/// What the panel shows this frame.
struct View {
    signed_in: bool,
    drama: DramaState,
    media: HashMap<String, String>,
}

fn view(app: &FilmcraftApp) -> View {
    let st = zs::state(&app.session);
    View { signed_in: st.account.signed_in(), drama: st.drama.clone(), media: st.media.clone() }
}

fn prefetch(app: &mut FilmcraftApp, v: &View) {
    if !app.ui.drama.list_asked {
        app.ui.drama.list_asked = true;
        app.ui.drama.list_job = job_of(exec(app, "drama.list", json!({})));
    }
    if app.ui.drama.memory_open && !app.ui.drama.memory_asked {
        app.ui.drama.memory_asked = true;
        app.ui.drama.memory_job = job_of(exec(app, "drama.memory", json!({})));
    }
    // previews of the open drama's media (fetched once, cached on disk)
    if let Some(d) = &v.drama.open {
        let wanted = d.media().len()
            + v.drama.events.iter().map(|e| filmcraft_zorg::drama::media_in_text(&e.message).len() + usize::from(e.url().is_some())).sum::<usize>();
        let key = format!("{}|{wanted}", d.summary.id);
        if key != app.ui.drama.media_key {
            app.ui.drama.media_key = key;
            exec(app, "zorg.fetchMedia", json!({}));
        }
    }
}

fn run(app: &mut FilmcraftApp, a: Action) {
    match a {
        Action::LoadList => app.ui.drama.list_job = job_of(exec(app, "drama.list", json!({}))),
        Action::Open(id) => {
            if app.ui.drama.narrow {
                app.ui.drama.sidebar = false;
            }
            app.ui.drama.memory_open = false;
            // a waiting plan opens by itself; anything else opens on its activity
            app.ui.drama.plan_open = false;
            app.ui.drama.open_job = job_of(exec(app, "drama.open", json!({"id": id})));
        }
        Action::New => {
            if app.ui.drama.narrow {
                app.ui.drama.sidebar = false;
            }
            app.ui.drama.memory_open = false;
            app.ui.drama.plan_open = false;
            exec(app, "drama.close", json!({}));
        }
        Action::Create => {
            let d = &app.ui.drama;
            let mut p = json!({
                "brief": d.brief.trim(),
                "aspectRatio": d.aspect,
                "seconds": d.seconds,
                "language": d.language.trim(),
                "autopilot": d.autopilot,
                "music": d.music,
            });
            if let Ok(b) = d.budget.trim().replace(',', "").parse::<i64>() {
                p["maxCredits"] = json!(b);
            }
            if let Some(job) = job_of(exec(app, "drama.create", p)) {
                app.ui.drama.act_job = Some(job);
                app.ui.drama.brief.clear();
            }
        }
        Action::Approve => {
            app.ui.drama.plan_open = false;
            app.ui.drama.act_job = job_of(exec(app, "drama.approve", json!({})));
        }
        Action::Replan => {
            let text = app.ui.drama.revise.trim().to_string();
            if let Some(job) = job_of(exec(app, "drama.replan", json!({"text": text}))) {
                app.ui.drama.act_job = Some(job);
                app.ui.drama.revise.clear();
            }
        }
        Action::OpenPlan => app.ui.drama.plan_open = true,
        Action::ClosePlan(id) => {
            app.ui.drama.plan_open = false;
            app.ui.drama.plan_closed_for = Some(id);
        }
        Action::Resume => app.ui.drama.act_job = job_of(exec(app, "drama.resume", json!({}))),
        Action::Stop => app.ui.drama.act_job = job_of(exec(app, "drama.cancel", json!({}))),
        Action::SetBudget(c) => {
            app.ui.drama.budget_edit = None;
            app.ui.drama.act_job = job_of(exec(app, "drama.budget", json!({"maxCredits": c})));
        }
        Action::Note => {
            let text = app.ui.drama.note.trim().to_string();
            if !text.is_empty()
                && let Some(job) = job_of(exec(app, "drama.note", json!({"text": text})))
            {
                app.ui.drama.note_job = Some(job);
                app.ui.drama.note.clear();
            }
        }
        Action::Use(url, then) => {
            if exec(app, "drama.use", json!({"url": url, "then": then})).is_some() {
                app.ui.status = format!("Drama Studio: bringing the clip into the {} bin", zs::BIN_NAME);
            }
        }
        Action::ToggleList => app.ui.drama.sidebar = !app.ui.drama.sidebar,
        Action::ToggleMemory => {
            app.ui.drama.memory_open = !app.ui.drama.memory_open;
            app.ui.drama.memory_asked = false;
        }
        Action::Remember => {
            let text = app.ui.drama.memory_text.trim().to_string();
            if text.chars().count() >= 3 {
                app.ui.drama.memory_job = job_of(exec(app, "drama.remember", json!({"text": text})));
                app.ui.drama.memory_text.clear();
            }
        }
        Action::Forget(id) => app.ui.drama.memory_job = job_of(exec(app, "drama.forget", json!({"id": id}))),
        Action::ToggleThought(seq) => {
            let e = &mut app.ui.drama.expanded;
            if !e.remove(&seq) {
                e.insert(seq);
            }
        }
    }
}

/// Drawing context.
struct Cx<'a> {
    pal: &'a Pal,
    auto: &'a mut crate::automation::Registry,
    d: &'a mut DramaDraft,
    actions: &'a mut Vec<Action>,
    thumbs: &'a HashMap<String, egui::TextureHandle>,
    media: &'a HashMap<String, String>,
    busy: bool,
    now: f64,
    /// The open drama's plan (shown in the plan card, for review before approval).
    plan: Option<&'a Value>,
}

impl Cx<'_> {
    fn reg(&mut self, ui: &egui::Ui, id: &str, r: Rect, label: &str) {
        self.auto.add(id, r.intersect(ui.clip_rect()), label);
    }

    fn tex(&self, url: &str) -> Option<&egui::TextureHandle> {
        self.media.get(url).and_then(|p| self.thumbs.get(p))
    }
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let pal = Pal::new(&app.tokens);
    ui.painter().rect_filled(rect, 0.0, pal.bg);
    let v = view(app);
    if v.signed_in {
        prefetch(app, &v);
    }
    // pictures for the open drama's cast, takes, scene cuts and final
    let ctx = ui.ctx().clone();
    let mut thumbs: HashMap<String, egui::TextureHandle> = HashMap::new();
    if let Some(d) = &v.drama.open {
        let mut budget = LOADS_PER_FRAME;
        let mut urls: Vec<(String, MediaKind)> = d.media();
        for e in &v.drama.events {
            urls.extend(filmcraft_zorg::drama::media_in_text(&e.message));
        }
        urls.retain(|(_, k)| *k != MediaKind::Audio);
        for (u, _) in urls {
            if let Some(path) = v.media.get(&u)
                && !thumbs.contains_key(path)
                && let Some(tex) = thumb_texture(app, &ctx, path, None, &mut budget)
            {
                thumbs.insert(path.clone(), tex);
            }
        }
    }
    let now = ui.input(|i| i.time);
    {
        let n = v.drama.events.len();
        let d = &mut app.ui.drama;
        if d.seen.0 != n || d.seen.1 == 0.0 {
            d.seen = (n, now);
        }
    }
    if let Some(d) = &v.drama.open {
        let waiting = d.summary.status == "awaiting_approval" || v.drama.progress.as_ref().is_some_and(|p| p.status == "awaiting_approval");
        let dr = &mut app.ui.drama;
        if waiting && !dr.plan_open && dr.plan_closed_for.as_deref() != Some(d.summary.id.as_str()) {
            dr.plan_open = true;
        }
    }
    let busy = [app.ui.drama.act_job, app.ui.drama.open_job].iter().any(Option::is_some);
    let mut actions = Vec::new();
    let body = rect.shrink2(vec2(PAD, 8.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("drama-body").layout(egui::Layout::top_down(egui::Align::Min)));
    child.spacing_mut().item_spacing = vec2(8.0, 6.0);
    let plan = v.drama.open.as_ref().and_then(|d| d.plan.as_ref());
    let mut cx = Cx { pal: &pal, auto: &mut app.auto, d: &mut app.ui.drama, actions: &mut actions, thumbs: &thumbs, media: &v.media, busy, now, plan };
    if !zs::available() {
        empty(&mut child, &pal, "Drama Studio is not in this build", "Build with the `zorg` feature to connect to ZorgSocial.");
    } else if !v.signed_in {
        empty(&mut child, &pal, "Sign in to ZorgSocial", "Drama Studio uses your ZorgSocial account: sign in in the Direct Studio panel, then come back here.");
    } else {
        top_bar(&mut cx, &mut child, &v);
        let rest = Rect::from_min_max(pos2(body.min.x, child.min_rect().max.y + 4.0), body.max);
        let roomy = rest.width() >= SIDEBAR_W + 360.0;
        cx.d.narrow = !roomy;
        let side = cx.d.sidebar && roomy;
        let main = if side {
            let sr = Rect::from_min_max(rest.min, pos2(rest.min.x + SIDEBAR_W, rest.max.y));
            let mut s = child.new_child(egui::UiBuilder::new().max_rect(sr).id_salt("drama-side").layout(egui::Layout::top_down(egui::Align::Min)));
            sidebar(&mut cx, &mut s, &v);
            Rect::from_min_max(pos2(sr.max.x + 12.0, rest.min.y), rest.max)
        } else {
            rest
        };
        let w = main.width().min(MAX_FEED);
        let main = Rect::from_min_size(pos2(main.center().x - w / 2.0, main.min.y), vec2(w, main.height()));
        let mut m = child.new_child(egui::UiBuilder::new().max_rect(main).id_salt("drama-main").layout(egui::Layout::top_down(egui::Align::Min)));
        m.spacing_mut().item_spacing = vec2(8.0, 6.0);
        if cx.d.memory_open {
            memory(&mut cx, &mut m, &v);
        } else if !side && cx.d.sidebar {
            // narrow: the list on its own; opening a drama (or New) shows it instead
            sidebar(&mut cx, &mut m, &v);
        } else if v.drama.open.is_some() {
            open_drama(&mut cx, &mut m, &v);
        } else {
            new_drama(&mut cx, &mut m);
        }
    }
    for a in actions {
        run(app, a);
    }
}
fn empty(ui: &mut egui::Ui, pal: &Pal, title: &str, note: &str) {
    ui.add_space(40.0);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 120.0), Sense::hover());
    let p = ui.painter();
    kit::logo(p, pos2(r.center().x, r.min.y + 22.0), 20.0);
    p.text(pos2(r.center().x, r.min.y + 62.0), Align2::CENTER_CENTER, title, Tokens::semibold(15.0), pal.text);
    kit::text_block(p, pos2(r.center().x - (w * 0.4).min(200.0), r.min.y + 80.0), note, Tokens::ui(12.0), pal.dim, (w * 0.8).min(400.0), 3);
}

/// One slim row: the logo and the drama's title, then Dramas, Memory and New.
fn top_bar(cx: &mut Cx, ui: &mut egui::Ui, v: &View) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
    let p = ui.painter().clone();
    kit::logo(&p, pos2(r.min.x + 10.0, r.center().y), 9.0);
    let title = v.drama.open.as_ref().map_or_else(|| "Drama Studio".to_string(), |d| d.summary.label());
    kit::text_line(&p, pos2(r.min.x + 25.0, r.center().y), Align2::LEFT_CENTER, &title, Tokens::semibold(13.0), cx.pal.text, (w - 120.0).max(60.0));
    let mut x = r.max.x;
    for (id, label, icon, act) in
        [("drama.new", "New drama", Icon::Plus, 0u8), ("drama.memory", "Memory", Icon::Sparkle, 1), ("drama.toggleList", "Dramas", Icon::ListView, 2)]
    {
        let br = Rect::from_min_size(pos2(x - 26.0, r.center().y - 12.0), vec2(26.0, 24.0));
        x -= 29.0;
        let resp = ui.interact(br, egui::Id::unique(("drama-top", id)), Sense::click());
        let on = match act {
            1 => cx.d.memory_open,
            2 => cx.d.sidebar,
            _ => false,
        };
        let fill = if on {
            alpha(cx.pal.brand, 0.16)
        } else if resp.hovered() {
            cx.pal.card_hover
        } else {
            egui::Color32::TRANSPARENT
        };
        p.rect_filled(br, 6.0, fill);
        icons::paint(&p, Rect::from_center_size(br.center(), vec2(13.0, 13.0)), icon, if on { cx.pal.brand } else { cx.pal.dim });
        kit::a11y(&resp, egui::Role::Button, true, label);
        let resp = resp.on_hover_text(label);
        cx.reg(ui, id, br, label);
        if resp.clicked() {
            cx.actions.push(match act {
                0 => Action::New,
                1 => Action::ToggleMemory,
                _ => Action::ToggleList,
            });
        }
    }
}

fn status_color(pal: &Pal, status: &str) -> egui::Color32 {
    match status {
        "completed" => pal.success,
        "failed" => pal.danger,
        "paused" | "awaiting_approval" | "cancelled" => pal.amber,
        _ => pal.brand,
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "queued" => "Queued",
        "planning" => "Writing",
        "awaiting_approval" => "Needs approval",
        "casting" => "Casting",
        "shooting" => "Shooting",
        "scoring" => "Scoring",
        "editing" => "Editing",
        "completed" => "Ready",
        "paused" => "Paused",
        "failed" => "Failed",
        "cancelled" => "Stopped",
        _ => "—",
    }
}

fn sidebar(cx: &mut Cx, ui: &mut egui::Ui, v: &View) {
    kit::section(ui, cx.pal, "Your dramas", v.drama.list.as_ref().map(|l| l.len().to_string()).as_deref());
    let r = kit::ghost_button(ui, cx.pal, vec2(ui.available_width(), 26.0), "Refresh list", Some(Icon::Reset), cx.d.list_job.is_none(), false);
    cx.reg(ui, "drama.refreshList", r.rect, "Refresh list");
    if r.clicked() {
        cx.actions.push(Action::LoadList);
    }
    let open_id = v.drama.open.as_ref().map(|d| d.summary.id.clone());
    let Some(list) = &v.drama.list else {
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
        kit::shimmer_bar(ui, r, cx.pal, cx.pal.brand);
        return;
    };
    if list.is_empty() {
        ui.label(egui::RichText::new("No dramas yet. Write a brief to start one.").color(cx.pal.dim).size(12.0));
        return;
    }
    egui::ScrollArea::vertical().id_salt("drama-list").auto_shrink([false, false]).max_height(ui.available_height()).show(ui, |ui| {
        for (n, s) in list.iter().enumerate() {
            row(cx, ui, n, s, open_id.as_deref() == Some(s.id.as_str()));
        }
    });
}

fn row(cx: &mut Cx, ui: &mut egui::Ui, n: usize, s: &Summary, on: bool) {
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(vec2(w, 54.0), Sense::click());
    let p = ui.painter();
    p.rect_filled(
        r,
        8.0,
        if on {
            alpha(cx.pal.brand, 0.12)
        } else if resp.hovered() {
            cx.pal.card_hover
        } else {
            cx.pal.card
        },
    );
    if on {
        p.rect_stroke(r, 8.0, Stroke::new(1.0, alpha(cx.pal.brand, 0.6)), StrokeKind::Inside);
    }
    let label = s.label();
    kit::text_line(p, pos2(r.min.x + 10.0, r.min.y + 14.0), Align2::LEFT_CENTER, &label, Tokens::semibold(12.5), cx.pal.text, w - 90.0);
    let c = status_color(cx.pal, &s.status);
    kit::badge(p, pos2(r.max.x - 8.0, r.min.y + 14.0), Align2::RIGHT_CENTER, status_label(&s.status), c, alpha(c, 0.15));
    let detail = if s.detail.is_empty() { format!("{} · {}s", s.settings.aspect_ratio, s.settings.target_seconds) } else { s.detail.clone() };
    kit::text_line(p, pos2(r.min.x + 10.0, r.min.y + 31.0), Align2::LEFT_CENTER, &detail, Tokens::ui(10.5), cx.pal.dim, w - 20.0);
    let bar = Rect::from_min_size(pos2(r.min.x + 10.0, r.max.y - 11.0), vec2(w - 20.0, 4.0));
    kit::progress_bar(p, bar, cx.pal, s.progress.percent / 100.0);
    kit::a11y(&resp, egui::Role::Button, true, &format!("{label}, {}", status_label(&s.status)));
    cx.reg(ui, &format!("drama.list.{n}"), r, &label);
    if resp.clicked() && !on {
        cx.actions.push(Action::Open(s.id.clone()));
    }
}

fn new_drama(cx: &mut Cx, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().id_salt("drama-new").auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(4.0);
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 58.0), Sense::hover());
        let p = ui.painter();
        p.text(pos2(r.min.x, r.min.y + 18.0), Align2::LEFT_CENTER, "Start a micro drama", Tokens::semibold(17.0), cx.pal.text);
        kit::text_block(
            p,
            pos2(r.min.x, r.min.y + 32.0),
            "Describe the story. The agent writes it, casts it, shoots it scene by scene, reviews every take, scores it and cuts the final video — you can watch it think and steer it as it works.",
            Tokens::ui(11.5),
            cx.pal.dim,
            w,
            2,
        );
        ui.add_space(6.0);
        let frame = egui::Frame::new().fill(cx.pal.well).stroke(Stroke::new(1.0, cx.pal.border)).corner_radius(10.0).inner_margin(10.0);
        let resp = frame
            .show(ui, |ui| {
                let te = egui::TextEdit::multiline(&mut cx.d.brief)
                    .id_salt("drama-brief")
                    .frame(egui::Frame::NONE)
                    .hint_text(egui::RichText::new("A night-shift nurse finds a love letter from a patient who died ten years ago…").color(cx.pal.faint))
                    .font(Tokens::ui(13.5))
                    .text_color(cx.pal.text)
                    .desired_width(ui.available_width())
                    .desired_rows(4);
                crate::widgets::accessible_name(ui.add(te), "Brief")
            })
            .inner;
        cx.reg(ui, "drama.brief", resp.rect, "Brief");

        kit::section(ui, cx.pal, "Format", None);
        let aspects: Vec<String> = ASPECTS.iter().map(|a| (*a).to_string()).collect();
        let (pick, rects) = kit::chips(ui, cx.pal, &aspects, &cx.d.aspect.clone(), kit::Glyph::Aspect);
        for (r, a) in &rects {
            cx.reg(ui, &format!("drama.aspect.{a}"), *r, a);
        }
        if let Some(a) = pick {
            cx.d.aspect = a;
        }
        let lengths: Vec<String> = LENGTHS.iter().map(|s| format!("{s}s")).collect();
        let (pick, rects) = kit::chips(ui, cx.pal, &lengths, &format!("{}s", cx.d.seconds), kit::Glyph::None);
        for (r, s) in &rects {
            cx.reg(ui, &format!("drama.seconds.{}", s.trim_end_matches('s')), *r, s);
        }
        if let Some(s) = pick.and_then(|s| s.trim_end_matches('s').parse().ok()) {
            cx.d.seconds = s;
        }
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let a = ui.checkbox(&mut cx.d.autopilot, egui::RichText::new("Autopilot").color(cx.pal.text));
            cx.reg(ui, "drama.autopilot", a.rect, "Autopilot");
            let m = ui.checkbox(&mut cx.d.music, egui::RichText::new("Music").color(cx.pal.text));
            cx.reg(ui, "drama.music", m.rect, "Music");
        });
        let note = if cx.d.autopilot { "Runs start to finish on its own." } else { "Stops after planning so you can approve the plan." };
        ui.label(egui::RichText::new(note).color(cx.pal.dim).size(11.0));
        kit::section(ui, cx.pal, "Language and budget", None);
        ui.horizontal(|ui| {
            let half = (ui.available_width() - 8.0) / 2.0;
            ui.allocate_ui(vec2(half, 36.0), |ui| {
                kit::field(ui, cx.pal, &kit::Field { id: "drama-language", name: "Language", hint: "Language", icon: Some(Icon::Globe), password: false }, &mut cx.d.language);
            });
            ui.allocate_ui(vec2(half, 36.0), |ui| {
                let r = kit::field(ui, cx.pal, &kit::Field { id: "drama-budget", name: "Credit budget", hint: "Credit budget", icon: Some(Icon::Star), password: false }, &mut cx.d.budget);
                cx.reg(ui, "drama.budget", r.rect, "Credit budget");
            });
        });
        ui.label(egui::RichText::new("The run pauses when the budget is spent; raise it to continue.").color(cx.pal.faint).size(10.5));
        ui.add_space(8.0);
        let ok = cx.d.brief.trim().chars().count() >= 3 && !cx.busy;
        let r = kit::primary_button(ui, cx.pal, vec2(ui.available_width(), 40.0), "Start drama", Some(Icon::Sparkle), ok, cx.busy);
        cx.reg(ui, "drama.create", r.rect, "Start drama");
        if r.clicked() {
            cx.actions.push(Action::Create);
        }
    });
}

fn fmt_eta(secs: i64) -> String {
    match secs {
        s if s < 60 => "under a minute left".into(),
        s if s < 3600 => format!("~{} min left", (s + 30) / 60),
        s => format!("~{}h {}m left", s / 3600, (s % 3600) / 60),
    }
}
fn fmt_since(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s < 60 { format!("{s}s") } else { format!("{}m {:02}s", s / 60, s % 60) }
}

#[derive(Clone, Copy, PartialEq)]
enum Btn {
    Quiet,
    Accent,
    Primary,
}

/// A compact button sized to its label (24 pt high).
fn small_button(ui: &mut egui::Ui, pal: &Pal, label: &str, icon: Option<Icon>, enabled: bool, style: Btn) -> egui::Response {
    let fg = match style {
        _ if !enabled => pal.faint,
        Btn::Primary => egui::Color32::WHITE,
        Btn::Accent => pal.brand,
        Btn::Quiet => pal.text,
    };
    let g = ui.painter().layout_no_wrap(label.to_string(), Tokens::semibold(11.5), fg);
    let w = g.size().x + if icon.is_some() { 30.0 } else { 18.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 24.0), if enabled { Sense::click() } else { Sense::hover() });
    kit::a11y(&resp, egui::Role::Button, enabled, label);
    let p = ui.painter();
    let hover = resp.hovered() && enabled;
    if style == Btn::Primary && enabled {
        let lift = if hover { 0.12 } else { 0.0 };
        kit::gradient_rect(p, r, 6.0, kit::lerp(pal.brand, egui::Color32::WHITE, lift), kit::lerp(pal.brand2, egui::Color32::WHITE, lift));
    } else {
        let accent = style != Btn::Quiet && enabled;
        p.rect_filled(
            r,
            6.0,
            if hover {
                pal.card_hover
            } else if accent {
                alpha(pal.brand, 0.08)
            } else {
                pal.card
            },
        );
        p.rect_stroke(r, 6.0, Stroke::new(1.0, if accent { alpha(pal.brand, 0.5) } else { pal.border }), StrokeKind::Inside);
    }
    let mut x = r.min.x + 9.0;
    if let Some(i) = icon {
        icons::paint(p, Rect::from_center_size(pos2(x + 5.0, r.center().y), vec2(11.0, 11.0)), i, fg);
        x += 15.0;
    }
    p.galley(pos2(x, r.center().y - g.size().y / 2.0), g, fg);
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// The open drama at a glance: status, live dot and actions; a thin bar; one line of numbers.
fn header(cx: &mut Cx, ui: &mut egui::Ui, v: &View, pr: &Progress) {
    let Some(d) = &v.drama.open else { return };
    let s = &d.summary;
    let status = if pr.status.is_empty() { s.status.as_str() } else { pr.status.as_str() };
    let running = pr.running.unwrap_or(s.running) || v.drama.following.is_some() && s.active();
    let w = ui.available_width();
    // row 1: status and the live dot on the left, actions on the right
    ui.allocate_ui_with_layout(vec2(w, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let (r, _) = ui.allocate_exact_size(vec2(1.0, 24.0), Sense::hover());
        let c = status_color(cx.pal, status);
        let b = kit::badge(ui.painter(), pos2(r.min.x, r.center().y), Align2::LEFT_CENTER, status_label(status), c, alpha(c, 0.15));
        ui.allocate_exact_size(vec2(b.width() + 4.0, 24.0), Sense::hover());
        if v.drama.following.is_some() {
            let live = v.drama.connected;
            let (dr, dresp) = ui.allocate_exact_size(vec2(14.0, 24.0), Sense::hover());
            let pulse = if live { ((cx.now * 3.0).sin() * 0.5 + 0.5) as f32 } else { 0.0 };
            ui.painter().circle_filled(dr.center(), 3.0 + pulse, if live { cx.pal.success } else { cx.pal.amber });
            dresp.on_hover_text(if live { "Live: following the agent" } else { "Reconnecting…" });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            // the budget (an icon; a field while it is edited)
            let r = small_button(ui, cx.pal, "", Some(Icon::Star), true, Btn::Quiet).on_hover_text("Credit budget");
            cx.reg(ui, "drama.setBudget", r.rect, "Credit budget");
            if r.clicked() {
                cx.d.budget_edit = if cx.d.budget_edit.is_some() { None } else { Some(pr.max_credits.max(s.settings.max_credits).to_string()) };
            }
            if s.active() {
                let r = small_button(ui, cx.pal, "Stop", Some(Icon::Square), !cx.busy, Btn::Quiet);
                cx.reg(ui, "drama.stop", r.rect, "Stop");
                if r.clicked() {
                    cx.actions.push(Action::Stop);
                }
            }
            if matches!(status, "paused" | "failed" | "cancelled") {
                let r = small_button(ui, cx.pal, "Resume", Some(Icon::Play), !cx.busy, Btn::Primary);
                cx.reg(ui, "drama.resume", r.rect, "Resume");
                if r.clicked() {
                    cx.actions.push(Action::Resume);
                }
            }
            if d.plan.is_some() && !cx.d.plan_open {
                let waiting = status == "awaiting_approval";
                let r = small_button(
                    ui,
                    cx.pal,
                    if waiting { "Review plan" } else { "Plan" },
                    Some(Icon::ListView),
                    true,
                    if waiting { Btn::Primary } else { Btn::Quiet },
                );
                cx.reg(ui, "drama.plan", r.rect, "Plan");
                if r.clicked() {
                    cx.actions.push(Action::OpenPlan);
                }
            }
        });
    });
    // row 2: the bar
    let (bar, _) = ui.allocate_exact_size(vec2(w, 4.0), Sense::hover());
    if running && pr.percent <= 0.5 {
        kit::shimmer_bar(ui, bar, cx.pal, cx.pal.brand);
    } else {
        kit::progress_bar(ui.painter(), bar, cx.pal, pr.percent / 100.0);
    }
    // row 3: what it does and the numbers behind the bar
    let detail = if pr.detail.is_empty() { s.detail.clone() } else { pr.detail.clone() };
    let mut stats = vec![format!("{:.0}%", pr.percent)];
    if pr.shots_total > 0 {
        stats.push(format!("{}/{} shots", pr.shots_done, pr.shots_total));
    }
    if pr.scenes_total > 0 {
        stats.push(format!("{}/{} scenes", pr.scenes_done, pr.scenes_total));
    }
    stats.push(format!("{} / {} cr", pr.credits_spent, if pr.max_credits > 0 { pr.max_credits.to_string() } else { "—".into() }));
    if let Some(eta) = pr.eta_seconds.filter(|_| running) {
        stats.push(fmt_eta(eta));
    }
    let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
    let numbers = stats.join(" · ");
    let nr = kit::text_line(ui.painter(), pos2(r.max.x, r.center().y), Align2::RIGHT_CENTER, &numbers, Tokens::ui(10.5), cx.pal.faint, w * 0.6);
    kit::text_line(ui.painter(), pos2(r.min.x, r.center().y), Align2::LEFT_CENTER, &detail, Tokens::ui(11.0), cx.pal.dim, (nr.min.x - r.min.x - 8.0).max(40.0));
    // the budget field, while it is edited
    if let Some(mut text) = cx.d.budget_edit.take() {
        let mut keep = true;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Budget").color(cx.pal.dim).size(11.0));
            let te = ui.add(egui::TextEdit::singleline(&mut text).desired_width(80.0).id_salt("drama-budget-edit"));
            let te = crate::widgets::accessible_name(te, "New credit budget");
            let val = text.trim().replace(',', "").parse::<i64>().ok().filter(|c| (100..=200_000).contains(c));
            let r = small_button(ui, cx.pal, "Set", None, val.is_some(), Btn::Accent);
            cx.reg(ui, "drama.budget.set", r.rect, "Set budget");
            if (r.clicked() || te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                && let Some(c) = val
            {
                cx.actions.push(Action::SetBudget(c));
                keep = false;
            }
        });
        if keep {
            cx.d.budget_edit = Some(text);
        }
    }
    ui.add_space(2.0);
}

fn open_drama(cx: &mut Cx, ui: &mut egui::Ui, v: &View) {
    let pr = v.drama.progress.clone().or_else(|| v.drama.open.as_ref().map(|d| d.summary.progress.clone())).unwrap_or_default();
    header(cx, ui, v, &pr);
    if let Some(e) = &v.drama.last_error
        && !v.drama.connected
        && v.drama.following.is_some()
    {
        ui.label(egui::RichText::new(e).color(cx.pal.amber).size(10.5));
    }
    if cx.d.plan_open {
        plan_view(cx, ui, v);
        return;
    }
    // the composer stays at the bottom; the feed takes the rest
    let composer_h = 44.0;
    let feed_h = (ui.available_height() - composer_h - 6.0).max(80.0);
    let feed_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), feed_h));
    let mut f = ui.new_child(egui::UiBuilder::new().max_rect(feed_rect).id_salt("drama-feed").layout(egui::Layout::top_down(egui::Align::Min)));
    egui::ScrollArea::vertical().id_salt("drama-feed-scroll").stick_to_bottom(true).auto_shrink([false, false]).show(&mut f, |ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        let evs = &v.drama.events;
        let mut i = 0;
        while i < evs.len() {
            let e = &evs[i];
            if e.kind == "tool" || e.kind == "tool_done" {
                // a run of tool steps is one line: the latest step and how many there were
                let mut j = i;
                while j + 1 < evs.len() && matches!(evs[j + 1].kind.as_str(), "tool" | "tool_done") {
                    j += 1;
                }
                let run = &evs[i..=j];
                if let Some(last) = run.iter().rev().find(|x| x.kind == "tool") {
                    let n = run.iter().filter(|x| x.kind == "tool").count();
                    let tool = tool_label(last.data["tool"].as_str().unwrap_or_default());
                    let who = agent_name(last.agent().unwrap_or_default());
                    let text = if n > 1 { format!("{who} · {tool}  (+{} steps)", n - 1) } else { format!("{who} · {tool}") };
                    activity(cx, ui, Icon::Wrench, &text, cx.pal.faint);
                }
                i = j + 1;
                continue;
            }
            event(cx, ui, e);
            i += 1;
        }
        for l in &v.drama.live {
            live(cx, ui, l);
        }
        // the final cut closes the conversation, at the bottom
        if let Some(d) = &v.drama.open
            && let Some(url) = &d.summary.final_url
        {
            ui.add_space(4.0);
            clip(cx, ui, "Final cut", Some(&d.summary.label()), url, "drama.final", true);
        }
        let running = v.drama.following.is_some() && v.drama.open.as_ref().is_some_and(|d| d.summary.active());
        if running && v.drama.live.is_empty() {
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
            kit::dots(ui, pos2(r.min.x + 12.0, r.center().y), cx.pal.brand);
            let since = fmt_since(cx.now - cx.d.seen.1);
            // the step in progress: a tool call that has not finished yet, else the phase
            let what = match v.drama.events.iter().rev().find(|e| matches!(e.kind.as_str(), "tool" | "tool_done" | "take" | "review" | "shot")) {
                Some(e) if e.kind == "tool" => {
                    let tool = e.data["tool"].as_str().unwrap_or_default();
                    let hint = slow_hint(tool).map(|h| format!(" — {h}")).unwrap_or_default();
                    format!("{} · {}{hint}", agent_name(e.agent().unwrap_or_default()), tool_label(tool))
                }
                _ if pr.detail.is_empty() => "Working".to_string(),
                _ => pr.detail.clone(),
            };
            kit::text_line(
                ui.painter(),
                pos2(r.min.x + 28.0, r.center().y),
                Align2::LEFT_CENTER,
                &format!("{what} · {since}"),
                Tokens::ui(11.0),
                cx.pal.dim,
                w - 32.0,
            );
        }
        ui.add_space(4.0);
    });
    ui.allocate_rect(feed_rect, Sense::hover());
    composer(cx, ui, v);
}

/// A clip in one compact row: its frame (a click plays it), a label and a note, Play and Add.
fn clip(cx: &mut Cx, ui: &mut egui::Ui, label: &str, note: Option<&str>, url: &str, id: &str, highlight: bool) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 58.0), Sense::hover());
    let p = ui.painter().clone();
    if highlight {
        p.rect_filled(r, 8.0, alpha(cx.pal.success, 0.08));
        p.rect_stroke(r, 8.0, Stroke::new(1.0, alpha(cx.pal.success, 0.45)), StrokeKind::Inside);
    } else {
        p.rect_filled(r, 8.0, cx.pal.card);
    }
    let tr = Rect::from_min_size(pos2(r.min.x + 5.0, r.min.y + 5.0), vec2(36.0, 48.0));
    let tresp = ui.interact(tr, egui::Id::unique(("drama-clip", id)), Sense::click());
    match cx.tex(url) {
        Some(t) => kit::image_cover(&p, tr, 5.0, t),
        None => {
            kit::kind_tile(&p, tr, 5.0, cx.pal, filmcraft_zorg::upload_type(url.split(['?', '#']).next().unwrap_or(url)).map_or(MediaKind::Video, |(_, k)| k))
        }
    }
    if tresp.hovered() {
        icons::paint(&p, Rect::from_center_size(tr.center(), vec2(16.0, 16.0)), Icon::Play, egui::Color32::WHITE);
    }
    kit::a11y(&tresp, egui::Role::Button, true, &format!("Play {label}"));
    cx.reg(ui, &format!("{id}.preview"), tr, "Play");
    if tresp.clicked() {
        cx.actions.push(Action::Use(url.to_string(), "play"));
    }
    let tw = (w - 120.0).max(40.0);
    let fg = if highlight { cx.pal.success } else { cx.pal.text };
    kit::text_line(&p, pos2(tr.max.x + 9.0, r.min.y + (if note.is_some() { 20.0 } else { 29.0 })), Align2::LEFT_CENTER, label, Tokens::semibold(11.5), fg, tw);
    if let Some(n) = note {
        kit::text_line(&p, pos2(tr.max.x + 9.0, r.min.y + 38.0), Align2::LEFT_CENTER, n, Tokens::ui(10.5), cx.pal.dim, tw);
    }
    for (k, (what, icon, then)) in [("Add to timeline", Icon::Insert, "place"), ("Play", Icon::Play, "play")].into_iter().enumerate() {
        let br = Rect::from_center_size(pos2(r.max.x - 18.0 - k as f32 * 30.0, r.center().y), vec2(26.0, 26.0));
        let resp = ui.interact(br, egui::Id::unique(("drama-clip-btn", id, then)), Sense::click());
        p.rect_filled(br, 6.0, if resp.hovered() { cx.pal.card_hover } else { cx.pal.well });
        icons::paint(&p, Rect::from_center_size(br.center(), vec2(12.0, 12.0)), icon, if then == "place" { cx.pal.brand } else { cx.pal.text });
        kit::a11y(&resp, egui::Role::Button, true, what);
        let resp = resp.on_hover_text(what);
        cx.reg(ui, &format!("{id}.{then}"), br, what);
        if resp.clicked() {
            cx.actions.push(Action::Use(url.to_string(), then));
        }
    }
}

fn agent_name(agent: &str) -> &str {
    match agent {
        "showrunner" => "Showrunner",
        "scene_planner" => "Director",
        "shot_director" => "Cinematographer",
        "reviewer" => "Script supervisor",
        "producer" => "Producer",
        other => other,
    }
}

/// A line of activity: an icon, text, muted.
fn activity(cx: &Cx, ui: &mut egui::Ui, icon: Icon, text: &str, color: egui::Color32) {
    let w = ui.available_width();
    let rows = if text.len() > 110 { 2 } else { 1 };
    let (r, _) = ui.allocate_exact_size(vec2(w, 15.0 * rows as f32 + 1.0), Sense::hover());
    let p = ui.painter();
    icons::paint(p, Rect::from_center_size(pos2(r.min.x + 8.0, r.min.y + 8.0), vec2(11.0, 11.0)), icon, color);
    kit::text_block(p, pos2(r.min.x + 22.0, r.min.y + 1.0), text, Tokens::ui(11.0), if color == cx.pal.faint { cx.pal.dim } else { color }, w - 24.0, rows);
}

/// A message, with the clips and pictures it mentions shown as previews under it.
fn message(cx: &mut Cx, ui: &mut egui::Ui, who: &str, text: &str, mine: bool, seq: u64) {
    let media = filmcraft_zorg::drama::media_in_text(text);
    if media.is_empty() {
        bubble(cx, ui, who, text, mine);
        return;
    }
    bubble(cx, ui, who, &filmcraft_zorg::drama::without_media(text), mine);
    for (n, (url, kind)) in media.iter().enumerate() {
        let label = match kind {
            MediaKind::Video => "Clip",
            MediaKind::Image => "Picture",
            MediaKind::Audio => "Audio",
        };
        clip(cx, ui, label, Some(url.rsplit('/').next().unwrap_or_default()), url, &format!("drama.msg.{seq}.{n}"), false);
    }
}

fn bubble(cx: &Cx, ui: &mut egui::Ui, who: &str, text: &str, mine: bool) {
    let fill = if mine { alpha(cx.pal.brand, 0.13) } else { cx.pal.card };
    let w = ui.available_width();
    ui.with_layout(egui::Layout::top_down(if mine { egui::Align::Max } else { egui::Align::Min }), |ui| {
        ui.set_max_width(w * 0.88);
        egui::Frame::new().fill(fill).corner_radius(8.0).inner_margin(egui::Margin::symmetric(9, 6)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(egui::RichText::new(who).color(if mine { cx.pal.brand } else { cx.pal.brand2 }).size(10.0).strong());
            markdown(ui, text, cx.pal.text, 12.0);
        });
    });
}

fn event(cx: &mut Cx, ui: &mut egui::Ui, e: &Event) {
    let pal = *cx.pal;
    match e.kind.as_str() {
        "user" => bubble(cx, ui, if e.data["kind"].as_str() == Some("brief") { "Your brief" } else { "You" }, &e.message, true),
        "reply" => message(cx, ui, "Producer", &e.message, false, e.seq),
        "say" => message(cx, ui, agent_name(e.agent().unwrap_or("Agent")), &e.message, false, e.seq),
        "voice" => match e.url() {
            Some(u) => {
                let u = u.to_string();
                let line = e.data["line"].as_str().map(|l| format!("\u{201c}{l}\u{201d}"));
                clip(cx, ui, &e.message, line.as_deref(), &u, &format!("drama.media.{}", e.seq), false);
            }
            None => activity(cx, ui, Icon::Mic, &e.message, pal.text),
        },
        "memory" => activity(cx, ui, Icon::Sparkle, &e.message, pal.brand2),
        "thought" => thought(cx, ui, e),
        "phase" | "scene_plan" => {
            ui.add_space(2.0);
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
            let p = ui.painter();
            let g = p.layout_no_wrap(e.message.clone(), Tokens::semibold(10.5), pal.dim);
            let tw = g.size().x.min(w - 20.0);
            p.hline(r.min.x..=r.center().x - tw / 2.0 - 8.0, r.center().y, Stroke::new(1.0, pal.border));
            p.hline(r.center().x + tw / 2.0 + 8.0..=r.max.x, r.center().y, Stroke::new(1.0, pal.border));
            kit::text_line(p, r.center(), Align2::CENTER_CENTER, &e.message, Tokens::semibold(10.5), pal.dim, w - 20.0);
        }
        "plan" => {
            let scenes = cx.plan.and_then(|p| p["scenes"].as_array()).map_or(0, Vec::len);
            let people = cx.plan.and_then(|p| p["characters"].as_array()).map_or(0, Vec::len);
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(w, 44.0), Sense::hover());
            let p = ui.painter().clone();
            p.rect_filled(r, 8.0, pal.card);
            p.rect_stroke(r, 8.0, Stroke::new(1.0, alpha(pal.brand2, 0.4)), StrokeKind::Inside);
            icons::paint(&p, Rect::from_center_size(pos2(r.min.x + 16.0, r.center().y), vec2(14.0, 14.0)), Icon::ListView, pal.brand2);
            kit::text_line(&p, pos2(r.min.x + 32.0, r.min.y + 15.0), Align2::LEFT_CENTER, &e.message, Tokens::semibold(11.5), pal.text, w - 140.0);
            let sub = e.data["logline"].as_str().map_or_else(|| format!("{scenes} scenes · {people} characters"), str::to_string);
            kit::text_line(&p, pos2(r.min.x + 32.0, r.min.y + 31.0), Align2::LEFT_CENTER, &sub, Tokens::ui(10.5), pal.dim, w - 140.0);
            let mut child =
                ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(r.max.x - 96.0, r.min.y + 10.0), pos2(r.max.x - 8.0, r.max.y - 10.0))));
            let b = small_button(&mut child, &pal, "Open plan", None, cx.plan.is_some(), Btn::Accent);
            cx.reg(ui, &format!("drama.planCard.{}", e.seq), b.rect, "Open plan");
            if b.clicked() {
                cx.actions.push(Action::OpenPlan);
            }
        }
        "cast" => {
            let url = e.url().unwrap_or_default().to_string();
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(64.0, 40.0), Sense::hover());
                match cx.tex(&url) {
                    Some(t) => kit::image_cover(ui.painter(), r, 6.0, t),
                    None => kit::kind_tile(ui.painter(), r, 6.0, &pal, MediaKind::Image),
                }
                ui.label(egui::RichText::new(&e.message).color(pal.text).size(12.0));
            });
        }
        "shot" => activity(cx, ui, Icon::Camera, &e.message, pal.text),
        "tool" => {
            let tool = e.data["tool"].as_str().unwrap_or_default();
            activity(cx, ui, Icon::Wrench, &format!("{} · {}", agent_name(e.agent().unwrap_or_default()), tool_label(tool)), pal.faint);
        }
        "tool_done" => {}
        "tool_error" | "take_failed" | "retry" => activity(cx, ui, Icon::Info, &e.message, pal.amber),
        "take" | "scene" => {
            let url = e.url().unwrap_or_default().to_string();
            if url.is_empty() {
                activity(cx, ui, Icon::Film, &e.message, pal.text);
            } else {
                let (label, note) = match e.message.split_once(": ") {
                    Some((a, b)) => (b.to_string(), Some(a.to_string())),
                    None => (e.message.clone(), None),
                };
                clip(cx, ui, &label, note.as_deref(), &url, &format!("drama.media.{}", e.seq), false);
            }
        }
        "review" => {
            let score = e.data["score"].as_i64().unwrap_or(0);
            let c = if score >= 7 { pal.success } else { pal.amber };
            let w = ui.available_width();
            let issue = e.data["issues"].as_array().and_then(|a| a.first()).and_then(Value::as_str).filter(|_| score < 7);
            let (r, _) = ui.allocate_exact_size(vec2(w, if issue.is_some() { 34.0 } else { 18.0 }), Sense::hover());
            let p = ui.painter();
            let b = kit::badge(p, pos2(r.min.x + 22.0, r.min.y + 9.0), Align2::LEFT_CENTER, &format!("{score}/10"), c, alpha(c, 0.15));
            let verdict = if score >= 7 { "Approved by the script supervisor" } else { "Sent back for a retake" };
            kit::text_line(p, pos2(b.max.x + 6.0, r.min.y + 9.0), Align2::LEFT_CENTER, verdict, Tokens::ui(11.0), pal.dim, w - b.width() - 30.0);
            if let Some(i) = issue {
                kit::text_line(p, pos2(r.min.x + 22.0, r.min.y + 26.0), Align2::LEFT_CENTER, i, Tokens::ui(10.5), pal.faint, w - 24.0);
            }
        }
        "music" => match e.url() {
            Some(u) => {
                let u = u.to_string();
                clip(cx, ui, "Score", Some("Music under the dialogue"), &u, &format!("drama.media.{}", e.seq), false);
            }
            None => activity(cx, ui, Icon::Audio, &e.message, pal.text),
        },
        "replanning" => activity(cx, ui, Icon::Reset, &e.message, pal.brand2),
        "completed" => activity(cx, ui, Icon::Star, &e.message, pal.success),
        "failed" => activity(cx, ui, Icon::Info, &e.message, pal.danger),
        "paused" | "cancelled" | "awaiting_approval" => activity(cx, ui, Icon::Pause, &e.message, pal.amber),
        _ => activity(cx, ui, Icon::Info, &e.message, pal.faint),
    }
}

/// A small upper-case heading in the plan.
fn plan_heading(ui: &mut egui::Ui, pal: &Pal, text: &str) {
    ui.add_space(8.0);
    ui.label(egui::RichText::new(text.to_uppercase()).color(pal.faint).size(10.0).strong());
}

/// The whole plan, to read before approving: story, look, cast, sets, scenes and music; the footer
/// approves it or asks for a revision.
fn plan_view(cx: &mut Cx, ui: &mut egui::Ui, v: &View) {
    let Some(d) = &v.drama.open else { return };
    let pal = *cx.pal;
    let status = v.drama.progress.as_ref().map_or(d.summary.status.as_str(), |p| p.status.as_str());
    let waiting = status == "awaiting_approval";
    let rewriting = matches!(status, "queued" | "planning") && d.plan.is_none();
    let footer_h = if waiting { 72.0 } else { 34.0 };
    let body = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), (ui.available_height() - footer_h - 4.0).max(80.0)));
    let mut b = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("drama-plan").layout(egui::Layout::top_down(egui::Align::Min)));
    let watch: &Cx = cx;
    egui::ScrollArea::vertical().id_salt("drama-plan-scroll").stick_to_bottom(d.plan.is_none()).auto_shrink([false, false]).show(&mut b, |ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 3.0);
        let Some(plan) = &d.plan else {
            ui.add_space(10.0);
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(w, 5.0), Sense::hover());
            kit::shimmer_bar(ui, r, &pal, pal.brand2);
            ui.label(egui::RichText::new(if rewriting { "Rewriting the plan with your notes…" } else { "Loading the plan…" }).color(pal.dim).size(12.0));
            // the showrunner's thinking, live, while it rewrites
            for l in &v.drama.live {
                live(watch, ui, l);
            }
            return;
        };
        let txt = |v: &Value| v.as_str().unwrap_or_default().to_string();
        ui.label(egui::RichText::new(txt(&plan["title"])).color(pal.text).size(16.0).strong());
        ui.label(egui::RichText::new(txt(&plan["logline"])).color(pal.dim).size(12.0));
        let mut facts = vec![txt(&plan["genre"]), txt(&plan["language"]), d.summary.settings.aspect_ratio.clone()];
        let total: i64 = plan["scenes"].as_array().map_or(0, |a| a.iter().map(|s| s["target_seconds"].as_i64().unwrap_or(0)).sum());
        facts.push(format!("~{total}s"));
        facts.retain(|f| !f.is_empty());
        ui.label(egui::RichText::new(facts.join(" · ")).color(pal.faint).size(11.0));

        plan_heading(ui, &pal, "Look");
        ui.label(egui::RichText::new(txt(&plan["visual_style"])).color(pal.text).size(11.5));

        let names: HashMap<String, String> = plan["characters"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(plan["locations"].as_array().into_iter().flatten())
            .map(|x| (txt(&x["id"]), txt(&x["name"])))
            .collect();
        plan_heading(ui, &pal, "Cast");
        for c in plan["characters"].as_array().into_iter().flatten() {
            egui::Frame::new().fill(pal.card).corner_radius(8.0).inner_margin(egui::Margin::symmetric(9, 6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(txt(&c["name"])).color(pal.text).size(12.0).strong());
                    ui.label(egui::RichText::new(txt(&c["role"])).color(pal.brand2).size(10.5));
                });
                ui.label(egui::RichText::new(txt(&c["look"])).color(pal.dim).size(11.0));
                ui.label(egui::RichText::new(format!("Voice: {}", txt(&c["voice"]))).color(pal.faint).size(10.5));
            });
        }
        plan_heading(ui, &pal, "Sets");
        for l in plan["locations"].as_array().into_iter().flatten() {
            ui.label(egui::RichText::new(txt(&l["name"])).color(pal.text).size(11.5).strong());
            ui.label(egui::RichText::new(txt(&l["look"])).color(pal.dim).size(11.0));
        }
        plan_heading(ui, &pal, "Scenes");
        for (n, sc) in plan["scenes"].as_array().into_iter().flatten().enumerate() {
            egui::Frame::new().fill(pal.card).corner_radius(8.0).inner_margin(egui::Margin::symmetric(9, 7)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let then = match sc["transition_out"].as_str() {
                    Some("dissolve") => "dissolve",
                    Some("fade_black") => "fade to black",
                    _ => "cut",
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{}  {}", n + 1, txt(&sc["title"]))).color(pal.text).size(12.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(format!("{}s · then {then}", sc["target_seconds"].as_i64().unwrap_or(0))).color(pal.faint).size(10.5));
                    });
                });
                ui.label(egui::RichText::new(txt(&sc["summary"])).color(pal.dim).size(11.0));
                for beat in sc["beats"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    ui.label(egui::RichText::new(format!("•  {beat}")).color(pal.text).size(11.0));
                }
                let who: Vec<String> = sc["character_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|i| names.get(i).cloned().unwrap_or_else(|| i.to_string()))
                    .collect();
                let place = sc["location_id"].as_str().and_then(|i| names.get(i).cloned()).unwrap_or_default();
                let mut meta = vec![];
                if !who.is_empty() {
                    meta.push(who.join(", "));
                }
                if !place.is_empty() {
                    meta.push(place);
                }
                if let Some(m) = sc["mood"].as_str() {
                    meta.push(m.to_string());
                }
                ui.label(egui::RichText::new(meta.join(" · ")).color(pal.faint).size(10.5));
            });
        }
        plan_heading(ui, &pal, "Music");
        let music = if plan["music"]["enabled"].as_bool().unwrap_or(false) { txt(&plan["music"]["prompt"]) } else { "No music".into() };
        ui.label(egui::RichText::new(music).color(pal.dim).size(11.0));
        ui.add_space(8.0);
    });
    ui.allocate_rect(body, Sense::hover());
    // the footer: approve or revise (while it waits), else back to the activity
    let id = d.summary.id.clone();
    if waiting {
        egui::Frame::new().fill(pal.well).stroke(Stroke::new(1.0, pal.border)).corner_radius(8.0).inner_margin(6.0).show(ui, |ui| {
            let te = egui::TextEdit::singleline(&mut cx.d.revise)
                .id_salt("drama-revise")
                .frame(egui::Frame::NONE)
                .hint_text(egui::RichText::new("What should change? e.g. \"add a twist in scene 2\"").color(pal.faint))
                .font(Tokens::ui(12.0))
                .text_color(pal.text)
                .desired_width(ui.available_width());
            let r = crate::widgets::accessible_name(ui.add(te), "What to change in the plan");
            cx.reg(ui, "drama.revise", r.rect, "What to change in the plan");
            ui.horizontal(|ui| {
                let r = small_button(ui, &pal, "Back", Some(Icon::ChevronLeft), true, Btn::Quiet);
                cx.reg(ui, "drama.plan.close", r.rect, "Back to activity");
                if r.clicked() {
                    cx.actions.push(Action::ClosePlan(id.clone()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let r = small_button(ui, &pal, "Approve & shoot", Some(Icon::Play), !cx.busy, Btn::Primary);
                    cx.reg(ui, "drama.approve", r.rect, "Approve and start shooting");
                    if r.clicked() {
                        cx.actions.push(Action::Approve);
                    }
                    let can = !cx.d.revise.trim().is_empty() && !cx.busy;
                    let r = small_button(ui, &pal, "Revise plan", Some(Icon::Reset), can, Btn::Accent);
                    cx.reg(ui, "drama.replan", r.rect, "Revise plan");
                    if r.clicked() {
                        cx.actions.push(Action::Replan);
                    }
                });
            });
        });
    } else {
        ui.horizontal(|ui| {
            let r = small_button(ui, &pal, "Back to activity", Some(Icon::ChevronLeft), true, Btn::Quiet);
            cx.reg(ui, "drama.plan.close", r.rect, "Back to activity");
            if r.clicked() {
                cx.actions.push(Action::ClosePlan(id.clone()));
            }
            if rewriting {
                ui.label(egui::RichText::new("The showrunner is rewriting the plan").color(pal.dim).size(11.0));
            }
        });
    }
}

/// Model text for display: escaped line breaks (`\\n` written out) become real ones.
fn clean(text: &str) -> String {
    text.replace("\\n", "\n")
}

/// Markdown (what the agents write: bold, lists, code, quotes) rendered with egui_commonmark, in
/// `color` at `size` pt (thinking is drawn dimmer than replies).
fn markdown(ui: &mut egui::Ui, text: &str, color: egui::Color32, size: f32) {
    type Cache = std::sync::Arc<std::sync::Mutex<egui_commonmark::CommonMarkCache>>;
    let cache: Cache = ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Cache>(egui::Id::unique("drama-markdown-cache")).clone());
    let mut cache = cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    ui.scope(|ui| {
        // body text in `color`; **bold** (egui's strong text) a step brighter so it stands out
        let strong = if ui.visuals().dark_mode { kit::lerp(color, egui::Color32::WHITE, 0.6) } else { kit::lerp(color, egui::Color32::BLACK, 0.6) };
        let v = ui.visuals_mut();
        v.override_text_color = None;
        v.widgets.noninteractive.fg_stroke.color = color;
        v.widgets.inactive.fg_stroke.color = color;
        v.widgets.active.fg_stroke.color = strong;
        let style = ui.style_mut();
        for (ts, font) in style.text_styles.iter_mut() {
            font.size = match ts {
                egui::TextStyle::Heading => size + 3.0,
                egui::TextStyle::Small => size - 1.5,
                _ => size,
            };
        }
        ui.spacing_mut().item_spacing.y = 3.0;
        // list rows wrap in a row at least `interact_size.y` high while the bullet is drawn at text
        // height: make them the same so bullets line up with their first line
        let line = ui.text_style_height(&egui::TextStyle::Body);
        ui.spacing_mut().interact_size.y = line;
        egui_commonmark::CommonMarkViewer::new().show(ui, &mut cache, &clean(text));
    });
}

/// How long a slow step usually takes, so a quiet wait does not look stuck.
fn slow_hint(tool: &str) -> Option<&'static str> {
    match tool {
        "render_video" | "minimax_hailuo3_video" => Some("renders usually take 1–3 min"),
        "make_keyframe" | "nanobanana_pro_generate_image" | "nanobanana2_generate_image" | "gpt_image_generate" | "gpt_image_edit" => Some("about a minute"),
        "wait_for_job" => Some("waiting for the render"),
        _ => None,
    }
}

fn tool_label(tool: &str) -> &str {
    match tool {
        "make_keyframe" => "composing a keyframe",
        "render_video" => "shooting the clip",
        "wait_for_job" => "waiting for a render",
        "submit_shot" => "handing the take to the editor",
        "minimax_hailuo3_video" => "MiniMax video",
        "nanobanana_pro_generate_image" | "nanobanana2_generate_image" => "Nano Banana image",
        "gpt_image_generate" | "gpt_image_edit" => "GPT image",
        "describe_image" => "looking at an image",
        other => other,
    }
}

/// A saved thought: its first line, the whole text when expanded.
fn thought(cx: &mut Cx, ui: &mut egui::Ui, e: &Event) {
    let open = cx.d.expanded.contains(&e.seq);
    let first = e.message.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim_matches('*').trim();
    let who = agent_name(e.agent().unwrap_or("agent"));
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(vec2(w, 17.0), Sense::click());
    let p = ui.painter();
    icons::paint(
        p,
        Rect::from_center_size(pos2(r.min.x + 8.0, r.center().y), vec2(10.0, 10.0)),
        if open { Icon::ChevronDown } else { Icon::ChevronRight },
        cx.pal.faint,
    );
    kit::text_line(
        p,
        pos2(r.min.x + 20.0, r.center().y),
        Align2::LEFT_CENTER,
        &format!("{who} thought · {first}"),
        Tokens::ui(11.0),
        if resp.hovered() { cx.pal.text } else { cx.pal.dim },
        w - 24.0,
    );
    kit::a11y(&resp, egui::Role::Button, true, &format!("{who} thought, {}", if open { "expanded" } else { "collapsed" }));
    cx.reg(ui, &format!("drama.thought.{}", e.seq), r, "Thought");
    if resp.clicked() {
        cx.actions.push(Action::ToggleThought(e.seq));
    }
    if open {
        egui::Frame::new().fill(cx.pal.well).corner_radius(8.0).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            markdown(ui, &e.message, cx.pal.dim, 11.5);
        });
    }
}
/// What an agent is streaming right now.
fn live(cx: &Cx, ui: &mut egui::Ui, l: &LiveText) {
    let who = agent_name(&l.agent);
    let head = if l.kind == "thought" { format!("{who} is thinking") } else { format!("{who} is writing") };
    egui::Frame::new()
        .fill(alpha(cx.pal.brand2, 0.07))
        .stroke(Stroke::new(1.0, alpha(cx.pal.brand2, 0.35)))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(9, 6))
        .show(ui, |ui| {
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(w, 14.0), Sense::hover());
            kit::dots(ui, pos2(r.min.x + 10.0, r.center().y), cx.pal.brand2);
            kit::text_line(ui.painter(), pos2(r.min.x + 26.0, r.center().y), Align2::LEFT_CENTER, &head, Tokens::semibold(10.5), cx.pal.brand2, w - 30.0);
            // the latest few hundred characters, so the box stays small
            // the latest few hundred characters, from a line start so the Markdown stays whole
            let n = l.text.chars().count();
            let mut tail: String = l.text.chars().skip(n.saturating_sub(600)).collect();
            if n > 600
                && let Some(i) = tail.find('\n')
            {
                tail = tail[i + 1..].to_string();
            }
            markdown(ui, &tail, cx.pal.dim, 11.0);
        });
}

fn composer(cx: &mut Cx, ui: &mut egui::Ui, v: &View) {
    let Some(d) = &v.drama.open else { return };
    let hint = if d.summary.status == "completed" { "Notes now shape your next dramas" } else { "Direct the agent: more close-ups, end on a cliffhanger…" };
    let frame = egui::Frame::new().fill(cx.pal.well).stroke(Stroke::new(1.0, cx.pal.border)).corner_radius(8.0).inner_margin(egui::Margin::symmetric(8, 4));
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            let w = ui.available_width() - 34.0;
            let te = egui::TextEdit::multiline(&mut cx.d.note)
                .id_salt("drama-note")
                .frame(egui::Frame::NONE)
                .hint_text(egui::RichText::new(hint).color(cx.pal.faint))
                .font(Tokens::ui(12.5))
                .text_color(cx.pal.text)
                .desired_width(w)
                .desired_rows(1)
                .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter));
            let r = crate::widgets::accessible_name(ui.add(te), "Direction for the agent");
            cx.reg(ui, "drama.note", r.rect, "Direction for the agent");
            let enter = (r.has_focus() || r.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
            let ok = !cx.d.note.trim().is_empty() && cx.d.note_job.is_none();
            let (br, bresp) = ui.allocate_exact_size(vec2(28.0, 28.0), if ok { Sense::click() } else { Sense::hover() });
            let p = ui.painter();
            if ok {
                kit::gradient_circle(p, br.center(), 14.0, cx.pal.brand, cx.pal.brand2);
            } else {
                p.circle_filled(br.center(), 14.0, cx.pal.card);
            }
            icons::paint(p, Rect::from_center_size(br.center(), vec2(13.0, 13.0)), Icon::ArrowUp, if ok { egui::Color32::WHITE } else { cx.pal.faint });
            kit::a11y(&bresp, egui::Role::Button, ok, "Send");
            cx.reg(ui, "drama.send", br, "Send");
            if ok && (bresp.clicked() || enter) {
                cx.actions.push(Action::Note);
            }
        });
    });
}

fn memory(cx: &mut Cx, ui: &mut egui::Ui, v: &View) {
    egui::ScrollArea::vertical().id_salt("drama-memory").auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(4.0);
        ui.label(egui::RichText::new("What Drama Studio remembers").color(cx.pal.text).strong().size(15.0));
        ui.label(
            egui::RichText::new(
                "Lasting preferences picked up from your briefs and notes. Every new drama is planned with them; remove anything that is wrong.",
            )
            .color(cx.pal.dim)
            .size(11.5),
        );
        ui.add_space(6.0);
        match &v.drama.memory {
            None => {
                let w = ui.available_width();
                let (r, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
                kit::shimmer_bar(ui, r, cx.pal, cx.pal.brand);
            }
            Some(items) if items.is_empty() => {
                ui.label(egui::RichText::new("Nothing yet.").color(cx.pal.faint));
            }
            Some(items) => {
                for (n, m) in items.iter().enumerate() {
                    let w = ui.available_width();
                    let (r, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(r, 7.0, cx.pal.card);
                    icons::paint(p, Rect::from_center_size(pos2(r.min.x + 14.0, r.center().y), vec2(12.0, 12.0)), Icon::Sparkle, cx.pal.brand2);
                    kit::text_line(p, pos2(r.min.x + 28.0, r.center().y), Align2::LEFT_CENTER, &m.text, Tokens::ui(12.0), cx.pal.text, w - 64.0);
                    let xr = Rect::from_center_size(pos2(r.max.x - 16.0, r.center().y), vec2(22.0, 22.0));
                    let resp = ui.interact(xr, egui::Id::unique(("drama-forget", n)), Sense::click());
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(xr.center(), vec2(11.0, 11.0)),
                        Icon::Close,
                        if resp.hovered() { cx.pal.danger } else { cx.pal.faint },
                    );
                    kit::a11y(&resp, egui::Role::Button, true, &format!("Forget: {}", m.text));
                    cx.reg(ui, &format!("drama.memory.{n}.forget"), xr, "Forget");
                    if resp.clicked() {
                        cx.actions.push(Action::Forget(m.id.clone()));
                    }
                }
            }
        }
        ui.add_space(8.0);
        kit::field(
            ui,
            cx.pal,
            &kit::Field {
                id: "drama-memory-add",
                name: "Something to remember",
                hint: "e.g. Always end on a cliffhanger",
                icon: Some(Icon::Plus),
                password: false,
            },
            &mut cx.d.memory_text,
        );
        let ok = cx.d.memory_text.trim().chars().count() >= 3 && cx.d.memory_job.is_none();
        let r = kit::ghost_button(ui, cx.pal, vec2(140.0, 30.0), "Remember", Some(Icon::Plus), ok, true);
        cx.reg(ui, "drama.memory.add", r.rect, "Remember");
        if r.clicked() {
            cx.actions.push(Action::Remember);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_line_breaks_become_real_ones() {
        assert_eq!(clean("**Plan**\\n\\nNext"), "**Plan**\n\nNext", "Markdown marks stay for the renderer");
    }

    #[test]
    fn eta_reads_in_minutes_and_hours() {
        assert_eq!(fmt_eta(20), "under a minute left");
        assert_eq!(fmt_eta(185), "~3 min left");
        assert!(fmt_eta(4000).starts_with("~1h"));
    }
}
