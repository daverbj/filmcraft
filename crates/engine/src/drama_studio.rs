//! Drama Studio: ZorgSocial's autopilot micro-drama agent, followed live from the editor.
//!
//! Give it a brief (`drama.create`) and the service plans the drama, casts it, shoots it scene by
//! scene with reviews and retakes, scores it and cuts the final video. Dramas live at Zorg, so they
//! persist and reopen anywhere (`drama.list`, `drama.open`). While one is open its production log
//! streams in (`drama.follow`, started by `drama.open` / `drama.create` / the actions): the
//! user's messages and the producer's replies, each agent's thinking as it streams, tool calls,
//! takes with their reviews, scene cuts and a progress snapshot (phase, percent, shots, credits,
//! time left), so the user always sees what the agent is doing. The stream reconnects on its own
//! and resumes after the last event it has.
//!
//! Steer it with `drama.note` (applied to scenes not planned yet; the producer answers),
//! `drama.approve` (when it waits for plan approval), `drama.pause` (at the next safe point),
//! `drama.redirect` (a paused drama continues in a new direction: finished scenes stay, the rest is
//! rewritten), `drama.resume`, `drama.cancel` and `drama.budget`. With autopilot off
//! (`drama.autopilot`), every generation waits for the user's go-ahead: `drama.go.approve` (as proposed
//! or with an edited prompt, references and length), `drama.go.revise` (ask for a change in words; the
//! agent proposes it again) and `drama.go.approveAll`. Any message (`drama.create`, `drama.note`, `drama.redirect`, `drama.go.revise`) can carry `attachments`:
//! the user's own generations (`drama.library` lists them), links, local files or project media; they
//! become the drama's references R1, R2… that the agent ties to characters, sets and shots. `drama.memory` lists what the open drama remembers (each drama keeps
//! its own standing rules); `drama.forget` / `drama.remember` edit it. `drama.skills` lists the studio skills
//! (craft guides the agents read: a 3D animated short, a papercraft explainer...); `drama.create` and
//! `drama.setSkills` activate some for a drama (none: the agent chooses), and the log shows each skill an
//! agent reads (`skill` events). `drama.use` brings a take, a scene
//! cut or the final into the `Direct Studio` bin and plays or places it.
//!
//! The state lives in [`ZorgState::drama`](crate::zorg_studio::ZorgState) beside Direct Studio's,
//! sharing its account, preview cache and imports. `drama.state` reports everything the panel shows.

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use filmcraft_zorg::drama::{Attachment, Drama, Event, LibraryItem, Memory, NewDrama, Progress, SkillInfo, StreamItem, Summary};
use filmcraft_zorg::{self as zorg, MediaKind};

use crate::commands::{CommandSpec, bad, bool_p, str_p, u64_p};
use crate::narration::{finish, new_job, spawn};
use crate::zorg_studio::{Shared, ZorgState, lock, session_job, signed_in, spec, state, wait_p, with_client};
use crate::{Result, Session};

/// Live text kept per open drama; older pieces are dropped (the saved thoughts keep them).
const MAX_LIVE_CHARS: usize = 12_000;
/// Saved events kept in memory for the open drama.
const MAX_EVENTS: usize = 2_000;
/// Wait before reconnecting a dropped stream.
const RECONNECT: Duration = Duration::from_secs(2);

/// Event kinds after which the drama's record (plan, cast, takes) is fetched again.
const CHANGES_RECORD: &[&str] = &[
    "replanning",
    "plan",
    "cast",
    "scene_plan",
    "take",
    "review",
    "scene",
    "music",
    "completed",
    "approved",
    "failed",
    "paused",
    "cancelled",
    "awaiting_approval",
    "resumed",
];

/// Thinking or text an agent is streaming right now.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveText {
    pub agent: String,
    /// `thought` or `text`.
    pub kind: String,
    pub text: String,
}

/// Everything Drama Studio shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DramaState {
    /// The account's dramas, newest first, once listed.
    pub list: Option<Vec<Summary>>,
    /// The open drama's record.
    pub open: Option<Drama>,
    /// Its saved production log, in order.
    pub events: Vec<Event>,
    /// What agents are streaming now (cleared when their whole thought or text is saved).
    pub live: Vec<LiveText>,
    pub progress: Option<Progress>,
    /// The stream job following the open drama.
    pub following: Option<u64>,
    /// The stream is connected (false while reconnecting).
    pub connected: bool,
    /// The record changed at Zorg; the panel fetches it again (`drama.refresh`).
    pub stale: bool,
    pub memory: Option<Vec<Memory>>,
    /// The user's generations to attach to a message, once listed (`drama.library`).
    pub library: Option<Library>,
    /// The studio skills a drama can follow, once listed (`drama.skills`).
    pub skills: Option<Vec<SkillInfo>>,
    pub last_error: Option<String>,
}

/// A listed page of the user's generations.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Library {
    pub items: Vec<LibraryItem>,
    pub has_more: bool,
    /// The kind and search it was listed for.
    pub kind: Option<String>,
    pub search: String,
}

impl DramaState {
    fn open_id(&self) -> Option<String> {
        self.open.as_ref().map(|d| d.summary.id.clone())
    }

    fn last_seq(&self) -> u64 {
        self.events.last().map_or(0, |e| e.seq)
    }

    /// Fold one stream item into the state.
    pub fn apply(&mut self, item: StreamItem) {
        match item {
            StreamItem::Event(e) => {
                if e.seq <= self.last_seq() {
                    return;
                }
                if matches!(e.kind.as_str(), "thought" | "say")
                    && let Some(agent) = e.agent()
                {
                    let kind = if e.kind == "thought" { "thought" } else { "text" };
                    self.live.retain(|l| !(l.agent == agent && l.kind == kind));
                }
                if CHANGES_RECORD.contains(&e.kind.as_str()) {
                    self.stale = true;
                    // a finished step ends whatever was streaming
                    if matches!(e.kind.as_str(), "completed" | "failed" | "paused" | "cancelled" | "awaiting_approval") {
                        self.live.clear();
                    }
                }
                self.events.push(e);
                if self.events.len() > MAX_EVENTS {
                    let cut = self.events.len() - MAX_EVENTS;
                    self.events.drain(..cut);
                }
            }
            StreamItem::Delta { agent, kind, text } => {
                match self.live.last_mut() {
                    Some(l) if l.agent == agent && l.kind == kind => l.text.push_str(&text),
                    _ => self.live.push(LiveText { agent, kind, text }),
                }
                let total: usize = self.live.iter().map(|l| l.text.len()).sum();
                if total > MAX_LIVE_CHARS
                    && let Some(first) = self.live.first_mut()
                {
                    let mut cut = (total - MAX_LIVE_CHARS).min(first.text.len());
                    while cut < first.text.len() && !first.text.is_char_boundary(cut) {
                        cut += 1;
                    }
                    first.text.drain(..cut);
                }
            }
            StreamItem::Progress(p) => {
                if let Some(d) = self.open.as_mut() {
                    d.summary.status.clone_from(&p.status);
                    d.summary.detail.clone_from(&p.detail);
                    d.summary.progress = p.clone();
                    if let Some(running) = p.running {
                        d.summary.running = running;
                    }
                }
                self.progress = Some(p);
                self.sync_list_row();
            }
            StreamItem::End { status } => {
                if let Some(d) = self.open.as_mut() {
                    d.summary.status.clone_from(&status);
                    d.summary.progress.status = status;
                    d.summary.running = false;
                }
                self.live.clear();
                self.stale = true;
                self.sync_list_row();
            }
        }
    }

    /// The open drama's row in the list shows what its live log last said (status, detail, progress),
    /// so a drama that paused or finished is not left showing "Shooting" until the list is reloaded.
    fn sync_list_row(&mut self) {
        let (Some(d), Some(list)) = (self.open.as_ref(), self.list.as_mut()) else { return };
        if let Some(row) = list.iter_mut().find(|x| x.id == d.summary.id) {
            *row = d.summary.clone();
        }
    }

    /// Show `m` as the open drama's memory, if it was loaded for that drama: a load that finishes
    /// after the user moved to another drama (or a new one) must not show there.
    fn show_memory(&mut self, of: &str, m: Vec<Memory>) {
        if self.open_id().as_deref() == Some(of) {
            self.memory = Some(m);
        }
    }

