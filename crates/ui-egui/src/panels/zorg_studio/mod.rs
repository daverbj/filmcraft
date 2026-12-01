//! Direct Studio panel: sign in to ZorgSocial, then
//! - **Create** ([`chat`]): a chat. The feed shows each request and Zorg's reply with the finished
//!   media (a click plays it in the Source monitor; Add to timeline, Use as reference, Reuse
//!   prompt). The composer below holds everything a generation takes: reference media the model
//!   takes (project media, Zorg library assets, a frame at the playhead or a file; dropped from
//!   the Project panel too) as `@image1`-style references or a video's first or last frame, the
//!   prompt (Zorg's skill-aware enhancer rewrites it, streamed in live), and a toolbar for the
//!   kind, model, aspect ratio, resolution, duration, sound, voice and speed. Finished media is
//!   downloaded into the `Direct Studio` bin.
//! - **Assets**: browse and search the account's asset library as a thumbnail grid and import
//!   images, videos and audio, or pick references for Create.
//!
//! Video thumbnails scrub: moving the pointer across one shows the frame at that point.
//!
//! The API is fixed by the build (local development server in debug builds, production in release
//! builds); the sign-in card says which.
//!
//! Every action is a `zorg.*` command ([`filmcraft_engine::zorg_studio`]), so the panel, the CLI,
//! the control channel and MCP share one path. [`follow`] runs every frame, also when the panel is
//! hidden: it imports finished downloads and keeps the window repainting while jobs run. Drawing
//! helpers are in [`kit`].
//!
//! Automation ids: `zorg.signIn.email`, `zorg.signIn.password`, `zorg.signIn.useToken`, `zorg.signIn.token`,
//! `zorg.signIn.submit`, `zorg.account`, `zorg.signOut`, `zorg.tab.<create|assets>`,
//! `zorg.kind.<image|video|audio>`, `zorg.model`, `zorg.models.search`, `zorg.model.<n>` (of the filtered list), `zorg.models.refresh`,
//! `zorg.aspectRatio.<value>`, `zorg.resolution.<value>`, `zorg.duration.<seconds>`,
//! `zorg.generateAudio`, `zorg.voice`, `zorg.voice.<value>`, `zorg.speed`, `zorg.refs.add`,
//! `zorg.refs.project`, `zorg.refs.assets`, `zorg.refs.frame`, `zorg.refs.file`,
//! `zorg.refs.project.<n>`, `zorg.ref.<n>`, `zorg.ref.<n>.role`, `zorg.ref.<n>.remove`,
//! `zorg.assets.pickDone`, `zorg.idea.<n>`, `zorg.generation.<job>.<preview|play|useRef|reuse|retry>`,
//! `zorg.prompt`, (`zorg.aspectRatio`, `zorg.resolution`, `zorg.duration`, `zorg.voice` and
//! `zorg.speed` open their menus),
//! `zorg.enhance`, `zorg.enhance.cancel`, `zorg.generate`, `zorg.generation.<job>.place`,
//! `zorg.generation.<job>.cancel`, `zorg.assets.kind.<all|image|video|audio>`, `zorg.assets.search`,
//! `zorg.asset.<n>`, `zorg.assets.import`, `zorg.assets.prev`, `zorg.assets.next`.

/// A [`Cx`] drawing into another `ui`, sharing everything else (a child area, a scroll area, a
/// menu).
macro_rules! cx_with {
    ($s:ident, $ui:expr) => {
        Cx {
            ui: $ui,
            pal: $s.pal,
            auto: &mut *$s.auto,
            d: &mut *$s.d,
            actions: &mut *$s.actions,
            busy: $s.busy,
            thumbs: $s.thumbs,
            scrub: $s.scrub,
            projects: $s.projects,
            model: $s.model,
        }
    };
}

mod chat;
pub mod kit;

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::Ordering;

use egui::{Align2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_engine::zorg_studio::{self as zs, Enhancement, Generation};
use filmcraft_zorg::{Asset, AssetPage, MediaKind, Model, ReferenceRole};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::icons::{self, Icon};
use crate::theme::Tokens;
use kit::{Pal, alpha, lerp};

const PAD: f32 = 14.0;
/// Widest the content grows; a wider panel centres it.
const MAX_COLUMN: f32 = 620.0;
/// Widest the Create chat grows.
const MAX_CHAT: f32 = 780.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tab {
    #[default]
    Create,
    Assets,
}

/// Frames a video thumbnail scrubs through.
const SCRUB: u8 = 12;
/// New thumbnails decoded per frame (the rest on the next frames), so a page of videos does not
/// stall the window.
const LOADS_PER_FRAME: u32 = 2;

/// A change to the attached references, from a click on the strip.
enum RefEdit {
    Remove(usize),
    /// Put this tag in the prompt.
    Tag(String),
}

/// "Reference" (or its tag), "First frame", "Last frame".
fn role_label(role: ReferenceRole, tag: Option<&str>) -> &str {
    match (role, tag) {
        (ReferenceRole::Reference, Some(t)) => t,
        (ReferenceRole::Reference, None) => "Reference",
        (ReferenceRole::FirstFrame, _) => "First frame",
        (ReferenceRole::LastFrame, _) => "Last frame",
    }
}

/// A reference attached in Create.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RefDraft {
    /// A local file (uploaded when generating).
    pub path: Option<String>,
    /// A Zorg library address.
    pub url: Option<String>,
    /// The project item it came from.
    pub item: Option<u64>,
    pub kind: Option<MediaKind>,
    pub role: ReferenceRole,
    pub name: String,
    /// A local image or video to draw it from.
    pub thumb: Option<String>,
}

impl RefDraft {
    fn kind(&self) -> MediaKind {
        self.kind.unwrap_or(MediaKind::Image)
    }

    /// Its entry in `references` of `zorg.generate`.
    fn param(&self) -> Value {
        // an address Zorg already has needs no upload
        let mut v = match (&self.url, &self.item, &self.path) {
            (Some(u), _, _) => json!({"url": u}),
            (None, Some(i), _) => json!({"item": i}),
            (None, None, Some(p)) => json!({"path": p}),
            _ => json!({}),
        };
        v["kind"] = json!(self.kind().id());
        v["role"] = json!(self.role.id());
        if !self.name.is_empty() {
            v["name"] = json!(self.name);
        }
        v
    }

    fn same(&self, o: &RefDraft) -> bool {
        (self.item.is_some() && self.item == o.item) || (self.path.is_some() && self.path == o.path) || (self.url.is_some() && self.url == o.url)
    }
}

/// The roles `model` lets a reference of `kind` take (all of them when the model is unknown).
fn roles_for(model: Option<&Model>, kind: MediaKind, video: bool) -> Vec<ReferenceRole> {
    let mut out = Vec::new();
    if model.is_none_or(|m| m.reference_kinds.contains(&kind)) {
        out.push(ReferenceRole::Reference);
    }
    if video && kind == MediaKind::Image {
        for (role, t) in [(ReferenceRole::FirstFrame, "first_frame"), (ReferenceRole::LastFrame, "last_frame")] {
            if model.is_none_or(|m| m.frames.iter().any(|f| f == t)) {
                out.push(role);
            }
        }
    }
    out
}

/// A project media file that can be a reference.
#[derive(Clone, Debug)]
struct ProjItem {
    item: u64,
    name: String,
    path: String,
    kind: MediaKind,
}

fn project_media(app: &FilmcraftApp) -> Vec<ProjItem> {
    app.session
        .project
        .items
        .iter()
        .filter_map(|(id, it)| match it.as_media().map(|m| &m.media) {
            Some(filmcraft_project::MediaRef::File { path }) => {
                filmcraft_zorg::upload_type(path).map(|(_, kind)| ProjItem { item: id.0, name: it.name.clone(), path: path.clone(), kind })
            }
            _ => None,
        })
        .take(300)
        .collect()
}

/// What the panel is editing (UI state; serde so agents can read it). Secrets are never serialized.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ZorgDraft {
    pub tab: Tab,
    pub kind: MediaKind,
    pub model_image: String,
    pub model_video: String,
    pub model_audio: String,
    pub models_open: bool,
    pub aspect_ratio: String,
    pub resolution: String,
    pub duration: f64,
    pub generate_audio: bool,
    pub voice: String,
    pub speed: f64,
    pub prompt: String,
    /// The running enhancement and the prompt it started from (restored if it fails).
    pub enhance_job: Option<u64>,
    pub enhance_before: String,
    /// Model lists asked for (once per kind until Refresh, so a failure does not retry every frame).
    pub models_asked: BTreeSet<String>,
    pub models_job: Option<u64>,
    /// Reference media for the next generation.
    pub refs: Vec<RefDraft>,
    /// The project media list of the attach menu is open.
    pub refs_project: bool,
    /// Video pictures are the first and last frame (true) or references (false), for models
    /// that offer both; others decide it ([`ZorgDraft::fit_roles`]).
    pub frames_mode: bool,
    /// The composer menu that is open.
    pub menu: Option<chat::Menu>,
    /// What the model menu is filtered by.
    pub model_search: String,
    /// The sessions sidebar is shown (wide panel), or the sessions drawer is open (narrow).
    pub sessions_open: bool,
    pub drawer_open: bool,
    /// A session being renamed (id, new title), or asked about before deleting.
    pub renaming: Option<(String, String)>,
    pub confirm_delete: Option<String>,
    pub sessions_asked: bool,
    pub sessions_job: Option<u64>,
    /// Opening, renaming or deleting a session.
    pub session_job: Option<u64>,
    /// What the chat's previews were last fetched for.
    pub media_for: String,
    /// Scroll the feed to its end on the next frame.
    #[serde(skip)]
    pub scroll_end: bool,
    /// Assets is choosing references for Create (a click adds or removes one).
    pub picking: bool,
    /// The video thumbnail frame the pointer asked for (path, slot), loaded for the next frame.
    #[serde(skip)]
    pub scrub: Option<(String, u8)>,
    pub email: String,
    #[serde(skip)]
    pub password: String,
    pub use_token: bool,
    #[serde(skip)]
    pub token: String,
    pub sign_in_job: Option<u64>,
    pub account_open: bool,
    pub asset_kind: Option<MediaKind>,
    pub asset_search: String,
    pub asset_page: u32,
    pub assets_asked: bool,
    pub assets_job: Option<u64>,
    /// The asset page whose thumbnails were asked for.
    pub thumbs_for: String,
    pub selected: BTreeSet<String>,
    pub import_job: Option<u64>,
}

