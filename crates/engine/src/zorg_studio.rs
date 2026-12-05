//! Direct Studio: sign in to a ZorgSocial account, generate images, videos and speech with Zorg's
//! models (with Zorg's skill-aware prompt enhancer), browse the account's asset library, and bring
//! the results into the project, in the `Direct Studio` bin.
//!
//! Every network step is a background job (`jobs.list` shows it; `jobs.cancel` stops it); `wait:
//! true` runs it in the call instead, for the CLI and scripts. Finished downloads wait in
//! [`ZorgState::downloads`] until `zorg.importDownloaded` brings them into the project on the
//! session's thread: the desktop app runs it every frame, and `wait: true` runs it before
//! returning. `zorg.state` reports everything the panel shows.
//!
//! The account (email, session tokens) lives in `<data dir>/zorg/account.json`, readable only by
//! the user. Tokens are never returned by a command. The API is fixed by the build
//! ([`zorg::BASE_URL`]): development builds talk to the local development server, release builds
//! to production.
//!
//! Create is a chat ([`Chat`]): each generation is a [`Turn`], saved as it starts and when it
//! ends to the account's sessions (`/scene-composer/sessions`), the same ones ZorgSocial's web
//! Direct Studio keeps, so a chat started in either place opens in the other. `zorg.sessions`
//! lists them, `zorg.openSession` / `zorg.newSession` switch the chat (not while one of its
//! generations runs), `zorg.renameSession` / `zorg.deleteSession` manage them. Results and
//! references of an opened session are fetched for previews (`zorg.fetchMedia`) and imported
//! when used (`zorg.importTurn`).
//!
//! A generation can carry reference media (`references`): project items, local files or Zorg
//! addresses, as references (`@image1`, `@video1`, `@audio1` in the prompt, numbered per kind in
//! order) or as a video's first or last frame. Local files are uploaded to Zorg first (once per
//! file and session); `zorg.captureFrame` makes a still of the Program or Source monitor to use.
//!
//! The network client is the `zorg` feature (on in the desktop app and CLI, off in the web build);
//! without it every network command says this build cannot connect.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};

use filmcraft_project::{BinEntry, ItemId};
use filmcraft_zorg::sessions::{SessionPage, Turn, TurnRef, TurnStatus};
use filmcraft_zorg::{self as zorg, Account, GenerateRequest, MediaKind, Reference, ReferenceRole};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, str_p, u64_p};
use crate::narration::{finish, new_job, spawn};
use crate::{EngineError, Result, Session};

/// The bin generations and imported assets go to.
pub const BIN_NAME: &str = "Direct Studio";

/// A file downloaded from Zorg, waiting to be imported.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Downloaded {
    pub job: u64,
    pub path: String,
    pub kind: MediaKind,
    /// Where it came from (a result or an asset at Zorg).
    pub url: Option<String>,
    /// What to do with the item once imported: `place` (at the playhead) or `play` (Source).
    pub then: Option<String>,
}

/// The chat Create shows: the open session's turns.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    /// The session at Zorg, once saved (or opened).
    pub session_id: Option<String>,
    pub title: String,
    pub turns: Vec<Turn>,
    /// The last save failed (the chat goes on; the next save tries again).
    pub save_error: Option<String>,
    pub saving: bool,
}

impl Chat {
    /// A generation of this chat is running (the chat cannot be switched meanwhile).
    pub fn running(&self) -> bool {
        self.turns.iter().any(|t| t.job.is_some())
    }

    fn turn_mut(&mut self, id: &str) -> Option<&mut Turn> {
        self.turns.iter_mut().find(|t| t.id == id)
    }
}

/// A prompt being enhanced, as the panel shows it while it streams in.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enhancement {
    /// The text so far (the whole enhanced prompt once `done`).
    pub text: String,
    pub status: String,
    pub done: bool,
    pub error: Option<String>,
}

/// A generation and where it is.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Generation {
    pub job: u64,
    pub kind: MediaKind,
    pub model: String,
    pub prompt: String,
    pub status: String,
    pub done: bool,
    pub error: Option<String>,
    pub credits: Option<f64>,
    pub paths: Vec<String>,
    /// Project items it became, once imported.
    pub items: Vec<u64>,
    /// How many reference files it was sent with.
    pub references: usize,
    /// Its turn in the chat.
    pub turn: String,
}

/// Everything Direct Studio knows, shared between the session and its jobs.
#[derive(Default)]
pub struct ZorgState {
    loaded: bool,
    /// Where the account is kept (default: `<data dir>/zorg/account.json`).
    pub account_path: Option<PathBuf>,
    pub account: Account,
    pub models: HashMap<MediaKind, Vec<zorg::Model>>,
    pub assets: Option<zorg::AssetPage>,
    pub enhancements: HashMap<u64, Enhancement>,
    pub generations: Vec<Generation>,
    pub downloads: Vec<Downloaded>,
    /// The last error a background step hit (sign-in, model list, asset list).
    pub last_error: Option<String>,
    /// Asset id → a local copy for its thumbnail (images only).
    pub thumbs: HashMap<String, String>,
    /// Assets whose thumbnail could not be fetched (not tried again this session).
    pub thumbs_failed: std::collections::HashSet<String>,
    /// A thumbnail job is running.
    pub thumbs_busy: bool,
    /// Local reference files already uploaded this session: `path|size|modified` → address.
    pub uploads: HashMap<String, String>,
    /// The chat of Create (the open session).
    pub chat: Chat,
    /// The account's sessions (most recent first), once listed.
    pub sessions: Option<SessionPage>,
    /// Zorg addresses fetched for previews: address → local copy.
    pub media: HashMap<String, String>,
    pub media_failed: std::collections::HashSet<String>,
    pub media_busy: bool,
    /// Results imported into the project: address → item.
    pub imported: HashMap<String, u64>,
    /// Held while a session is saved, so two saves of a new chat make one session.
    pub save_gate: Arc<Mutex<()>>,
    /// Drama Studio: the dramas, the open one and its live log ([`crate::drama_studio`]).
    pub drama: crate::drama_studio::DramaState,
    pub retouch: crate::retouch_studio::RetouchState,
    /// The app's own updates (Help ▸ Check for Updates, and the check at start).
    pub update: crate::app_update::UpdateState,
}

/// Where a reference comes from.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RefSource {
    /// An http(s) address Zorg can fetch (an asset of the library).
    Url(String),
    /// A local file, uploaded before the generation.
    Path(String),
}

/// A reference of a `zorg.generate` / `zorg.enhance` call, before uploading.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefSpec {
    pub source: RefSource,
    pub kind: MediaKind,
    pub role: ReferenceRole,
    /// What the chat calls it.
    pub name: String,
}

pub type Shared = Arc<Mutex<ZorgState>>;

pub(crate) fn lock(s: &Shared) -> std::sync::MutexGuard<'_, ZorgState> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ZorgState {
    fn path(&self) -> Option<PathBuf> {
        self.account_path.clone().or_else(|| crate::autosave::default_data_dir().map(|d| d.join("zorg").join("account.json")))
    }

    fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.loaded = true;
            if let Some(p) = self.path() {
                self.account = Account::load(&p);
            }
        }
    }

    fn save(&self) -> std::result::Result<(), String> {
        match self.path() {
            Some(p) => self.account.save(&p).map_err(|e| format!("could not save the Zorg account: {e}")),
            None => Ok(()),
        }
    }

    fn generation_mut(&mut self, job: u64) -> Option<&mut Generation> {
        self.generations.iter_mut().find(|g| g.job == job)
    }
}

/// The shared state, with the saved account loaded.
pub fn state(s: &Session) -> std::sync::MutexGuard<'_, ZorgState> {
    let mut st = lock(&s.zorg);
    st.ensure_loaded();
    st
}

/// Keep the account in `path` instead of the data folder (tests, tools). Nothing is read from the
/// default file.
pub fn use_account_file(s: &Session, path: PathBuf) {
    let mut st = lock(&s.zorg);
    st.account_path = Some(path);
    st.loaded = false;
    st.account = Account::default();
}

/// Whether this build can reach Zorg.
pub fn available() -> bool {
    cfg!(feature = "zorg")
}

fn kind_p(cmd: &str, p: &Value) -> Result<MediaKind> {
    let k = str_p(p, "kind").ok_or_else(|| bad(cmd, "need `kind`: image, video or audio"))?;
    MediaKind::parse(k).ok_or_else(|| bad(cmd, format!("unknown kind `{k}` (image, video or audio)")))
}

