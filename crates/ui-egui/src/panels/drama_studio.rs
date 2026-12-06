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
//! `drama.brief`, `drama.aspect.<value>`, `drama.seconds.<value>`, `drama.resolution.<value>`,
//! `drama.remember.new`, `drama.videoModel.<id>`, `drama.takes.<n>`, `drama.maxTakes`, `drama.autopilot`, `drama.music`,
//! `drama.budget`, `drama.create`, `drama.approve`, `drama.resume`, `drama.pause`, `drama.stop`,
//! `drama.error.retry`, `drama.error.dismiss`,
//! `drama.setBudget`, `drama.budget.set`, `drama.plan`, `drama.planCard.<seq>`, `drama.revise`, `drama.replan`,
//! `drama.plan.close`, `drama.note`, `drama.send`, `drama.thought.<seq>`, `drama.media.<seq>.<preview|play|place>`,
//! `drama.final.<play|place>`, `drama.memory.add`, `drama.memory.<n>.forget`, `drama.skill.<name>` (new drama),
//! `drama.skills` (the open drama's skills window), `drama.skills.<name>`, `drama.skills.save`, `drama.skills.auto`.

use std::collections::{BTreeSet, HashMap};

use egui::{Align2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_engine::drama_studio::{DramaState, LiveText};
use filmcraft_engine::zorg_studio as zs;
use filmcraft_zorg::MediaKind;
use filmcraft_zorg::drama::{Event, Progress, SkillInfo, Summary};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::zorg_studio::kit::{self, Pal, alpha};
use super::zorg_studio::{job_outcome, thumb_texture};
use crate::FilmcraftApp;
use crate::icons::{self, Icon};
use crate::theme::Tokens;

const PAD: f32 = 12.0;
const SIDEBAR_W: f32 = 230.0;
const LOADS_PER_FRAME: u32 = 2;
/// How often an open drama that is not followed is fetched again, to follow it once it runs.
const RECHECK_SECONDS: f64 = 15.0;

const ASPECTS: [&str; 3] = ["9:16", "16:9", "1:1"];
const LENGTHS: [u32; 5] = [30, 60, 90, 120, 180];
/// Shot video models: id, name, and what choosing it means.
const VIDEO_MODELS: [(&str, &str, &str); 2] = [
    ("minimax-h3", "MiniMax H3", "Each character gets a cast voice sample that every shot they speak in uses."),
    (
        "gemini-omni",
        "Gemini Omni",
        "Takes no voice samples: a speaker's voice carries on by continuing the previous take (up to 30 s), and every shot describes the voices the same way. Speech is best in English.",
    ),
];
/// Shot render resolutions, with what each means for the user.
const RESOLUTIONS: [(&str, &str); 2] =
    [("768P", "Shots render at 768P, the standard quality."), ("2K", "Shots render at 2K: sharper, at about 1.6 times the credits per second.")];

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
    /// The agent cuts and mixes (else each generation goes onto the drama's timeline).
    pub auto_edit: bool,
    /// Shot render resolution: `768P` or `2K`.
    pub resolution: String,
    /// Most takes a shot gets (1-3; 1 is no retakes).
    pub max_takes: u32,
    /// Shot video model: `minimax-h3` or `gemini-omni`.
    pub video_model: String,
    /// What the new drama should remember from the start, one instruction per line.
    pub remember: String,
    /// What was last laid on the open drama's timeline (its id and how many files were ready).
    #[serde(skip)]
    pub layout_key: String,
    /// Credit budget, as typed.
    pub budget: String,
    /// Studio skills activated for the new drama (none: the agent chooses).
    pub skills: Vec<String>,
    /// The open drama's skills window, with its edited choice, while open.
    #[serde(skip)]
    pub skills_edit: Option<Vec<String>>,
    #[serde(skip)]
    pub skills_job: Option<u64>,
    #[serde(skip)]
    pub skills_asked: bool,
    /// Direction for the open drama, as typed.
    pub note: String,
    /// The dramas list beside the drama (wide panel).
    pub sidebar: bool,
    /// The dramas list as a drawer over the drama (narrow panel), as in Direct and Retouch Studio.
    #[serde(skip)]
    pub drawer: bool,
    /// The picture shown large: a cast sheet, set or prop, or one of the user's references.
    #[serde(skip)]
    pub viewing: Option<Viewing>,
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
    /// Autopilot off: the user's edits to each proposed generation, by proposal key.
    #[serde(skip)]
    pub go: HashMap<String, GoEdit>,
    /// Files attached to the brief and to the next message.
    #[serde(skip)]
    pub brief_files: Vec<Attached>,
    #[serde(skip)]
    pub note_files: Vec<Attached>,
    /// The file picker, while open.
    #[serde(skip)]
    pub picker: Option<Picker>,
    #[serde(skip)]
    pub library_job: Option<u64>,
    #[serde(skip)]
    pub assets_job: Option<u64>,
    /// The asset page whose thumbnails were asked for.
    #[serde(skip)]
    pub asset_thumbs_for: String,
    /// When the panel last (re)started following the open drama (egui time), for reconnecting.
    #[serde(skip)]
    pub follow_at: f64,
    /// When the open drama was last fetched while not followed (to see it start from elsewhere).
    pub checked_at: f64,
    /// The last command or job that failed (shown above the drama until the next one works).
    #[serde(skip)]
    pub error: Option<String>,
    /// The drama the user last asked to open (Retry opens it again).
    #[serde(skip)]
    pub opening: Option<String>,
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

/// The user's edits to a proposed generation, kept until it is approved or proposed again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GoEdit {
    /// The proposal revision these edits started from (a new revision resets them).
    pub revision: u32,
    pub prompt: String,
    pub references: Vec<String>,
    pub seconds: Option<u64>,
    /// A change asked for in words.
    pub change: String,
    /// Files attached to the change request.
    pub files: Vec<Attached>,
}

/// A file attached to a message before it is sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub name: String,
    pub kind: MediaKind,
    /// What its preview is drawn from: a remote address or a local path.
    pub preview: Option<String>,
    /// The attachment as `drama.note` takes it: `{jobId}`, `{url}` or `{path}`, with `name` and `kind`.
    pub spec: Value,
}