impl Default for ZorgDraft {
    fn default() -> Self {
        ZorgDraft {
            tab: Tab::Create,
            kind: MediaKind::Image,
            model_image: String::new(),
            model_video: String::new(),
            model_audio: String::new(),
            models_open: false,
            aspect_ratio: "16:9".into(),
            resolution: String::new(),
            duration: 5.0,
            generate_audio: true,
            voice: String::new(),
            speed: 1.0,
            prompt: String::new(),
            enhance_job: None,
            enhance_before: String::new(),
            models_asked: BTreeSet::new(),
            models_job: None,
            refs: Vec::new(),
            refs_project: false,
            frames_mode: false,
            menu: None,
            model_search: String::new(),
            sessions_open: true,
            drawer_open: false,
            renaming: None,
            confirm_delete: None,
            sessions_asked: false,
            sessions_job: None,
            session_job: None,
            media_for: String::new(),
            scroll_end: false,
            picking: false,
            scrub: None,
            email: String::new(),
            password: String::new(),
            use_token: false,
            token: String::new(),
            sign_in_job: None,
            account_open: false,
            asset_kind: None,
            asset_search: String::new(),
            asset_page: 1,
            assets_asked: false,
            assets_job: None,
            thumbs_for: String::new(),
            selected: BTreeSet::new(),
            import_job: None,
        }
    }
}

impl ZorgDraft {
    fn model(&self) -> &str {
        match self.kind {
            MediaKind::Image => &self.model_image,
            MediaKind::Video => &self.model_video,
            MediaKind::Audio => &self.model_audio,
        }
    }

    fn set_model(&mut self, id: String) {
        match self.kind {
            MediaKind::Image => self.model_image = id,
            MediaKind::Video => self.model_video = id,
            MediaKind::Audio => self.model_audio = id,
        }
    }

    /// The parameters of `zorg.generate` / `zorg.enhance` for what the panel shows.
    fn request(&self, m: Option<&Model>) -> Value {
        let mut p = json!({"kind": self.kind.id(), "model": self.model(), "prompt": self.prompt});
        match self.kind {
            MediaKind::Image | MediaKind::Video => {
                if m.is_none_or(|m| !m.aspect_ratios.is_empty() || self.kind == MediaKind::Video) && !self.aspect_ratio.is_empty() {
                    p["aspectRatio"] = json!(self.aspect_ratio);
                }
                if m.is_some_and(|m| m.resolutions.contains(&self.resolution)) {
                    p["resolution"] = json!(self.resolution);
                }
                if self.kind == MediaKind::Video {
                    p["duration"] = json!(self.duration);
                    if m.is_some_and(|m| m.generate_audio) {
                        p["generateAudio"] = json!(self.generate_audio);
                    }
                }
            }
            MediaKind::Audio => {
                if !self.voice.trim().is_empty() {
                    p["voice"] = json!(self.voice.trim());
                }
                p["speed"] = json!(self.speed);
            }
        }
        if self.kind != MediaKind::Audio && !self.refs.is_empty() {
            p["references"] = json!(self.refs.iter().map(RefDraft::param).collect::<Vec<_>>());
        }
        p["settings"] = json!(self.settings_line(m));
        p
    }

    /// The settings of a request, for its message: "Video · Seedance 2.0 · 16:9 · 720p · 5s".
    fn settings_line(&self, m: Option<&Model>) -> String {
        let mut parts = vec![self.kind.label().to_string(), m.map_or_else(|| self.model().to_string(), |m| m.name.clone())];
        if let Some(a) = self.sent_aspect(m) {
            parts.push(a);
        }
        if self.kind != MediaKind::Audio && m.is_some_and(|m| m.resolutions.contains(&self.resolution)) {
            parts.push(self.resolution.clone());
        }
        match self.kind {
            MediaKind::Video => {
                if self.refs.iter().any(|r| r.role != ReferenceRole::Reference) {
                    parts.push("first → last frame".into());
                }
                parts.push(match chat::secs(self.duration).as_str() {
                    "Auto" => "auto length".to_string(),
                    s => s.to_string(),
                });
                if m.is_some_and(|m| m.generate_audio) {
                    parts.push(if self.generate_audio { "sound".into() } else { "silent".into() });
                }
            }
            MediaKind::Audio => {
                if !self.voice.trim().is_empty() {
                    parts.push(self.voice.trim().to_string());
                }
                parts.push(format!("{:.2}×", self.speed));
            }
            MediaKind::Image => {}
        }
        parts.join(" · ")
    }

    /// The aspect ratio a request asks for, when it asks for one.
    fn sent_aspect(&self, m: Option<&Model>) -> Option<String> {
        (!chat::ratios_for(self.kind, m).is_empty() && !self.aspect_ratio.is_empty()).then(|| self.aspect_ratio.clone())
    }

    /// What is wrong with the references for `model`, as the service would say it.
    fn refs_problem(&self, model: Option<&Model>) -> Option<String> {
        if self.refs.is_empty() || self.kind == MediaKind::Audio {
            return None;
        }
        let m = model?;
        if self.frames_mode && self.kind == MediaKind::Video {
            let can_switch = m.reference_kinds.contains(&MediaKind::Image);
            if let Some(o) = self.refs.iter().find(|r| r.kind() != MediaKind::Image) {
                return Some(if can_switch && m.reference_kinds.contains(&o.kind()) {
                    format!(
                        "First → last frame takes pictures only; switch to References to use {}",
                        if o.kind() == MediaKind::Video { "videos" } else { "audio" }
                    )
                } else {
                    format!("{} takes only pictures, as its first and last frame", m.name)
                });
            }
            let n = self.refs.len();
            if n > m.frames.len() {
                let most = if m.frames.len() == 1 { "a first frame only".to_string() } else { format!("at most {} frames (first and last)", m.frames.len()) };
                return Some(if can_switch {
                    format!("{} takes {most}; switch to References for more pictures", m.name)
                } else {
                    format!("{} takes {most}", m.name)
                });
            }
        }
        let req = filmcraft_zorg::GenerateRequest {
            references: self.refs.iter().map(|r| filmcraft_zorg::Reference { url: "https://zorg.invalid/r".into(), kind: r.kind(), role: r.role }).collect(),
            ..Default::default()
        };
        req.check_references(self.kind, m).err()
    }

    fn apply_ref_edit(&mut self, e: RefEdit) {
        match e {
            RefEdit::Remove(i) if i < self.refs.len() => {
                self.refs.remove(i);
            }
            RefEdit::Tag(t) => {
                let p = &mut self.prompt;
                if !p.is_empty() && !p.ends_with([' ', '\n']) {
                    p.push(' ');
                }
                p.push_str(&t);
                p.push(' ');
            }
            RefEdit::Remove(_) => {}
        }
    }

    /// Keep the image mode on what the model offers (as the web composer does: a model with frames
    /// but no reference images is always in frames mode, one without frames never), then give
    /// every reference its role: in frames mode the pictures, in the order attached, are the first
    /// and the last frame; otherwise everything is a reference.
    fn fit_roles(&mut self, model: Option<&Model>) {
        let video = self.kind == MediaKind::Video;
        if let Some(m) = model {
            if !video || m.frames.is_empty() {
                self.frames_mode = false;
            } else if !m.reference_kinds.contains(&MediaKind::Image) {
                self.frames_mode = true;
            }
        }
        let frames_mode = self.frames_mode && video;
        let slots: Vec<ReferenceRole> = [("first_frame", ReferenceRole::FirstFrame), ("last_frame", ReferenceRole::LastFrame)]
            .into_iter()
            .filter(|(t, _)| model.is_none_or(|m| m.frames.iter().any(|f| f == t)))
            .map(|(_, r)| r)
            .collect();
        let mut next = slots.into_iter();
        for r in &mut self.refs {
            r.role = if frames_mode && r.kind() == MediaKind::Image { next.next().unwrap_or_default() } else { ReferenceRole::Reference };
        }
    }

    /// Attach `r` (once); its role follows from the image mode ([`Self::fit_roles`]).
    fn add_ref(&mut self, r: RefDraft, model: Option<&Model>) {
        if self.refs.iter().any(|o| o.same(&r)) {
            return;
        }
        self.refs.push(r);
        self.fit_roles(model);
    }
}

/// None while job `id` runs, else whether it succeeded (its error otherwise).
pub(crate) fn job_outcome(app: &FilmcraftApp, id: u64) -> Option<Result<(), String>> {
    let Some(j) = app.session.jobs.iter().find(|j| j.id == id) else { return Some(Err("the job disappeared".into())) };
    if !j.progress.finished.load(Ordering::Relaxed) {
        return None;
    }
    Some(match &*j.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
        Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(e.clone()),
        None => Err("the job stopped".into()),
    })
}

fn job_running(app: &FilmcraftApp, id: Option<u64>) -> bool {
    id.is_some_and(|id| job_outcome(app, id).is_none())
}

/// Bytes done and total of a running job (total 0: unknown).
fn job_bytes(app: &FilmcraftApp, id: u64) -> Option<(u64, u64)> {
    let j = app.session.jobs.iter().find(|j| j.id == id)?;
    Some((j.progress.done.load(Ordering::Relaxed), j.progress.total.load(Ordering::Relaxed)))
}

fn cancel_job(app: &FilmcraftApp, id: u64) {
    if let Some(j) = app.session.jobs.iter().find(|j| j.id == id) {
        j.progress.cancel.store(true, Ordering::Relaxed);
    }
}

/// Run a command; its result, or None with the error in the status bar.
fn exec(app: &mut FilmcraftApp, cmd: &str, p: Value) -> Option<Value> {
    match app.session.execute(cmd, p) {
        Ok(v) => Some(v),
        Err(e) => {
            app.ui.status = format!("Direct Studio: {e}");
            None
        }
    }
}