    /// Open `d`: a fresh log (unless it is the drama already open).
    fn set_open(&mut self, d: Drama) {
        if self.open_id().as_deref() != Some(d.summary.id.as_str()) {
            self.events.clear();
            self.live.clear();
            self.memory = None; // each drama remembers its own
        }
        self.progress = Some(d.summary.progress.clone());
        if let Some(list) = self.list.as_mut() {
            match list.iter_mut().find(|x| x.id == d.summary.id) {
                Some(x) => *x = d.summary.clone(),
                None => list.insert(0, d.summary.clone()),
            }
        }
        self.open = Some(d);
        self.stale = false;
    }
}

fn drama_state(s: &Session) -> std::sync::MutexGuard<'_, ZorgState> {
    state(s)
}

/// The drama a command acts on: `id`, or the open one.
fn target(s: &Session, cmd: &str, p: &Value) -> Result<String> {
    match str_p(p, "id") {
        Some(id) => Ok(id.to_string()),
        None => drama_state(s).drama.open_id().ok_or_else(|| bad(cmd, "no drama is open (give `id`)")),
    }
}

// ── Files attached to a message ─────────────────────────────────────────────

/// At most this many files go with one message.
const MAX_ATTACHMENTS: usize = 12;
/// Longest brief the drama service takes, in characters (a long, timed script fits).
pub const MAX_BRIEF_CHARS: usize = 40_000;

/// A file to attach: ready to send, or a local file uploaded when the message is sent.
#[derive(Clone, Debug)]
enum Attach {
    Ready(Attachment),
    Upload { path: String, name: String },
}

/// The message's `attachments`: `[{jobId}]` (one of the user's generations), `[{url}]` (a link),
/// `[{path}]` (a local file) or `[{item}]` (a media item of the project), each with `name?` and `kind?`.
fn attachments_p(s: &Session, cmd: &str, p: &Value) -> Result<Vec<Attach>> {
    let Some(list) = p.get("attachments").and_then(Value::as_array) else { return Ok(Vec::new()) };
    if list.len() > MAX_ATTACHMENTS {
        return Err(bad(cmd, format!("attach at most {MAX_ATTACHMENTS} files to a message")));
    }
    list.iter()
        .enumerate()
        .map(|(i, a)| {
            let n = i + 1;
            let name = str_p(a, "name").map(str::trim).unwrap_or_default().chars().take(200).collect::<String>();
            let kind = str_p(a, "kind").filter(|k| matches!(*k, "image" | "video" | "audio"));
            if let Some(job) = str_p(a, "jobId") {
                return Attachment::job(job, &name, kind).map(Attach::Ready).ok_or_else(|| bad(cmd, format!("attachment {n}: `jobId` is a generation id")));
            }
            if let Some(url) = str_p(a, "url") {
                return Attachment::link(url, &name, kind)
                    .map(Attach::Ready)
                    .ok_or_else(|| bad(cmd, format!("attachment {n}: `url` must be https:// or gs://")));
            }
            let path = if let Some(item) = a.get("item").and_then(Value::as_u64) {
                let it = s.project.items.get(&filmcraft_project::ItemId(item)).ok_or_else(|| bad(cmd, format!("attachment {n}: no item {item}")))?;
                match it.as_media().map(|m| &m.media) {
                    Some(filmcraft_project::MediaRef::File { path }) => path.clone(),
                    _ => return Err(bad(cmd, format!("attachment {n}: `{}` is not a media file", it.name))),
                }
            } else {
                str_p(a, "path").ok_or_else(|| bad(cmd, format!("attachment {n}: need `jobId`, `url`, `path` or `item`")))?.to_string()
            };
            if !std::path::Path::new(&path).is_file() {
                return Err(bad(cmd, format!("attachment {n}: {path} is not a file")));
            }
            if zorg::upload_type(&path).is_none() {
                return Err(bad(cmd, format!("attachment {n}: Zorg takes JPEG, PNG, GIF, WebP, MP4, MOV, AVI, MP3, WAV, OGG, M4A or AAC files, not {path}")));
            }
            let name = if name.is_empty() { std::path::Path::new(&path).file_name().map_or(path.clone(), |f| f.to_string_lossy().into_owned()) } else { name };
            Ok(Attach::Upload { path, name })
        })
        .collect()
}

/// The attachments ready to send, uploading local files first.
#[cfg(feature = "zorg")]
fn upload_attachments(c: &mut crate::zorg_studio::Net, list: Vec<Attach>) -> zorg::Result<Vec<Attachment>> {
    list.into_iter()
        .map(|a| match a {
            Attach::Ready(a) => Ok(a),
            Attach::Upload { path, name } => {
                let kind = zorg::upload_type(&path).map(|t| t.1.id().to_string());
                let url = c.upload(std::path::Path::new(&path))?;
                Ok(Attachment { url: Some(url), name, kind, job_id: None })
            }
        })
        .collect()
}

#[cfg(not(feature = "zorg"))]
fn upload_attachments(_: &mut crate::zorg_studio::Net, list: Vec<Attach>) -> zorg::Result<Vec<Attachment>> {
    if let Some(Attach::Upload { path, name }) = list.iter().find(|a| matches!(a, Attach::Upload { .. })) {
        return Err(zorg::ZorgError::Protocol(format!("{name} ({path}) cannot be uploaded: this build has no ZorgSocial connection")));
    }
    Ok(list.into_iter().filter_map(|a| if let Attach::Ready(a) = a { Some(a) } else { None }).collect())
}

/// The user's finished generations to attach: `kind` (image, video, audio), `search`, `skip`.
fn library(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.library";
    let kind = str_p(p, "kind").filter(|k| !k.is_empty() && *k != "all").map(str::to_string);
    if kind.as_deref().is_some_and(|k| !matches!(k, "image" | "video" | "audio")) {
        return Err(bad(cmd, "kind is image, video, audio or all"));
    }
    let search = str_p(p, "search").unwrap_or_default().trim().chars().take(100).collect::<String>();
    let skip = u64_p(p, "skip").unwrap_or(0);
    let (k, q) = (kind.clone(), search.clone());
    let r = session_job(
        s,
        cmd,
        p,
        "Loading your generations".into(),
        move |c| c.drama_library(k.as_deref(), &q, skip),
        move |st, (items, has_more)| {
            let n = items.len();
            match st.drama.library.as_mut() {
                Some(lib) if skip > 0 && lib.kind == kind && lib.search == search => {
                    lib.items.extend(items);
                    lib.has_more = has_more;
                }
                _ => st.drama.library = Some(Library { items, has_more, kind, search }),
            }
            format!("{n} generations")
        },
    )?;
    if wait_p(p) {
        return Ok(json!({"job": r["job"], "library": drama_state(s).drama.library}));
    }
    Ok(r)
}

// ── Following the live log ─────────────────────────────────────────────────

/// Follow the open drama's log in the background (one stream at a time; a running one is kept).
fn follow(s: &mut Session, _: &Value) -> Result<Value> {
    let cmd = "drama.follow";
    let account = signed_in(s, cmd)?;
    let (id, running) = {
        let st = drama_state(s);
        let id = st.drama.open_id().ok_or_else(|| bad(cmd, "no drama is open"))?;
        let running = st.drama.following.filter(|j| s.jobs.iter().any(|x| x.id == *j && !x.progress.finished.load(Ordering::Relaxed)));
        (id, running)
    };
    if let Some(job) = running {
        return Ok(json!({"job": job, "already": true}));
    }
    let job = new_job(s, crate::FOLLOW_JOB_LABEL.into());
    let job_id = job.id;
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    drama_state(s).drama.following = Some(job_id);
    spawn(s, job, false, "drama-follow", move || {
        let t0 = web_time::Instant::now();
        let out = follow_loop(&shared, account, &id, &prog.cancel);
        {
            let mut st = lock(&shared);
            st.drama.connected = false;
            if st.drama.following == Some(job_id) {
                st.drama.following = None;
            }
        }
        finish(&prog, &res, out, t0);
    })?;
    Ok(json!({"job": job_id}))
}