/// Where the picker's files go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickFor {
    Brief,
    Note,
    /// A change request on the proposal with this key.
    Go(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickTab {
    Generations,
    Assets,
    Link,
}

/// The file picker: the user's generations, their asset library, or a link.
#[derive(Clone, Debug, PartialEq)]
pub struct Picker {
    pub to: PickFor,
    pub tab: PickTab,
    /// `all`, `image`, `video` or `audio`.
    pub kind: String,
    pub search: String,
    pub link: String,
    /// The listing shown was asked for (with this kind and search).
    pub asked: Option<(PickTab, String, String)>,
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
            auto_edit: false,
            resolution: "768P".into(),
            max_takes: 2,
            video_model: "minimax-h3".into(),
            remember: String::new(),
            layout_key: String::new(),
            budget: "6000".into(),
            skills: Vec::new(),
            skills_edit: None,
            skills_job: None,
            skills_asked: false,
            note: String::new(),
            sidebar: true,
            drawer: false,
            viewing: None,
            memory_open: false,
            memory_text: String::new(),
            expanded: BTreeSet::new(),
            plan_open: false,
            revise: String::new(),
            plan_closed_for: None,
            budget_edit: None,
            go: HashMap::new(),
            brief_files: Vec::new(),
            note_files: Vec::new(),
            picker: None,
            library_job: None,
            assets_job: None,
            asset_thumbs_for: String::new(),
            follow_at: 0.0,
            checked_at: 0.0,
            error: None,
            opening: None,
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

/// A picture shown large, with what it is (and the reference handle to name, for the user's own).
#[derive(Clone, Debug, PartialEq)]
pub struct Viewing {
    pub url: String,
    pub title: String,
    pub handle: Option<String>,
}

enum Action {
    LoadList,
    Open(String),
    /// Close the list (narrow panel) to show the drama already open.
    ShowOpen,
    /// Show a picture large (None closes it).
    View(Option<Viewing>),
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
    Retry,
    DismissError,
    Pause,
    GoApprove(String, Value),
    GoRevise(String),
    GoApproveAll,
    Autopilot(bool),
    AutoEdit(bool),
    MaxTakes(u32),
    /// Lay the open drama on its own timeline (made when missing).
    PutOnTimeline,
    Pick(PickFor),
    ClosePicker,
    PickTab(PickTab),
    LoadPicker,
    MorePicker,
    Attach(PickFor, Attached),
    Detach(PickFor, usize),
    PickFiles(PickFor),
    /// Put a reference's handle (`R2`) into the message.
    Mention(String),
    /// Activate studio skills for the open drama (none: the agent chooses).
    SetSkills(Vec<String>),
}

fn exec(app: &mut FilmcraftApp, cmd: &str, p: Value) -> Option<Value> {
    match app.session.execute(cmd, p) {
        Ok(v) => Some(v),
        Err(e) => {
            app.ui.status = format!("Drama Studio: {e}");
            app.ui.drama.error = Some(friendly(&e.to_string()));
            None
        }
    }
}

/// A failure as the user should read it: the service being down is the common case.
fn friendly(e: &str) -> String {
    if e.contains("Connection refused") || e.contains("could not reach") {
        "Can't reach the Drama Studio service. Start it (Full Stack: Start All, or Drama Studio: ADK Agent), then Retry.".into()
    } else {
        e.to_string()
    }
}

fn job_of(v: Option<Value>) -> Option<u64> {
    v.and_then(|v| v["job"].as_u64())
}

/// The panel's own jobs that change the open drama (while one runs, it starts following when done).
fn d_jobs(d: &DramaDraft) -> [Option<u64>; 4] {
    [d.open_job, d.act_job, d.note_job, d.refresh_job]
}

/// Every frame: finish the panel's jobs, follow the open drama, refresh it when it changed.
pub fn follow(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let d = &app.ui.drama;
    let jobs = [d.list_job, d.open_job, d.act_job, d.note_job, d.refresh_job, d.memory_job, d.library_job, d.assets_job, d.skills_job];
    let mut follow_now = false;
    for id in jobs.into_iter().flatten() {
        let Some(r) = job_outcome(app, id) else { continue };
        let d = &mut app.ui.drama;
        // after these the drama may stream again (a run, or the producer's reply to a note)
        let opened = d.open_job == Some(id) || d.act_job == Some(id) || d.note_job == Some(id);
        for slot in [
            &mut d.list_job,
            &mut d.open_job,
            &mut d.act_job,
            &mut d.note_job,
            &mut d.refresh_job,
            &mut d.memory_job,
            &mut d.library_job,
            &mut d.assets_job,
            &mut d.skills_job,
        ] {
            if *slot == Some(id) {
                *slot = None;
            }
        }
        match r {
            Ok(()) => {
                follow_now |= opened;
                app.ui.drama.error = None;
            }
            Err(e) => {
                app.ui.drama.error = Some(friendly(&e));
                app.ui.status = format!("Drama Studio: {e}");
            }
        }
    }
    let (open, stale, following, active) = {
        let st = zs::state(&app.session);
        let active = st.drama.open.as_ref().is_some_and(|d| d.summary.active() || d.summary.running);
        (st.drama.open.is_some(), st.drama.stale, st.drama.following.is_some(), active)
    };
    // a drama still being made is always followed: reconnect when the stream was cancelled or dropped
    let now = ctx.input(|i| i.time);
    let idle = d_jobs(&app.ui.drama).iter().all(Option::is_none);
    let reconnect = open && active && !following && idle && now - app.ui.drama.follow_at > 5.0;
    if (follow_now && open) || reconnect {
        app.ui.drama.follow_at = now;
        exec(app, "drama.follow", json!({}));
    }
    // an open drama that is not followed may start from elsewhere (another device, its producer, a
    // retry after an interruption): look at it again now and then, and follow it once it runs
    let recheck = open && !following && idle && now - app.ui.drama.checked_at > RECHECK_SECONDS;
    if (open && stale || recheck) && app.ui.drama.refresh_job.is_none() && app.ui.drama.open_job.is_none() {
        app.ui.drama.checked_at = now;
        app.ui.drama.refresh_job = job_of(exec(app, "drama.refresh", json!({})));
    }
    if open && !following {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(RECHECK_SECONDS));
    }
    let d = &app.ui.drama;
    if following || [d.list_job, d.open_job, d.act_job, d.note_job, d.refresh_job, d.memory_job, d.library_job, d.assets_job].iter().any(Option::is_some) {
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
    }
}

/// What the panel shows this frame.
struct View {
    signed_in: bool,
    drama: DramaState,
    media: HashMap<String, String>,
    /// The asset library page (shared with Direct Studio) and its thumbnails by asset id, for the picker.
    assets: Option<filmcraft_zorg::AssetPage>,
    asset_thumbs: HashMap<String, String>,
}

fn view(app: &FilmcraftApp) -> View {
    let st = zs::state(&app.session);
    let picking = app.ui.drama.picker.is_some();
    View {
        signed_in: st.account.signed_in(),
        drama: st.drama.clone(),
        media: st.media.clone(),
        assets: if picking { st.assets.clone() } else { None },
        asset_thumbs: if picking { st.thumbs.clone() } else { HashMap::new() },
    }
}

/// Fetch the previews not cached yet. While another fetch runs the request is refused, so the key
/// is cleared and it is asked again on a later frame (else what arrived meanwhile never shows).
fn fetch_previews(app: &mut FilmcraftApp) {
    let busy = exec(app, "zorg.fetchMedia", json!({})).is_some_and(|r| r["busy"].as_bool() == Some(true));
    if busy {
        app.ui.drama.media_key.clear();
    }
}

fn prefetch(app: &mut FilmcraftApp, v: &View) {
    // the picker's listing, once per tab, kind and search; then the asset thumbnails
    if let Some(pk) = &app.ui.drama.picker {
        let want = (pk.tab, pk.kind.clone(), pk.search.trim().to_string());
        if pk.tab != PickTab::Link && pk.asked.as_ref() != Some(&want) {
            run(app, Action::LoadPicker);
        }
        if let Some(page) = &v.assets
            && app.ui.drama.assets_job.is_none()
        {
            let key = format!("{}|{}", page.page, page.items.len());
            if key != app.ui.drama.asset_thumbs_for {
                app.ui.drama.asset_thumbs_for = key;
                exec(app, "zorg.thumbnails", json!({}));
            }
        }
        if v.drama.open.is_none()
            && let Some(lib) = &v.drama.library
        {
            // no drama open: fetch the library previews here (else the drama's fetch covers them)
            let key = format!("library|{}", lib.items.len());
            if key != app.ui.drama.media_key {
                app.ui.drama.media_key = key;
                fetch_previews(app);
            }
        }
    }
    if !app.ui.drama.list_asked {
        app.ui.drama.list_asked = true;
        app.ui.drama.list_job = job_of(exec(app, "drama.list", json!({})));
    }
    if !app.ui.drama.skills_asked {
        app.ui.drama.skills_asked = true;
        app.ui.drama.skills_job = job_of(exec(app, "drama.skills", json!({})));
    }
    if app.ui.drama.memory_open && v.drama.open.is_none() {
        app.ui.drama.memory_open = false; // memory belongs to a drama
    }
    if app.ui.drama.memory_open && !app.ui.drama.memory_asked {
        app.ui.drama.memory_asked = true;
        app.ui.drama.memory_job = job_of(exec(app, "drama.memory", json!({})));
    }
    // auto edit off: lay each downloaded generation on the drama's timeline, once it is here
    if let Some(d) = v.drama.open.as_ref().filter(|d| !d.auto_edit())
        && app.ui.drama.act_job.is_none()
    {
        let l = d.layout();
        let ready = l.shots.iter().chain(&l.score).chain(&l.stills).chain(&l.voices).filter(|(u, _)| v.media.contains_key(u)).count();
        let key = format!("{}|{ready}", d.summary.id);
        if ready > 0 && key != app.ui.drama.layout_key {
            app.ui.drama.layout_key = key;
            // a drama being made starts its own timeline; a finished one only adds to one it already has
            // (Put on timeline starts it), so browsing dramas never adds sequences or moves the user
            let making = d.summary.active() || d.summary.running;
            if let Some(r) = exec(app, "drama.layOut", json!({"create": making})) {
                let n = r["placed"].as_u64().unwrap_or(0);
                if n > 0 {
                    app.ui.status = format!("Drama Studio: {n} new on the drama's timeline");
                }
            }
        }
    }
    // previews of the open drama's media (fetched once, cached on disk)
    if let Some(d) = &v.drama.open {
        let wanted = d.media().len()
            + v.drama.library.as_ref().map_or(0, |l| l.items.len())
            + v.drama.events.iter().map(|e| filmcraft_zorg::drama::media_in_text(&e.message).len() + usize::from(e.url().is_some())).sum::<usize>();
        let key = format!("{}|{wanted}", d.summary.id);
        if key != app.ui.drama.media_key {
            app.ui.drama.media_key = key;
            fetch_previews(app);
        }
    }
}

fn run(app: &mut FilmcraftApp, a: Action) {
    match a {
        Action::LoadList => app.ui.drama.list_job = job_of(exec(app, "drama.list", json!({}))),
        Action::Retry => {
            app.ui.drama.error = None;
            app.ui.drama.list_job = job_of(exec(app, "drama.list", json!({})));
            if let Some(id) = app.ui.drama.opening.clone() {
                app.ui.drama.open_job = job_of(exec(app, "drama.open", json!({"id": id})));
            }
        }
        Action::DismissError => app.ui.drama.error = None,
        Action::View(v) => app.ui.drama.viewing = v,
        Action::ShowOpen => {
            app.ui.drama.drawer = false;
            app.ui.drama.memory_open = false;
        }
        Action::Open(id) => {
            app.ui.drama.opening = Some(id.clone());
            app.ui.drama.drawer = false;
            app.ui.drama.memory_open = false;
            app.ui.drama.memory_asked = false; // each drama remembers its own
            // a waiting plan opens by itself; anything else opens on its activity
            app.ui.drama.plan_open = false;
            app.ui.drama.open_job = job_of(exec(app, "drama.open", json!({"id": id})));
        }
        Action::New => {
            app.ui.drama.drawer = false;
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
                "autoEdit": d.auto_edit,
                "resolution": if d.resolution == "2K" { "2K" } else { "768P" },
                "maxTakes": d.max_takes.clamp(1, 3),
                "videoModel": if d.video_model == "gemini-omni" { "gemini-omni" } else { "minimax-h3" },
                "memory": d.remember,
            });
            if let Ok(b) = d.budget.trim().replace(',', "").parse::<i64>() {
                p["maxCredits"] = json!(b);
            }
            p["attachments"] = specs(&d.brief_files);
            p["skills"] = json!(d.skills);
            if let Some(job) = job_of(exec(app, "drama.create", p)) {
                app.ui.drama.act_job = Some(job);
                app.ui.drama.brief.clear();
                app.ui.drama.brief_files.clear();
                app.ui.drama.remember.clear(); // the new drama's own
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
        Action::Pause => app.ui.drama.act_job = job_of(exec(app, "drama.pause", json!({}))),
        Action::GoApprove(key, mut edits) => {
            edits["key"] = json!(key);
            app.ui.drama.act_job = job_of(exec(app, "drama.go.approve", edits));
            app.ui.drama.go.remove(&key);
        }
        Action::GoRevise(key) => {
            let g = app.ui.drama.go.get(&key).cloned().unwrap_or_default();
            let mut text = g.change.trim().to_string();
            if text.is_empty() && !g.files.is_empty() {
                text = "Use the attached files".into();
            }
            if !text.is_empty() {
                let p = json!({"key": key, "text": text, "attachments": specs(&g.files)});
                app.ui.drama.act_job = job_of(exec(app, "drama.go.revise", p));
                app.ui.drama.go.remove(&key);
            }
        }
        Action::GoApproveAll => {
            app.ui.drama.act_job = job_of(exec(app, "drama.go.approveAll", json!({})));
            app.ui.drama.go.clear();
        }
        Action::Autopilot(on) => app.ui.drama.act_job = job_of(exec(app, "drama.autopilot", json!({"on": on}))),
        Action::PutOnTimeline => {
            if let Some(r) = exec(app, "drama.layOut", json!({"create": true})) {
                let n = r["placed"].as_u64().unwrap_or(0);
                let waiting = r["waiting"].as_u64().unwrap_or(0);
                app.ui.status = match (n, waiting) {
                    (_, w) if w > 0 => format!("Drama Studio: {n} on the drama's timeline; {w} still downloading"),
                    (0, _) => "Drama Studio: everything is already on the drama's timeline".into(),
                    _ => format!("Drama Studio: {n} placed on the drama's timeline (open its tab)"),
                };
            }
        }
        Action::MaxTakes(n) => app.ui.drama.act_job = job_of(exec(app, "drama.maxTakes", json!({"maxTakes": n}))),
        Action::AutoEdit(on) => {
            app.ui.drama.layout_key.clear();
            app.ui.drama.act_job = job_of(exec(app, "drama.autoEdit", json!({"on": on})));
        }
        Action::SetBudget(c) => {
            app.ui.drama.budget_edit = None;
            app.ui.drama.act_job = job_of(exec(app, "drama.budget", json!({"maxCredits": c})));
        }
        Action::Note => {
            let mut text = app.ui.drama.note.trim().to_string();
            if text.is_empty() && !app.ui.drama.note_files.is_empty() {
                text = "Use the attached files".into();
            }
            let p = json!({"text": text, "attachments": specs(&app.ui.drama.note_files)});
            if !text.is_empty()
                && let Some(job) = job_of(exec(app, "drama.note", p))
            {
                app.ui.drama.note_job = Some(job);
                app.ui.drama.note.clear();
                app.ui.drama.note_files.clear();
            }
        }
        Action::Pick(to) => {
            let (tab, kind) = app.ui.drama.picker.as_ref().map_or((PickTab::Generations, "all".to_string()), |p| (p.tab, p.kind.clone()));
            app.ui.drama.picker = Some(Picker { to, tab, kind, search: String::new(), link: String::new(), asked: None });
        }
        Action::ClosePicker => app.ui.drama.picker = None,
        Action::PickTab(tab) => {
            if let Some(p) = app.ui.drama.picker.as_mut() {
                p.tab = tab;
            }
        }
        Action::LoadPicker | Action::MorePicker => {
            let more = matches!(a, Action::MorePicker);
            let Some(pk) = app.ui.drama.picker.as_mut() else { return };
            pk.asked = Some((pk.tab, pk.kind.clone(), pk.search.trim().to_string()));
            let (tab, kind, search) = (pk.tab, pk.kind.clone(), pk.search.trim().to_string());
            match tab {
                PickTab::Generations => {
                    let skip = if more { zs::state(&app.session).drama.library.as_ref().map_or(0, |l| l.items.len()) } else { 0 };
                    app.ui.drama.library_job = job_of(exec(app, "drama.library", json!({"kind": kind, "search": search, "skip": skip})));
                }
                PickTab::Assets => {
                    let page = if more { zs::state(&app.session).assets.as_ref().map_or(1, |p| p.page + 1) } else { 1 };
                    app.ui.drama.assets_job = job_of(exec(app, "zorg.assets", json!({"kind": kind, "search": search, "page": page})));
                }
                PickTab::Link => {}
            }
        }
        Action::Attach(to, file) => {
            if let Some(list) = files_mut(&mut app.ui.drama, &to)
                && !list.iter().any(|f| f.spec == file.spec)
                && list.len() < MAX_FILES
            {
                list.push(file);
            }
        }
        Action::Detach(to, i) => {
            if let Some(list) = files_mut(&mut app.ui.drama, &to)
                && i < list.len()
            {
                list.remove(i);
            }
        }
        Action::PickFiles(to) => {
            let exts = ["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "m4v", "avi", "mp3", "wav", "ogg", "m4a", "aac"];
            app.pick_ui(crate::native_dialogs::FileDialog::OpenFiles { exts: exts.iter().map(|e| e.to_string()).collect() }, move |app, paths| {
                for path in paths {
                    let Some((_, kind)) = filmcraft_zorg::upload_type(&path) else { continue };
                    let name = std::path::Path::new(&path).file_name().map_or(path.clone(), |n| n.to_string_lossy().into_owned());
                    let preview = (kind != MediaKind::Audio).then(|| path.clone());
                    let spec = json!({"path": path, "name": name, "kind": kind.id()});
                    run(app, Action::Attach(to.clone(), Attached { name, kind, preview, spec }));
                }
            });
        }
        Action::Mention(handle) => {
            let note = &mut app.ui.drama.note;
            if !note.is_empty() && !note.ends_with(' ') {
                note.push(' ');
            }
            note.push_str(&handle);
            note.push(' ');
        }
        Action::Use(url, then) => {
            if exec(app, "drama.use", json!({"url": url, "then": then})).is_some() {
                app.ui.status = format!("Drama Studio: bringing the clip into the {} bin", zs::BIN_NAME);
            }
        }
        Action::SetSkills(chosen) => {
            app.ui.drama.skills_edit = None;
            app.ui.drama.act_job = job_of(exec(app, "drama.setSkills", json!({"skills": chosen})));
        }
        // the list and the memory take turns: opening one closes the other
        Action::ToggleList => {
            let d = &mut app.ui.drama;
            // a drawer over the drama when the panel is narrow, a sidebar beside it when wide
            let shown = if d.narrow {
                d.drawer = !d.drawer;
                d.drawer
            } else {
                d.sidebar = !d.sidebar;
                d.sidebar
            };
            if shown && !d.narrow {
                d.memory_open = false;
            }
        }
        Action::ToggleMemory => {
            app.ui.drama.memory_open = !app.ui.drama.memory_open;
            app.ui.drama.memory_asked = false;
            if app.ui.drama.memory_open {
                app.ui.drama.sidebar = false;
                app.ui.drama.drawer = false;
            }
        }
        Action::Remember => {
            let text = app.ui.drama.memory_text.trim().to_string();
            if text.chars().count() >= 3 {
                app.ui.drama.memory_job = job_of(exec(app, "drama.remember", json!({"text": text})));
                app.ui.drama.memory_text.clear();
            }
        }
        Action::Forget(id) => app.ui.drama.memory_job = job_of(exec(app, "drama.forget", json!({"memoryId": id}))),
        Action::ToggleThought(seq) => {
            let e = &mut app.ui.drama.expanded;
            if !e.remove(&seq) {
                e.insert(seq);
            }
        }
    }
}

/// At most this many files go with one message.
const MAX_FILES: usize = 12;

/// The attachments as the commands take them.
fn specs(files: &[Attached]) -> Value {
    Value::Array(files.iter().map(|f| f.spec.clone()).collect())
}

fn files_mut<'a>(d: &'a mut DramaDraft, to: &PickFor) -> Option<&'a mut Vec<Attached>> {
    match to {
        PickFor::Brief => Some(&mut d.brief_files),
        PickFor::Note => Some(&mut d.note_files),
        PickFor::Go(key) => d.go.get_mut(key).map(|g| &mut g.files),
    }
}