/// Every frame: import finished downloads, finish sign-in / enhancement / list jobs, and keep
/// repainting while any Zorg job runs.
pub fn follow(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let (pending_downloads, gens_running, thumbs_busy) = {
        let st = zs::state(&app.session);
        (!st.downloads.is_empty(), st.generations.iter().any(|g| !g.done), st.thumbs_busy)
    };
    if pending_downloads && let Some(r) = exec(app, "zorg.importDownloaded", json!({})) {
        let n = r["items"].as_array().map_or(0, Vec::len);
        if n > 0 {
            app.ui.status = format!("Direct Studio: {n} new item{} in the {} bin", if n == 1 { "" } else { "s" }, zs::BIN_NAME);
        }
    }
    let d = &app.ui.zorg;
    let watched = [d.enhance_job, d.sign_in_job, d.models_job, d.assets_job, d.import_job, d.sessions_job, d.session_job];
    for id in watched.into_iter().flatten() {
        if let Some(r) = job_outcome(app, id) {
            finish_job(app, id, r);
        }
    }
    let d = &app.ui.zorg;
    let busy = gens_running
        || thumbs_busy
        || [d.enhance_job, d.sign_in_job, d.models_job, d.assets_job, d.import_job, d.sessions_job, d.session_job].iter().any(Option::is_some);
    if busy {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    // stream the enhanced prompt into the editor while it is written
    if let Some(id) = app.ui.zorg.enhance_job {
        let text = zs::state(&app.session).enhancements.get(&id).map(|e| e.text.clone()).unwrap_or_default();
        if !text.is_empty() {
            app.ui.zorg.prompt = text;
        }
    }
}

fn finish_job(app: &mut FilmcraftApp, id: u64, r: Result<(), String>) {
    if app.ui.zorg.enhance_job == Some(id) {
        app.ui.zorg.enhance_job = None;
        let e: Option<Enhancement> = zs::state(&app.session).enhancements.remove(&id);
        let d = &mut app.ui.zorg;
        match (r, e) {
            (Ok(()), Some(e)) if !e.text.trim().is_empty() => {
                d.prompt = e.text;
                app.ui.status = "Direct Studio: prompt enhanced".into();
            }
            (Ok(()), _) => {
                d.prompt = std::mem::take(&mut d.enhance_before);
                app.ui.status = "Direct Studio: the enhancer returned nothing".into();
            }
            (Err(err), _) => {
                d.prompt = std::mem::take(&mut d.enhance_before);
                app.ui.status = if err == "cancelled" { "Direct Studio: enhancement cancelled".into() } else { format!("Direct Studio: {err}") };
            }
        }
        return;
    }
    let d = &mut app.ui.zorg;
    let msg = |what: &str, r: &Result<(), String>| r.as_ref().err().map(|e| format!("Direct Studio: {what}: {e}"));
    let status = if d.sign_in_job == Some(id) {
        d.sign_in_job = None;
        d.password.clear();
        d.models_asked.clear();
        d.assets_asked = false;
        d.sessions_asked = false;
        msg("sign-in failed", &r).or(Some("Direct Studio: signed in".into()))
    } else if d.models_job == Some(id) {
        d.models_job = None;
        msg("could not load the models", &r)
    } else if d.assets_job == Some(id) {
        d.assets_job = None;
        msg("could not load the assets", &r)
    } else if d.sessions_job == Some(id) {
        d.sessions_job = None;
        msg("could not load your sessions", &r)
    } else if d.session_job == Some(id) {
        d.session_job = None;
        d.renaming = None;
        d.confirm_delete = None;
        d.scroll_end = true;
        msg("session", &r)
    } else if d.import_job == Some(id) {
        d.import_job = None;
        d.selected.clear();
        msg("import failed", &r)
    } else {
        None
    };
    if let Some(s) = status {
        app.ui.status = s;
    }
}

enum Action {
    SignIn,
    SignOut,
    LoadModels(bool),
    Enhance,
    CancelJob(u64),
    Generate,
    Place(u64),
    LoadAssets,
    ImportSelected,
    /// Attach a project item as a reference.
    AddItem(u64),
    /// Attach a still of the Program monitor at the playhead.
    CaptureFrame,
    /// Attach files chosen in a dialog.
    ChooseFiles,
    /// Play a generated item in the Source monitor.
    Preview(u64),
    /// Put a turn's prompt, settings and references back in the composer.
    Reuse(String),
    /// Attach a turn's result as a reference.
    UseAsRef(String),
    /// Bring a turn's result into the project, then `place` or `play` it.
    ImportTurn(String, &'static str),
    LoadSessions(u64),
    OpenSession(String),
    NewSession,
    RenameSession(String, String),
    DeleteSession(String),
    /// Say something in the status line.
    Status(String),
}

/// What the panel shows this frame, read from the shared state once.
struct View {
    account: Value,
    models: Vec<Model>,
    generations: Vec<Generation>,
    chat: zs::Chat,
    sessions: Option<filmcraft_zorg::sessions::SessionPage>,
    media: HashMap<String, String>,
    media_busy: bool,
    imported: HashMap<String, u64>,
    assets: Option<AssetPage>,
    asset_thumbs: HashMap<String, String>,
    last_error: Option<String>,
    /// Model id → display name, every kind loaded so far.
    model_names: HashMap<String, String>,
}

fn view(app: &FilmcraftApp) -> View {
    let st = zs::state(&app.session);
    View {
        account: st.account.public(),
        models: st.models.get(&app.ui.zorg.kind).cloned().unwrap_or_default(),
        generations: st.generations.iter().take(60).cloned().collect(),
        chat: st.chat.clone(),
        sessions: st.sessions.clone(),
        media: st.media.clone(),
        media_busy: st.media_busy,
        imported: st.imported.clone(),
        assets: st.assets.clone(),
        asset_thumbs: st.thumbs.clone(),
        last_error: st.last_error.clone(),
        model_names: st.models.values().flatten().map(|m| (m.id.clone(), m.name.clone())).collect(),
    }
}

/// A small picture of a local media file, cached for the session: a still, or a frame of a video
/// (a third in, or scrub `slot` of [`SCRUB`]). Decoding a new one spends one of `budget`; with
/// none left it is skipped this frame (and the window repaints for it).
pub(crate) fn thumb_texture(app: &FilmcraftApp, ctx: &egui::Context, path: &str, slot: Option<u8>, budget: &mut u32) -> Option<egui::TextureHandle> {
    let key = egui::Id::unique(("zorg-thumb", path, slot));
    if let Some(t) = ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return t;
    }
    if *budget == 0 {
        ctx.request_repaint();
        return None;
    }
    *budget -= 1;
    let tex = app.session.media.open_file(path, &*app.session.services).ok().and_then(|src| {
        let info = src.info();
        let width = info.video.as_ref().map_or(1920, |v| v.width).max(1);
        let scale = (360.0 / f64::from(width)).clamp(0.02, 1.0) as f32;
        let d = info.duration.0;
        let t = match slot {
            Some(n) => filmcraft_time::Tick(((d as f64) * (f64::from(n) + 0.5) / f64::from(SCRUB)) as i64),
            None => filmcraft_time::Tick(d / 3),
        };
        let f = src.video_frame(filmcraft_media::FrameRequest { time: t, scale }).ok()?;
        let img = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.to_rgba8());
        Some(ctx.load_texture(format!("zorg-thumb-{path}-{slot:?}"), img, egui::TextureOptions::LINEAR))
    });
    ctx.data_mut(|d| d.insert_temp(key, tex.clone()));
    tex
}

/// Load what the panel will show: models of the kind, the asset page and its thumbnails.
fn prefetch(app: &mut FilmcraftApp, v: &View) {
    let d = &app.ui.zorg;
    if d.tab == Tab::Create && d.models_job.is_none() && v.models.is_empty() && !d.models_asked.contains(d.kind.id()) {
        run(app, Action::LoadModels(false), None);
    }
    let d = &app.ui.zorg;
    if d.tab == Tab::Assets && !d.assets_asked && d.assets_job.is_none() {
        run(app, Action::LoadAssets, None);
    }
    let d = &app.ui.zorg;
    if let Some(page) = &v.assets
        && d.assets_job.is_none()
    {
        let key = format!("{}|{}|{}|{}", d.asset_kind.map_or("all", MediaKind::id), d.asset_search, page.page, page.items.len());
        if key != d.thumbs_for {
            app.ui.zorg.thumbs_for = key;
            exec(app, "zorg.thumbnails", json!({}));
        }
    }
    // the chat's sessions, and previews of what the chat and the list show
    let d = &app.ui.zorg;
    if d.tab == Tab::Create && !d.sessions_asked && d.sessions_job.is_none() {
        run(app, Action::LoadSessions(0), None);
    }
    let d = &app.ui.zorg;
    if d.tab == Tab::Create && !v.media_busy {
        let wanted = v.chat.turns.iter().filter(|t| t.result_url.is_some()).count() + v.chat.turns.iter().map(|t| t.refs.len()).sum::<usize>();
        let key = format!("{:?}|{}|{wanted}|{}", v.chat.session_id, v.chat.turns.len(), v.sessions.as_ref().map_or(0, |l| l.items.len()));
        if key != d.media_for {
            app.ui.zorg.media_for = key;
            exec(app, "zorg.fetchMedia", json!({}));
        }
    }
}