/// Stream until the drama stops running, the user moves to another drama or cancels; reconnect
/// after drops.
fn follow_loop(shared: &Shared, account: zorg::Account, id: &str, cancel: &std::sync::atomic::AtomicBool) -> std::result::Result<String, String> {
    let mut failures = 0u32;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok("Stopped following".into());
        }
        let after = {
            let st = lock(shared);
            if st.drama.open_id().as_deref() != Some(id) {
                return Ok("Another drama was opened".into());
            }
            st.drama.last_seq()
        };
        let mut ended = false;
        let r = with_client(shared, account.clone(), |c| {
            c.follow_drama(id, after, cancel, &mut |item| {
                ended |= matches!(item, StreamItem::End { .. });
                let mut st = lock(shared);
                if st.drama.open_id().as_deref() == Some(id) {
                    st.drama.connected = true;
                    st.drama.apply(item);
                }
            })
        });
        lock(shared).drama.connected = false;
        match r {
            Ok(()) if ended => return Ok("The drama is not running".into()),
            Ok(()) => failures = 0,
            Err(zorg::ZorgError::Cancelled) => return Ok("Stopped following".into()),
            // a build without the network client: nothing to retry
            Err(e @ zorg::ZorgError::Unavailable) => return Err(crate::zorg_studio::err_text(&e)),
            // the server is restarting or overloaded (a deploy answers 502/503 for a while): retry
            Err(e @ zorg::ZorgError::Http { status, .. }) if transient_status(status) => {
                failures += 1;
                lock(shared).drama.last_error = Some(format!("Reconnecting: {}", crate::zorg_studio::err_text(&e)));
                if failures > 30 {
                    return Err(crate::zorg_studio::err_text(&e));
                }
            }
            Err(e @ (zorg::ZorgError::SignedOut | zorg::ZorgError::Http { .. })) => {
                let msg = crate::zorg_studio::err_text(&e);
                lock(shared).drama.last_error = Some(msg.clone());
                return Err(msg);
            }
            Err(e) => {
                failures += 1;
                lock(shared).drama.last_error = Some(format!("Reconnecting: {}", crate::zorg_studio::err_text(&e)));
                if failures > 30 {
                    return Err(crate::zorg_studio::err_text(&e));
                }
            }
        }
        // a short pause before reconnecting, still answering cancel
        for _ in 0..20 {
            if cancel.load(Ordering::Relaxed) {
                return Ok("Stopped following".into());
            }
            std::thread::sleep(RECONNECT / 20);
        }
    }
}

/// An HTTP answer worth trying again: the server restarting, overloaded or slow, not a refusal.
fn transient_status(status: u16) -> bool {
    status >= 500 || matches!(status, 408 | 425 | 429)
}

/// Start following after a command that changes the open drama (it may run again).
fn refollow(s: &mut Session) {
    let _ = follow(s, &json!({}));
}

// ── Commands ───────────────────────────────────────────────────────────────

fn list(s: &mut Session, p: &Value) -> Result<Value> {
    let skip = u64_p(p, "skip").unwrap_or(0);
    session_job(
        s,
        "drama.list",
        p,
        "Loading dramas".into(),
        move |c| c.dramas(skip, 40),
        move |st, items| {
            let n = items.len();
            match st.drama.list.as_mut() {
                Some(list) if skip > 0 => list.extend(items.into_iter().filter(|x| !list.iter().any(|y| y.id == x.id)).collect::<Vec<_>>()),
                _ => st.drama.list = Some(items),
            }
            format!("{n} dramas")
        },
    )
}

/// Fetch the drama and make it the open one; `follow` (default true) streams its log.
fn open(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.open";
    let id = str_p(p, "id").ok_or_else(|| bad(cmd, "need `id`"))?.to_string();
    {
        let mut st = drama_state(s);
        if st.drama.open_id().as_deref() != Some(id.as_str()) {
            // stop following the previous drama
            st.drama.following = None;
            st.drama.events.clear();
            st.drama.live.clear();
            st.drama.progress = None;
        }
    }
    let r = session_job(
        s,
        cmd,
        p,
        "Opening a drama".into(),
        move |c| c.drama(&id),
        |st, d| {
            let title = d.summary.label();
            st.drama.set_open(d);
            title
        },
    )?;
    // in the background the caller starts `drama.follow` when the open job ends
    if bool_p(p, "follow").unwrap_or(true) && wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

/// Re-read the open drama's record (after the log says it changed).
fn refresh(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.refresh";
    let id = target(s, cmd, p)?;
    drama_state(s).drama.stale = false;
    session_job(
        s,
        cmd,
        p,
        "Refreshing a drama".into(),
        move |c| c.drama(&id),
        |st, d| {
            if st.drama.open_id().as_deref() == Some(d.summary.id.as_str()) {
                st.drama.set_open(d);
            }
            "Refreshed".into()
        },
    )
}

/// Close the open drama (stops following it).
fn close(s: &mut Session, _: &Value) -> Result<Value> {
    let job = {
        let mut st = drama_state(s);
        st.drama.open = None;
        st.drama.events.clear();
        st.drama.live.clear();
        st.drama.progress = None;
        st.drama.memory = None; // it was the closed drama's
        st.drama.following.take()
    };
    if let Some(j) = job.and_then(|j| s.jobs.iter().find(|x| x.id == j)) {
        j.progress.cancel.store(true, Ordering::Relaxed);
    }
    Ok(json!({"closed": true}))
}

/// The shot render resolution: `768P` (standard, the default) or `2K`.
fn resolution_p(cmd: &str, p: &Value) -> Result<String> {
    match str_p(p, "resolution").unwrap_or("768P") {
        r @ ("768P" | "2K") => Ok(r.to_string()),
        _ => Err(bad(cmd, "resolution is 768P or 2K")),
    }
}

/// `videoModel`: `minimax-h3` (the default) or `gemini-omni` (9:16 or 16:9 only).
fn video_model_p(cmd: &str, p: &Value, aspect: &str) -> Result<String> {
    match str_p(p, "videoModel").unwrap_or("minimax-h3") {
        "gemini-omni" if aspect == "1:1" => Err(bad(cmd, "Gemini Omni makes 9:16 or 16:9 videos, not 1:1")),
        m @ ("minimax-h3" | "gemini-omni") => Ok(m.to_string()),
        _ => Err(bad(cmd, "videoModel is minimax-h3 or gemini-omni")),
    }
}

/// `maxTakes`: the most takes a shot gets, 1-3 (1: no retakes).
fn takes_p(cmd: &str, p: &Value) -> Result<Option<u32>> {
    match u64_p(p, "maxTakes") {
        None => Ok(None),
        Some(n @ 1..=3) => Ok(Some(n as u32)),
        Some(_) => Err(bad(cmd, "maxTakes is 1 to 3")),
    }
}

fn max_takes(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.maxTakes";
    let id = target(s, cmd, p)?;
    let takes = takes_p(cmd, p)?.ok_or_else(|| bad(cmd, "need `maxTakes` (1 to 3)"))?;
    session_job(
        s,
        cmd,
        p,
        "Setting takes per shot".into(),
        move |c| c.set_drama_max_takes(&id, takes),
        move |st, d| {
            st.drama.set_open(d);
            if takes == 1 { "One take per shot".into() } else { format!("Up to {takes} takes per shot") }
        },
    )
}

/// What the new drama should remember from the start: `memory` as a list, or text with one per line.
fn memory_p(p: &Value) -> Vec<String> {
    let lines: Vec<String> = match p.get("memory") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(t)) => t.lines().map(str::to_string).collect(),
        _ => Vec::new(),
    };
    lines.iter().map(|l| l.trim().chars().take(300).collect::<String>()).filter(|l| l.chars().count() >= 3).take(20).collect()
}