fn files_of<'a>(d: &'a DramaDraft, to: &PickFor) -> &'a [Attached] {
    match to {
        PickFor::Brief => &d.brief_files,
        PickFor::Note => &d.note_files,
        PickFor::Go(key) => d.go.get(key).map_or(&[], |g| g.files.as_slice()),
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
    /// The studio skills a drama can follow, once listed.
    skills: &'a [SkillInfo],
}

impl Cx<'_> {
    fn reg(&mut self, ui: &egui::Ui, id: &str, r: Rect, label: &str) {
        self.auto.add(id, r.intersect(ui.clip_rect()), label);
    }

    fn tex(&self, url: &str) -> Option<&egui::TextureHandle> {
        self.media.get(url).and_then(|p| self.thumbs.get(p))
    }

    /// The preview of a remote address (once fetched) or of a local file.
    fn tex_src(&self, src: &str) -> Option<&egui::TextureHandle> {
        self.tex(src).or_else(|| self.thumbs.get(src))
    }
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    if zs::available()
        && crate::account::gate(app, ui, rect, "Drama Studio", "Write, cast and shoot micro dramas with AI agents, using your ZorgSocial account.", "drama")
    {
        return;
    }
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
    // previews of attached files and of what the picker lists (a local file is its own preview)
    {
        let mut budget = LOADS_PER_FRAME;
        let dr = &app.ui.drama;
        let mut paths: Vec<String> = Vec::new();
        let attached = dr.brief_files.iter().chain(&dr.note_files).chain(dr.go.values().flat_map(|g| &g.files));
        for a in attached.filter(|a| a.kind != MediaKind::Audio) {
            if let Some(src) = &a.preview {
                paths.push(v.media.get(src).cloned().unwrap_or_else(|| src.clone()));
            }
        }
        if dr.picker.is_some() {
            for x in v.drama.library.iter().flat_map(|l| &l.items).filter(|x| x.kind != "audio") {
                if let Some(path) = v.media.get(&x.url) {
                    paths.push(path.clone());
                }
            }
            paths.extend(v.asset_thumbs.values().cloned());
        }
        for path in paths {
            if !thumbs.contains_key(&path)
                && !path.starts_with("http")
                && let Some(tex) = thumb_texture(app, &ctx, &path, None, &mut budget)
            {
                thumbs.insert(path, tex);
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
    // the picture shown large, from its downloaded file
    let big = app.ui.drama.viewing.as_ref().and_then(|vw| v.media.get(&vw.url)).cloned().and_then(|path| super::retouch_studio::big_texture(app, &ctx, &path));
    let busy = [app.ui.drama.act_job, app.ui.drama.open_job].iter().any(Option::is_some);
    let mut actions = Vec::new();
    let body = rect.shrink2(vec2(PAD, 8.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("drama-body").layout(egui::Layout::top_down(egui::Align::Min)));
    child.spacing_mut().item_spacing = vec2(8.0, 6.0);
    let plan = v.drama.open.as_ref().and_then(|d| d.plan.as_ref());
    let mut cx = Cx {
        pal: &pal,
        auto: &mut app.auto,
        d: &mut app.ui.drama,
        actions: &mut actions,
        thumbs: &thumbs,
        media: &v.media,
        busy,
        now,
        plan,
        skills: v.drama.skills.as_deref().unwrap_or(&[]),
    };
    if !zs::available() {
        empty(&mut child, &pal, "Drama Studio is not in this build", "Build with the `zorg` feature to connect to ZorgSocial.");
    } else if !v.signed_in {
        empty(&mut child, &pal, "Sign in to ZorgSocial", "Drama Studio uses your ZorgSocial account: sign in from the account button at the top right.");
    } else {
        top_bar(&mut cx, &mut child, &v);
        error_bar(&mut cx, &mut child);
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
        // the full width, as Retouch Studio: a maximized panel uses all of it
        let mut m = child.new_child(egui::UiBuilder::new().max_rect(main).id_salt("drama-main").layout(egui::Layout::top_down(egui::Align::Min)));
        m.spacing_mut().item_spacing = vec2(8.0, 6.0);
        if cx.d.memory_open {
            memory(&mut cx, &mut m, &v);
        } else if v.drama.open.is_some() {
            open_drama(&mut cx, &mut m, &v);
        } else {
            new_drama(&mut cx, &mut m);
        }
        if !roomy && cx.d.drawer {
            drawer(&mut cx, &mut child, rest, &v);
        }
        picker(&mut cx, &ctx, &v);
        skills_window(&mut cx, &ctx, &v);
        viewer(&mut cx, &ctx, big.as_ref());
    }
    for a in actions {
        run(app, a);
    }
}
/// A picture large in a dialog, fitted to the window: a cast sheet, set or prop, or a reference of
/// the user's (which it can name in the next message).
fn viewer(cx: &mut Cx, ctx: &egui::Context, big: Option<&egui::TextureHandle>) {
    let Some(vw) = cx.d.viewing.clone() else { return };
    let screen = ctx.content_rect();
    let modal = egui::Modal::new(egui::Id::unique("drama-viewer")).show(ctx, |ui| {
        let area = vec2((screen.width() * 0.8).min(1400.0), (screen.height() * 0.8 - 60.0).max(200.0));
        ui.set_width(area.x);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&vw.title).color(cx.pal.text).size(14.0).strong());
        });
        let (rect, _) = ui.allocate_exact_size(area, Sense::hover());
        ui.painter().rect_filled(rect, 8.0, cx.pal.well);
        match big {
            Some(t) => {
                let sz = t.size_vec2();
                let fit = (rect.width() / sz.x).min(rect.height() / sz.y);
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                ui.painter().image(t.id(), Rect::from_center_size(rect.center(), sz * fit), uv, egui::Color32::WHITE);
            }
            None => {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Loading the picture…", Tokens::ui(12.0), cx.pal.dim);
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(h) = &vw.handle {
                let b = small_button(ui, cx.pal, &format!("Name {h} in my message"), None, true, Btn::Quiet);
                cx.reg(ui, "drama.viewer.mention", b.rect, "Name it in my message");
                if b.clicked() {
                    cx.actions.push(Action::Mention(h.clone()));
                    cx.actions.push(Action::View(None));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b = small_button(ui, cx.pal, "Close", None, true, Btn::Accent);
                cx.reg(ui, "drama.viewer.close", b.rect, "Close");
                if b.clicked() {
                    cx.actions.push(Action::View(None));
                }
            });
        });
    });
    if modal.should_close() {
        cx.actions.push(Action::View(None));
    }
}