/// The chat's messages: each turn with its live job (while it runs), the local copy of its
/// result and the project item it became.
fn messages(app: &FilmcraftApp, v: &View) -> Vec<chat::Msg> {
    v.chat
        .turns
        .iter()
        .map(|t| {
            let g = v.generations.iter().find(|g| g.turn == t.id);
            let running = g.is_some_and(|g| !g.done);
            let local = g.and_then(|g| g.paths.first().cloned()).or_else(|| t.result_url.as_ref().and_then(|u| v.media.get(u).cloned()));
            let item = g
                .and_then(|g| g.items.first().copied())
                .or_else(|| t.result_url.as_ref().and_then(|u| v.imported.get(u).copied()))
                .filter(|i| app.session.project.items.contains_key(&filmcraft_project::ItemId(*i)));
            let model = v.model_names.get(&t.model).cloned().unwrap_or_else(|| t.model.clone());
            chat::Msg {
                status: g.map(|g| g.status.clone()).unwrap_or_default(),
                bytes: g.filter(|_| running).and_then(|g| job_bytes(app, g.job)),
                job: g.filter(|_| running).map(|g| g.job),
                adding: g.is_some_and(|g| g.done && g.error.is_none() && g.items.is_empty()),
                running,
                local,
                item,
                model,
                ref_locals: t.refs.iter().map(|r| chat::ref_local(r, &v.media)).collect(),
                turn: t.clone(),
            }
        })
        .collect()
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    let pal = Pal::new(&t);
    ui.painter().rect_filled(rect, 0.0, pal.bg);
    let v = view(app);
    let signed_in = v.account["signedIn"].as_bool().unwrap_or(false);
    if signed_in {
        prefetch(app, &v);
    }
    // pictures for references, recent generations, project media and asset tiles
    let ctx = ui.ctx().clone();
    let mut thumbs: HashMap<String, egui::TextureHandle> = HashMap::new();
    let mut scrub: HashMap<String, egui::TextureHandle> = HashMap::new();
    let projects = if signed_in && app.ui.zorg.refs_project { project_media(app) } else { Vec::new() };
    let msgs = messages(app, &v);
    if signed_in {
        let mut budget = LOADS_PER_FRAME;
        // the frame the pointer scrubs to comes first
        if let Some((path, slot)) = app.ui.zorg.scrub.take()
            && let Some(tex) = thumb_texture(app, &ctx, &path, Some(slot), &mut budget)
        {
            scrub.insert(format!("{path}#{slot}"), tex);
        }
        let d = &app.ui.zorg;
        let mut paths: Vec<String> = d.refs.iter().filter(|r| r.kind() != MediaKind::Audio).filter_map(|r| r.thumb.clone()).collect();
        match d.tab {
            Tab::Create => {
                // results and references of the chat, previews of the sessions
                for m in &msgs {
                    if m.turn.kind() != MediaKind::Audio {
                        paths.extend(m.local.clone());
                    }
                    paths.extend(m.turn.refs.iter().filter(|r| r.kind != Some(MediaKind::Audio)).filter_map(|r| chat::ref_local(r, &v.media)));
                }
                paths.extend(v.sessions.iter().flat_map(|l| &l.items).filter_map(|x| x.preview.as_ref()).filter_map(|(_, u)| v.media.get(u).cloned()));
                paths.extend(projects.iter().filter(|p| p.kind != MediaKind::Audio).map(|p| p.path.clone()));
            }
            Tab::Assets => paths.extend(v.asset_thumbs.values().cloned()),
        }
        for p in paths {
            if !thumbs.contains_key(&p)
                && let Some(tex) = thumb_texture(app, &ctx, &p, None, &mut budget)
            {
                thumbs.insert(p, tex);
            }
        }
    }
    let busy = Busy {
        sign_in: job_running(app, app.ui.zorg.sign_in_job),
        enhance: app.ui.zorg.enhance_job,
        models: job_running(app, app.ui.zorg.models_job),
        assets: job_running(app, app.ui.zorg.assets_job),
        import: job_running(app, app.ui.zorg.import_job),
        has_seq: app.session.active_sequence().is_some(),
        available: zs::available(),
        sessions: job_running(app, app.ui.zorg.sessions_job),
        session_op: job_running(app, app.ui.zorg.session_job),
    };
    let mut actions: Vec<Action> = Vec::new();
    // a readable column: centred when the panel is wide (maximized); the chat is wider
    let chat = signed_in && app.ui.zorg.tab == Tab::Create;
    // room for the sessions beside the chat is decided by the panel, not the column
    let roomy = rect.width() - PAD * 2.0 >= MAX_CHAT * 0.8 + chat::SIDEBAR_W + 14.0;
    let widest = match (chat, roomy && app.ui.zorg.sessions_open) {
        (true, true) => MAX_CHAT + chat::SIDEBAR_W + 14.0,
        (true, false) => MAX_CHAT,
        _ => MAX_COLUMN,
    };
    let col = (rect.width() - PAD * 2.0).min(widest);
    let x0 = rect.center().x - col / 2.0;
    let body = Rect::from_min_max(pos2(x0, rect.min.y + 10.0), pos2(x0 + col + 6.0, rect.max.y - 4.0));
    let auto = &mut app.auto;
    let d = &mut app.ui.zorg;
    if !busy.available || !signed_in {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("zorg-body"));
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut child, |ui| {
            ui.set_max_width(ui.available_width() - 8.0);
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            let mut cx = Cx { ui, pal: &pal, auto, d, actions: &mut actions, busy: &busy, thumbs: &thumbs, scrub: &scrub, projects: &projects, model: None };
            if busy.available {
                cx.sign_in(&v.account);
            } else {
                cx.empty(Icon::Network, "Direct Studio is not in this build", "Build with the `zorg` feature to connect to ZorgSocial.");
            }
        });
    } else {
        // header and tabs stay put; the tab below scrolls (Assets) or is the chat (Create)
        let mut top = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(body.min, pos2(body.max.x - 8.0, body.max.y))).id_salt("zorg-top"));
        top.spacing_mut().item_spacing = vec2(8.0, 6.0);
        {
            let mut cx =
                Cx { ui: &mut top, pal: &pal, auto, d, actions: &mut actions, busy: &busy, thumbs: &thumbs, scrub: &scrub, projects: &projects, model: None };
            cx.top_bar(&v.account);
        }
        let rest = Rect::from_min_max(pos2(body.min.x, top.min_rect().max.y + 2.0), body.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rest).id_salt("zorg-rest").layout(egui::Layout::top_down(egui::Align::Min)));
        child.spacing_mut().item_spacing = vec2(8.0, 6.0);
        match d.tab {
            Tab::Create => {
                let area = Rect::from_min_max(rest.min, pos2(rest.max.x - 8.0, rest.max.y));
                let mut cx = Cx {
                    ui: &mut child,
                    pal: &pal,
                    auto,
                    d,
                    actions: &mut actions,
                    busy: &busy,
                    thumbs: &thumbs,
                    scrub: &scrub,
                    projects: &projects,
                    model: None,
                };
                let lists = chat::Lists { msgs: &msgs, chat: &v.chat, sessions: v.sessions.as_ref(), media: &v.media, roomy };
                cx.chat(area, &v.models, v.last_error.as_deref(), &lists);
            }
            Tab::Assets => {
                egui::ScrollArea::vertical().id_salt("zorg-assets-scroll").auto_shrink([false, false]).show(&mut child, |ui| {
                    ui.set_max_width(ui.available_width() - 8.0);
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    let id = d.model().to_string();
                    let model = v.models.iter().find(|m| m.id == id);
                    let mut cx = Cx { ui, pal: &pal, auto, d, actions: &mut actions, busy: &busy, thumbs: &thumbs, scrub: &scrub, projects: &projects, model };
                    cx.assets(v.assets.as_ref(), &v.asset_thumbs);
                    cx.ui.add_space(16.0);
                });
            }
        }
    }
    let model = v.models.iter().find(|m| m.id == app.ui.zorg.model()).cloned();
    for a in actions {
        run(app, a, model.as_ref());
    }
}

struct Busy {
    sign_in: bool,
    enhance: Option<u64>,
    models: bool,
    assets: bool,
    import: bool,
    has_seq: bool,
    available: bool,
    /// The session list is loading.
    sessions: bool,
    /// A session is being opened, renamed or deleted.
    session_op: bool,
}

/// Drawing context: the scroll area's ui and what it changes.
struct Cx<'a> {
    ui: &'a mut egui::Ui,
    pal: &'a Pal,
    auto: &'a mut crate::automation::Registry,
    d: &'a mut ZorgDraft,
    actions: &'a mut Vec<Action>,
    busy: &'a Busy,
    thumbs: &'a HashMap<String, egui::TextureHandle>,
    /// Scrub frames, by `path#slot`.
    scrub: &'a HashMap<String, egui::TextureHandle>,
    /// Project media for the reference menu (loaded while it is open).
    projects: &'a [ProjItem],
    /// The chosen model, while Assets picks references.
    model: Option<&'a Model>,
}