pub(crate) fn wait_p(p: &Value) -> bool {
    bool_p(p, "wait").unwrap_or(false)
}

/// The `references` of a call: `[{"path"|"url"|"item", "kind"?, "role"?}]`. Kinds come from the
/// file type when not given; project items must be media files.
fn references_p(s: &Session, cmd: &str, p: &Value) -> Result<Vec<RefSpec>> {
    let Some(list) = p.get("references") else { return Ok(Vec::new()) };
    let list = list.as_array().ok_or_else(|| bad(cmd, "`references` must be a list"))?;
    list.iter()
        .enumerate()
        .map(|(i, r)| {
            let n = i + 1;
            let role = match r["role"].as_str() {
                Some(x) => ReferenceRole::parse(x).ok_or_else(|| bad(cmd, format!("reference {n}: unknown role `{x}` (reference, firstFrame, lastFrame)")))?,
                None => ReferenceRole::Reference,
            };
            let given = match r["kind"].as_str() {
                Some(k) => Some(MediaKind::parse(k).ok_or_else(|| bad(cmd, format!("reference {n}: unknown kind `{k}`")))?),
                None => None,
            };
            let (source, guess) = if let Some(u) = r["url"].as_str() {
                if !zorg::is_http_url(u) {
                    return Err(bad(cmd, format!("reference {n}: `url` must be an http(s) address")));
                }
                (RefSource::Url(u.to_string()), zorg::upload_type(u.split(['?', '#']).next().unwrap_or(u)).map(|t| t.1))
            } else {
                let path = if let Some(item) = r["item"].as_u64() {
                    let it = s.project.items.get(&ItemId(item)).ok_or_else(|| bad(cmd, format!("reference {n}: no item {item}")))?;
                    match it.as_media().map(|m| &m.media) {
                        Some(filmcraft_project::MediaRef::File { path }) => path.clone(),
                        _ => return Err(bad(cmd, format!("reference {n}: `{}` is not a media file", it.name))),
                    }
                } else {
                    str_p(r, "path").ok_or_else(|| bad(cmd, format!("reference {n}: need `path`, `url` or `item`")))?.to_string()
                };
                if !Path::new(&path).is_file() {
                    return Err(bad(cmd, format!("reference {n}: {path} is not a file")));
                }
                let t = zorg::upload_type(&path).ok_or_else(|| {
                    bad(cmd, format!("reference {n}: Zorg takes JPEG, PNG, GIF, WebP, MP4, MOV, AVI, MP3, WAV, OGG, M4A or AAC files, not {path}"))
                })?;
                (RefSource::Path(path), Some(t.1))
            };
            let kind = given.or(guess).ok_or_else(|| bad(cmd, format!("reference {n}: say its `kind` (image, video or audio)")))?;
            let name = match str_p(r, "name").map(str::trim).filter(|n| !n.is_empty()) {
                Some(n) => n.to_string(),
                None => match &source {
                    RefSource::Path(p) => Path::new(p).file_name().map_or(p.clone(), |n| n.to_string_lossy().into_owned()),
                    RefSource::Url(u) => zorg::file_name_for(None, u, None, kind),
                },
            };
            Ok(RefSpec { source, kind, role, name })
        })
        .collect()
}

/// What a generation or enhancement asks for: the kind, the request and its references.
struct Ask {
    kind: MediaKind,
    req: GenerateRequest,
    refs: Vec<RefSpec>,
    /// The chat turn of a generation (empty for an enhancement).
    turn: String,
}

/// The references with a stand-in address, for checking them against a model before uploading.
fn placeholder_refs(refs: &[RefSpec]) -> Vec<Reference> {
    refs.iter().map(|r| Reference { url: "https://zorg.invalid/ref".into(), kind: r.kind, role: r.role }).collect()
}

/// Check `refs` against the model when its catalogue is loaded (the service checks again).
fn check_refs(s: &Session, cmd: &str, kind: MediaKind, req: &GenerateRequest, refs: &[RefSpec]) -> Result<()> {
    if refs.is_empty() {
        return Ok(());
    }
    if kind == MediaKind::Audio {
        return Err(bad(cmd, "speech takes no reference media"));
    }
    let st = state(s);
    if let Some(m) = st.models.get(&kind).and_then(|l| l.iter().find(|m| m.id == req.model)) {
        let probe = GenerateRequest { references: placeholder_refs(refs), ..Default::default() };
        probe.check_references(kind, m).map_err(|e| bad(cmd, e))?;
    }
    Ok(())
}

fn request_p(p: &Value) -> GenerateRequest {
    let s = |k: &str| str_p(p, k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    GenerateRequest {
        model: s("model").unwrap_or_default(),
        prompt: str_p(p, "prompt").unwrap_or_default().to_string(),
        aspect_ratio: s("aspectRatio"),
        resolution: s("resolution"),
        duration: f64_p(p, "duration"),
        generate_audio: bool_p(p, "generateAudio"),
        voice: s("voice"),
        speed: f64_p(p, "speed"),
        references: Vec::new(),
    }
}

pub(crate) fn signed_in(s: &Session, cmd: &str) -> Result<Account> {
    if !available() {
        return Err(bad(cmd, "this build cannot connect to Zorg (built without the `zorg` feature)"));
    }
    let st = state(s);
    if !st.account.signed_in() {
        return Err(bad(cmd, "sign in to Zorg first (zorg.signIn)"));
    }
    Ok(st.account.clone())
}

/// The folder downloads go to: `Direct Studio` where voice-over recordings would go.
fn download_dir(s: &Session, p: &Value) -> Result<PathBuf> {
    let base = PathBuf::from(crate::voiceover::media_dir(s, p, BIN_NAME)?);
    Ok(if base.file_name().is_some_and(|n| n == BIN_NAME) { base } else { base.join(BIN_NAME) })
}

/// `dir/name`, or `dir/<stem> 2.<ext>`… when that file exists.
#[cfg(feature = "zorg")]
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    (2..10_000).map(|n| dir.join(if ext.is_empty() { format!("{stem} {n}") } else { format!("{stem} {n}.{ext}") })).find(|p| !p.exists()).unwrap_or(first)
}

// ---------------------------------------------------------------------------------------------
// Network steps (feature `zorg`). Each runs on a job thread with a client made from the account;
// renewed or dropped sessions are written back and saved.

/// The network client of this build.
#[cfg(feature = "zorg")]
pub(crate) type Net = zorg::client::Client;
#[cfg(not(feature = "zorg"))]
pub(crate) type Net = NoClient;

#[cfg(feature = "zorg")]
pub(crate) fn with_client<T>(shared: &Shared, account: Account, f: impl FnOnce(&mut zorg::client::Client) -> zorg::Result<T>) -> zorg::Result<T> {
    let mut c = zorg::client::Client::new(account.clone());
    let r = f(&mut c);
    if c.account != account {
        let mut st = lock(shared);
        // keep the address and email the user may have changed meanwhile only if still the same account
        if st.account.email == account.email || st.account.email.is_empty() {
            st.account = c.account;
            let _ = st.save();
        }
    }
    r
}

#[cfg(not(feature = "zorg"))]
pub(crate) fn with_client<T>(_: &Shared, _: Account, _: impl FnOnce(&mut NoClient) -> zorg::Result<T>) -> zorg::Result<T> {
    Err(zorg::ZorgError::Unavailable)
}

/// Stand-in so the job code compiles without the network client; never constructed.
#[cfg(not(feature = "zorg"))]
pub struct NoClient {
    account: Account,
}