/// The dramas list as a drawer over the dimmed drama (narrow panel), as in Direct and Retouch
/// Studio: it closes on a pick, New, or a click outside it.
fn drawer(cx: &mut Cx, ui: &mut egui::Ui, body: Rect, v: &View) {
    let backdrop = ui.interact(body, egui::Id::unique("drama-drawer-backdrop"), Sense::click());
    let p = ui.painter().clone();
    p.rect_filled(body, 10.0, alpha(egui::Color32::BLACK, if cx.pal.light { 0.25 } else { 0.5 }));
    let w = (body.width() - 40.0).min(SIDEBAR_W + 40.0);
    let r = Rect::from_min_size(body.min, vec2(w, body.height()));
    p.rect_filled(r, 12.0, kit::lerp(cx.pal.bg, cx.pal.card, 0.8));
    p.rect_stroke(r, 12.0, Stroke::new(1.0, cx.pal.border), StrokeKind::Inside);
    // a click inside the drawer is not a click on the backdrop
    let _ = ui.interact(r, egui::Id::unique("drama-drawer-bg"), Sense::click());
    let mut d = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(10.0)).id_salt("drama-drawer").layout(egui::Layout::top_down(egui::Align::Min)));
    d.set_clip_rect(r.intersect(ui.clip_rect()));
    sidebar(cx, &mut d, v);
    let outside = ui.input(|i| i.pointer.interact_pos().is_some_and(|q| !r.contains(q)));
    if backdrop.clicked() && outside {
        cx.actions.push(Action::ToggleList);
    }
}

/// The last failure, in a strip under the top bar, with Retry and Dismiss.
fn error_bar(cx: &mut Cx, ui: &mut egui::Ui) {
    let Some(e) = cx.d.error.clone() else { return };
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect_filled(r, 6.0, alpha(cx.pal.amber, 0.10));
    p.rect_stroke(r, 6.0, Stroke::new(1.0, alpha(cx.pal.amber, 0.45)), StrokeKind::Inside);
    kit::text_line(&p, pos2(r.min.x + 10.0, r.center().y), Align2::LEFT_CENTER, &e, Tokens::ui(11.0), cx.pal.amber, (w - 150.0).max(60.0));
    for (k, (label, id, act)) in
        [("Dismiss", "drama.error.dismiss", Action::DismissError), ("Retry", "drama.error.retry", Action::Retry)].into_iter().enumerate()
    {
        let br = Rect::from_min_size(pos2(r.max.x - 66.0 - k as f32 * 66.0, r.min.y + 4.0), vec2(60.0, 22.0));
        let resp = ui.interact(br, egui::Id::unique(id), Sense::click());
        p.rect_filled(br, 5.0, if resp.hovered() { cx.pal.card_hover } else { cx.pal.well });
        p.text(br.center(), Align2::CENTER_CENTER, label, Tokens::semibold(11.0), cx.pal.text);
        kit::a11y(&resp, egui::Role::Button, true, label);
        cx.reg(ui, id, br, label);
        if resp.clicked() {
            cx.actions.push(act);
        }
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
    for (id, label, icon, act) in [
        ("drama.new", "New drama", Icon::Plus, 0u8),
        ("drama.memory", "This drama's memory", Icon::Sparkle, 1),
        ("drama.toggleList", "Dramas", Icon::ListView, 2),
    ] {
        if act == 1 && v.drama.open.is_none() {
            continue; // memory belongs to a drama: shown once one is open
        }
        let br = Rect::from_min_size(pos2(x - 26.0, r.center().y - 12.0), vec2(26.0, 24.0));
        x -= 29.0;
        let resp = ui.interact(br, egui::Id::unique(("drama-top", id)), Sense::click());
        let on = match act {
            1 => cx.d.memory_open,
            2 => {
                if cx.d.narrow {
                    cx.d.drawer
                } else {
                    cx.d.sidebar
                }
            }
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
        "paused" | "awaiting_approval" | "awaiting_go" | "cancelled" => pal.amber,
        _ => pal.brand,
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "queued" => "Queued",
        "planning" => "Writing",
        "awaiting_approval" => "Needs approval",
        "awaiting_go" => "Needs your go-ahead",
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
    if resp.clicked() {
        if !on {
            cx.actions.push(Action::Open(s.id.clone()));
        } else if cx.d.drawer {
            // the open drama, under the drawer: show it
            cx.actions.push(Action::ShowOpen);
        }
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
        // wraps, so the hint never widens the form past the panel
        ui.horizontal_wrapped(|ui| {
            attach_button(cx, ui, PickFor::Brief, "drama.brief.attach");
            ui.label(
                egui::RichText::new("Attach photos of your cast, places, products or a voice: your generations, your asset library, links or files.")
                    .color(cx.pal.faint)
                    .size(10.5),
            );
        });
        file_chips(cx, ui, &PickFor::Brief, "drama.brief.file");

        video_model_chips(cx, ui);
        kit::section(ui, cx.pal, "Format", None);
        let omni = cx.d.video_model == "gemini-omni";
        if omni && cx.d.aspect == "1:1" {
            cx.d.aspect = "9:16".into(); // Omni makes no square video
        }
        let aspects: Vec<String> = ASPECTS.iter().filter(|a| !(omni && **a == "1:1")).map(|a| (*a).to_string()).collect();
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
        resolution_chips(cx, ui);
        takes_chips(cx, ui);
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let a = ui.checkbox(&mut cx.d.autopilot, egui::RichText::new("Autopilot").color(cx.pal.text));
            cx.reg(ui, "drama.autopilot", a.rect, "Autopilot");
            let m = ui.checkbox(&mut cx.d.music, egui::RichText::new("Music").color(cx.pal.text));
            cx.reg(ui, "drama.music", m.rect, "Music");
            let e = ui.checkbox(&mut cx.d.auto_edit, egui::RichText::new("Auto edit").color(cx.pal.text));
            cx.reg(ui, "drama.autoEditNew", e.rect, "Auto edit");
        });
        let note = if cx.d.autopilot { "Runs start to finish on its own." } else { "Stops after planning so you can approve the plan." };
        ui.label(egui::RichText::new(note).color(cx.pal.dim).size(11.0));
        let edit_note = if cx.d.auto_edit {
            "The agent cuts the scenes and the final video, with the score mixed in."
        } else {
            "Nothing is cut or mixed: each shot, voice and the score goes onto the drama's own timeline as it is made."
        };
        ui.label(egui::RichText::new(edit_note).color(cx.pal.dim).size(11.0));
        kit::section(ui, cx.pal, "Skills", None);
        ui.label(
            egui::RichText::new("Craft guides the agents follow. Tick the ones this drama should use, or none to let the agent choose.")
                .color(cx.pal.dim)
                .size(11.0),
        );
        // a dropdown of checkboxes: it stays open while ticking several
        let mut chosen = std::mem::take(&mut cx.d.skills);
        let title_of = |n: &String| cx.skills.iter().find(|k| &k.name == n).map_or_else(|| n.clone(), |k| k.title.clone());
        let shown = match chosen.as_slice() {
            [] => "Let the agent choose".to_string(),
            [one] => title_of(one),
            [first, rest @ ..] => format!("{} +{}", title_of(first), rest.len()),
        };
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(vec2(w, 34.0), Sense::click());
        let p = ui.painter();
        p.rect_filled(r, 8.0, if resp.hovered() { cx.pal.card_hover } else { cx.pal.well });
        p.rect_stroke(r, 8.0, Stroke::new(1.0, cx.pal.border), StrokeKind::Inside);
        icons::paint(p, Rect::from_center_size(pos2(r.min.x + 16.0, r.center().y), vec2(13.0, 13.0)), Icon::Sparkle, cx.pal.brand);
        kit::text_line(p, pos2(r.min.x + 32.0, r.center().y), Align2::LEFT_CENTER, &shown, Tokens::ui(12.5), cx.pal.text, w - 64.0);
        icons::paint(p, Rect::from_center_size(pos2(r.max.x - 16.0, r.center().y), vec2(11.0, 11.0)), Icon::ChevronDown, cx.pal.dim);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        kit::a11y(&resp, egui::Role::ComboBox, true, &format!("Skills, {shown}"));
        cx.reg(ui, "drama.skills.new", r, "Skills");
        // stays open while several are ticked; a click outside closes it
        egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(w).show(|ui| {
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| skill_checks(cx, ui, &mut chosen, "drama.skill"));
        });
        cx.d.skills = chosen;
        remember_field(cx, ui);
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

/// The shot render resolution for the new drama.
fn resolution_chips(cx: &mut Cx, ui: &mut egui::Ui) {
    // the same two choices (standard, high) under each model's own names
    let omni = cx.d.video_model == "gemini-omni";
    let shown = |value: &str| -> &'static str {
        match (omni, value) {
            (true, "2K") => "1080p",
            (true, _) => "720p",
            (false, "2K") => "2K",
            (false, _) => "768P",
        }
    };
    let options: Vec<String> = RESOLUTIONS.iter().map(|(r, _)| shown(r).to_string()).collect();
    let current = if cx.d.resolution == "2K" { "2K" } else { "768P" };
    let (pick, rects) = kit::chips(ui, cx.pal, &options, shown(current), kit::Glyph::None);
    for ((r, label), (value, _)) in rects.iter().zip(RESOLUTIONS.iter()) {
        cx.reg(ui, &format!("drama.resolution.{value}"), *r, &format!("Resolution {label}"));
    }
    if let Some(v) = pick
        && let Some((value, _)) = RESOLUTIONS.iter().find(|(r, _)| shown(r) == v)
    {
        cx.d.resolution = (*value).to_string();
    }
    let note = if omni {
        if current == "2K" {
            "Shots render at 1080p (upscaled): sharper, at about 1.5 times the credits."
        } else {
            "Shots render at 720p, the standard quality."
        }
    } else {
        RESOLUTIONS.iter().find(|(r, _)| *r == current).map_or("", |(_, n)| n)
    };
    ui.label(egui::RichText::new(note).color(cx.pal.dim).size(11.0));
}

/// The shot video model for the new drama.
fn video_model_chips(cx: &mut Cx, ui: &mut egui::Ui) {
    kit::section(ui, cx.pal, "Video model", None);
    let options: Vec<String> = VIDEO_MODELS.iter().map(|(_, label, _)| (*label).to_string()).collect();
    let current = VIDEO_MODELS.iter().find(|(id, _, _)| *id == cx.d.video_model).unwrap_or(&VIDEO_MODELS[0]);
    let (pick, rects) = kit::chips(ui, cx.pal, &options, current.1, kit::Glyph::None);
    for ((r, label), (id, _, _)) in rects.iter().zip(VIDEO_MODELS.iter()) {
        cx.reg(ui, &format!("drama.videoModel.{id}"), *r, &format!("Video model {label}"));
    }
    if let Some(v) = pick
        && let Some((id, _, _)) = VIDEO_MODELS.iter().find(|(_, label, _)| *label == v)
    {
        cx.d.video_model = (*id).to_string();
    }
    let note = VIDEO_MODELS.iter().find(|(id, _, _)| *id == cx.d.video_model).map_or("", |(_, _, n)| n);
    ui.label(egui::RichText::new(note).color(cx.pal.dim).size(11.0));
}

/// The most takes a shot gets for the new drama (1: no retakes).
fn takes_chips(cx: &mut Cx, ui: &mut egui::Ui) {
    let options: Vec<String> = (1..=3).map(|n| takes_label(n).to_string()).collect();
    let current = takes_label(cx.d.max_takes.clamp(1, 3)).to_string();
    let (pick, rects) = kit::chips(ui, cx.pal, &options, &current, kit::Glyph::None);
    for (n, (r, v)) in rects.iter().enumerate() {
        cx.reg(ui, &format!("drama.takes.{}", n + 1), *r, v);
    }
    if let Some(v) = pick
        && let Some(n) = (1..=3).find(|n| takes_label(*n) == v)
    {
        cx.d.max_takes = n;
    }
    let note = if cx.d.max_takes <= 1 {
        "Each shot is rendered once and kept, whatever the review says."
    } else {
        "A shot the reviewer rejects is shot again, up to this many takes; the best take is kept."
    };
    ui.label(egui::RichText::new(note).color(cx.pal.dim).size(11.0));
}

fn takes_label(n: u32) -> &'static str {
    match n {
        1 => "1 take",
        2 => "2 takes",
        _ => "3 takes",
    }
}