fn create(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.create";
    let brief = str_p(p, "brief").map(str::trim).filter(|b| b.chars().count() >= 3).ok_or_else(|| bad(cmd, "write a brief of at least a few words"))?;
    let length = brief.chars().count();
    if length > MAX_BRIEF_CHARS {
        // never cut a brief short: the end of a script is as much the story as the start
        return Err(bad(cmd, format!("the brief is {length} characters; the most is {MAX_BRIEF_CHARS}. Shorten it or attach the rest as a file")));
    }
    let aspect = str_p(p, "aspectRatio").unwrap_or("9:16");
    if !matches!(aspect, "9:16" | "16:9" | "1:1") {
        return Err(bad(cmd, "aspectRatio is 9:16, 16:9 or 1:1"));
    }
    let seconds = u64_p(p, "seconds").unwrap_or(60);
    if !(15..=600).contains(&seconds) {
        return Err(bad(cmd, "seconds is 15 to 600"));
    }
    let max_credits = p.get("maxCredits").and_then(Value::as_i64);
    if max_credits.is_some_and(|c| !(100..=200_000).contains(&c)) {
        return Err(bad(cmd, "maxCredits is 100 to 200000"));
    }
    let new = NewDrama {
        brief: brief.to_string(),
        aspect_ratio: aspect.to_string(),
        target_seconds: seconds as u32,
        language: str_p(p, "language").unwrap_or("English").chars().take(40).collect(),
        autopilot: bool_p(p, "autopilot").unwrap_or(true),
        music: bool_p(p, "music").unwrap_or(true),
        max_credits,
        attachments: Vec::new(),
        skills: skills_p(cmd, p)?,
        resolution: resolution_p(cmd, p)?,
        max_takes: takes_p(cmd, p)?.unwrap_or(2),
        video_model: video_model_p(cmd, p, aspect)?,
        memory: memory_p(p),
    };
    let files = attachments_p(s, cmd, p)?;
    {
        let mut st = drama_state(s);
        st.drama.following = None;
        st.drama.events.clear();
        st.drama.live.clear();
    }
    let r = session_job(
        s,
        cmd,
        p,
        "Starting a drama".into(),
        move |c| {
            let mut new = new;
            new.attachments = upload_attachments(c, files)?;
            c.create_drama(&new)
        },
        |st, d| {
            let label = d.summary.label();
            st.drama.events.clear();
            st.drama.set_open(d);
            label
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

fn action(s: &mut Session, p: &Value, cmd: &'static str, what: &'static str, title: &str) -> Result<Value> {
    let id = target(s, cmd, p)?;
    let r = session_job(
        s,
        cmd,
        p,
        title.into(),
        move |c| c.drama_action(&id, what),
        |st, d| {
            let status = d.summary.status.clone();
            st.drama.set_open(d);
            status
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

fn approve(s: &mut Session, p: &Value) -> Result<Value> {
    action(s, p, "drama.approve", "approve", "Approving a drama plan")
}

fn resume(s: &mut Session, p: &Value) -> Result<Value> {
    action(s, p, "drama.resume", "resume", "Resuming a drama")
}

/// Pause at the next safe point (a clip being rendered still finishes).
fn pause(s: &mut Session, p: &Value) -> Result<Value> {
    action(s, p, "drama.pause", "pause", "Pausing a drama")
}

/// Continue a paused drama in a new direction (`text`): finished scenes stay, the rest is rewritten.
fn redirect(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.redirect";
    let id = target(s, cmd, p)?;
    let text = str_p(p, "text").map(str::trim).unwrap_or_default().chars().take(2000).collect::<String>();
    if text.is_empty() {
        return Err(bad(cmd, "need `text`: what to change"));
    }
    let files = attachments_p(s, cmd, p)?;
    let r = session_job(
        s,
        cmd,
        p,
        "Changing a drama's direction".into(),
        move |c| {
            let files = upload_attachments(c, files)?;
            c.redirect_drama(&id, &text, &files)
        },
        |st, d| {
            st.drama.set_open(d);
            "Changing course".into()
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

fn cancel(s: &mut Session, p: &Value) -> Result<Value> {
    action(s, p, "drama.cancel", "cancel", "Stopping a drama")
}

/// Rewrite the plan before approval, with `text` (what to change) and the notes so far.
fn replan(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.replan";
    let id = target(s, cmd, p)?;
    let text = str_p(p, "text").map(str::trim).unwrap_or_default().chars().take(2000).collect::<String>();
    let r = session_job(
        s,
        cmd,
        p,
        "Revising a drama plan".into(),
        move |c| c.replan_drama(&id, &text),
        |st, d| {
            st.drama.set_open(d);
            "Revising the plan".into()
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

fn note(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.note";
    let id = target(s, cmd, p)?;
    let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(cmd, "need `text`"))?.chars().take(2000).collect::<String>();
    let files = attachments_p(s, cmd, p)?;
    let title = if files.is_empty() { "Sending direction" } else { "Sending direction with files" };
    session_job(
        s,
        cmd,
        p,
        title.into(),
        move |c| {
            let files = upload_attachments(c, files)?;
            c.drama_note(&id, &text, &files)
        },
        |st, ()| {
            // the message may have started it again (or its cut): fetch it, so a running one is followed
            st.drama.stale = true;
            "Sent".into()
        },
    )
}

/// Go-ahead for one proposed generation (`key`), optionally edited: `prompt`, `references`, `seconds`.
fn go_approve(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.go.approve";
    let id = target(s, cmd, p)?;
    let key = str_p(p, "key").ok_or_else(|| bad(cmd, "need `key`"))?.to_string();
    let mut edits = json!({});
    if let Some(prompt) = str_p(p, "prompt").map(str::trim).filter(|t| !t.is_empty()) {
        edits["prompt"] = json!(prompt.chars().take(8000).collect::<String>());
    }
    if let Some(refs) = p.get("references").and_then(Value::as_array) {
        let refs: Vec<&str> = refs.iter().filter_map(Value::as_str).filter(|u| u.starts_with("https://") || u.starts_with("gs://")).take(14).collect();
        edits["references"] = json!(refs);
    }
    if let Some(sec) = u64_p(p, "seconds").filter(|s| (4..=15).contains(s)) {
        edits["seconds"] = json!(sec);
    }
    let r = session_job(
        s,
        cmd,
        p,
        "Approving a generation".into(),
        move |c| c.approve_proposal(&id, &key, &edits),
        |st, d| {
            st.drama.set_open(d);
            "Approved".into()
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

/// Ask for a change to a proposed generation (`key`) in words (`text`); the agent proposes it again.
fn go_revise(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.go.revise";
    let id = target(s, cmd, p)?;
    let key = str_p(p, "key").ok_or_else(|| bad(cmd, "need `key`"))?.to_string();
    let text = str_p(p, "text").map(str::trim).unwrap_or_default().chars().take(2000).collect::<String>();
    if text.is_empty() {
        return Err(bad(cmd, "need `text`: what to change"));
    }
    let files = attachments_p(s, cmd, p)?;
    let r = session_job(
        s,
        cmd,
        p,
        "Asking for a change".into(),
        move |c| {
            let files = upload_attachments(c, files)?;
            c.revise_proposal(&id, &key, &text, &files)
        },
        |st, d| {
            st.drama.set_open(d);
            "Change requested".into()
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

/// Go-ahead for every proposed generation.
fn go_approve_all(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.go.approveAll";
    let id = target(s, cmd, p)?;
    let r = session_job(
        s,
        cmd,
        p,
        "Approving generations".into(),
        move |c| c.approve_all_proposals(&id),
        |st, d| {
            st.drama.set_open(d);
            "Approved all".into()
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

/// A drama's bin is named after it.
fn layout_name(d: &Drama) -> String {
    format!("Drama · {}", d.summary.label())
}

/// Sequence size for a drama's aspect ratio.
fn layout_size(aspect: &str) -> (u32, u32) {
    match aspect {
        "16:9" => (1920, 1080),
        "1:1" => (1080, 1080),
        _ => (1080, 1920),
    }
}

/// The timeline Put on timeline makes when none is open.
const DRAMAS_SEQUENCE: &str = "Dramas";

/// Put on timeline: the open drama's kept takes go onto a timeline in story order, right after what
/// is already on it (the pictures on V1, their sound on A1), so dramas put on one after another play
/// one after another; its score goes on A2 under the drama's first shot. Each file is imported once,
/// into a bin named after the drama. It is incremental: shots are placed as they are downloaded, in
/// story order (a shot waits for the ones before it), and a shot already placed is never placed again,
/// so calling it again only tops the drama up.
///
/// Which timeline: by default the open one (a new "Dramas" one at the drama's aspect ratio when none
/// is open). With `follow`, the timeline that already holds this drama (so a drama being made keeps
/// filling its own place even when you open another timeline); a drama on no timeline yet then goes on
/// the open one only with `create`, else nothing happens.
fn lay_out(s: &mut Session, p: &Value) -> Result<Value> {
    use filmcraft_project::{BinEntry, ItemId};
    use filmcraft_time::Tick;
    let cmd = "drama.layOut";
    let d = drama_state(s).drama.open.clone().ok_or_else(|| bad(cmd, "no drama is open"))?;
    if let Some(id) = str_p(p, "id").filter(|id| *id != d.summary.id) {
        return Err(bad(cmd, format!("drama {id} is not the open one")));
    }
    let follow = bool_p(p, "follow").unwrap_or(false);
    let create = bool_p(p, "create").unwrap_or(true);
    let plan = d.layout();
    let local: std::collections::HashMap<String, String> = drama_state(s).media.clone();
    // the downloaded shots, in story order up to the first one still downloading
    let ready = plan.shots.iter().take_while(|(u, _)| local.contains_key(u)).count();
    let score_ready = plan.score.as_ref().filter(|(u, _)| local.contains_key(u));
    let waiting = plan.shots.iter().chain(&plan.score).filter(|(u, _)| !local.contains_key(u)).count();
    if plan.shots.is_empty() {
        return Ok(json!({"placed": 0, "waiting": waiting, "skipped": "no shot is ready yet"}));
    }
    let name = layout_name(&d);
    let bin_items = |s: &Session| -> Vec<ItemId> {
        s.project
            .root
            .children
            .iter()
            .find_map(|c| match c {
                BinEntry::Bin(b) if b.name == name => Some(b),
                _ => None,
            })
            .map(|b| b.children.iter().filter_map(|c| if let BinEntry::Item(i) = c { Some(*i) } else { None }).collect())
            .unwrap_or_default()
    };
    // clip names repeat from drama to drama ("Scene 1, shot 1, take 1"): look only in this drama's bin
    let find_item =
        |s: &Session, label: &str| bin_items(s).into_iter().filter_map(|i| s.project.item(i)).find(|i| i.name == label && i.as_media().is_some()).map(|i| i.id);
    // this drama's pictures on a timeline's V1: how many shots are placed, and where the drama starts
    let placed_on = |s: &Session, seq: ItemId| -> (usize, Option<Tick>) {
        let mine = bin_items(s);
        let Some(q) = s.project.sequence(seq) else { return (0, None) };
        let clips: Vec<_> = q.video_tracks.first().map(|t| t.items.iter().filter(|c| mine.contains(&c.item)).collect()).unwrap_or_default();
        let mut items: Vec<ItemId> = clips.iter().map(|c| c.item).collect();
        items.sort_by_key(|i| i.0);
        items.dedup();
        (items.len(), clips.iter().map(|c| c.start).min())
    };
    let active = s.state.active_sequence.filter(|q| s.project.sequence(*q).is_some());
    let holding = || {
        let mut seqs: Vec<ItemId> = active.into_iter().collect();
        seqs.extend(s.project.sequences().map(|q| q.id).filter(|q| Some(*q) != active));
        seqs.into_iter().find(|q| placed_on(s, *q).0 > 0)
    };
    let target = if follow { holding().or(if create { active } else { None }) } else { active };
    if follow && target.is_none() && !create {
        return Ok(json!({"placed": 0, "waiting": waiting, "skipped": "this drama is on no timeline"}));
    }
    let (done, first) = target.map_or((0, None), |q| placed_on(s, q));
    let score_item = score_ready.and_then(|(_, label)| find_item(s, label));
    let score_on = |s: &Session, seq: ItemId| {
        score_item.is_some_and(|i| s.project.sequence(seq).is_some_and(|q| q.audio_tracks.iter().any(|t| t.items.iter().any(|c| c.item == i))))
    };
    let score_due = score_ready.is_some() && (ready > 0) && !target.is_some_and(|q| score_on(s, q));
    if done >= ready && !score_due {
        let why = if done >= plan.shots.len() && done > 0 { "this drama is already on this timeline" } else { "the next shot is still downloading" };
        return Ok(json!({"placed": 0, "waiting": waiting, "sequence": target.map(|q| q.0), "skipped": why}));
    }
    let aspect = d.summary.settings.aspect_ratio.clone();
    s.edit_group("Put Drama on Timeline", |s| {
        let seq = match target {
            Some(q) => q,
            None => {
                let (w, h) = layout_size(&aspect);
                let r = s.execute("file.newSequence", json!({"name": DRAMAS_SEQUENCE, "width": w, "height": h, "fps": 24, "video": 1, "audio": 2}))?;
                ItemId(r["sequence"].as_u64().ok_or_else(|| bad(cmd, "could not make a timeline"))?)
            }
        };
        // the editing commands work on the active timeline; with `follow`, the open one is given back after
        let open = s.state.active_sequence;
        s.state.active_sequence = Some(seq);
        let r = (|| -> Result<Value> {
            // the score needs a second audio track
            if score_due && s.project.sequence(seq).is_some_and(|q| q.audio_tracks.len() < 2) {
                s.execute("sequence.addTracks", json!({"video": 0, "audio": 1}))?;
            }
            let bin = s.project.root.children.iter().find_map(|c| match c {
                BinEntry::Bin(b) if b.name == name => Some(b.id.0),
                _ => None,
            });
            let bin = match bin {
                Some(b) => b,
                None => s.execute("file.newBin", json!({"name": name}))?["bin"].as_u64().ok_or_else(|| bad(cmd, "could not make the drama's bin"))?,
            };
            let import = |s: &mut Session, path: &str, label: &str| -> Result<ItemId> {
                if let Some(i) = find_item(s, label) {
                    return Ok(i);
                }
                let r = s.execute("file.import", json!({"paths": [path], "bin": bin}))?;
                let i = ItemId(r["items"].get(0).and_then(Value::as_u64).ok_or_else(|| bad(cmd, format!("could not import {label}")))?);
                let l = label.to_string();
                s.edit("Name Clip", move |pr, _| {
                    if let Some(it) = pr.item_mut(i) {
                        it.name = l;
                    }
                    Ok(())
                })?;
                Ok(i)
            };
            // after everything on V1 and A1: the end of what was put on before
            let end = |s: &Session| {
                s.project.sequence(seq).map_or(Tick::ZERO, |q| {
                    q.video_tracks.first().into_iter().chain(q.audio_tracks.first()).flat_map(|t| t.items.iter().map(|c| c.end())).max().unwrap_or(Tick::ZERO)
                })
            };
            let start = first.unwrap_or_else(|| end(s));
            let mut placed = 0usize;
            for (url, label) in plan.shots.iter().take(ready).skip(done) {
                let item = import(s, &local[url], label)?;
                s.execute("timeline.place", json!({"item": item.0, "track": "V1", "audioTrack": "A1", "time": end(s).0}))?;
                placed += 1;
            }
            if score_due && let Some((url, label)) = score_ready {
                let item = import(s, &local[url], label)?;
                s.execute("timeline.place", json!({"item": item.0, "track": "A2", "time": start.0}))?;
                placed += 1;
            }
            Ok(json!({"placed": placed, "waiting": waiting, "sequence": seq.0, "start": start.0}))
        })();
        if follow && open.is_some_and(|q| s.project.sequence(q).is_some()) {
            s.state.active_sequence = open;
        }
        r
    })
}

/// The `skills` parameter: skill names (at most 9); absent is none.
fn skills_p(cmd: &str, p: &Value) -> Result<Vec<String>> {
    let Some(v) = p.get("skills") else { return Ok(Vec::new()) };
    let list = v.as_array().ok_or_else(|| bad(cmd, "skills is a list of skill names"))?;
    let mut out: Vec<String> = Vec::new();
    for item in list {
        let name = item.as_str().map(str::trim).filter(|n| !n.is_empty() && n.len() <= 64).ok_or_else(|| bad(cmd, "each skill is a skill name"))?;
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    if out.len() > 9 {
        return Err(bad(cmd, "at most 9 skills"));
    }
    Ok(out)
}

/// The studio skills a drama can follow.
fn skills(s: &mut Session, p: &Value) -> Result<Value> {
    let r = session_job(
        s,
        "drama.skills",
        p,
        "Loading studio skills".into(),
        |c| c.drama_skills(),
        |st, list| {
            let n = list.len();
            st.drama.skills = Some(list);
            format!("{n} skills")
        },
    )?;
    if wait_p(p) {
        return Ok(json!({"job": r["job"], "skills": drama_state(s).drama.skills}));
    }
    Ok(r)
}

/// Activate studio skills for the open drama (`skills`, empty: the agent chooses).
fn set_skills(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.setSkills";
    let id = target(s, cmd, p)?;
    let chosen = skills_p(cmd, p)?;
    let n = chosen.len();
    let r = session_job(
        s,
        cmd,
        p,
        "Changing a drama's skills".into(),
        move |c| c.set_drama_skills(&id, &chosen),
        move |st, d| {
            st.drama.set_open(d);
            if n == 0 { "The agent chooses the skills".into() } else { format!("{n} skills on") }
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

/// Switch autopilot (`on`); off, every generation waits for the user's go-ahead.
fn autopilot(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.autopilot";
    let id = target(s, cmd, p)?;
    let on = bool_p(p, "on").ok_or_else(|| bad(cmd, "need `on`"))?;
    let r = session_job(
        s,
        cmd,
        p,
        "Switching autopilot".into(),
        move |c| c.set_drama_autopilot(&id, on),
        move |st, d| {
            st.drama.set_open(d);
            if on { "Autopilot on".into() } else { "Autopilot off".into() }
        },
    )?;
    if wait_p(p) {
        refollow(s);
    }
    Ok(r)
}

fn budget(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.budget";
    let id = target(s, cmd, p)?;
    let credits = p.get("maxCredits").and_then(Value::as_i64).filter(|c| (100..=200_000).contains(c)).ok_or_else(|| bad(cmd, "maxCredits is 100 to 200000"))?;
    session_job(
        s,
        cmd,
        p,
        "Changing a drama budget".into(),
        move |c| c.drama_budget(&id, credits),
        move |st, d| {
            st.drama.set_open(d);
            format!("Budget {credits}")
        },
    )
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.delete";
    let id = str_p(p, "id").ok_or_else(|| bad(cmd, "need `id`"))?.to_string();
    if drama_state(s).drama.open_id().as_deref() == Some(id.as_str()) {
        close(s, &json!({}))?;
    }
    let gone = id.clone();
    session_job(
        s,
        cmd,
        p,
        "Deleting a drama".into(),
        move |c| c.delete_drama(&id),
        move |st, ()| {
            if let Some(list) = st.drama.list.as_mut() {
                list.retain(|x| x.id != gone);
            }
            "Deleted".into()
        },
    )
}

/// What the open drama (or `id`) remembers.
fn memory(s: &mut Session, p: &Value) -> Result<Value> {
    let id = target(s, "drama.memory", p)?;
    let of = id.clone();
    session_job(
        s,
        "drama.memory",
        p,
        "Loading the drama's memory".into(),
        move |c| c.drama_memory(&id),
        move |st, m| {
            let n = m.len();
            st.drama.show_memory(&of, m);
            format!("{n} memories")
        },
    )
}

fn forget(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.forget";
    let id = str_p(p, "memoryId").ok_or_else(|| bad(cmd, "need `memoryId`"))?.to_string();
    let drama = target(s, cmd, p)?;
    let gone = id.clone();
    session_job(
        s,
        cmd,
        p,
        "Forgetting a memory".into(),
        move |c| c.drama_forget(&drama, &id),
        move |st, ()| {
            if let Some(m) = st.drama.memory.as_mut() {
                m.retain(|x| x.id != gone);
            }
            "Forgotten".into()
        },
    )
}

fn remember(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.remember";
    let text = str_p(p, "text").map(str::trim).filter(|t| t.chars().count() >= 3).ok_or_else(|| bad(cmd, "need `text`"))?.chars().take(300).collect::<String>();
    let id = target(s, cmd, p)?;
    let of = id.clone();
    session_job(
        s,
        cmd,
        p,
        "Remembering".into(),
        move |c| c.drama_remember(&id, &text).and_then(|()| c.drama_memory(&id)),
        move |st, m| {
            st.drama.show_memory(&of, m);
            "Remembered".into()
        },
    )
}

/// Bring a drama's media (a take, a scene cut, the final, a cast picture) into the project:
/// `then` `play` (Source monitor, the default) or `place` (at the playhead).
fn use_media(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.use";
    let url = str_p(p, "url").filter(|u| u.starts_with("https://") || u.starts_with("http://")).ok_or_else(|| bad(cmd, "need an http(s) `url`"))?.to_string();
    let then = str_p(p, "then").unwrap_or("play");
    if !matches!(then, "play" | "place") {
        return Err(bad(cmd, "then is play or place"));
    }
    let kind = zorg::upload_type(url.split(['?', '#']).next().unwrap_or(&url)).map_or(MediaKind::Video, |(_, k)| k);
    let known = drama_state(s).imported.get(&url).copied().filter(|i| s.project.items.contains_key(&filmcraft_project::ItemId(*i)));
    if let Some(item) = known {
        let r = match then {
            "place" => crate::zorg_studio::has_seq_place(s, &json!({"item": item}))?,
            _ => s.execute("source.open", json!({"item": item}))?,
        };
        return Ok(json!({"job": null, "item": item, "result": r}));
    }
    let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| {
        let st = drama_state(s);
        let open = st.drama.open.as_ref();
        // what it is in the drama ("Final cut · The Last Cup"), else the drama's title and the file's name
        open.and_then(|d| d.name_of(&url)).unwrap_or_else(|| {
            let title = open.map(|d| d.summary.label()).unwrap_or_else(|| "Drama".into());
            format!("{title} · {}", url.split(['?', '#']).next().unwrap_or(&url).rsplit('/').next().unwrap_or("clip"))
        })
    });
    let mut q = json!({"assets": [{"url": url, "name": name, "kind": kind.id()}], "then": then});
    if let Some(w) = p.get("wait") {
        q["wait"] = w.clone();
    }
    crate::zorg_studio::import_assets(s, &q)
}

fn snapshot(s: &mut Session, _: &Value) -> Result<Value> {
    let st = drama_state(s);
    Ok(json!({"drama": st.drama, "media": st.media}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec("drama.list", "List Dramas", r#"{"skip":n?,"wait":bool?}"#, list, false),
        spec("drama.open", "Open Drama", r#"{"id":str,"follow":bool?,"wait":bool?}"#, open, false),
        spec("drama.follow", "Follow Drama Live", "{}", follow, false),
        spec("drama.refresh", "Refresh Drama", r#"{"id":str?,"wait":bool?}"#, refresh, false),
        spec("drama.close", "Close Drama", "{}", close, false),
        spec(
            "drama.create",
            "Start a Drama",
            r#"{"brief":str,"aspectRatio":"9:16|16:9|1:1"?,"seconds":15..600?,"language":str?,"autopilot":bool?,"music":bool?,"resolution":"768P|2K"?,"maxTakes":1..3?,"videoModel":"minimax-h3|gemini-omni"?,"memory":[str]|str?,"maxCredits":n?,"skills":[str]?,"attachments":[{"jobId"|"url"|"path"|"item",...}]?,"wait":bool?}"#,
            create,
            false,
        ),
        spec("drama.approve", "Approve Drama Plan", r#"{"id":str?,"wait":bool?}"#, approve, false),
        spec("drama.resume", "Resume Drama", r#"{"id":str?,"wait":bool?}"#, resume, false),
        spec("drama.pause", "Pause Drama", r#"{"id":str?,"wait":bool?}"#, pause, false),
        spec("drama.redirect", "Redirect Drama", r#"{"text":str,"attachments":[{"jobId"|"url"|"path"|"item",...}]?,"id":str?,"wait":bool?}"#, redirect, false),
        spec("drama.cancel", "Stop Drama", r#"{"id":str?,"wait":bool?}"#, cancel, false),
        spec("drama.replan", "Revise Drama Plan", r#"{"text":str?,"id":str?,"wait":bool?}"#, replan, false),
        spec("drama.note", "Direct Drama", r#"{"text":str,"attachments":[{"jobId"|"url"|"path"|"item",...}]?,"id":str?,"wait":bool?}"#, note, false),
        spec(
            "drama.go.approve",
            "Approve Drama Generation",
            r#"{"key":str,"prompt":str?,"references":[str]?,"seconds":4..15?,"id":str?,"wait":bool?}"#,
            go_approve,
            false,
        ),
        spec(
            "drama.go.revise",
            "Change Drama Generation",
            r#"{"key":str,"text":str,"attachments":[{"jobId"|"url"|"path"|"item",...}]?,"id":str?,"wait":bool?}"#,
            go_revise,
            false,
        ),
        spec("drama.go.approveAll", "Approve All Drama Generations", r#"{"id":str?,"wait":bool?}"#, go_approve_all, false),
        spec("drama.autopilot", "Drama Autopilot", r#"{"on":bool,"id":str?,"wait":bool?}"#, autopilot, false),
        spec("drama.budget", "Set Drama Budget", r#"{"maxCredits":n,"id":str?,"wait":bool?}"#, budget, false),
        spec("drama.delete", "Delete Drama", r#"{"id":str,"wait":bool?}"#, delete, false),
        spec("drama.skills", "Drama Studio Skills", r#"{"wait":bool?}"#, skills, false),
        spec("drama.maxTakes", "Drama Takes per Shot", r#"{"maxTakes":1..3,"id":str?,"wait":bool?}"#, max_takes, false),
        spec("drama.layOut", "Put Drama on Timeline", r#"{"id":str?,"follow":bool=false,"create":bool=true}"#, lay_out, true),
        spec("drama.setSkills", "Set Drama Skills", r#"{"skills":[str],"id":str?,"wait":bool?}"#, set_skills, false),
        spec("drama.library", "Drama Studio Generations", r#"{"kind":"image|video|audio|all"?,"search":str?,"skip":n?,"wait":bool?}"#, library, false),
        spec("drama.memory", "Drama Memory", r#"{"id":str?,"wait":bool?}"#, memory, false),
        spec("drama.forget", "Forget Drama Memory", r#"{"memoryId":str,"id":str?,"wait":bool?}"#, forget, false),
        spec("drama.remember", "Add Drama Memory", r#"{"text":str,"id":str?,"wait":bool?}"#, remember, false),
        spec("drama.use", "Use Drama Media", r#"{"url":str,"name":str?,"then":"play|place"?,"wait":bool?}"#, use_media, true),
        spec("drama.state", "Drama Studio State", "{}", snapshot, false),
    ]
}

#[cfg(not(feature = "zorg"))]
impl crate::zorg_studio::NoClient {
    pub(crate) fn dramas(&mut self, _: u64, _: u64) -> zorg::Result<Vec<Summary>> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama(&mut self, _: &str) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn create_drama(&mut self, _: &NewDrama) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_action(&mut self, _: &str, _: &str) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn replan_drama(&mut self, _: &str, _: &str) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn redirect_drama(&mut self, _: &str, _: &str, _: &[Attachment]) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn approve_proposal(&mut self, _: &str, _: &str, _: &Value) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn revise_proposal(&mut self, _: &str, _: &str, _: &str, _: &[Attachment]) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn approve_all_proposals(&mut self, _: &str) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn set_drama_autopilot(&mut self, _: &str, _: bool) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_note(&mut self, _: &str, _: &str, _: &[Attachment]) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_library(&mut self, _: Option<&str>, _: &str, _: u64) -> zorg::Result<(Vec<LibraryItem>, bool)> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn set_drama_max_takes(&mut self, _: &str, _: u32) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_skills(&mut self) -> zorg::Result<Vec<SkillInfo>> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn set_drama_skills(&mut self, _: &str, _: &[String]) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_budget(&mut self, _: &str, _: i64) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn delete_drama(&mut self, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_memory(&mut self, _: &str) -> zorg::Result<Vec<Memory>> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_remember(&mut self, _: &str, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_forget(&mut self, _: &str, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn follow_drama(&mut self, _: &str, _: u64, _: &std::sync::atomic::AtomicBool, _: &mut dyn FnMut(StreamItem)) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: u64, kind: &str, agent: Option<&str>) -> StreamItem {
        StreamItem::Event(Event {
            seq,
            kind: kind.into(),
            message: format!("{kind} {seq}"),
            data: agent.map_or(json!({}), |a| json!({"agent": a})),
            at: String::new(),
        })
    }

    /// A finished drama `id` of two one-shot scenes and a score, in a session with the demo open.
    fn finished_drama(s: &Session, id: &str) -> Drama {
        let d: Drama = serde_json::from_value(json!({
            "id": id, "title": format!("Kova {id}"), "status": "completed",
            "settings": {"aspect_ratio": "9:16"},
            "scene_order": ["s1", "s2"],
            "plan": {"scenes": [{"id": "s1", "title": "Hero"}, {"id": "s2", "title": "Run"}]},
            "cast": {"maya": {"kind": "character", "name": "Maya", "url": "https://x/maya.png", "voice_url": "https://x/maya.wav"}},
            "scenes": {
                "s1": {"plan": {"shots": [{"id": "a"}]}, "shots": {"a": {"video_url": format!("https://x/{id}a.png"), "attempts": 1}}},
                "s2": {"plan": {"shots": [{"id": "b"}]}, "shots": {"b": {"video_url": format!("https://x/{id}b.png"), "attempts": 1}}}
            },
            "music_url": format!("https://x/{id}score.wav")
        }))
        .unwrap_or_default();
        drama_state(s).drama.open = Some(d.clone());
        d
    }

    fn demo_session() -> Session {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        s
    }

    fn download(s: &Session, dir: &std::path::Path, url: &str) {
        let path = dir.join(url.rsplit('/').next().unwrap_or("f"));
        if url.ends_with(".png") {
            image::RgbaImage::from_pixel(64, 36, image::Rgba([40, 120, 200, 255])).save(&path).unwrap();
        } else {
            std::fs::write(&path, crate::voiceover::write_wav_f32(&vec![0.0; 48_000], 48_000)).unwrap();
        }
        drama_state(s).media.insert(url.into(), path.to_string_lossy().into_owned());
    }

    fn v1_names(s: &Session) -> Vec<String> {
        let q = s.active_sequence().unwrap();
        q.video_tracks[0].items.iter().map(|c| s.project.item(c.item).unwrap().name.clone()).collect()
    }

    #[test]
    fn put_on_timeline_waits_for_every_shot_then_appends_the_drama_in_story_order() {
        let mut s = demo_session();
        let dir = crate::media_test_util::tmp_dir("drama-put");
        finished_drama(&s, "one");
        let seq = s.state.active_sequence;
        let before = s.active_sequence().unwrap().video_tracks[0].items.iter().map(|c| c.end()).max().unwrap();
        for u in ["https://x/oneb.png", "https://x/onescore.wav"] {
            download(&s, &dir, u);
        }
        let r = s.execute("drama.layOut", json!({})).unwrap();
        assert_eq!((r["placed"].clone(), r["waiting"].clone()), (json!(0), json!(1)), "a missing shot holds the whole drama back: {r}");

        download(&s, &dir, "https://x/onea.png");
        let r = s.execute("drama.layOut", json!({})).unwrap();
        assert_eq!(s.state.active_sequence, seq, "it goes on the open timeline, no new one: {r}");
        let q = s.active_sequence().unwrap();
        let shots: Vec<_> = q.video_tracks[0].items.iter().filter(|c| c.start >= before).collect();
        assert_eq!(shots.len(), 2, "both shots, after what was already there");
        assert!(shots[0].start >= before && shots[0].end() <= shots[1].start, "back to back, in order");
        let names = v1_names(&s);
        let new: Vec<&String> = names.iter().rev().take(2).collect();
        assert!(new[1].starts_with("Scene 1") && new[0].starts_with("Scene 2"), "story order: {names:?}");
        assert!(q.audio_tracks[1].items.iter().any(|c| c.start == shots[0].start), "the score starts under the drama's first shot");
        assert!(q.video_tracks.iter().all(|t| t.items.iter().all(|c| !s.project.item(c.item).unwrap().name.contains("Maya"))), "no reference sheets");

        let undo = s.history.undo.len();
        let again = s.execute("drama.layOut", json!({})).unwrap();
        assert!(again["skipped"].is_string() && s.history.undo.len() == undo, "put on once: {again}");
    }

    #[test]
    fn dramas_put_on_one_after_another_play_one_after_another() {
        let mut s = demo_session();
        let dir = crate::media_test_util::tmp_dir("drama-put-two");
        for id in ["one", "two"] {
            finished_drama(&s, id);
            for part in ["a.png", "b.png", "score.wav"] {
                download(&s, &dir, &format!("https://x/{id}{part}"));
            }
            s.execute("drama.layOut", json!({})).unwrap();
        }
        let q = s.active_sequence().unwrap();
        // each drama's files come from its own bin, so the two dramas' shots are different clips
        let of = |id: &str| -> Vec<&filmcraft_project::TrackItem> {
            q.video_tracks[0].items.iter().filter(|c| in_bin(&s, &format!("Drama · Kova {id}"), c.item)).collect()
        };
        assert_eq!((of("one").len(), of("two").len()), (2, 2), "both dramas, two shots each");
        let one = of("one").iter().map(|c| c.end()).max().unwrap();
        let two = of("two").iter().map(|c| c.start).min().unwrap();
        assert!(two >= one, "the second drama starts where the first ends");
    }

    #[test]
    fn shots_go_on_as_they_arrive_and_keep_filling_the_dramas_timeline_after_you_switch() {
        let mut s = demo_session();
        let dir = crate::media_test_util::tmp_dir("drama-follow");
        let mut d = finished_drama(&s, "one");
        d.summary.status = "shooting".into();
        drama_state(&s).drama.open = Some(d);
        let seq = s.state.active_sequence.unwrap();
        let follow = json!({"follow": true, "create": true});

        download(&s, &dir, "https://x/onea.png");
        let r = s.execute("drama.layOut", follow.clone()).unwrap();
        assert_eq!(r["placed"], json!(1), "the first shot goes on as soon as it is here: {r}");
        let first = v1_names(&s).last().cloned().unwrap();
        assert!(first.starts_with("Scene 1"));

        // the user opens another timeline; the drama keeps filling its own
        let other = filmcraft_project::ItemId(s.execute("file.newSequence", json!({"name": "Other"})).unwrap()["sequence"].as_u64().unwrap());
        s.state.active_sequence = Some(other);
        for u in ["https://x/oneb.png", "https://x/onescore.wav"] {
            download(&s, &dir, u);
        }
        let r = s.execute("drama.layOut", follow.clone()).unwrap();
        assert_eq!((r["placed"].clone(), r["sequence"].clone()), (json!(2), json!(seq.0)), "the next shot and the score, on the drama's timeline: {r}");
        assert_eq!(s.state.active_sequence, Some(other), "the timeline you opened stays open");
        assert!(s.project.sequence(other).unwrap().video_tracks.iter().all(|t| t.items.is_empty()), "nothing lands on the other timeline");
        s.state.active_sequence = Some(seq);
        let names = v1_names(&s);
        let at = names.iter().position(|n| *n == first).unwrap();
        assert!(names[at + 1].starts_with("Scene 2"), "right after the first shot, in story order: {names:?}");

        let again = s.execute("drama.layOut", follow).unwrap();
        assert_eq!(again["placed"], json!(0), "a shot is never placed twice: {again}");
    }

    #[test]
    fn browsing_a_finished_drama_that_is_on_no_timeline_adds_nothing() {
        let mut s = demo_session();
        let dir = crate::media_test_util::tmp_dir("drama-browse");
        finished_drama(&s, "one");
        for part in ["a.png", "b.png", "score.wav"] {
            download(&s, &dir, &format!("https://x/one{part}"));
        }
        let undo = s.history.undo.len();
        let r = s.execute("drama.layOut", json!({"follow": true, "create": false})).unwrap();
        assert!(r["skipped"].is_string() && s.history.undo.len() == undo, "{r}");
    }

    fn in_bin(s: &Session, bin: &str, item: filmcraft_project::ItemId) -> bool {
        s.project.root.children.iter().any(|c| match c {
            filmcraft_project::BinEntry::Bin(b) => b.name == bin && b.children.iter().any(|e| matches!(e, filmcraft_project::BinEntry::Item(i) if *i == item)),
            filmcraft_project::BinEntry::Item(_) => false,
        })
    }

    #[test]
    fn with_no_timeline_open_put_on_timeline_makes_one_at_the_dramas_aspect() {
        let mut s = demo_session();
        s.state.active_sequence = None;
        let dir = crate::media_test_util::tmp_dir("drama-put-new");
        finished_drama(&s, "one");
        for part in ["a.png", "b.png", "score.wav"] {
            download(&s, &dir, &format!("https://x/one{part}"));
        }
        s.execute("drama.layOut", json!({})).unwrap();
        let q = s.active_sequence().expect("a timeline was made");
        assert_eq!((q.settings.width, q.settings.height), (1080, 1920), "9:16");
        assert_eq!(q.video_tracks[0].items.len(), 2);
    }

    fn delta(agent: &str, kind: &str, text: &str) -> StreamItem {
        StreamItem::Delta { agent: agent.into(), kind: kind.into(), text: text.into() }
    }

    #[test]
    fn the_list_row_follows_the_open_drama_when_it_pauses() {
        let mut d = DramaState::default();
        let shooting =
            Summary { id: "d1".into(), status: "shooting".into(), detail: "Pausing after the current step".into(), running: true, ..Default::default() };
        d.list = Some(vec![shooting.clone()]);
        d.open = Some(Drama { summary: shooting, ..Default::default() });
        d.apply(StreamItem::Progress(Progress {
            status: "paused".into(),
            detail: "Paused: tell me what to change, or resume".into(),
            running: Some(false),
            ..Default::default()
        }));
        d.apply(StreamItem::End { status: "paused".into() });
        let row = &d.list.as_ref().unwrap()[0];
        assert_eq!((row.status.as_str(), row.running), ("paused", false), "the list shows the drama paused, not still shooting");
        assert!(row.detail.starts_with("Paused"));
    }

    #[test]
    fn a_memory_loaded_for_one_drama_never_shows_on_another() {
        let mut d = DramaState::default();
        let old = |id: &str| Drama { summary: Summary { id: id.into(), ..Default::default() }, ..Default::default() };
        let rama = vec![Memory { id: "m1".into(), text: "Target total duration is around 60 seconds.".into(), ..Default::default() }];
        d.set_open(old("rama"));
        d.show_memory("rama", rama.clone());
        assert_eq!(d.memory.as_ref(), Some(&rama));
        // a new drama opens; the old drama's load lands late
        d.set_open(old("layla"));
        d.show_memory("rama", rama);
        assert!(d.memory.is_none(), "the new drama does not show the old drama's memory");
    }

    #[test]
    fn a_reconnect_does_not_repeat_events() {
        let mut d = DramaState::default();
        for item in [ev(1, "user", None), ev(2, "phase", None), ev(2, "phase", None), ev(1, "user", None), ev(3, "plan", None)] {
            d.apply(item);
        }
        assert_eq!(d.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(d.stale, "a new plan means the record is fetched again");
    }

    #[test]
    fn streamed_thinking_grows_until_the_whole_thought_is_saved() {
        let mut d = DramaState::default();
        d.apply(delta("showrunner", "thought", "Consider"));
        d.apply(delta("showrunner", "thought", "ing the hook"));
        d.apply(delta("shot_director", "text", "Composing"));
        assert_eq!(d.live.len(), 2);
        assert_eq!(d.live[0].text, "Considering the hook");

        d.apply(ev(5, "thought", Some("showrunner")));
        assert_eq!(d.live.len(), 1, "the saved thought replaces its live copy");
        assert_eq!(d.live[0].agent, "shot_director");
    }

    #[test]
    fn live_text_stays_bounded() {
        let mut d = DramaState::default();
        for _ in 0..200 {
            d.apply(delta("showrunner", "thought", &"é".repeat(100)));
        }
        assert!(d.live.iter().map(|l| l.text.len()).sum::<usize>() <= MAX_LIVE_CHARS + 2);
    }

    #[test]
    fn the_end_of_a_run_stops_live_text_and_marks_the_drama_idle() {
        let mut d = DramaState {
            open: Some(Drama { summary: Summary { id: "a".into(), running: true, ..Summary::default() }, ..Drama::default() }),
            ..DramaState::default()
        };
        d.apply(delta("reviewer", "thought", "Looking"));
        d.apply(StreamItem::End { status: "completed".into() });
        assert!(d.live.is_empty());
        let open = d.open.as_ref().map(|o| (o.summary.status.as_str(), o.summary.running));
        assert_eq!(open, Some(("completed", false)));
    }
}