impl Cx<'_> {
    fn reg(&mut self, id: &str, r: Rect, label: &str) {
        let rect = r.intersect(self.ui.clip_rect());
        self.auto.add(id, rect, label);
    }

    fn width(&self) -> f32 {
        self.ui.available_width()
    }

    /// A centred icon, headline and explanation.
    fn empty(&mut self, icon: Icon, title: &str, text: &str) {
        let w = self.width();
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 150.0), Sense::hover());
        let p = self.ui.painter();
        let c = pos2(r.center().x, r.min.y + 40.0);
        p.circle_filled(c, 24.0, self.pal.card_hover);
        icons::paint(p, Rect::from_center_size(c, vec2(20.0, 20.0)), icon, self.pal.dim);
        p.text(pos2(r.center().x, r.min.y + 82.0), Align2::CENTER_CENTER, title, Tokens::semibold(13.5), self.pal.text);
        let job = egui::text::LayoutJob::simple(text.to_string(), Tokens::ui(11.5), self.pal.dim, (w - 40.0).max(80.0));
        let mut job = job;
        job.halign = egui::Align::Center;
        let g = p.layout_job(job);
        p.galley(pos2(r.center().x, r.min.y + 98.0), g, self.pal.dim);
    }

    // ---------------------------------------------------------------- sign-in

    fn sign_in(&mut self, account: &Value) {
        let pal = *self.pal;
        let w = self.width();
        if self.d.email.is_empty() {
            self.d.email = account["email"].as_str().unwrap_or_default().to_string();
        }
        // hero
        let (hero, _) = self.ui.allocate_exact_size(vec2(w, 150.0), Sense::hover());
        let p = self.ui.painter();
        // a soft halo behind the mark
        for (r, a) in [(64.0, 0.025), (50.0, 0.04), (40.0, 0.06)] {
            p.circle_filled(pos2(hero.center().x, hero.min.y + 46.0), r, alpha(lerp(pal.brand, pal.brand2, 0.4), a));
        }
        kit::logo(p, pos2(hero.center().x, hero.min.y + 46.0), 26.0);
        p.text(pos2(hero.center().x, hero.min.y + 94.0), Align2::CENTER_CENTER, "Direct Studio", Tokens::semibold(19.0), pal.text);
        let mut job = egui::text::LayoutJob::simple(
            "Generate images, videos and voice-overs with your ZorgSocial account, right inside your edit.".into(),
            Tokens::ui(12.0),
            pal.dim,
            (w - 30.0).clamp(120.0, 340.0),
        );
        job.halign = egui::Align::Center;
        let g = p.layout_job(job);
        p.galley(pos2(hero.center().x, hero.min.y + 108.0), g, pal.dim);
        self.ui.add_space(6.0);

        self.card(|cx| {
            // the API is fixed by the build: say which
            let env = filmcraft_zorg::Environment::current();
            let col = if env == filmcraft_zorg::Environment::Production { pal.success } else { pal.amber };
            let (r, _) = cx.ui.allocate_exact_size(vec2(cx.width(), 22.0), Sense::hover());
            let p = cx.ui.painter();
            let br = kit::badge(p, pos2(r.min.x + 12.0, r.center().y), Align2::LEFT_CENTER, &env.label().to_uppercase(), col, alpha(col, 0.14));
            p.circle_filled(pos2(r.min.x + 4.0, r.center().y), 3.0, col);
            kit::text_line(
                p,
                pos2(br.max.x + 8.0, r.center().y),
                Align2::LEFT_CENTER,
                filmcraft_zorg::BASE_URL,
                Tokens::mono(10.5),
                pal.faint,
                r.max.x - br.max.x - 8.0,
            );
            cx.ui.add_space(6.0);
            if cx.d.use_token {
                kit::section(cx.ui, &pal, "Access token", None);
                let f = kit::Field { id: "zorg-token", name: "Access token", hint: "Paste a Zorg access token", icon: Some(Icon::Lock), password: true };
                let r = kit::field(cx.ui, &pal, &f, &mut cx.d.token);
                cx.reg("zorg.signIn.token", r.rect, "Access token");
            } else {
                kit::section(cx.ui, &pal, "Account", None);
                let f = kit::Field { id: "zorg-email", name: "Email", hint: "you@company.com", icon: Some(Icon::Chat), password: false };
                let r = kit::field(cx.ui, &pal, &f, &mut cx.d.email);
                cx.reg("zorg.signIn.email", r.rect, "Email");
                let f = kit::Field { id: "zorg-password", name: "Password", hint: "Password", icon: Some(Icon::Lock), password: true };
                let r = kit::field(cx.ui, &pal, &f, &mut cx.d.password);
                let enter = r.lost_focus() && cx.ui.input(|i| i.key_pressed(egui::Key::Enter));
                cx.reg("zorg.signIn.password", r.rect, "Password");
                if enter {
                    cx.actions.push(Action::SignIn);
                }
            }
            cx.ui.add_space(8.0);
            let ready = if cx.d.use_token { !cx.d.token.trim().is_empty() } else { cx.d.email.contains('@') && !cx.d.password.is_empty() };
            let label = if cx.busy.sign_in {
                "Signing in…"
            } else if cx.d.use_token {
                "Continue with token"
            } else {
                "Sign in"
            };
            let r = kit::primary_button(cx.ui, &pal, vec2(cx.width(), 40.0), label, None, ready, cx.busy.sign_in);
            cx.reg("zorg.signIn.submit", r.rect, "Sign in");
            if r.clicked() {
                cx.actions.push(Action::SignIn);
            }
            cx.ui.add_space(4.0);
            let other = if cx.d.use_token { "Use email and password instead" } else { "Signed up with Google? Use an access token" };
            let (lr, lresp) = cx.ui.allocate_exact_size(vec2(cx.width(), 20.0), Sense::click());
            kit::a11y(&lresp, egui::Role::Link, true, other);
            let col = if lresp.hovered() { pal.brand } else { pal.dim };
            cx.ui.painter().text(lr.center(), Align2::CENTER_CENTER, other, Tokens::ui(11.5), col);
            cx.reg("zorg.signIn.useToken", lr, other);
            if lresp.clicked() {
                cx.d.use_token = !cx.d.use_token;
            }
        });
        self.ui.add_space(8.0);
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 16.0), Sense::hover());
        self.ui.painter().text(r.center(), Align2::CENTER_CENTER, "Generations use your Zorg credits.", Tokens::ui(10.5), pal.faint);
    }

    /// A rounded card around `body`.
    fn card(&mut self, body: impl FnOnce(&mut Cx)) {
        let pal = *self.pal;
        let where_ = self.ui.painter().add(egui::Shape::Noop);
        let top = self.ui.cursor().min;
        let w = self.width();
        let inner = Rect::from_min_size(pos2(top.x + 12.0, top.y + 10.0), vec2(w - 24.0, 10_000.0));
        let mut child = self.ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
        child.spacing_mut().item_spacing = vec2(8.0, 6.0);
        {
            let mut cx = Cx {
                ui: &mut child,
                pal: self.pal,
                auto: self.auto,
                d: self.d,
                actions: self.actions,
                busy: self.busy,
                thumbs: self.thumbs,
                scrub: self.scrub,
                projects: self.projects,
                model: self.model,
            };
            body(&mut cx);
        }
        let used = child.min_rect();
        let r = Rect::from_min_max(top, pos2(top.x + w, used.max.y + 12.0));
        self.ui.painter().set(where_, egui::Shape::rect_filled(r, 12.0, pal.card));
        self.ui.painter().rect_stroke(r, 12.0, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        self.ui.allocate_rect(r, Sense::hover());
    }

    // ---------------------------------------------------------------- signed in

    fn account_menu(&mut self, account: &Value) {
        let pal = *self.pal;
        self.card(|cx| {
            let w = cx.width();
            let (r, _) = cx.ui.allocate_exact_size(vec2(w, 34.0), Sense::hover());
            let p = cx.ui.painter();
            let email = account["email"].as_str().filter(|e| !e.is_empty()).unwrap_or("Signed in with a token");
            let env = account["environment"].as_str().unwrap_or("Local");
            let col = if env == "Production" { pal.success } else { pal.amber };
            let br = kit::badge(p, pos2(r.max.x, r.min.y + 8.0), Align2::RIGHT_CENTER, &env.to_uppercase(), col, alpha(col, 0.14));
            kit::text_line(p, pos2(r.min.x, r.min.y + 8.0), Align2::LEFT_CENTER, email, Tokens::semibold(12.5), pal.text, br.min.x - r.min.x - 8.0);
            kit::text_line(
                p,
                pos2(r.min.x, r.min.y + 26.0),
                Align2::LEFT_CENTER,
                account["baseUrl"].as_str().unwrap_or_default(),
                Tokens::mono(10.5),
                pal.faint,
                w,
            );
            let b = kit::ghost_button(cx.ui, &pal, vec2(w, 30.0), "Sign out", Some(Icon::ExternalLink), true, false);
            cx.reg("zorg.signOut", b.rect, "Sign out");
            if b.clicked() {
                cx.actions.push(Action::SignOut);
            }
        });
        self.ui.add_space(6.0);
    }

    /// One compact row: the mark, Create / Assets, and the account (its environment as a dot).
    fn top_bar(&mut self, account: &Value) {
        let pal = *self.pal;
        let w = self.width();
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 34.0), Sense::hover());
        let p = self.ui.painter().clone();
        kit::logo(&p, pos2(r.min.x + 13.0, r.center().y), 12.0);
        // Create / Assets
        let tw = (w - 80.0).min(260.0);
        let track = Rect::from_min_size(pos2(r.min.x + 32.0, r.min.y + 2.0), vec2(tw, 30.0));
        p.rect_filled(track, 15.0, pal.well);
        let tabs = [("Create", Icon::Sparkle, Tab::Create, "zorg.tab.create"), ("Assets", Icon::Grid, Tab::Assets, "zorg.tab.assets")];
        for (i, (label, icon, tab, id)) in tabs.into_iter().enumerate() {
            let sr = Rect::from_min_size(pos2(track.min.x + 2.0 + i as f32 * (tw - 4.0) / 2.0, track.min.y + 2.0), vec2((tw - 4.0) / 2.0, 26.0));
            let resp = self.ui.interact(sr, egui::Id::unique(("zorg-tab", i)), Sense::click());
            let on = self.d.tab == tab;
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, label));
            if on {
                p.rect_filled(sr, 13.0, pal.card_hover);
                p.rect_stroke(sr, 13.0, Stroke::new(1.0, alpha(pal.brand, 0.5)), StrokeKind::Inside);
            } else if resp.hovered() {
                p.rect_filled(sr, 13.0, alpha(pal.text, 0.05));
            }
            let fg = if on { pal.text } else { pal.dim };
            let g = p.layout_no_wrap(label.to_string(), Tokens::semibold(11.5), fg);
            let x0 = sr.center().x - (g.size().x + 17.0) / 2.0;
            icons::paint(&p, Rect::from_center_size(pos2(x0 + 6.0, sr.center().y), vec2(12.0, 12.0)), icon, if on { pal.brand } else { fg });
            p.galley(pos2(x0 + 17.0, sr.center().y - g.size().y / 2.0), g, fg);
            self.reg(id, sr, label);
            if resp.clicked() {
                self.d.tab = tab;
                if tab == Tab::Create {
                    self.d.picking = false;
                }
            }
        }
        // the account: initial, with the environment as a dot
        let email = account["email"].as_str().unwrap_or_default();
        let initial = email.chars().next().map_or("Z".to_string(), |c| c.to_uppercase().to_string());
        let ac = pos2(r.max.x - 14.0, r.center().y);
        let ar = Rect::from_center_size(ac, vec2(28.0, 28.0));
        let resp = self.ui.interact(ar, egui::Id::unique("zorg-avatar"), Sense::click());
        kit::a11y(&resp, egui::Role::Button, true, "Account");
        kit::gradient_circle(&p, ac, 13.0, lerp(pal.brand, pal.card, 0.35), lerp(pal.brand2, pal.card, 0.35));
        if resp.hovered() || self.d.account_open {
            p.circle_stroke(ac, 14.5, Stroke::new(1.5, pal.brand));
        }
        p.text(ac, Align2::CENTER_CENTER, initial, Tokens::semibold(11.5), egui::Color32::WHITE);
        let env = account["environment"].as_str().unwrap_or("Local");
        let col = if env == "Production" { pal.success } else { pal.amber };
        let dot = ac + vec2(9.5, 9.5);
        p.circle_filled(dot, 4.5, pal.bg);
        p.circle_filled(dot, 3.2, col);
        self.reg("zorg.account", ar, "Account");
        if resp.hovered() && !self.d.account_open {
            resp.clone().on_hover_text(format!("{email}\n{env}: {}", account["baseUrl"].as_str().unwrap_or_default()));
        }
        if resp.clicked() {
            self.d.account_open = !self.d.account_open;
        }
        if self.d.account_open {
            self.ui.add_space(4.0);
            self.account_menu(account);
        }
        self.ui.add_space(2.0);
    }

    // ---------------------------------------------------------------- assets

    fn assets(&mut self, page: Option<&AssetPage>, thumbs: &HashMap<String, String>) {
        let pal = *self.pal;
        if self.d.picking {
            self.picking_banner();
        }
        let kinds: [(Option<MediaKind>, &str, &str, Option<Icon>); 4] = [
            (None, "All", "all", None),
            (Some(MediaKind::Image), "Images", "image", Some(Icon::Image)),
            (Some(MediaKind::Video), "Videos", "video", Some(Icon::Film)),
            (Some(MediaKind::Audio), "Audio", "audio", Some(Icon::Audio)),
        ];
        let items: Vec<(&str, Option<Icon>)> = kinds.iter().map(|(_, l, _, i)| (*l, *i)).collect();
        let sel = kinds.iter().position(|(k, ..)| *k == self.d.asset_kind).unwrap_or(0);
        let (clicked, rects) = kit::segmented(self.ui, &pal, 32.0, &items, sel);
        for (i, r) in rects.iter().enumerate() {
            self.reg(&format!("zorg.assets.kind.{}", kinds[i].2), *r, kinds[i].1);
        }
        let mut reload = false;
        if let Some(i) = clicked
            && i != sel
        {
            self.d.asset_kind = kinds[i].0;
            reload = true;
        }
        let f = kit::Field { id: "zorg-asset-search", name: "Search assets", hint: "Search your Zorg library", icon: Some(Icon::Search), password: false };
        let r = kit::field(self.ui, &pal, &f, &mut self.d.asset_search);
        if r.lost_focus() && self.ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            reload = true;
        }
        self.reg("zorg.assets.search", r.rect, "Search assets");
        if reload {
            self.d.asset_page = 1;
            self.actions.push(Action::LoadAssets);
        }
        self.ui.add_space(4.0);
        let Some(page) = page else {
            self.skeleton_grid();
            return;
        };
        if page.items.is_empty() {
            if self.busy.assets {
                self.skeleton_grid();
            } else {
                self.empty(Icon::Folder, "No assets here", "Upload media to your Zorg asset library, or generate some in Create.");
            }
            return;
        }
        self.grid(&page.items, thumbs);
        self.asset_footer(page);
    }

    fn columns(&self) -> (usize, f32) {
        let w = self.width();
        let cols = ((w + 8.0) / 128.0).floor().clamp(2.0, 6.0) as usize;
        (cols, (w - 8.0 * (cols as f32 - 1.0)) / cols as f32)
    }

    fn skeleton_grid(&mut self) {
        let pal = *self.pal;
        let (cols, tw) = self.columns();
        let th = tw * 0.72 + 30.0;
        let w = self.width();
        let (r, _) = self.ui.allocate_exact_size(vec2(w, th * 2.0 + 8.0), Sense::hover());
        let t = self.ui.input(|i| i.time) as f32;
        let k = ((t * 2.5).sin() + 1.0) / 2.0;
        for i in 0..cols * 2 {
            let (c, row) = (i % cols, i / cols);
            let tr = Rect::from_min_size(pos2(r.min.x + (tw + 8.0) * c as f32, r.min.y + (th + 8.0) * row as f32), vec2(tw, tw * 0.72));
            self.ui.painter().rect_filled(tr, 10.0, lerp(pal.card, pal.card_hover, k));
            let lr = Rect::from_min_size(pos2(tr.min.x, tr.max.y + 9.0), vec2(tw * 0.7, 10.0));
            self.ui.painter().rect_filled(lr, 5.0, lerp(pal.card, pal.card_hover, k));
        }
        self.ui.ctx().request_repaint();
    }

    /// Shown while Assets chooses references for Create.
    fn picking_banner(&mut self) {
        let pal = *self.pal;
        let w = self.width();
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 50.0), Sense::hover());
        let p = self.ui.painter().clone();
        kit::gradient_rect(&p, r, 12.0, alpha(pal.brand, 0.16), alpha(pal.brand2, 0.16));
        p.rect_stroke(r, 12.0, Stroke::new(1.0, alpha(pal.brand, 0.5)), StrokeKind::Inside);
        let n = self.d.refs.len();
        let kind = self.d.kind.label().to_lowercase();
        kit::text_line(
            &p,
            pos2(r.min.x + 14.0, r.center().y - 8.0),
            Align2::LEFT_CENTER,
            &format!("Choose references for your {kind}"),
            Tokens::semibold(12.5),
            pal.text,
            w - 110.0,
        );
        let sub = if n == 0 { "Click media to attach it".to_string() } else { format!("{n} attached · click again to remove") };
        kit::text_line(&p, pos2(r.min.x + 14.0, r.center().y + 9.0), Align2::LEFT_CENTER, &sub, Tokens::ui(10.5), pal.dim, w - 110.0);
        let br = Rect::from_min_size(pos2(r.max.x - 80.0, r.center().y - 14.0), vec2(70.0, 28.0));
        let resp = self.ui.interact(br, egui::Id::unique("zorg-pick-done"), Sense::click());
        kit::a11y(&resp, egui::Role::Button, true, "Done");
        let lift = if resp.hovered() { 0.15 } else { 0.0 };
        kit::gradient_rect(&p, br, 14.0, lerp(pal.brand, egui::Color32::WHITE, lift), lerp(pal.brand2, egui::Color32::WHITE, lift));
        p.text(br.center(), Align2::CENTER_CENTER, "Done", Tokens::semibold(11.5), egui::Color32::WHITE);
        self.reg("zorg.assets.pickDone", br, "Done");
        if resp.clicked() {
            self.d.picking = false;
            self.d.tab = Tab::Create;
        }
        self.ui.add_space(6.0);
    }

    fn grid(&mut self, items: &[Asset], thumbs: &HashMap<String, String>) {
        let (cols, tw) = self.columns();
        let ph = tw * 0.72;
        let th = ph + 30.0;
        let rows = items.len().div_ceil(cols);
        let w = self.width();
        let (area, _) = self.ui.allocate_exact_size(vec2(w, rows as f32 * (th + 8.0)), Sense::hover());
        for (n, a) in items.iter().enumerate() {
            let (c, row) = (n % cols, n / cols);
            let tr = Rect::from_min_size(pos2(area.min.x + (tw + 8.0) * c as f32, area.min.y + (th + 8.0) * row as f32), vec2(tw, th));
            let local = thumbs.get(&a.id).cloned();
            self.tile(n, a, tr, ph, local.as_deref());
        }
    }

    fn tile(&mut self, n: usize, a: &Asset, tr: Rect, ph: f32, local: Option<&str>) {
        let pal = *self.pal;
        // while picking references: only what the chosen model takes for the kind being made
        let picking = self.d.picking;
        let video = self.d.kind == MediaKind::Video;
        let importable = match (a.kind, picking) {
            (Some(k), true) => self.d.kind != MediaKind::Audio && !roles_for(self.model, k, video).is_empty(),
            (k, false) => k.is_some(),
            (None, true) => false,
        };
        let resp = self.ui.interact(tr, egui::Id::unique(("zorg-asset", &a.id)), if importable { Sense::click() } else { Sense::hover() });
        let on = if picking { self.d.refs.iter().any(|r| r.url.as_deref() == Some(a.url.as_str())) } else { self.d.selected.contains(&a.id) };
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, importable, on, a.name.clone()));
        let p = self.ui.painter().clone();
        let pr = Rect::from_min_size(tr.min, vec2(tr.width(), ph));
        let (scrubbed, at) = match local {
            Some(path) if a.kind == Some(MediaKind::Video) && resp.hovered() => self.scrub_frame(path, pr),
            _ => (None, None),
        };
        let tex = scrubbed.or_else(|| local.and_then(|path| self.thumbs.get(path)).cloned());
        match (tex, a.kind) {
            (Some(t), _) => kit::image_cover(&p, pr, 10.0, &t),
            (None, Some(k)) => kit::kind_tile(&p, pr, 10.0, &pal, k),
            (None, None) => {
                p.rect_filled(pr, 10.0, pal.card);
                icons::paint(&p, Rect::from_center_size(pr.center(), vec2(18.0, 18.0)), Icon::Offline, pal.faint);
            }
        }
        if let Some(f) = at {
            scrub_line(&p, pr, f, &pal);
        } else if a.kind == Some(MediaKind::Video) && local.is_some() {
            p.circle_filled(pr.center(), 12.0, alpha(egui::Color32::BLACK, 0.45));
            icons::paint(&p, Rect::from_center_size(pr.center(), vec2(11.0, 11.0)), Icon::Play, egui::Color32::WHITE);
        }
        if !importable {
            p.rect_filled(pr, 10.0, alpha(pal.bg, 0.55));
        }
        if resp.hovered() && importable {
            p.rect_filled(pr, 10.0, alpha(egui::Color32::WHITE, 0.05));
            self.ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let stroke = if on { Stroke::new(2.0, pal.brand) } else { Stroke::new(1.0, alpha(pal.border, 0.9)) };
        p.rect_stroke(pr, 10.0, stroke, StrokeKind::Inside);
        if let Some(k) = a.kind {
            let hue = pal.kind(k);
            let br = kit::badge(
                &p,
                pos2(pr.min.x + 6.0, pr.max.y - 6.0),
                Align2::LEFT_BOTTOM,
                k.label(),
                egui::Color32::WHITE,
                alpha(lerp(hue, egui::Color32::BLACK, 0.35), 0.85),
            );
            let _ = br;
        }
        if on {
            kit::check(&p, pos2(pr.max.x - 13.0, pr.min.y + 13.0), 9.0, &pal);
        } else if resp.hovered() && importable {
            p.circle_stroke(pos2(pr.max.x - 13.0, pr.min.y + 13.0), 8.0, Stroke::new(1.5, egui::Color32::WHITE));
        }
        kit::text_line(
            &p,
            pos2(tr.min.x + 2.0, pr.max.y + 13.0),
            Align2::LEFT_CENTER,
            &a.name,
            Tokens::semibold(11.5),
            if importable { pal.text } else { pal.faint },
            tr.width() - 4.0,
        );
        let sub = match (a.kind, a.size) {
            (None, _) => "Can't import this type".to_string(),
            (Some(_), _) if picking && !importable => "This model can't use it".to_string(),
            (_, Some(s)) => human_size(s),
            _ => String::new(),
        };
        if !sub.is_empty() {
            kit::text_line(&p, pos2(tr.min.x + 2.0, pr.max.y + 26.0), Align2::LEFT_CENTER, &sub, Tokens::ui(9.5), pal.faint, tr.width() - 4.0);
        }
        self.reg(&format!("zorg.asset.{n}"), tr, &a.name);
        if resp.clicked() && importable {
            if picking {
                if on {
                    self.d.refs.retain(|r| r.url.as_deref() != Some(a.url.as_str()));
                } else {
                    let r = RefDraft { url: Some(a.url.clone()), kind: a.kind, name: a.name.clone(), thumb: local.map(str::to_string), ..Default::default() };
                    self.d.add_ref(r, self.model);
                }
            } else if on {
                self.d.selected.remove(&a.id);
            } else {
                self.d.selected.insert(a.id.clone());
            }
        }
    }

    fn asset_footer(&mut self, page: &AssetPage) {
        let pal = *self.pal;
        let w = self.width();
        self.ui.add_space(4.0);
        let (r, _) = self.ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
        let p = self.ui.painter().clone();
        let total = if page.total > 0 { format!("Page {} · {} assets", page.page, page.total) } else { format!("Page {}", page.page) };
        p.text(r.center(), Align2::CENTER_CENTER, total, Tokens::ui(10.5), pal.dim);
        for (id, label, left, enabled, next) in
            [("zorg.assets.prev", "‹ Prev", true, page.page > 1, false), ("zorg.assets.next", "Next ›", false, page.has_more, true)]
        {
            let br = if left { Rect::from_min_size(r.min, vec2(70.0, 26.0)) } else { Rect::from_min_size(pos2(r.max.x - 70.0, r.min.y), vec2(70.0, 26.0)) };
            let ok = enabled && !self.busy.assets;
            let resp = self.ui.interact(br, egui::Id::unique(id), if ok { Sense::click() } else { Sense::hover() });
            kit::a11y(&resp, egui::Role::Button, ok, label);
            p.rect_filled(br, 13.0, if resp.hovered() && ok { pal.card_hover } else { pal.card });
            p.rect_stroke(br, 13.0, Stroke::new(1.0, pal.border), StrokeKind::Inside);
            p.text(br.center(), Align2::CENTER_CENTER, label, Tokens::semibold(11.0), if ok { pal.text } else { pal.faint });
            self.reg(id, br, label);
            if resp.clicked() && ok {
                self.d.asset_page = if next { page.page + 1 } else { page.page.saturating_sub(1).max(1) };
                self.actions.push(Action::LoadAssets);
            }
        }
        self.ui.add_space(6.0);
        if self.d.picking {
            let n = self.d.refs.len();
            let label = if n == 0 { "Back to Create".to_string() } else { format!("Use {n} reference{}", if n == 1 { "" } else { "s" }) };
            let b = kit::primary_button(self.ui, &pal, vec2(w, 42.0), &label, Some(Icon::Sparkle), true, false);
            self.reg("zorg.assets.pickUse", b.rect, &label);
            if b.clicked() {
                self.d.picking = false;
                self.d.tab = Tab::Create;
            }
            return;
        }
        let n = self.d.selected.len();
        let label = if self.busy.import {
            "Importing…".to_string()
        } else if n == 0 {
            "Select assets to import".to_string()
        } else {
            format!("Import {n} asset{} to the {} bin", if n == 1 { "" } else { "s" }, zs::BIN_NAME)
        };
        let b = kit::primary_button(self.ui, &pal, vec2(w, 42.0), &label, Some(Icon::Import), n > 0, self.busy.import);
        self.reg("zorg.assets.import", b.rect, "Import selected");
        if b.clicked() {
            self.actions.push(Action::ImportSelected);
        }
    }
}