/// Standing instructions the new drama remembers from the start (its memory, not the brief).
fn remember_field(cx: &mut Cx, ui: &mut egui::Ui) {
    kit::section(ui, cx.pal, "Remember", None);
    ui.label(
        egui::RichText::new("Instructions this drama keeps to from the start, one per line. They stay with this drama only.").color(cx.pal.dim).size(11.0),
    );
    let frame = egui::Frame::new().fill(cx.pal.well).stroke(Stroke::new(1.0, cx.pal.border)).corner_radius(8.0).inner_margin(8.0);
    let resp = frame
        .show(ui, |ui| {
            let te = egui::TextEdit::multiline(&mut cx.d.remember)
                .id_salt("drama-remember")
                .frame(egui::Frame::NONE)
                .hint_text(egui::RichText::new("Every shot at least 10 seconds\nWarm golden-hour light").color(cx.pal.faint))
                .font(Tokens::ui(12.5))
                .text_color(cx.pal.text)
                .desired_width(ui.available_width())
                .desired_rows(2);
            crate::widgets::accessible_name(ui.add(te), "Remember")
        })
        .inner;
    cx.reg(ui, "drama.remember.new", resp.rect, "Remember");
}

/// Auto edit (the agent cuts and mixes, or generations go onto the drama's timeline) and, for a
/// finished drama with it off, Put on timeline.
fn edit_buttons(cx: &mut Cx, ui: &mut egui::Ui, d: &filmcraft_zorg::drama::Drama) {
    let s = &d.summary;
    // takes per shot: cycles 1 -> 2 -> 3 -> 1, from the next shot on
    let takes = d.max_takes();
    let r = small_button(ui, cx.pal, takes_label(takes), Some(Icon::Camera), !cx.busy, Btn::Quiet)
        .on_hover_text("Most takes each shot gets from the next shot on (1: no retakes). Click to change");
    kit::a11y(&r, egui::Role::Button, true, &format!("Takes per shot, {}", takes_label(takes)));
    cx.reg(ui, "drama.maxTakes", r.rect, "Takes per shot");
    if r.clicked() {
        cx.actions.push(Action::MaxTakes(takes % 3 + 1));
    }
    // auto edit: on, the agent cuts and mixes; off, generations go onto the drama's timeline
    let cut = d.auto_edit();
    let r =
        small_button(ui, cx.pal, if cut { "Auto edit on" } else { "Auto edit off" }, Some(Icon::Film), !cx.busy, if cut { Btn::Accent } else { Btn::Quiet })
            .on_hover_text(if cut {
                "The agent cuts the scenes and the final video. Turn off to get each shot on your timeline instead"
            } else {
                "Each shot, voice and the score goes onto the drama's timeline as it is made. Turn on to have the agent cut and mix"
            });
    kit::a11y(&r, egui::Role::Switch, true, if cut { "Auto edit, on" } else { "Auto edit, off" });
    cx.reg(ui, "drama.autoEdit", r.rect, "Auto edit");
    if r.clicked() {
        cx.actions.push(Action::AutoEdit(!cut));
    }
    // a finished drama goes on a timeline only when asked
    if !cut && !s.active() {
        let r = small_button(ui, cx.pal, "Put on timeline", Some(Icon::Sequence), !cx.busy, Btn::Quiet)
            .on_hover_text("Lay every shot, voice, sheet and the score on this drama's own timeline (opens as a tab)");
        cx.reg(ui, "drama.putOnTimeline", r.rect, "Put on timeline");
        if r.clicked() {
            cx.actions.push(Action::PutOnTimeline);
        }
    }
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
pub(super) enum Btn {
    Quiet,
    Accent,
    Primary,
}

/// A compact button sized to its label (24 pt high).
pub(super) fn small_button(ui: &mut egui::Ui, pal: &Pal, label: &str, icon: Option<Icon>, enabled: bool, style: Btn) -> egui::Response {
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
/// The open drama's settings: autopilot, takes per shot, auto edit (and Put on timeline), skills.
fn settings_buttons(cx: &mut Cx, ui: &mut egui::Ui, d: &filmcraft_zorg::drama::Drama, status: &str) {
    let s = &d.summary;
    // autopilot: on, the agent generates by itself; off, each generation waits for a go-ahead
    if !matches!(status, "completed") {
        let on = s.settings.autopilot;
        let r = small_button(
            ui,
            cx.pal,
            if on { "Autopilot on" } else { "Autopilot off" },
            Some(Icon::Automate),
            !cx.busy,
            if on { Btn::Accent } else { Btn::Quiet },
        )
        .on_hover_text(if on {
            "Turn off to approve every generation (prompt and references) first"
        } else {
            "Turn on to let the agent generate by itself"
        });
        kit::a11y(&r, egui::Role::Switch, true, if on { "Autopilot, on" } else { "Autopilot, off" });
        cx.reg(ui, "drama.autopilot", r.rect, "Autopilot");
        if r.clicked() {
            cx.actions.push(Action::Autopilot(!on));
        }
    }
    edit_buttons(cx, ui, d);
    // the studio skills this drama follows (the user's choice, or the agent's)
    let mine = &s.settings.skills;
    let label = if mine.is_empty() { "Skills: auto".to_string() } else { format!("Skills: {}", mine.len()) };
    let r = small_button(ui, cx.pal, &label, Some(Icon::Sparkle), !cx.busy, if mine.is_empty() { Btn::Quiet } else { Btn::Accent })
        .on_hover_text("Choose the craft guides (skills) the agents follow for this drama");
    cx.reg(ui, "drama.skills", r.rect, "Skills");
    if r.clicked() {
        cx.d.skills_edit = if cx.d.skills_edit.is_some() { None } else { Some(mine.clone()) };
    }
}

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
                let r = small_button(ui, cx.pal, "Stop", Some(Icon::Square), !cx.busy, Btn::Quiet).on_hover_text("End this drama (what is shot is kept)");
                cx.reg(ui, "drama.stop", r.rect, "Stop");
                if r.clicked() {
                    cx.actions.push(Action::Stop);
                }
                let pausing = s.detail.starts_with("Pausing");
                let r = small_button(ui, cx.pal, if pausing { "Pausing…" } else { "Pause" }, Some(Icon::Pause), !cx.busy && !pausing, Btn::Quiet)
                    .on_hover_text("Pause after the current step, then tell the agent what to change");
                cx.reg(ui, "drama.pause", r.rect, "Pause");
                if r.clicked() {
                    cx.actions.push(Action::Pause);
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
    // row 2: the drama's settings, wrapping onto more lines when the panel is narrow
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
        settings_buttons(cx, ui, d, status);
    });
    ui.add_space(2.0);
    // row 3: the bar
    let (bar, _) = ui.allocate_exact_size(vec2(w, 4.0), Sense::hover());
    if running && pr.percent <= 0.5 {
        kit::shimmer_bar(ui, bar, cx.pal, cx.pal.brand);
    } else {
        kit::progress_bar(ui.painter(), bar, cx.pal, pr.percent / 100.0);
    }
    // row 4: what it does and the numbers behind the bar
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
    // the composer stays at the bottom (with its files and the drama's references); the feed takes the rest
    let has_refs = v.drama.open.as_ref().is_some_and(|d| !d.refs.is_empty());
    let composer_h = 44.0 + if cx.d.note_files.is_empty() { 0.0 } else { 40.0 } + if has_refs { 30.0 } else { 0.0 };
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
        // autopilot off: what waits for the user's go-ahead closes the conversation
        if let Some(d) = &v.drama.open {
            go_ahead(cx, ui, d);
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

/// Autopilot off: every generation waiting for the user, with its prompt (editable), the references
/// it sends (removable), the voices, and Approve / ask for a change.
fn go_ahead(cx: &mut Cx, ui: &mut egui::Ui, d: &filmcraft_zorg::drama::Drama) {
    let waiting = d.waiting();
    if waiting.is_empty() {
        return;
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let n = waiting.len();
        ui.label(egui::RichText::new(format!("Waiting for your go-ahead · {n}")).color(cx.pal.amber).strong().size(12.5));
        if n > 1 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = small_button(ui, cx.pal, &format!("Approve all {n}"), Some(Icon::Sparkle), !cx.busy, Btn::Primary)
                    .on_hover_text("Generate everything as proposed");
                cx.reg(ui, "drama.go.approveAll", r.rect, "Approve all");
                if r.clicked() {
                    cx.actions.push(Action::GoApproveAll);
                }
            });
        }
    });
    for p in waiting {
        proposal_card(cx, ui, p);
    }
}