#[cfg(not(feature = "zorg"))]
impl NoClient {
    fn sign_in(&mut self, _: &str, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    fn models(&mut self, _: MediaKind) -> zorg::Result<Vec<zorg::Model>> {
        Err(zorg::ZorgError::Unavailable)
    }
    fn library(&mut self, _: Option<MediaKind>, _: &str, _: u32) -> zorg::Result<zorg::AssetPage> {
        Err(zorg::ZorgError::Unavailable)
    }
    fn sessions(&mut self, _: u64, _: u64) -> zorg::Result<SessionPage> {
        Err(zorg::ZorgError::Unavailable)
    }
    fn session(&mut self, _: &str) -> zorg::Result<(String, Vec<zorg::sessions::Message>)> {
        Err(zorg::ZorgError::Unavailable)
    }
    fn rename_session(&mut self, _: &str, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    fn delete_session(&mut self, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
}

pub(crate) fn err_text(e: &zorg::ZorgError) -> String {
    e.to_string()
}

/// The addresses of `refs` (only those `keep` accepts), uploading local files that this session
/// has not uploaded yet. `status` hears progress.
#[cfg(feature = "zorg")]
fn resolve_refs(
    shared: &Shared,
    c: &mut zorg::client::Client,
    refs: &[RefSpec],
    keep: impl Fn(&RefSpec) -> bool,
    cancel: &std::sync::atomic::AtomicBool,
    status: &dyn Fn(&str),
) -> zorg::Result<Vec<Reference>> {
    let todo: Vec<&RefSpec> = refs.iter().filter(|r| keep(r)).collect();
    let uploads = todo.iter().filter(|r| matches!(r.source, RefSource::Path(_))).count();
    let mut done = 0;
    let mut out = Vec::new();
    for r in todo {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(zorg::ZorgError::Cancelled);
        }
        let url = match &r.source {
            RefSource::Url(u) => u.clone(),
            RefSource::Path(p) => {
                done += 1;
                let key = std::fs::metadata(p).map(|m| format!("{p}|{}|{:?}", m.len(), m.modified().ok())).unwrap_or_else(|_| p.clone());
                let cached = lock(shared).uploads.get(&key).cloned();
                match cached {
                    Some(u) => u,
                    None => {
                        let name = Path::new(p).file_name().map_or(p.clone(), |n| n.to_string_lossy().into_owned());
                        status(&if uploads > 1 {
                            format!("Uploading reference {done} of {uploads}: {name}…")
                        } else {
                            format!("Uploading reference {name}…")
                        });
                        let u = c.upload(Path::new(p))?;
                        lock(shared).uploads.insert(key, u.clone());
                        u
                    }
                }
            }
        };
        out.push(Reference { url, kind: r.kind, role: r.role });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Commands

fn account(s: &mut Session, _: &Value) -> Result<Value> {
    let st = state(s);
    Ok(
        json!({"account": st.account.public(), "available": available(), "bin": BIN_NAME, "baseUrl": zorg::BASE_URL, "environment": zorg::Environment::current().label()}),
    )
}

fn sign_in(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.signIn";
    if !available() {
        return Err(bad(cmd, "this build cannot connect to Zorg (built without the `zorg` feature)"));
    }
    // An access token (accounts that sign in with Google or two-step sign-in): no password needed.
    if let Some(token) = str_p(p, "token").map(str::trim).filter(|t| !t.is_empty()) {
        let mut st = state(s);
        st.account.base_url = zorg::BASE_URL.to_string();
        st.account.token = token.to_string();
        st.account.refresh_token = str_p(p, "refreshToken").unwrap_or_default().trim().to_string();
        if let Some(e) = str_p(p, "email") {
            st.account.email = e.trim().to_lowercase();
        }
        st.models.clear();
        st.assets = None;
        st.save().map_err(EngineError::Other)?;
        return Ok(json!({"job": null, "account": st.account.public()}));
    }
    let email = str_p(p, "email").map(str::trim).filter(|e| e.contains('@')).ok_or_else(|| bad(cmd, "need `email` and `password` (or `token`)"))?.to_string();
    let password = str_p(p, "password").filter(|pw| !pw.is_empty()).ok_or_else(|| bad(cmd, "need `password`"))?.to_string();
    let account = {
        let mut st = state(s);
        st.last_error = None;
        Account { base_url: zorg::BASE_URL.to_string(), email: email.clone(), ..Default::default() }
    };
    let job = new_job(s, format!("Signing in to Zorg as {email}"));
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let wait = wait_p(p);
    let id = spawn(s, job, wait, "zorg-sign-in", move || {
        let t0 = web_time::Instant::now();
        let r = with_client(&shared, account, |c| {
            c.sign_in(&email, &password)?;
            Ok(c.account.clone())
        });
        let out = {
            let mut st = lock(&shared);
            match r {
                Ok(a) => {
                    st.account = a;
                    st.models.clear();
                    st.assets = None;
                    st.save().map(|()| format!("Signed in as {email}"))
                }
                Err(e) => {
                    st.last_error = Some(err_text(&e));
                    Err(err_text(&e))
                }
            }
        };
        finish(&prog, &res, out, t0);
    })?;
    if wait {
        let st = state(s);
        if let Some(e) = st.last_error.clone().filter(|_| !st.account.signed_in()) {
            return Err(EngineError::Other(format!("{cmd}: {e}")));
        }
        return Ok(json!({"job": id, "account": st.account.public()}));
    }
    Ok(json!({"job": id}))
}

fn sign_out(s: &mut Session, _: &Value) -> Result<Value> {
    let mut st = state(s);
    st.account.sign_out();
    st.models.clear();
    st.assets = None;
    st.chat = Chat::default();
    st.sessions = None;
    st.save().map_err(EngineError::Other)?;
    Ok(json!({"account": st.account.public()}))
}

fn models(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.models";
    let kind = kind_p(cmd, p)?;
    let refresh = bool_p(p, "refresh").unwrap_or(false);
    let cached = state(s).models.get(&kind).cloned();
    if !refresh && let Some(m) = cached {
        return Ok(json!({"job": null, "kind": kind, "models": m}));
    }
    let account = signed_in(s, cmd)?;
    let job = new_job(s, format!("Loading Zorg {} models", kind.id()));
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let wait = wait_p(p);
    let id = spawn(s, job, wait, "zorg-models", move || {
        let t0 = web_time::Instant::now();
        let r = with_client(&shared, account, |c| c.models(kind));
        let out = {
            let mut st = lock(&shared);
            match r {
                Ok(m) => {
                    let n = m.len();
                    st.models.insert(kind, m);
                    Ok(format!("{n} {} models", kind.id()))
                }
                Err(e) => {
                    st.last_error = Some(err_text(&e));
                    Err(err_text(&e))
                }
            }
        };
        finish(&prog, &res, out, t0);
    })?;
    if wait {
        let st = state(s);
        return match st.models.get(&kind) {
            Some(m) => Ok(json!({"job": id, "kind": kind, "models": m})),
            None => Err(EngineError::Other(format!("{cmd}: {}", st.last_error.clone().unwrap_or_else(|| "could not load the models".into())))),
        };
    }
    Ok(json!({"job": id}))
}

fn enhance(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.enhance";
    let kind = kind_p(cmd, p)?;
    let req = request_p(p);
    if req.prompt.trim().is_empty() {
        return Err(bad(cmd, "write a prompt first"));
    }
    let refs = references_p(s, cmd, p)?;
    let account = signed_in(s, cmd)?;
    let job = new_job(s, "Enhancing the prompt".into());
    let id = job.id;
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    state(s).enhancements.insert(id, Enhancement { status: "Starting…".into(), ..Default::default() });
    let wait = wait_p(p);
    let session_id = format!("enhance-studio-{id}-{}", web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0));
    spawn(s, job, wait, "zorg-enhance", move || {
        let t0 = web_time::Instant::now();
        let r = run_enhance(&shared, account, &Ask { kind, req, refs, turn: String::new() }, &session_id, &prog, id);
        let out = {
            let mut st = lock(&shared);
            let e = st.enhancements.entry(id).or_default();
            e.done = true;
            match r {
                Ok(text) => {
                    e.text = text;
                    e.status = "Enhanced".into();
                    Ok("Prompt enhanced".to_string())
                }
                Err(err) => {
                    e.error = Some(err.clone());
                    e.status = err.clone();
                    Err(err)
                }
            }
        };
        finish(&prog, &res, out, t0);
    })?;
    if wait {
        let st = state(s);
        let e = st.enhancements.get(&id).cloned().unwrap_or_default();
        return match e.error {
            Some(err) => Err(EngineError::Other(format!("{cmd}: {err}"))),
            None => Ok(json!({"job": id, "prompt": e.text})),
        };
    }
    Ok(json!({"job": id}))
}

#[cfg(feature = "zorg")]
fn run_enhance(
    shared: &Shared,
    account: Account,
    ask: &Ask,
    session_id: &str,
    prog: &filmcraft_export::Progress,
    id: u64,
) -> std::result::Result<String, String> {
    let Ask { kind, req, refs, .. } = ask;
    let kind = *kind;
    with_client(shared, account, |c| {
        let status = |m: &str| {
            if let Some(e) = lock(shared).enhancements.get_mut(&id) {
                e.status = m.to_string();
            }
        };
        // the enhancer looks at the reference images
        let mut req = req.clone();
        req.references = resolve_refs(shared, c, refs, |r| r.kind == MediaKind::Image, &prog.cancel, &status)?;
        c.enhance(kind, &req, session_id, &prog.cancel, &mut |ev| {
            let mut st = lock(shared);
            let e = st.enhancements.entry(id).or_default();
            match ev {
                zorg::sse::Event::Token(t) => {
                    e.text.push_str(t);
                    e.status = "Writing…".into();
                }
                zorg::sse::Event::Status(m) => e.status = m.clone(),
                _ => {}
            }
        })
    })
    .map_err(|e| err_text(&e))
}

#[cfg(not(feature = "zorg"))]
fn run_enhance(_: &Shared, _: Account, ask: &Ask, _: &str, _: &filmcraft_export::Progress, _: u64) -> std::result::Result<String, String> {
    Err(format!("{} ({} {}, {} references)", err_text(&zorg::ZorgError::Unavailable), ask.kind.id(), ask.req.model, ask.refs.len()))
}

fn now_ms() -> i64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

fn generate(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.generate";
    let kind = kind_p(cmd, p)?;
    let req = request_p(p);
    req.validate().map_err(|e| bad(cmd, e))?;
    let refs = references_p(s, cmd, p)?;
    check_refs(s, cmd, kind, &req, &refs)?;
    let account = signed_in(s, cmd)?;
    let dir = download_dir(s, p)?;
    let short: String = req.prompt.chars().take(40).collect();
    let job = new_job(s, format!("Generating {} with Zorg: {short}", kind.id()));
    let id = job.id;
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let turn_id = format!("t{}-{id}", now_ms());
    {
        let mut st = state(s);
        st.generations.insert(
            0,
            Generation {
                job: id,
                kind,
                model: req.model.clone(),
                prompt: req.prompt.clone(),
                status: "Submitting…".into(),
                done: false,
                error: None,
                credits: None,
                paths: Vec::new(),
                items: Vec::new(),
                references: refs.len(),
                turn: turn_id.clone(),
            },
        );
        let turn_refs = refs
            .iter()
            .map(|r| {
                let (url, path) = match &r.source {
                    RefSource::Url(u) => (Some(u.clone()), None),
                    RefSource::Path(p) => (None, Some(p.clone())),
                };
                TurnRef { kind: Some(r.kind), role: r.role, url, path, name: r.name.clone() }
            })
            .collect();
        st.chat.turns.push(Turn {
            id: turn_id.clone(),
            kind: Some(kind),
            model: req.model.clone(),
            prompt: req.prompt.clone(),
            settings: str_p(p, "settings").unwrap_or_default().to_string(),
            aspect: req.aspect_ratio.clone().filter(|_| kind != MediaKind::Audio),
            refs: turn_refs,
            created: zorg::sessions::iso_from_millis(now_ms()),
            status: TurnStatus::Pending,
            job: Some(id),
            ..Default::default()
        });
    }
    let wait = wait_p(p);
    spawn(s, job, wait, "zorg-generate", move || {
        let t0 = web_time::Instant::now();
        let r = run_generate(&shared, account.clone(), &Ask { kind, req, refs, turn: turn_id.clone() }, &dir, &prog, id);
        let out = {
            let mut st = lock(&shared);
            let r = match r {
                Ok((files, credits)) => {
                    for (path, url) in &files {
                        st.downloads.push(Downloaded { job: id, path: path.clone(), kind, url: Some(url.clone()), then: None });
                        st.media.insert(url.clone(), path.clone());
                    }
                    let paths: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
                    if let Some(g) = st.generation_mut(id) {
                        g.paths = paths.clone();
                        g.credits = credits;
                        g.status = "Downloaded".into();
                    }
                    if let Some(t) = st.chat.turn_mut(&turn_id) {
                        t.status = TurnStatus::Done;
                        t.result_url = files.first().map(|f| f.1.clone());
                        t.credits = credits;
                    }
                    Ok(paths)
                }
                Err(e) => {
                    if let Some(g) = st.generation_mut(id) {
                        g.error = Some(e.clone());
                        g.status = e.clone();
                    }
                    if let Some(t) = st.chat.turn_mut(&turn_id) {
                        t.status = TurnStatus::Failed;
                        t.error = Some(e.clone());
                    }
                    Err(e)
                }
            };
            if let Some(g) = st.generation_mut(id) {
                g.done = true;
            }
            if let Some(t) = st.chat.turn_mut(&turn_id) {
                t.job = None;
            }
            r
        };
        // the session keeps the result (or what went wrong)
        save_chat(&shared, account);
        finish(&prog, &res, out.map(|p| format!("Downloaded {}", p.len())), t0);
    })?;
    if wait {
        let items = import_downloaded(s, &Value::Null)?;
        let st = state(s);
        let g = st.generations.iter().find(|g| g.job == id).cloned();
        return match g {
            Some(g) if g.error.is_some() => Err(EngineError::Other(format!("{cmd}: {}", g.error.unwrap_or_default()))),
            Some(g) => Ok(json!({"job": id, "paths": g.paths, "credits": g.credits, "items": items["items"], "session": st.chat.session_id})),
            None => Err(bad(cmd, "the generation disappeared")),
        };
    }
    Ok(json!({"job": id}))
}

/// Save the chat to its session at Zorg (making the session on the first save). Saves run one
/// at a time; a failure is noted on the chat and the next save tries again.
#[cfg(feature = "zorg")]
fn save_chat(shared: &Shared, account: Account) {
    let gate = lock(shared).save_gate.clone();
    let _held = gate.lock().unwrap_or_else(PoisonError::into_inner);
    let (sid, messages, turns) = {
        let mut st = lock(shared);
        if st.chat.turns.is_empty() {
            return;
        }
        st.chat.saving = true;
        (st.chat.session_id.clone(), zorg::sessions::turns_to_messages(&st.chat.turns), st.chat.turns.iter().map(|t| t.id.clone()).collect::<Vec<_>>())
    };
    let r = with_client(shared, account, |c| c.save_session(sid.as_deref(), &messages));
    let mut st = lock(shared);
    st.chat.saving = false;
    // the chat may have been switched meanwhile: only the same chat takes the id
    let same = st.chat.session_id == sid && st.chat.turns.first().map(|t| &t.id) == turns.first();
    match r {
        Ok((id, title)) if same => {
            st.chat.session_id = Some(id.clone());
            st.chat.title = title.clone();
            st.chat.save_error = None;
            // keep the session list in step without asking the server again
            let entry = zorg::sessions::SessionSummary {
                id: id.clone(),
                title,
                generation_count: st.chat.turns.iter().filter(|t| t.result_url.is_some()).count() as u64,
                updated_at: zorg::sessions::iso_from_millis(now_ms()),
                preview: st.chat.turns.iter().rev().find_map(|t| t.result_url.clone().map(|u| (t.kind(), u))),
            };
            if let Some(list) = st.sessions.as_mut() {
                list.items.retain(|x| x.id != id);
                if sid.is_none() {
                    list.total += 1;
                }
                list.items.insert(0, entry);
            }
        }
        Ok(_) => {}
        Err(e) if same => st.chat.save_error = Some(err_text(&e)),
        Err(_) => {}
    }
}

#[cfg(not(feature = "zorg"))]
fn save_chat(_: &Shared, _: Account) {}

#[cfg(feature = "zorg")]
fn run_generate(
    shared: &Shared,
    account: Account,
    ask: &Ask,
    dir: &Path,
    prog: &filmcraft_export::Progress,
    id: u64,
) -> std::result::Result<(Vec<(String, String)>, Option<f64>), String> {
    use std::sync::atomic::Ordering;
    let Ask { kind, req, refs, turn } = ask;
    let kind = *kind;
    let set_status = |s: &str| {
        *prog.status.lock().unwrap_or_else(PoisonError::into_inner) = s.to_string();
        if let Some(g) = lock(shared).generation_mut(id) {
            g.status = s.to_string();
        }
    };
    let every = std::time::Duration::from_secs(if kind == MediaKind::Video { 5 } else { 3 });
    let mut submitted = false;
    let r = with_client(shared, account.clone(), |c| {
        let mut req = req.clone();
        req.references = resolve_refs(shared, c, refs, |_| true, &prog.cancel, &set_status)?;
        let remote = c.generate(kind, &req)?;
        {
            // the turn now knows where its references and its job are
            let mut st = lock(shared);
            if let Some(t) = st.chat.turn_mut(turn) {
                for (tr, r) in t.refs.iter_mut().zip(&req.references) {
                    tr.url = Some(r.url.clone());
                }
                t.remote_job = Some(remote.clone());
            }
        }
        submitted = true;
        set_status("Queued at Zorg…");
        Ok(remote)
    });
    let remote = r.map_err(|e| err_text(&e))?;
    if submitted {
        save_chat(shared, account.clone());
    }
    let (files, credits) =
        with_client(shared, account, |c| match c.wait(kind, &remote, every, &prog.cancel, &mut |st| set_status(&format!("Zorg: {st}…")))? {
            zorg::JobState::Done { files, credits } => Ok((files, credits)),
            zorg::JobState::Failed(e) => Err(zorg::ZorgError::Protocol(e)),
            zorg::JobState::Running(_) => Err(zorg::ZorgError::Protocol("the generation stopped early".into())),
        })
        .map_err(|e| err_text(&e))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let client = zorg::client::Client::new(Account::default());
    let mut out = Vec::new();
    let stem = zorg::name_from_prompt(&req.prompt, kind);
    for (i, f) in files.iter().enumerate() {
        set_status(&format!("Downloading {} of {}…", i + 1, files.len()));
        let base = if files.len() > 1 { format!("{stem} {}", i + 1) } else { stem.clone() };
        // the readable name from the prompt, the extension from the file itself
        let from_file = zorg::file_name_for(f.name.as_deref(), &f.url, f.content_type.as_deref(), kind);
        let ext = from_file.rsplit_once('.').map_or(kind.default_extension(), |(_, e)| e);
        let name = zorg::file_name_for(Some(&format!("{}.{ext}", base.replace('.', " "))), "", None, kind);
        let dest = unique_path(dir, &name);
        client
            .download(&f.url, &dest, &mut |done, total| {
                prog.done.store(done, Ordering::Relaxed);
                prog.total.store(total.unwrap_or(0), Ordering::Relaxed);
                !prog.cancel.load(Ordering::Relaxed)
            })
            .map_err(|e| err_text(&e))?;
        out.push((dest.to_string_lossy().into_owned(), f.url.clone()));
    }
    Ok((out, credits))
}

#[cfg(not(feature = "zorg"))]
fn run_generate(
    _: &Shared,
    _: Account,
    ask: &Ask,
    _: &Path,
    _: &filmcraft_export::Progress,
    _: u64,
) -> std::result::Result<(Vec<(String, String)>, Option<f64>), String> {
    Err(format!("{} ({} {}, {} references, turn {})", err_text(&zorg::ZorgError::Unavailable), ask.kind.id(), ask.req.model, ask.refs.len(), ask.turn))
}

fn assets(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.assets";
    let kind = match str_p(p, "kind").filter(|k| !k.is_empty() && *k != "all") {
        Some(k) => Some(MediaKind::parse(k).ok_or_else(|| bad(cmd, format!("unknown kind `{k}`")))?),
        None => None,
    };
    let search = str_p(p, "search").unwrap_or_default().to_string();
    let page = u64_p(p, "page").unwrap_or(1).clamp(1, 10_000) as u32;
    let account = signed_in(s, cmd)?;
    let job = new_job(s, "Loading the Zorg asset library".into());
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let wait = wait_p(p);
    let id = spawn(s, job, wait, "zorg-assets", move || {
        let t0 = web_time::Instant::now();
        // generations and uploads together, newest first (generated files are not in the asset library)
        let r = with_client(&shared, account, |c| c.library(kind, &search, page));
        let out = {
            let mut st = lock(&shared);
            match r {
                Ok(pg) => {
                    let n = pg.items.len();
                    st.assets = Some(pg);
                    Ok(format!("{n} assets"))
                }
                Err(e) => {
                    st.last_error = Some(err_text(&e));
                    Err(err_text(&e))
                }
            }
        };
        finish(&prog, &res, out, t0);
    })?;
    if wait {
        let st = state(s);
        return match &st.assets {
            Some(a) => Ok(json!({"job": id, "assets": a})),
            None => Err(EngineError::Other(format!("{cmd}: {}", st.last_error.clone().unwrap_or_else(|| "could not load the assets".into())))),
        };
    }
    Ok(json!({"job": id}))
}

/// The assets an import names: `ids` of the listed page, or explicit `assets: [{url, name?, kind?}]`.
fn assets_to_import(s: &Session, cmd: &str, p: &Value) -> Result<Vec<zorg::Asset>> {
    if let Some(list) = p.get("assets").and_then(Value::as_array) {
        return list
            .iter()
            .map(|a| {
                let url = a["url"].as_str().filter(|u| zorg::is_http_url(u)).ok_or_else(|| bad(cmd, "each asset needs an http(s) `url`"))?;
                let kind = a["kind"].as_str().and_then(MediaKind::parse).or_else(|| a["mime"].as_str().and_then(MediaKind::from_type));
                Ok(zorg::Asset {
                    id: url.to_string(),
                    name: a["name"].as_str().unwrap_or(url).to_string(),
                    kind,
                    url: url.to_string(),
                    mime: None,
                    size: None,
                    created: None,
                    thumb: None,
                })
            })
            .collect();
    }
    let ids: Vec<&str> = p.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(bad(cmd, "need `ids` (from zorg.assets) or `assets`"));
    }
    let st = state(s);
    let page = st.assets.as_ref().ok_or_else(|| bad(cmd, "list the assets first (zorg.assets)"))?;
    ids.iter().map(|id| page.items.iter().find(|a| a.id == *id).cloned().ok_or_else(|| bad(cmd, format!("no asset `{id}` on the listed page")))).collect()
}

pub(crate) fn import_assets(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.importAssets";
    let list = assets_to_import(s, cmd, p)?;
    if let Some(a) = list.iter().find(|a| a.kind.is_none()) {
        return Err(bad(cmd, format!("`{}` is not an image, video or audio file", a.name)));
    }
    signed_in(s, cmd)?;
    let dir = download_dir(s, p)?;
    let then = str_p(p, "then").filter(|t| *t == "place" || *t == "play").map(str::to_string);
    let job = new_job(s, format!("Importing {} Zorg asset{}", list.len(), if list.len() == 1 { "" } else { "s" }));
    let id = job.id;
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let wait = wait_p(p);
    spawn(s, job, wait, "zorg-import", move || {
        let t0 = web_time::Instant::now();
        let r = run_import(&list, &dir, &prog);
        let out = {
            let mut st = lock(&shared);
            match r {
                Ok(done) => {
                    let n = done.len();
                    for (path, kind, url) in done {
                        st.media.entry(url.clone()).or_insert_with(|| path.clone());
                        st.downloads.push(Downloaded { job: id, path, kind, url: Some(url), then: then.clone() });
                    }
                    Ok(format!("Downloaded {n}"))
                }
                Err(e) => {
                    st.last_error = Some(e.clone());
                    Err(e)
                }
            }
        };
        finish(&prog, &res, out, t0);
    })?;
    if wait {
        let items = import_downloaded(s, &Value::Null)?;
        if let Some(e) = state(s).last_error.clone().filter(|_| items["items"].as_array().is_none_or(Vec::is_empty)) {
            return Err(EngineError::Other(format!("{cmd}: {e}")));
        }
        return Ok(json!({"job": id, "items": items["items"]}));
    }
    Ok(json!({"job": id}))
}

#[cfg(feature = "zorg")]
fn run_import(list: &[zorg::Asset], dir: &Path, prog: &filmcraft_export::Progress) -> std::result::Result<Vec<(String, MediaKind, String)>, String> {
    use std::sync::atomic::Ordering;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let client = zorg::client::Client::new(Account::default());
    let mut out = Vec::new();
    for (i, a) in list.iter().enumerate() {
        let Some(kind) = a.kind else { continue };
        *prog.status.lock().unwrap_or_else(PoisonError::into_inner) = format!("Downloading {} ({} of {})", a.name, i + 1, list.len());
        let dest = unique_path(dir, &zorg::file_name_for(Some(&a.name), &a.url, a.mime.as_deref(), kind));
        client
            .download(&a.url, &dest, &mut |done, total| {
                prog.done.store(done, Ordering::Relaxed);
                prog.total.store(total.unwrap_or(0), Ordering::Relaxed);
                !prog.cancel.load(Ordering::Relaxed)
            })
            .map_err(|e| format!("{}: {e}", a.name))?;
        out.push((dest.to_string_lossy().into_owned(), kind, a.url.clone()));
    }
    Ok(out)
}

#[cfg(not(feature = "zorg"))]
fn run_import(_: &[zorg::Asset], _: &Path, _: &filmcraft_export::Progress) -> std::result::Result<Vec<(String, MediaKind, String)>, String> {
    Err(err_text(&zorg::ZorgError::Unavailable))
}

/// The top-level `Direct Studio` bin, made when missing.
fn studio_bin(s: &mut Session) -> Result<u64> {
    let found = s.project.root.children.iter().find_map(|c| match c {
        BinEntry::Bin(b) if b.name == BIN_NAME => Some(b.id.0),
        _ => None,
    });
    match found {
        Some(b) => Ok(b),
        None => s.execute("file.newBin", json!({"name": BIN_NAME}))?["bin"]
            .as_u64()
            .ok_or_else(|| EngineError::Other("could not make the Direct Studio bin".into())),
    }
}

/// Import the finished downloads into the `Direct Studio` bin (one undo step).
pub fn import_downloaded(s: &mut Session, _: &Value) -> Result<Value> {
    let ready: Vec<Downloaded> = std::mem::take(&mut state(s).downloads);
    if ready.is_empty() {
        return Ok(json!({"items": [], "errors": []}));
    }
    let n0 = s.history.undo.len();
    let r = (|| -> Result<Value> {
        let bin = studio_bin(s)?;
        let paths: Vec<&str> = ready.iter().map(|d| d.path.as_str()).collect();
        s.execute("file.import", json!({"paths": paths, "bin": bin}))
    })();
    crate::clip_ops::collapse_history(s, n0, "Import from Zorg");
    let r = r?;
    let items: Vec<u64> = r["items"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
    // credit each item to its generation and its address, by path
    let mut then: Vec<(String, u64)> = Vec::new();
    {
        let mut st = state(s);
        for (d, item) in ready.iter().zip(items.iter()) {
            if let Some(g) = st.generation_mut(d.job) {
                g.items.push(*item);
                g.status = "In the Direct Studio bin".into();
            }
            if let Some(u) = &d.url {
                st.imported.insert(u.clone(), *item);
            }
            if let Some(t) = &d.then {
                then.push((t.clone(), *item));
            }
        }
    }
    // what the import was for: onto the timeline, or into the Source monitor
    let mut errors: Vec<Value> = r["errors"].as_array().cloned().unwrap_or_default();
    for (what, item) in then {
        let r = match what.as_str() {
            "place" => has_seq_place(s, &json!({"item": item})),
            _ => s.execute("source.open", json!({"item": item})),
        };
        if let Err(e) = r {
            errors.push(json!(e.to_string()));
        }
    }
    Ok(json!({"items": items, "errors": errors, "bin": BIN_NAME}))
}

fn place(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.place";
    let item = u64_p(p, "item").ok_or_else(|| bad(cmd, "need `item`"))?;
    if !s.project.items.contains_key(&ItemId(item)) {
        return Err(bad(cmd, format!("no item {item}")));
    }
    let mut q = json!({"item": item, "time": s.playhead().0});
    if let Some(t) = str_p(p, "track") {
        q["track"] = json!(t);
    }
    s.execute("timeline.place", q)
}

/// Largest image a thumbnail is fetched for.
const MAX_THUMB_SOURCE: u64 = 25 << 20;
/// Largest video downloaded for its preview frames.
const MAX_THUMB_VIDEO: u64 = 250 << 20;

fn thumb_limit(kind: Option<MediaKind>) -> u64 {
    if kind == Some(MediaKind::Video) { MAX_THUMB_VIDEO } else { MAX_THUMB_SOURCE }
}

/// Where asset thumbnails are cached: `<data dir>/zorg/thumbs`, else a private temporary folder.
pub(crate) fn thumb_dir() -> Option<PathBuf> {
    crate::autosave::default_data_dir().map(|d| d.join("zorg").join("thumbs")).or_else(|| crate::private_temp_dir().ok().map(|d| d.join("zorg-thumbs")))
}

/// A stable cache file name for `url` (FNV-1a of the address, without its query, which holds an
/// expiring signature).
fn thumb_name(asset: &zorg::Asset) -> String {
    let (src, kind) = thumb_source(asset);
    let key = src.split('?').next().unwrap_or(src);
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let name = if src == asset.url { Some(asset.name.as_str()) } else { None };
    let mime = if src == asset.url { asset.mime.as_deref() } else { None };
    let ext = zorg::file_name_for(name, src, mime, kind).rsplit_once('.').map_or("png".to_string(), |(_, e)| e.to_string());
    format!("{h:016x}.{ext}")
}

/// Fetch preview sources for the image and video assets of the listed page that have none yet:
/// cached copies at once, the rest in one background job (images first). A video is downloaded
/// whole (up to 250 MB), so the panel can show its frames.
fn thumbnails(s: &mut Session, _: &Value) -> Result<Value> {
    let cmd = "zorg.thumbnails";
    let dir = thumb_dir().ok_or_else(|| bad(cmd, "no folder for thumbnails"))?;
    let todo: Vec<zorg::Asset> = {
        let mut st = state(s);
        if st.thumbs_busy {
            return Ok(json!({"job": null, "busy": true}));
        }
        let page: Vec<zorg::Asset> = st.assets.as_ref().map(|p| p.items.clone()).unwrap_or_default();
        let mut todo = Vec::new();
        for a in page {
            if !matches!(a.kind, Some(MediaKind::Image | MediaKind::Video))
                || st.thumbs.contains_key(&a.id)
                || st.thumbs_failed.contains(&a.id)
                || (thumb_source(&a).0 == a.url && a.size.is_some_and(|n| n > thumb_limit(a.kind)))
            {
                continue;
            }
            let cached = dir.join(thumb_name(&a));
            if cached.is_file() {
                st.thumbs.insert(a.id.clone(), cached.to_string_lossy().into_owned());
            } else {
                todo.push(a);
            }
        }
        if !todo.is_empty() {
            st.thumbs_busy = true;
        }
        // pictures first: they are small
        todo.sort_by_key(|a| a.kind == Some(MediaKind::Video));
        todo
    };
    if todo.is_empty() {
        return Ok(json!({"job": null}));
    }
    let job = new_job(s, "Fetching Zorg thumbnails".into());
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let id = spawn(s, job, false, "zorg-thumbs", move || {
        let t0 = web_time::Instant::now();
        let n = fetch_thumbs(&shared, &todo, &dir, &prog);
        lock(&shared).thumbs_busy = false;
        finish(&prog, &res, Ok(format!("{n} thumbnails")), t0);
    })?;
    Ok(json!({"job": id}))
}

#[cfg(feature = "zorg")]
fn fetch_thumbs(shared: &Shared, list: &[zorg::Asset], dir: &Path, prog: &filmcraft_export::Progress) -> usize {
    use std::sync::atomic::Ordering;
    if std::fs::create_dir_all(dir).is_err() {
        return 0;
    }
    let client = zorg::client::Client::new(Account::default());
    let mut n = 0;
    for a in list {
        if prog.cancel.load(Ordering::Relaxed) {
            break;
        }
        let dest = dir.join(thumb_name(a));
        let (src, kind) = thumb_source(a);
        let limit = thumb_limit(Some(kind));
        let ok = client.download(src, &dest, &mut |done, _| done <= limit && !prog.cancel.load(Ordering::Relaxed)).is_ok();
        let mut st = lock(shared);
        if ok {
            st.thumbs.insert(a.id.clone(), dest.to_string_lossy().into_owned());
            n += 1;
        } else {
            st.thumbs_failed.insert(a.id.clone());
        }
    }
    n
}

#[cfg(not(feature = "zorg"))]
fn fetch_thumbs(_: &Shared, _: &[zorg::Asset], _: &Path, _: &filmcraft_export::Progress) -> usize {
    0
}

/// What a preview is made from: an asset's own picture (a generation's thumbnail, small) when it
/// has one, else the file itself (a picture, or a video to take a frame of).
fn thumb_source(asset: &zorg::Asset) -> (&str, MediaKind) {
    match asset.thumb.as_deref().filter(|t| !t.is_empty() && *t != asset.url) {
        Some(t) => (t, MediaKind::Image),
        None => (asset.url.as_str(), asset.kind.unwrap_or(MediaKind::Image)),
    }
}

/// A still of the Program monitor at the playhead (or the Source monitor), saved as PNG in
/// `<data dir>/zorg/frames`, to use as a reference or a first or last frame.
fn capture_frame(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.captureFrame";
    let target = str_p(p, "target").unwrap_or("program");
    if target != "program" && target != "source" {
        return Err(bad(cmd, "`target` is program or source"));
    }
    let dir = crate::autosave::default_data_dir()
        .map(|d| d.join("zorg").join("frames"))
        .or_else(|| crate::private_temp_dir().ok().map(|d| d.join("zorg-frames")))
        .ok_or_else(|| bad(cmd, "no folder for frames"))?;
    std::fs::create_dir_all(&dir).map_err(|e| bad(cmd, format!("{}: {e}", dir.display())))?;
    let stamp = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = dir.join(format!("frame-{target}-{stamp}.png"));
    let r = s.execute("file.exportFrame", json!({"target": target, "path": path.to_string_lossy()}))?;
    Ok(json!({"path": path.to_string_lossy(), "time": r["time"], "kind": "image"}))
}

// ---------------------------------------------------------------------------------------------
// Sessions

fn refuse_while_running(s: &Session, cmd: &str) -> Result<()> {
    if state(s).chat.running() {
        return Err(bad(cmd, "a generation of this chat is still running; wait for it or cancel it first"));
    }
    Ok(())
}

fn session_id_p(cmd: &str, p: &Value) -> Result<String> {
    let id = str_p(p, "id").map(str::trim).ok_or_else(|| bad(cmd, "need `id` (from zorg.sessions)"))?;
    if !zorg::sessions::valid_id(id) {
        return Err(bad(cmd, format!("`{id}` is not a session id")));
    }
    Ok(id.to_string())
}

/// A network step of the sessions: a job (or `wait`), its outcome into `last_error`.
pub(crate) fn session_job<T: Send + 'static>(
    s: &mut Session,
    cmd: &str,
    p: &Value,
    title: String,
    step: impl FnOnce(&mut Net) -> zorg::Result<T> + Send + 'static,
    done: impl FnOnce(&mut ZorgState, T) -> String + Send + 'static,
) -> Result<Value> {
    let account = signed_in(s, cmd)?;
    let job = new_job(s, title);
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let wait = wait_p(p);
    let id = spawn(s, job, wait, "zorg-sessions", move || {
        let t0 = web_time::Instant::now();
        let r = with_client(&shared, account, step);
        let out = {
            let mut st = lock(&shared);
            match r {
                Ok(v) => Ok(done(&mut st, v)),
                Err(e) => {
                    st.last_error = Some(err_text(&e));
                    Err(err_text(&e))
                }
            }
        };
        finish(&prog, &res, out, t0);
    })?;
    if wait {
        let failed = s.jobs.iter().find(|j| j.id == id).and_then(|j| j.result.lock().unwrap_or_else(PoisonError::into_inner).clone()).and_then(|r| r.err());
        return match failed {
            Some(e) => Err(EngineError::Other(format!("{cmd}: {e}"))),
            None => {
                let st = state(s);
                Ok(json!({"job": id, "chat": st.chat, "sessions": st.sessions}))
            }
        };
    }
    Ok(json!({"job": id}))
}

fn sessions(s: &mut Session, p: &Value) -> Result<Value> {
    let skip = u64_p(p, "skip").unwrap_or(0);
    session_job(
        s,
        "zorg.sessions",
        p,
        "Loading Zorg sessions".into(),
        move |c| c.sessions(skip, 30),
        move |st, page| {
            let n = page.items.len();
            match st.sessions.as_mut() {
                Some(list) if skip > 0 => {
                    list.items.extend(page.items.into_iter().filter(|x| !list.items.iter().any(|y| y.id == x.id)).collect::<Vec<_>>());
                    list.total = page.total;
                }
                _ => st.sessions = Some(page),
            }
            format!("{n} sessions")
        },
    )
}

fn open_session(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.openSession";
    let id = session_id_p(cmd, p)?;
    refuse_while_running(s, cmd)?;
    let sid = id.clone();
    session_job(
        s,
        cmd,
        p,
        "Opening a Zorg session".into(),
        move |c| c.session(&sid),
        move |st, (title, messages)| {
            let turns = zorg::sessions::messages_to_turns(&messages);
            let n = turns.len();
            st.chat = Chat { session_id: Some(id), title, turns, save_error: None, saving: false };
            format!("{n} generations")
        },
    )
}

fn new_session(s: &mut Session, _: &Value) -> Result<Value> {
    refuse_while_running(s, "zorg.newSession")?;
    state(s).chat = Chat::default();
    Ok(json!({"chat": state(s).chat}))
}

fn rename_session(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.renameSession";
    let id = session_id_p(cmd, p)?;
    let title = str_p(p, "title").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(cmd, "need a `title`"))?.chars().take(120).collect::<String>();
    let (sid, t) = (id.clone(), title.clone());
    session_job(
        s,
        cmd,
        p,
        "Renaming a Zorg session".into(),
        move |c| c.rename_session(&sid, &t),
        move |st, ()| {
            if let Some(x) = st.sessions.as_mut().and_then(|l| l.items.iter_mut().find(|x| x.id == id)) {
                x.title = title.clone();
            }
            if st.chat.session_id.as_deref() == Some(id.as_str()) {
                st.chat.title = title;
            }
            "Renamed".into()
        },
    )
}

fn delete_session(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.deleteSession";
    let id = session_id_p(cmd, p)?;
    if state(s).chat.session_id.as_deref() == Some(id.as_str()) {
        refuse_while_running(s, cmd)?;
    }
    let sid = id.clone();
    session_job(
        s,
        cmd,
        p,
        "Deleting a Zorg session".into(),
        move |c| c.delete_session(&sid),
        move |st, ()| {
            if let Some(list) = st.sessions.as_mut() {
                list.items.retain(|x| x.id != id);
                list.total = list.total.saturating_sub(1);
            }
            if st.chat.session_id.as_deref() == Some(id.as_str()) {
                st.chat = Chat::default();
            }
            "Deleted".into()
        },
    )
}

/// The Zorg addresses the chat and the session list show that have no local copy yet: results,
/// references and session previews (largest first are videos, capped like thumbnails).
fn wanted_media(st: &ZorgState) -> Vec<(String, MediaKind)> {
    let mut out: Vec<(String, MediaKind)> = Vec::new();
    let mut add = |u: &str, k: MediaKind| {
        if !st.media.contains_key(u) && !st.media_failed.contains(u) && !out.iter().any(|(x, _)| x == u) {
            out.push((u.to_string(), k));
        }
    };
    for t in &st.chat.turns {
        if let Some(u) = &t.result_url {
            add(u, t.kind());
        }
        for r in t.refs.iter().filter(|r| r.path.is_none()) {
            if let (Some(u), Some(k)) = (&r.url, r.kind) {
                add(u, k);
            }
        }
    }
    for x in st.sessions.iter().flat_map(|l| &l.items) {
        if let Some((k, u)) = &x.preview {
            add(u, *k);
        }
    }
    if let Some(d) = &st.drama.open {
        for (u, k) in d.media() {
            add(&u, k);
        }
        // clips and pictures the agents wrote into their messages, and the cast voices
        for e in &st.drama.events {
            for (u, k) in zorg::drama::media_in_text(&e.message) {
                add(&u, k);
            }
            if let Some(u) = e.url() {
                let k = zorg::upload_type(u.split(['?', '#']).next().unwrap_or(u)).map_or(MediaKind::Video, |(_, k)| k);
                add(u, k);
            }
        }
    }
    // what can be attached to a Drama Studio message: the user's generations
    for x in st.drama.library.iter().flat_map(|l| &l.items) {
        if let Some(k) = MediaKind::parse(&x.kind).filter(|k| *k != MediaKind::Audio) {
            add(&x.url, k);
        }
    }
    out
}

/// Fetch local copies of what the chat and the session list show (one background job).
fn fetch_media(s: &mut Session, _: &Value) -> Result<Value> {
    let cmd = "zorg.fetchMedia";
    let dir = thumb_dir().ok_or_else(|| bad(cmd, "no folder for previews"))?;
    let todo = {
        let mut st = state(s);
        if st.media_busy {
            return Ok(json!({"job": null, "busy": true}));
        }
        let mut todo = wanted_media(&st);
        // copies cached by an earlier run
        todo.retain(|(u, k)| {
            let cached = dir.join(media_name(u, *k));
            if cached.is_file() {
                st.media.insert(u.clone(), cached.to_string_lossy().into_owned());
                false
            } else {
                true
            }
        });
        todo.sort_by_key(|(_, k)| *k == MediaKind::Video);
        if !todo.is_empty() {
            st.media_busy = true;
        }
        todo
    };
    if todo.is_empty() {
        return Ok(json!({"job": null}));
    }
    let job = new_job(s, "Fetching Zorg previews".into());
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let id = spawn(s, job, false, "zorg-media", move || {
        let t0 = web_time::Instant::now();
        let n = fetch_media_files(&shared, &todo, &dir, &prog);
        lock(&shared).media_busy = false;
        finish(&prog, &res, Ok(format!("{n} previews")), t0);
    })?;
    Ok(json!({"job": id}))
}

/// The cache file of a Zorg address: FNV-1a of the address without its query, with the kind's
/// extension (or the address's own).
fn media_name(url: &str, kind: MediaKind) -> String {
    let key = url.split('?').next().unwrap_or(url);
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let ext = zorg::file_name_for(None, url, None, kind).rsplit_once('.').map_or(kind.default_extension().to_string(), |(_, e)| e.to_string());
    format!("{h:016x}.{ext}")
}

#[cfg(feature = "zorg")]
fn fetch_media_files(shared: &Shared, list: &[(String, MediaKind)], dir: &Path, prog: &filmcraft_export::Progress) -> usize {
    use std::sync::atomic::Ordering;
    if std::fs::create_dir_all(dir).is_err() {
        return 0;
    }
    let client = zorg::client::Client::new(Account::default());
    let mut n = 0;
    for (u, k) in list {
        if prog.cancel.load(Ordering::Relaxed) {
            break;
        }
        let dest = dir.join(media_name(u, *k));
        let limit = thumb_limit(Some(*k));
        // one more try before the address counts as failed (a dropped connection is not a broken file)
        let ok = (0..2).any(|_| client.download(u, &dest, &mut |done, _| done <= limit && !prog.cancel.load(Ordering::Relaxed)).is_ok());
        let mut st = lock(shared);
        if ok {
            st.media.insert(u.clone(), dest.to_string_lossy().into_owned());
            n += 1;
        } else {
            st.media_failed.insert(u.clone());
        }
    }
    n
}

#[cfg(not(feature = "zorg"))]
fn fetch_media_files(_: &Shared, _: &[(String, MediaKind)], _: &Path, _: &filmcraft_export::Progress) -> usize {
    0
}

/// Use a turn's result in the project: `then` `place` (at the playhead) or `play` (Source
/// monitor), importing it into the Direct Studio bin first when it isn't there.
fn import_turn(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "zorg.importTurn";
    let id = str_p(p, "turn").ok_or_else(|| bad(cmd, "need `turn`"))?;
    let then = str_p(p, "then").unwrap_or("play");
    let (url, kind, prompt) = {
        let st = state(s);
        let t = st.chat.turns.iter().find(|t| t.id == id).ok_or_else(|| bad(cmd, format!("no turn `{id}` in the chat")))?;
        let url = t.result_url.clone().ok_or_else(|| bad(cmd, "this turn has no result"))?;
        (url, t.kind(), t.prompt.clone())
    };
    let known = state(s).imported.get(&url).copied().filter(|i| s.project.items.contains_key(&ItemId(*i)));
    if let Some(item) = known {
        let r = match then {
            "place" => has_seq_place(s, &json!({"item": item}))?,
            _ => s.execute("source.open", json!({"item": item}))?,
        };
        return Ok(json!({"job": null, "item": item, "result": r}));
    }
    let name = zorg::name_from_prompt(&prompt, kind);
    let mut q = json!({"assets": [{"url": url, "name": name, "kind": kind.id()}], "then": then});
    if let Some(w) = p.get("wait") {
        q["wait"] = w.clone();
    }
    import_assets(s, &q)
}

fn snapshot(s: &mut Session, _: &Value) -> Result<Value> {
    let st = state(s);
    let models: serde_json::Map<String, Value> = st.models.iter().map(|(k, v)| (k.id().to_string(), json!(v))).collect();
    let enh: serde_json::Map<String, Value> = st.enhancements.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    Ok(json!({
        "account": st.account.public(),
        "available": available(),
        "models": models,
        "assets": st.assets,
        "enhancements": enh,
        "generations": st.generations,
        "downloads": st.downloads,
        "thumbnails": st.thumbs,
        "chat": st.chat,
        "sessions": st.sessions,
        "media": st.media,
        "lastError": st.last_error,
    }))
}

pub(crate) fn spec(id: &'static str, label: &'static str, params: &'static str, run: fn(&mut Session, &Value) -> Result<Value>, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal, named: crate::commands::NamedKeys::NONE }
}

pub(crate) fn has_seq_place(s: &mut Session, p: &Value) -> Result<Value> {
    crate::commands::has_seq(s).map_err(|e| bad("zorg.place", e))?;
    place(s, p)
}

pub fn commands() -> Vec<CommandSpec> {
    const GEN: &str = r#"{"kind":"image|video|audio","prompt":str,"model":str,"aspectRatio":str?,"resolution":str?,"duration":seconds?,"generateAudio":bool?,"voice":str?,"speed":0.25..4?,"references":[{"path":str|"url":str|"item":id,"kind":str?,"role":"reference|firstFrame|lastFrame"?}]?,"dir":str?,"wait":bool?}"#;
    vec![
        spec("zorg.account", "Zorg Account", "{}", account, false),
        spec("zorg.signIn", "Sign In to Zorg", r#"{"email":str,"password":str,"wait":bool?}|{"token":str,"refreshToken":str?,"email":str?}"#, sign_in, false),
        spec("zorg.signOut", "Sign Out of Zorg", "{}", sign_out, false),
        spec("zorg.models", "List Zorg Models", r#"{"kind":"image|video|audio","refresh":bool?,"wait":bool?}"#, models, false),
        spec("zorg.enhance", "Enhance Prompt with Zorg", GEN, enhance, false),
        spec("zorg.generate", "Generate with Zorg", GEN, generate, false),
        spec("zorg.assets", "List Zorg Assets", r#"{"kind":"image|video|audio|all"?,"search":str?,"page":n?,"wait":bool?}"#, assets, false),
        spec(
            "zorg.importAssets",
            "Import Zorg Assets",
            r#"{"ids":[str]}|{"assets":[{"url":str,"name":str?,"kind":str?}]},"dir":str?,"wait":bool?"#,
            import_assets,
            false,
        ),
        spec("zorg.importDownloaded", "Import Finished Zorg Downloads", "{}", import_downloaded, true),
        spec("zorg.place", "Place Zorg Item at Playhead", r#"{"item":id,"track":"V1"|"A1"|"new"?} (at the playhead)"#, has_seq_place, true),
        spec("zorg.thumbnails", "Fetch Zorg Asset Thumbnails", "{}", thumbnails, false),
        spec("zorg.captureFrame", "Capture Frame for Zorg", r#"{"target":"program|source"?}"#, capture_frame, false),
        spec("zorg.sessions", "List Zorg Sessions", r#"{"skip":n?,"wait":bool?}"#, sessions, false),
        spec("zorg.openSession", "Open Zorg Session", r#"{"id":str,"wait":bool?}"#, open_session, false),
        spec("zorg.newSession", "New Zorg Session", "{}", new_session, false),
        spec("zorg.renameSession", "Rename Zorg Session", r#"{"id":str,"title":str,"wait":bool?}"#, rename_session, false),
        spec("zorg.deleteSession", "Delete Zorg Session", r#"{"id":str,"wait":bool?}"#, delete_session, false),
        spec("zorg.fetchMedia", "Fetch Zorg Chat Previews", "{}", fetch_media, false),
        spec("zorg.importTurn", "Use Zorg Chat Result", r#"{"turn":str,"then":"place|play"?,"wait":bool?}"#, import_turn, true),
        spec("zorg.state", "Direct Studio State", "{}", snapshot, false),
    ]
}