/// A thin bar along the bottom of a scrubbed thumbnail: where in the clip the picture is.
fn scrub_line(p: &egui::Painter, r: Rect, f: f32, pal: &Pal) {
    let track = Rect::from_min_size(pos2(r.min.x + 5.0, r.max.y - 6.0), vec2(r.width() - 10.0, 3.0));
    p.rect_filled(track, 1.5, alpha(egui::Color32::BLACK, 0.45));
    p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * f, 3.0)), 1.5, pal.brand);
}

/// What a model takes, for the References heading: "first & last frame · or up to 9 images, 3
/// videos, 3 audio".
fn ref_note(m: &Model, video: bool) -> String {
    let mut parts = Vec::new();
    if video && !m.frames.is_empty() {
        let first = m.frames.iter().any(|f| f == "first_frame");
        let last = m.frames.iter().any(|f| f == "last_frame");
        parts.push(match (first, last) {
            (true, true) => "first & last frame".to_string(),
            (true, false) => "first frame".to_string(),
            _ => "last frame".to_string(),
        });
    }
    if !m.reference_kinds.is_empty() {
        let l = m.reference_limits;
        let each: Vec<String> = m
            .reference_kinds
            .iter()
            .map(|k| {
                let name = match k {
                    MediaKind::Image => "images",
                    MediaKind::Video => "videos",
                    MediaKind::Audio => "audio",
                };
                match l.of(*k) {
                    Some(n) => format!("{n} {name}"),
                    None => name.to_string(),
                }
            })
            .collect();
        let up_to = if each.iter().any(|e| e.starts_with(|c: char| c.is_ascii_digit())) { "up to " } else { "" };
        parts.push(format!("{up_to}{}", each.join(", ")));
    }
    parts.join(" · or ")
}