fn proposal_card(cx: &mut Cx, ui: &mut egui::Ui, p: &filmcraft_zorg::drama::Proposal) {
    let seconds = p.details["seconds"].as_u64();
    let edit = cx.d.go.entry(p.key.clone()).or_default();
    if edit.prompt.is_empty() || edit.revision != p.revision {
        *edit = GoEdit { revision: p.revision, prompt: p.prompt.clone(), references: p.references.clone(), seconds, change: String::new(), files: Vec::new() };
    }
    let id = format!("drama.go.{}", p.key);
    egui::Frame::new()
        .fill(cx.pal.card)
        .stroke(Stroke::new(1.0, alpha(cx.pal.amber, 0.45)))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
            let w = ui.available_width();
            // what, made by which model
            ui.label(egui::RichText::new(&p.label).color(cx.pal.text).strong().size(12.5));
            let mut meta = vec![p.model.clone()];
            if let Some(v) = p.details["voice"].as_str().filter(|v| *v != p.model) {
                meta.push(format!("voice {v}"));
            }
            if p.revision > 0 {
                meta.push(format!("revision {}", p.revision));
            }
            ui.label(egui::RichText::new(meta.join(" · ")).color(cx.pal.dim).size(10.5));
            // the prompt, editable
            let what = if p.kind == "voice" { "Line" } else { "Prompt" };
            ui.label(egui::RichText::new(what).color(cx.pal.faint).size(10.0));
            let edit = cx.d.go.entry(p.key.clone()).or_default();
            let te = egui::TextEdit::multiline(&mut edit.prompt).id_salt(("drama-go-prompt", &p.key)).font(Tokens::ui(11.5)).desired_width(w).desired_rows(3);
            let r = crate::widgets::accessible_name(ui.add(te), format!("{what} for {}", p.label));
            cx.reg(ui, &format!("{id}.prompt"), r.rect, what);
            if let Some(style) = p.details["style"].as_str() {
                ui.label(egui::RichText::new(format!("Spoken as: {style}")).color(cx.pal.dim).size(10.5));
            }
            // the references it sends, in order; × leaves one out
            if !p.references.is_empty() {
                ui.label(egui::RichText::new("References sent").color(cx.pal.faint).size(10.0));
                let mut drop = None;
                ui.horizontal_wrapped(|ui| {
                    for (n, url) in p.references.iter().enumerate() {
                        let kept = cx.d.go.get(&p.key).is_some_and(|g| g.references.contains(url));
                        let (r, _) = ui.allocate_exact_size(vec2(52.0, 52.0), Sense::hover());
                        let painter = ui.painter();
                        match cx.tex(url) {
                            Some(t) => kit::image_cover(painter, r, 5.0, t),
                            None => kit::kind_tile(painter, r, 5.0, cx.pal, MediaKind::Image),
                        }
                        if !kept {
                            painter.rect_filled(r, 5.0, alpha(cx.pal.well, 0.8));
                        }
                        let x = Rect::from_min_size(pos2(r.max.x - 16.0, r.min.y + 2.0), vec2(14.0, 14.0));
                        let xr = ui.interact(x, egui::Id::unique(("drama-go-ref", &p.key, n)), Sense::click());
                        painter.circle_filled(x.center(), 7.0, cx.pal.well);
                        icons::paint(painter, x.shrink(3.0), if kept { Icon::Close } else { Icon::Plus }, cx.pal.text);
                        let label = if kept { "Leave this reference out" } else { "Send this reference" };
                        kit::a11y(&xr, egui::Role::Button, true, label);
                        cx.reg(ui, &format!("{id}.ref.{n}"), x, label);
                        if xr.on_hover_text(url.as_str()).clicked() {
                            drop = Some(url.clone());
                        }
                    }
                });
                if let Some(url) = drop
                    && let Some(g) = cx.d.go.get_mut(&p.key)
                {
                    if let Some(i) = g.references.iter().position(|u| *u == url) {
                        g.references.remove(i);
                    } else {
                        // back in, in its original place
                        let order: Vec<&String> = p.references.iter().collect();
                        g.references.push(url);
                        g.references.sort_by_key(|u| order.iter().position(|o| *o == u).unwrap_or(usize::MAX));
                    }
                }
            }
            // a shot's voices: play them
            for (n, v) in p.voices.iter().enumerate() {
                clip(cx, ui, &format!("Voice of {}", v.name), None, &v.url, &format!("{id}.voice.{n}"), false);
            }
            // a shot's length
            if let Some(sec) = cx.d.go.get(&p.key).and_then(|g| g.seconds) {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Length").color(cx.pal.faint).size(10.5));
                    let mut s = sec;
                    let r = ui.add(egui::DragValue::new(&mut s).range(4..=15).suffix(" s"));
                    let r = crate::widgets::accessible_name(r, "Shot length in seconds");
                    cx.reg(ui, &format!("{id}.seconds"), r.rect, "Length");
                    if let Some(g) = cx.d.go.get_mut(&p.key) {
                        g.seconds = Some(s);
                    }
                });
            }
            // ask for a change in words (with files of the user's to use), or approve (with the edits)
            file_chips(cx, ui, &PickFor::Go(p.key.clone()), &format!("{id}.file"));
            ui.horizontal(|ui| {
                attach_button(cx, ui, PickFor::Go(p.key.clone()), &format!("{id}.attach"));
                let g = cx.d.go.entry(p.key.clone()).or_default();
                let te = egui::TextEdit::singleline(&mut g.change)
                    .id_salt(("drama-go-change", &p.key))
                    .hint_text(egui::RichText::new("Ask for a change: warmer light, closer on her face…").color(cx.pal.faint))
                    .font(Tokens::ui(11.5))
                    .desired_width((w - 222.0).max(80.0));
                let r = crate::widgets::accessible_name(ui.add(te), format!("Change to ask for in {}", p.label));
                let asked = !g.change.trim().is_empty() || !g.files.is_empty();
                cx.reg(ui, &format!("{id}.change"), r.rect, "Ask for a change");
                let r =
                    small_button(ui, cx.pal, "Change", Some(Icon::Pen), asked && !cx.busy, Btn::Quiet).on_hover_text("The agent rewrites it and asks again");
                cx.reg(ui, &format!("{id}.revise"), r.rect, "Ask for this change");
                if r.clicked() && asked {
                    cx.actions.push(Action::GoRevise(p.key.clone()));
                }
                let g = cx.d.go.get(&p.key).cloned().unwrap_or_default();
                let mut edits = json!({});
                if g.prompt.trim() != p.prompt.trim() && !g.prompt.trim().is_empty() {
                    edits["prompt"] = json!(g.prompt.trim());
                }
                if g.references != p.references {
                    edits["references"] = json!(g.references);
                }
                if g.seconds.is_some() && g.seconds != seconds {
                    edits["seconds"] = json!(g.seconds);
                }
                let edited = edits.as_object().is_some_and(|o| !o.is_empty());
                let r = small_button(ui, cx.pal, if edited { "Approve edits" } else { "Approve" }, Some(Icon::Sparkle), !cx.busy, Btn::Primary)
                    .on_hover_text(if edited { "Generate it with your edits" } else { "Generate it as proposed" });
                cx.reg(ui, &format!("{id}.approve"), r.rect, "Approve");
                if r.clicked() {
                    cx.actions.push(Action::GoApprove(p.key.clone(), edits));
                }
            });
        });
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
        "skill" => skill_line(cx, ui, e),
        "skills" => activity(cx, ui, Icon::Sparkle, &e.message, pal.brand),
        "skill_problem" => activity(cx, ui, Icon::Info, &e.message, pal.amber),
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
                let (r, resp) = ui.allocate_exact_size(vec2(64.0, 40.0), Sense::click());
                match cx.tex(&url) {
                    Some(t) => kit::image_cover(ui.painter(), r, 6.0, t),
                    None => kit::kind_tile(ui.painter(), r, 6.0, &pal, MediaKind::Image),
                }
                let title = e.message.trim_end_matches(" is ready").to_string();
                let label = format!("View {title} large");
                if resp.hovered() {
                    ui.painter().rect_stroke(r, 6.0, Stroke::new(1.5, pal.brand), StrokeKind::Inside);
                }
                kit::a11y(&resp, egui::Role::Button, !url.is_empty(), &label);
                cx.reg(ui, &format!("drama.cast.{}", e.seq), r, &label);
                if resp.on_hover_text(&label).on_hover_cursor(egui::CursorIcon::ZoomIn).clicked() && !url.is_empty() {
                    cx.actions.push(Action::View(Some(Viewing { url, title, handle: None })));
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
            // the agent's own verdict: a take can score 7 and still fail (wrong faces), and the last
            // allowed take is kept, not shot again
            let verdict = if e.message.contains(": approved") {
                "Approved by the script supervisor"
            } else if e.message.contains("no takes left") {
                "Kept: no takes left for a retake"
            } else if score >= 7 && !e.message.contains(": retake") {
                "Approved by the script supervisor"
            } else {
                "Sent back for a retake"
            };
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
            .chain(plan["props"].as_array().into_iter().flatten())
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
        // animals, products and key objects: each gets its own reference sheet
        if plan["props"].as_array().is_some_and(|a| !a.is_empty()) {
            plan_heading(ui, &pal, "Props");
            for x in plan["props"].as_array().into_iter().flatten() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(txt(&x["name"])).color(pal.text).size(11.5).strong());
                    ui.label(egui::RichText::new(txt(&x["kind"])).color(pal.brand2).size(10.5));
                });
                ui.label(egui::RichText::new(txt(&x["look"])).color(pal.dim).size(11.0));
            }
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
                    .chain(sc["prop_ids"].as_array().into_iter().flatten())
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
pub(crate) fn markdown(ui: &mut egui::Ui, text: &str, color: egui::Color32, size: f32) {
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
    // paused mid-production: what is typed changes course (the rest is rewritten), Resume keeps the plan
    let redirect = d.summary.redirectable();
    let hint = if d.summary.status == "completed" {
        "Notes now shape your next dramas"
    } else if redirect {
        "Stopped. Tell the agent what to change and it carries on that way (or Resume as planned)"
    } else {
        "Direct the agent: more close-ups, end on a cliffhanger…"
    };
    refs_strip(cx, ui, d);
    let frame = egui::Frame::new().fill(cx.pal.well).stroke(Stroke::new(1.0, cx.pal.border)).corner_radius(8.0).inner_margin(egui::Margin::symmetric(8, 4));
    frame.show(ui, |ui| {
        file_chips(cx, ui, &PickFor::Note, "drama.note.file");
        ui.horizontal(|ui| {
            attach_button(cx, ui, PickFor::Note, "drama.note.attach");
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
            let said = !cx.d.note.trim().is_empty() || !cx.d.note_files.is_empty();
            let ok = said && cx.d.note_job.is_none() && !(redirect && cx.busy);
            let (br, bresp) = ui.allocate_exact_size(vec2(28.0, 28.0), if ok { Sense::click() } else { Sense::hover() });
            let p = ui.painter();
            if ok {
                kit::gradient_circle(p, br.center(), 14.0, cx.pal.brand, cx.pal.brand2);
            } else {
                p.circle_filled(br.center(), 14.0, cx.pal.card);
            }
            icons::paint(p, Rect::from_center_size(br.center(), vec2(13.0, 13.0)), Icon::ArrowUp, if ok { egui::Color32::WHITE } else { cx.pal.faint });
            let what = if redirect { "Continue with these changes" } else { "Send" };
            kit::a11y(&bresp, egui::Role::Button, ok, what);
            let bresp = bresp.on_hover_text(what);
            cx.reg(ui, "drama.send", br, what);
            if ok && (bresp.clicked() || enter) {
                // the service decides: a stopped drama carries on with the message
                cx.actions.push(Action::Note);
            }
        });
    });
}

/// A round button that opens the file picker for `to`.
fn attach_button(cx: &mut Cx, ui: &mut egui::Ui, to: PickFor, id: &str) {
    let full = files_of(cx.d, &to).len() >= MAX_FILES;
    let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), if full { Sense::hover() } else { Sense::click() });
    let hot = resp.hovered() && !full;
    ui.painter().circle_filled(r.center(), 13.0, if hot { cx.pal.card } else { cx.pal.well });
    ui.painter().circle_stroke(r.center(), 12.5, Stroke::new(1.0, cx.pal.border));
    icons::paint(ui.painter(), Rect::from_center_size(r.center(), vec2(12.0, 12.0)), Icon::Plus, if full { cx.pal.faint } else { cx.pal.text });
    let label = "Attach files";
    kit::a11y(&resp, egui::Role::Button, !full, label);
    cx.reg(ui, id, r, label);
    let resp = resp.on_hover_text(if full { "That is as many files as one message takes" } else { "Attach your generations, assets, links or files" });
    if resp.clicked() && !full {
        cx.actions.push(Action::Pick(to));
    }
}

/// The files attached to a message, each with × to take it off.
fn file_chips(cx: &mut Cx, ui: &mut egui::Ui, to: &PickFor, id: &str) {
    let files = files_of(cx.d, to).to_vec();
    if files.is_empty() {
        return;
    }
    let mut drop = None;
    ui.horizontal_wrapped(|ui| {
        for (n, f) in files.iter().enumerate() {
            let label_w = 110.0;
            let (r, _) = ui.allocate_exact_size(vec2(32.0 + label_w + 22.0, 32.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, 6.0, cx.pal.card);
            p.rect_stroke(r, 6.0, Stroke::new(1.0, cx.pal.border), StrokeKind::Inside);
            let t = Rect::from_min_size(r.min + vec2(2.0, 2.0), vec2(28.0, 28.0));
            match f.preview.as_deref().and_then(|src| cx.tex_src(src)) {
                Some(tex) => kit::image_cover(p, t, 4.0, tex),
                None => kit::kind_tile(p, t, 4.0, cx.pal, f.kind),
            }
            kit::text_line(p, pos2(t.max.x + 6.0, r.center().y), Align2::LEFT_CENTER, &f.name, Tokens::ui(11.0), cx.pal.text, label_w);
            let x = Rect::from_center_size(pos2(r.max.x - 11.0, r.center().y), vec2(16.0, 16.0));
            let xr = ui.interact(x, egui::Id::unique((id, n)), Sense::click());
            icons::paint(ui.painter(), x.shrink(3.0), Icon::Close, if xr.hovered() { cx.pal.text } else { cx.pal.dim });
            let label = format!("Remove {}", f.name);
            kit::a11y(&xr, egui::Role::Button, true, &label);
            cx.reg(ui, &format!("{id}.{n}.remove"), x, &label);
            if xr.on_hover_text(f.name.as_str()).clicked() {
                drop = Some(n);
            }
        }
    });
    if let Some(n) = drop {
        cx.actions.push(Action::Detach(to.clone(), n));
    }
}

/// The drama's references (R1, R2…) the user attached so far; a click puts the handle in the message.
fn refs_strip(cx: &mut Cx, ui: &mut egui::Ui, d: &filmcraft_zorg::drama::Drama) {
    if d.refs.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(egui::RichText::new("Your references").color(cx.pal.faint).size(10.5));
        for r in &d.refs {
            let kind = MediaKind::parse(&r.kind).unwrap_or(MediaKind::Image);
            let (rect, resp) = ui.allocate_exact_size(vec2(58.0, 24.0), Sense::click());
            let p = ui.painter();
            p.rect_filled(rect, 5.0, if resp.hovered() { cx.pal.card } else { cx.pal.well });
            p.rect_stroke(rect, 5.0, Stroke::new(1.0, cx.pal.border), StrokeKind::Inside);
            let t = Rect::from_min_size(rect.min + vec2(2.0, 2.0), vec2(20.0, 20.0));
            match cx.tex(&r.url) {
                Some(tex) if kind != MediaKind::Audio => kit::image_cover(p, t, 3.0, tex),
                _ => kit::kind_tile(p, t, 3.0, cx.pal, kind),
            }
            p.text(pos2(t.max.x + 5.0, rect.center().y), Align2::LEFT_CENTER, &r.id, Tokens::semibold(11.0), cx.pal.text);
            let label = format!("{}: {} ({})", r.id, r.name, r.kind);
            kit::a11y(&resp, egui::Role::Button, true, &label);
            cx.reg(ui, &format!("drama.ref.{}", r.id), rect, &label);
            let tip = if r.said.is_empty() { label.clone() } else { format!("{label}\nYou said: {}", r.said) };
            let picture = kind == MediaKind::Image && !r.url.is_empty();
            let hint = if picture { "Click to view it large" } else { "Click to name it in your message" };
            if resp.on_hover_text(format!("{tip}\n{hint}")).clicked() {
                if picture {
                    let title = if r.name.is_empty() { r.id.clone() } else { format!("{} · {}", r.id, r.name) };
                    cx.actions.push(Action::View(Some(Viewing { url: r.url.clone(), title, handle: Some(r.id.clone()) })));
                } else {
                    cx.actions.push(Action::Mention(r.id.clone()));
                }
            }
        }
    });
}

/// The file picker: the user's generations, their asset library, a link, or files on this computer.
/// One checkbox per style skill (the prompt skill is shown as always on), with what it is for.
fn skill_checks(cx: &mut Cx, ui: &mut egui::Ui, chosen: &mut Vec<String>, id: &str) {
    if cx.skills.is_empty() {
        ui.label(egui::RichText::new("Loading skills…").color(cx.pal.faint).size(11.0));
        return;
    }
    for sk in cx.skills {
        let always = sk.role == "prompt";
        let mut on = always || chosen.contains(&sk.name);
        let title = if always { format!("{} (always on)", sk.title) } else { sk.title.clone() };
        let r = ui.add_enabled(!always, egui::Checkbox::new(&mut on, egui::RichText::new(&title).color(cx.pal.text).size(12.0)));
        cx.reg(ui, &format!("{id}.{}", sk.name), r.rect, &title);
        if r.changed() {
            chosen.retain(|n| *n != sk.name);
            if on {
                chosen.push(sk.name.clone());
            }
        }
        ui.indent(format!("{id}.{}.about", sk.name), |ui| {
            ui.label(egui::RichText::new(&sk.description).color(cx.pal.faint).size(10.5));
        });
    }
}