fn human_size(b: u64) -> String {
    match b {
        0..=1023 => format!("{b} B"),
        1024..=1_048_575 => format!("{:.0} KB", b as f64 / 1024.0),
        _ => format!("{:.1} MB", b as f64 / 1_048_576.0),
    }
}

fn run(app: &mut FilmcraftApp, a: Action, model: Option<&Model>) {
    match a {
        Action::SignIn => {
            let d = &app.ui.zorg;
            let p = if d.use_token { json!({"token": d.token.trim()}) } else { json!({"email": d.email.trim(), "password": d.password}) };
            let use_token = d.use_token;
            if let Some(r) = exec(app, "zorg.signIn", p) {
                let d = &mut app.ui.zorg;
                d.sign_in_job = r["job"].as_u64();
                if use_token {
                    d.token.clear();
                    d.models_asked.clear();
                    d.assets_asked = false;
                    app.ui.status = "Direct Studio: signed in".into();
                }
            }
        }
        Action::SignOut => {
            exec(app, "zorg.signOut", json!({}));
            let d = &mut app.ui.zorg;
            d.models_asked.clear();
            d.assets_asked = false;
            d.sessions_asked = false;
            d.media_for.clear();
            d.account_open = false;
            d.selected.clear();
            d.thumbs_for.clear();
        }
        Action::LoadModels(refresh) => {
            let kind = app.ui.zorg.kind;
            app.ui.zorg.models_asked.insert(kind.id().to_string());
            if let Some(r) = exec(app, "zorg.models", json!({"kind": kind.id(), "refresh": refresh})) {
                app.ui.zorg.models_job = r["job"].as_u64();
            }
        }
        Action::Enhance => {
            let p = app.ui.zorg.request(model);
            app.ui.zorg.enhance_before = app.ui.zorg.prompt.clone();
            if let Some(r) = exec(app, "zorg.enhance", p) {
                app.ui.zorg.enhance_job = r["job"].as_u64();
            }
        }
        Action::CancelJob(id) => cancel_job(app, id),
        Action::Generate => {
            let p = app.ui.zorg.request(model);
            if exec(app, "zorg.generate", p).is_some() {
                app.ui.status = format!("Direct Studio: generating {}…", app.ui.zorg.kind.id());
                // the request is in the chat now: clear the composer for the next one
                let d = &mut app.ui.zorg;
                d.prompt.clear();
                d.refs.clear();
                d.menu = None;
                d.scroll_end = true;
            }
        }
        Action::Reuse(id) => {
            let (turn, media) = {
                let st = zs::state(&app.session);
                (st.chat.turns.iter().find(|t| t.id == id).cloned(), st.media.clone())
            };
            if let Some(t) = turn {
                let d = &mut app.ui.zorg;
                d.kind = t.kind();
                if !t.model.is_empty() {
                    d.set_model(t.model.clone());
                }
                d.prompt = t.prompt.clone();
                d.frames_mode = t.refs.iter().any(|r| r.role != ReferenceRole::Reference);
                d.refs = t
                    .refs
                    .iter()
                    .map(|r| RefDraft {
                        path: r.path.clone(),
                        url: r.url.clone(),
                        item: None,
                        kind: r.kind,
                        role: r.role,
                        name: r.name.clone(),
                        thumb: chat::ref_local(r, &media),
                    })
                    .collect();
                d.menu = None;
                app.ui.status = "Direct Studio: the prompt is back in the composer".into();
            }
        }
        Action::UseAsRef(id) => {
            let (turn, media, gen_path) = {
                let st = zs::state(&app.session);
                let gen_path = st.generations.iter().find(|g| g.turn == id).and_then(|g| g.paths.first().cloned());
                (st.chat.turns.iter().find(|t| t.id == id).cloned(), st.media.clone(), gen_path)
            };
            if let Some(t) = turn
                && let Some(url) = t.result_url.clone()
            {
                let local = gen_path.or_else(|| media.get(&url).cloned());
                let name = filmcraft_zorg::name_from_prompt(&t.prompt, t.kind());
                let r = RefDraft { url: Some(url), path: local.clone(), kind: Some(t.kind()), name, thumb: local, ..Default::default() };
                app.ui.zorg.add_ref(r, model);
                app.ui.status = "Direct Studio: attached as a reference for the next generation".into();
            }
        }
        Action::ImportTurn(id, then) => {
            if let Some(r) = exec(app, "zorg.importTurn", json!({"turn": id, "then": then})) {
                app.ui.status = if r["job"].is_null() {
                    if then == "place" {
                        "Direct Studio: added to the timeline at the playhead".into()
                    } else {
                        "Direct Studio: playing in the Source monitor".into()
                    }
                } else {
                    "Direct Studio: bringing it into the Direct Studio bin…".into()
                };
            }
        }
        Action::LoadSessions(skip) => {
            app.ui.zorg.sessions_asked = true;
            if let Some(r) = exec(app, "zorg.sessions", json!({"skip": skip})) {
                app.ui.zorg.sessions_job = r["job"].as_u64();
            }
        }
        Action::OpenSession(id) => {
            if let Some(r) = exec(app, "zorg.openSession", json!({"id": id})) {
                let d = &mut app.ui.zorg;
                d.session_job = r["job"].as_u64();
                d.drawer_open = false;
                d.menu = None;
            }
        }
        Action::NewSession => {
            if exec(app, "zorg.newSession", json!({})).is_some() {
                let d = &mut app.ui.zorg;
                d.drawer_open = false;
                d.prompt.clear();
                d.refs.clear();
                app.ui.status = "Direct Studio: new chat".into();
            }
        }
        Action::RenameSession(id, title) => {
            if let Some(r) = exec(app, "zorg.renameSession", json!({"id": id, "title": title})) {
                app.ui.zorg.session_job = r["job"].as_u64();
            }
        }
        Action::Status(m) => app.ui.status = format!("Direct Studio: {m}"),
        Action::DeleteSession(id) => {
            if let Some(r) = exec(app, "zorg.deleteSession", json!({"id": id})) {
                app.ui.zorg.session_job = r["job"].as_u64();
            }
        }
        Action::Place(item) => {
            if exec(app, "zorg.place", json!({"item": item})).is_some() {
                app.ui.status = "Direct Studio: added to the timeline at the playhead".into();
            }
        }
        Action::LoadAssets => {
            let d = &app.ui.zorg;
            let p = json!({"kind": d.asset_kind.map_or("all", MediaKind::id), "search": d.asset_search, "page": d.asset_page});
            app.ui.zorg.assets_asked = true;
            if let Some(r) = exec(app, "zorg.assets", p) {
                app.ui.zorg.assets_job = r["job"].as_u64();
            }
        }
        Action::AddItem(item) => {
            let found = project_media(app).into_iter().find(|p| p.item == item);
            match found {
                Some(p) => {
                    let thumb = (p.kind != MediaKind::Audio).then(|| p.path.clone());
                    let r = RefDraft { path: Some(p.path), item: Some(item), kind: Some(p.kind), name: p.name, thumb, ..Default::default() };
                    app.ui.zorg.add_ref(r, model);
                }
                None => app.ui.status = "Direct Studio: only image, video and audio files (JPEG, PNG, WebP, GIF, MP4, MOV, MP3, WAV…) can be references".into(),
            }
        }
        Action::CaptureFrame => {
            if let Some(r) = exec(app, "zorg.captureFrame", json!({"target": "program"}))
                && let Some(path) = r["path"].as_str()
            {
                let secs = r["time"].as_i64().map_or(0.0, |t| t as f64 / filmcraft_time::TICKS_PER_SECOND as f64);
                let name = format!("Frame at {}:{:05.2}", (secs / 60.0).floor() as i64, secs % 60.0);
                let r = RefDraft { path: Some(path.to_string()), kind: Some(MediaKind::Image), name, thumb: Some(path.to_string()), ..Default::default() };
                app.ui.zorg.add_ref(r, model);
                app.ui.status = "Direct Studio: frame at the playhead attached".into();
            }
        }
        Action::ChooseFiles => {
            let exts = ["jpg", "jpeg", "png", "webp", "gif", "mp4", "mov", "m4v", "avi", "mp3", "wav", "ogg", "m4a", "aac"];
            let model = model.cloned();
            app.pick_ui(crate::native_dialogs::FileDialog::OpenFiles { exts: exts.iter().map(|e| e.to_string()).collect() }, move |app, paths| {
                for path in paths {
                    let Some((_, kind)) = filmcraft_zorg::upload_type(&path) else { continue };
                    let name = std::path::Path::new(&path).file_name().map_or(path.clone(), |n| n.to_string_lossy().into_owned());
                    let thumb = (kind != MediaKind::Audio).then(|| path.clone());
                    let r = RefDraft { path: Some(path), kind: Some(kind), name, thumb, ..Default::default() };
                    app.ui.zorg.add_ref(r, model.as_ref());
                }
            });
        }
        Action::Preview(item) => {
            if exec(app, "source.open", json!({"item": item})).is_some() {
                app.ui.status = "Direct Studio: playing in the Source monitor (Space to play or pause)".into();
            }
        }
        Action::ImportSelected => {
            let ids: Vec<String> = app.ui.zorg.selected.iter().cloned().collect();
            if let Some(r) = exec(app, "zorg.importAssets", json!({"ids": ids})) {
                app.ui.zorg.import_job = r["job"].as_u64();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(app: &mut FilmcraftApp, ctx: &egui::Context) {
        app.auto.begin_frame();
        let mut out = ctx.run_ui(
            egui::RawInput { time: Some(1.0), screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 900.0))), ..Default::default() },
            |ui| show(app, ui, Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 860.0))),
        );
        out.textures_delta.clear();
    }

    fn has_id(app: &FilmcraftApp, id: &str) -> bool {
        app.auto.elements.iter().any(|w| w.id == id)
    }

    fn app(dir: &std::path::Path) -> (FilmcraftApp, egui::Context) {
        let app = FilmcraftApp::new(filmcraft_engine::Session::default());
        zs::use_account_file(&app.session, dir.join("account.json"));
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, &app.tokens);
        (app, ctx)
    }

    #[test]
    fn signed_out_the_panel_asks_to_sign_in_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, ctx) = app(dir.path());
        frame(&mut app, &ctx);
        if !zs::available() {
            assert!(!has_id(&app, "zorg.signIn.submit"));
            return;
        }
        assert!(has_id(&app, "zorg.signIn.email") && has_id(&app, "zorg.signIn.submit"));
        assert!(!app.auto.elements.iter().any(|w| w.id.starts_with("zorg.signIn.server")), "the build picks the server, not the user");
        assert!(!has_id(&app, "zorg.generate") && !has_id(&app, "zorg.tab.assets"));
        assert!(app.session.jobs.is_empty(), "nothing is fetched before sign-in");
    }

    #[test]
    fn the_password_never_reaches_the_inspectable_state() {
        let d = ZorgDraft { password: "hunter2".into(), token: "tok".into(), ..Default::default() };
        let s = serde_json::to_string(&d).unwrap();
        assert!(!s.contains("hunter2") && !s.contains("tok\""));
    }

    #[test]
    fn pictures_are_first_and_last_frame_in_frames_mode_and_references_otherwise() {
        let both = Model {
            id: "s".into(),
            name: "Both".into(),
            frames: vec!["first_frame".into(), "last_frame".into()],
            reference_kinds: vec![MediaKind::Image, MediaKind::Video],
            ..Default::default()
        };
        let frames_only = Model { id: "v".into(), name: "Frames".into(), frames: both.frames.clone(), ..Default::default() };
        let mut d = ZorgDraft { kind: MediaKind::Video, model_video: "s".into(), prompt: "p".into(), ..Default::default() };
        let pic = |n: &str| RefDraft { path: Some(format!("/x/{n}.png")), kind: Some(MediaKind::Image), name: n.into(), ..Default::default() };
        d.add_ref(pic("a"), Some(&both));
        d.add_ref(pic("b"), Some(&both));
        d.add_ref(pic("a"), Some(&both));
        assert_eq!(d.refs.len(), 2, "the same file is attached once");
        assert!(d.refs.iter().all(|r| r.role == ReferenceRole::Reference), "references by default, as on the web");
        d.frames_mode = true;
        d.fit_roles(Some(&both));
        assert_eq!((d.refs[0].role, d.refs[1].role), (ReferenceRole::FirstFrame, ReferenceRole::LastFrame), "in the order attached");
        assert!(d.refs_problem(Some(&both)).is_none());
        assert_eq!(d.request(Some(&both))["references"][1]["role"], "lastFrame");
        d.add_ref(pic("c"), Some(&both));
        assert!(d.refs_problem(Some(&both)).is_some_and(|e| e.contains("switch to References")), "a third picture doesn't fit");
        d.refs.truncate(2);
        d.frames_mode = false;
        d.fit_roles(Some(&frames_only));
        assert!(d.frames_mode && d.refs[0].role == ReferenceRole::FirstFrame, "a frames-only model is always in frames mode");
        d.fit_roles(Some(&Model { id: "r".into(), reference_kinds: vec![MediaKind::Image], ..Default::default() }));
        assert!(!d.frames_mode && d.refs.iter().all(|r| r.role == ReferenceRole::Reference), "and a model without frames never");
        d.kind = MediaKind::Audio;
        assert!(d.request(None).get("references").is_none(), "speech sends none");
    }

    #[test]
    fn requests_send_only_what_the_model_takes() {
        let d = ZorgDraft { kind: MediaKind::Video, model_video: "v".into(), prompt: "p".into(), resolution: "4k".into(), ..Default::default() };
        let m = Model { id: "v".into(), resolutions: vec!["720p".into()], aspect_ratios: vec!["16:9".into()], ..Default::default() };
        let p = d.request(Some(&m));
        assert!(p.get("resolution").is_none(), "a resolution the model lacks is not sent");
        assert!(p.get("generateAudio").is_none(), "a silent model is not asked for sound");
        assert_eq!(p["duration"], 5.0);
        let a = ZorgDraft { kind: MediaKind::Audio, model_audio: "t".into(), prompt: "hi".into(), ..Default::default() }.request(None);
        assert!(a.get("aspectRatio").is_none() && a["speed"] == 1.0);
    }
}