/// The open drama's skills: tick the ones to follow, or let the agent choose.
fn skills_window(cx: &mut Cx, ctx: &egui::Context, v: &View) {
    let Some(mut chosen) = cx.d.skills_edit.clone() else { return };
    let Some(d) = &v.drama.open else {
        cx.d.skills_edit = None;
        return;
    };
    let agent_picked: Vec<String> =
        d.plan.as_ref().and_then(|p| p["skills"].as_array()).map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let mut open = true;
    egui::Window::new("Skills for this drama")
        .id(egui::Id::unique("drama-skills"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size(vec2(460.0, 420.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
            let now = if d.summary.settings.skills.is_empty() {
                if agent_picked.is_empty() { "The agent chooses; none chosen yet.".to_string() } else { format!("The agent chose: {}.", agent_picked.join(", ")) }
            } else {
                format!("Active: {}.", d.summary.settings.skills.join(", "))
            };
            ui.label(egui::RichText::new(now).color(cx.pal.text).size(11.5));
            ui.label(
                egui::RichText::new("Changes apply to what is planned and shot from now on; Revise plan to rewrite the plan with them. Each skill an agent reads shows in the log.")
                    .color(cx.pal.dim)
                    .size(10.5),
            );
            ui.separator();
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| skill_checks(cx, ui, &mut chosen, "drama.skills"));
            ui.separator();
            ui.horizontal(|ui| {
                let r = small_button(ui, cx.pal, "Save", None, !cx.busy, Btn::Primary);
                cx.reg(ui, "drama.skills.save", r.rect, "Save skills");
                if r.clicked() {
                    cx.actions.push(Action::SetSkills(chosen.clone()));
                }
                let r = small_button(ui, cx.pal, "Let the agent choose", None, !cx.busy, Btn::Quiet);
                cx.reg(ui, "drama.skills.auto", r.rect, "Let the agent choose");
                if r.clicked() {
                    cx.actions.push(Action::SetSkills(Vec::new()));
                }
            });
        });
    cx.d.skills_edit = if open && cx.d.skills_edit.is_some() { Some(chosen) } else { None };
}

/// A skill an agent read: who, which skill (and file), so the user can check it follows it.
fn skill_line(cx: &mut Cx, ui: &mut egui::Ui, e: &Event) {
    let pal = *cx.pal;
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    let p = ui.painter();
    let b = kit::badge(p, pos2(r.min.x + 2.0, r.center().y), Align2::LEFT_CENTER, "Skill", pal.brand, alpha(pal.brand, 0.14));
    kit::text_line(p, pos2(b.max.x + 6.0, r.center().y), Align2::LEFT_CENTER, &e.message, Tokens::ui(11.0), pal.text, w - b.width() - 12.0);
    let name = e.data["skill"].as_str().unwrap_or_default();
    if let Some(sk) = cx.skills.iter().find(|s| s.name == name) {
        resp.on_hover_text(format!("{}: {}", sk.title, sk.description));
    }
}

fn picker(cx: &mut Cx, ctx: &egui::Context, v: &View) {
    let Some(pk) = cx.d.picker.clone() else { return };
    let mut open = true;
    let target = match &pk.to {
        PickFor::Brief => "the brief".to_string(),
        PickFor::Note => "your message".to_string(),
        PickFor::Go(_) => "the change request".to_string(),
    };
    egui::Window::new("Attach files")
        .id(egui::Id::unique("drama-picker"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size(vec2(560.0, 440.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.label(egui::RichText::new(format!("Files go with {target}; the agent uses them as references where they fit.")).color(cx.pal.dim).size(11.0));
            ui.horizontal(|ui| {
                for (tab, name) in [(PickTab::Generations, "Your generations"), (PickTab::Assets, "Asset library"), (PickTab::Link, "Link")] {
                    let r = ui.selectable_label(pk.tab == tab, name);
                    cx.reg(ui, &format!("drama.picker.tab.{}", name.to_lowercase().replace(' ', "-")), r.rect, name);
                    if r.clicked() {
                        cx.actions.push(Action::PickTab(tab));
                    }
                }
                ui.separator();
                let r = small_button(ui, cx.pal, "From this computer…", Some(Icon::Folder), true, Btn::Quiet);
                cx.reg(ui, "drama.picker.files", r.rect, "From this computer");
                if r.clicked() {
                    cx.actions.push(Action::PickFiles(pk.to.clone()));
                }
            });
            if pk.tab == PickTab::Link {
                ui.horizontal(|ui| {
                    let Some(p) = cx.d.picker.as_mut() else { return };
                    let te = egui::TextEdit::singleline(&mut p.link)
                        .id_salt("drama-picker-link")
                        .hint_text("https://… an image, video or audio file")
                        .desired_width(ui.available_width() - 70.0);
                    let r = crate::widgets::accessible_name(ui.add(te), "Link to a file");
                    cx.reg(ui, "drama.picker.link", r.rect, "Link to a file");
                    let link = cx.d.picker.as_ref().map(|p| p.link.trim().to_string()).unwrap_or_default();
                    let ok = filmcraft_zorg::drama::Attachment::link(&link, "", None).is_some();
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let b = small_button(ui, cx.pal, "Add", Some(Icon::Link), ok, Btn::Accent);
                    cx.reg(ui, "drama.picker.addLink", b.rect, "Add link");
                    if ok && (b.clicked() || enter) {
                        let path = link.split(['?', '#']).next().unwrap_or(&link);
                        let kind = filmcraft_zorg::upload_type(path).map_or(MediaKind::Image, |t| t.1);
                        let name = path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("link").to_string();
                        let spec = json!({"url": link, "name": name, "kind": kind.id()});
                        let preview = (kind != MediaKind::Audio && link.starts_with("https://")).then(|| link.clone());
                        cx.actions.push(Action::Attach(pk.to.clone(), Attached { name, kind, preview, spec }));
                        if let Some(p) = cx.d.picker.as_mut() {
                            p.link.clear();
                        }
                    }
                });
                ui.label(
                    egui::RichText::new("You can also paste a link, or a generation's id (\"job 66f1…\"), straight into your message.")
                        .color(cx.pal.faint)
                        .size(10.5),
                );
            } else {
                // kind and search
                ui.horizontal(|ui| {
                    for (k, name) in [("all", "All"), ("image", "Images"), ("video", "Videos"), ("audio", "Audio")] {
                        let r = ui.selectable_label(pk.kind == k, name);
                        cx.reg(ui, &format!("drama.picker.kind.{k}"), r.rect, name);
                        if r.clicked()
                            && let Some(p) = cx.d.picker.as_mut()
                        {
                            p.kind = k.to_string();
                        }
                    }
                    if let Some(p) = cx.d.picker.as_mut() {
                        let te =
                            egui::TextEdit::singleline(&mut p.search).id_salt("drama-picker-search").hint_text("Search").desired_width(ui.available_width());
                        let r = crate::widgets::accessible_name(ui.add(te), "Search");
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            p.asked = None;
                        }
                        cx.reg(ui, "drama.picker.search", r.rect, "Search");
                    }
                });
                let chosen: Vec<Value> = files_of(cx.d, &pk.to).iter().map(|f| f.spec.clone()).collect();
                // the listing: (spec, name, kind, preview texture source)
                let (items, more, loading): (Vec<(Value, String, MediaKind, Option<String>)>, bool, bool) = if pk.tab == PickTab::Generations {
                    let lib = v.drama.library.as_ref();
                    let items = lib
                        .map(|l| {
                            l.items
                                .iter()
                                .map(|x| {
                                    let kind = MediaKind::parse(&x.kind).unwrap_or(MediaKind::Image);
                                    (json!({"jobId": x.job_id, "name": x.name, "kind": kind.id()}), x.name.clone(), kind, Some(x.url.clone()))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    (items, lib.is_some_and(|l| l.has_more), cx.d.library_job.is_some())
                } else {
                    let page = v.assets.as_ref();
                    let items = page
                        .map(|p| {
                            p.items
                                .iter()
                                .filter_map(|a| {
                                    let kind = a.kind?;
                                    let spec = json!({"url": a.url, "name": a.name, "kind": kind.id()});
                                    Some((spec, a.name.clone(), kind, v.asset_thumbs.get(&a.id).cloned()))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    (items, page.is_some_and(|p| p.has_more), cx.d.assets_job.is_some())
                };
                egui::ScrollArea::vertical().id_salt("drama-picker-grid").auto_shrink([false, false]).max_height(ui.available_height() - 30.0).show(ui, |ui| {
                    if items.is_empty() {
                        let note = if loading { "Loading…" } else { "Nothing here yet." };
                        ui.label(egui::RichText::new(note).color(cx.pal.dim).size(11.5));
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        for (n, (spec, name, kind, src)) in items.iter().enumerate() {
                            let on = chosen.contains(spec);
                            // two lines of name under the picture: what it is, then the drama it is from
                            let (r, resp) = ui.allocate_exact_size(vec2(104.0, 104.0 + 32.0), Sense::click());
                            let t = Rect::from_min_size(r.min, vec2(104.0, 104.0));
                            let p = ui.painter();
                            match src.as_deref().and_then(|s| cx.tex_src(s)) {
                                Some(tex) if *kind != MediaKind::Audio => kit::image_cover(p, t, 6.0, tex),
                                _ => kit::kind_tile(p, t, 6.0, cx.pal, *kind),
                            }
                            let ring = if on {
                                Stroke::new(2.5, cx.pal.brand)
                            } else if resp.hovered() {
                                Stroke::new(1.0, cx.pal.text)
                            } else {
                                Stroke::new(1.0, cx.pal.border)
                            };
                            p.rect_stroke(t, 6.0, ring, StrokeKind::Inside);
                            if on {
                                let c = pos2(t.max.x - 12.0, t.min.y + 12.0);
                                p.circle_filled(c, 9.0, cx.pal.brand);
                                icons::paint(p, Rect::from_center_size(c, vec2(10.0, 10.0)), Icon::Sparkle, egui::Color32::WHITE);
                            }
                            kit::text_block(p, pos2(r.min.x, t.max.y + 3.0), name, Tokens::ui(10.5), cx.pal.dim, 104.0, 2);
                            let label = format!("{} {name}", if on { "Remove" } else { "Attach" });
                            kit::a11y(&resp, egui::Role::Button, true, &label);
                            cx.reg(ui, &format!("drama.picker.item.{n}"), r, &label);
                            if resp.on_hover_text(name.as_str()).clicked() {
                                if on {
                                    if let Some(i) = chosen.iter().position(|c| c == spec) {
                                        cx.actions.push(Action::Detach(pk.to.clone(), i));
                                    }
                                } else {
                                    let preview = if pk.tab == PickTab::Generations { src.clone() } else { spec["url"].as_str().map(str::to_string) };
                                    cx.actions.push(Action::Attach(pk.to.clone(), Attached { name: name.clone(), kind: *kind, preview, spec: spec.clone() }));
                                }
                            }
                        }
                    });
                    if more {
                        let r = small_button(ui, cx.pal, "Load more", None, !loading, Btn::Quiet);
                        cx.reg(ui, "drama.picker.more", r.rect, "Load more");
                        if r.clicked() {
                            cx.actions.push(Action::MorePicker);
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                let n = files_of(cx.d, &pk.to).len();
                ui.label(egui::RichText::new(format!("{n} attached")).color(cx.pal.dim).size(11.0));
                let r = small_button(ui, cx.pal, "Done", None, true, Btn::Primary);
                cx.reg(ui, "drama.picker.done", r.rect, "Done");
                if r.clicked() {
                    cx.actions.push(Action::ClosePicker);
                }
            });
        });
    if !open {
        cx.actions.push(Action::ClosePicker);
    }
}

fn memory(cx: &mut Cx, ui: &mut egui::Ui, v: &View) {
    egui::ScrollArea::vertical().id_salt("drama-memory").auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(4.0);
        let title = v.drama.open.as_ref().map(|d| d.summary.label()).unwrap_or_default();
        ui.label(egui::RichText::new(format!("What \u{201c}{title}\u{201d} remembers")).color(cx.pal.text).strong().size(15.0));
        ui.label(
            egui::RichText::new(
                "Standing rules for this drama, picked up from your brief and notes or added here. Its agents follow them; other dramas never see them. Remove anything that is wrong.",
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
