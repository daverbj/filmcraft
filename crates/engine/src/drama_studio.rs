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
//! `drama.approve` (when it waits for plan approval), `drama.resume`, `drama.cancel` and
//! `drama.budget`. `drama.memory` lists what the service remembers about the user's taste
//! across dramas; `drama.forget` / `drama.remember` edit it. `drama.use` brings a take, a scene
//! cut or the final into the `Direct Studio` bin and plays or places it.
//!
//! The state lives in [`ZorgState::drama`](crate::zorg_studio::ZorgState) beside Direct Studio's,
//! sharing its account, preview cache and imports. `drama.state` reports everything the panel shows.

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use filmcraft_zorg::drama::{Drama, Event, Memory, NewDrama, Progress, StreamItem, Summary};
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
    pub last_error: Option<String>,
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
                }
                self.progress = Some(p);
            }
            StreamItem::End { status } => {
                if let Some(d) = self.open.as_mut() {
                    d.summary.status = status;
                    d.summary.running = false;
                }
                self.live.clear();
                self.stale = true;
            }
        }
    }

    /// Open `d`: a fresh log (unless it is the drama already open).
    fn set_open(&mut self, d: Drama) {
        if self.open_id().as_deref() != Some(d.summary.id.as_str()) {
            self.events.clear();
            self.live.clear();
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
    let job = new_job(s, "Following a drama".into());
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
        st.drama.following.take()
    };
    if let Some(j) = job.and_then(|j| s.jobs.iter().find(|x| x.id == j)) {
        j.progress.cancel.store(true, Ordering::Relaxed);
    }
    Ok(json!({"closed": true}))
}

fn create(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.create";
    let brief = str_p(p, "brief").map(str::trim).filter(|b| b.chars().count() >= 3).ok_or_else(|| bad(cmd, "write a brief of at least a few words"))?;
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
        brief: brief.chars().take(8000).collect(),
        aspect_ratio: aspect.to_string(),
        target_seconds: seconds as u32,
        language: str_p(p, "language").unwrap_or("English").chars().take(40).collect(),
        autopilot: bool_p(p, "autopilot").unwrap_or(true),
        music: bool_p(p, "music").unwrap_or(true),
        max_credits,
    };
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
        move |c| c.create_drama(&new),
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
    session_job(s, cmd, p, "Sending direction".into(), move |c| c.drama_note(&id, &text), |_, ()| "Sent".into())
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

fn memory(s: &mut Session, p: &Value) -> Result<Value> {
    session_job(
        s,
        "drama.memory",
        p,
        "Loading Drama Studio memory".into(),
        |c| c.drama_memory(),
        |st, m| {
            let n = m.len();
            st.drama.memory = Some(m);
            format!("{n} memories")
        },
    )
}

fn forget(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "drama.forget";
    let id = str_p(p, "id").ok_or_else(|| bad(cmd, "need `id`"))?.to_string();
    let gone = id.clone();
    session_job(
        s,
        cmd,
        p,
        "Forgetting a memory".into(),
        move |c| c.drama_forget(&id),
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
    session_job(
        s,
        cmd,
        p,
        "Remembering".into(),
        move |c| c.drama_remember(&text).and_then(|()| c.drama_memory()),
        |st, m| {
            st.drama.memory = Some(m);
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
        let title = drama_state(s).drama.open.as_ref().map(|d| d.summary.label()).unwrap_or_else(|| "Drama".into());
        format!("{title} {}", url.rsplit('/').next().unwrap_or("clip"))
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
            r#"{"brief":str,"aspectRatio":"9:16|16:9|1:1"?,"seconds":15..600?,"language":str?,"autopilot":bool?,"music":bool?,"maxCredits":n?,"wait":bool?}"#,
            create,
            false,
        ),
        spec("drama.approve", "Approve Drama Plan", r#"{"id":str?,"wait":bool?}"#, approve, false),
        spec("drama.resume", "Resume Drama", r#"{"id":str?,"wait":bool?}"#, resume, false),
        spec("drama.cancel", "Stop Drama", r#"{"id":str?,"wait":bool?}"#, cancel, false),
        spec("drama.replan", "Revise Drama Plan", r#"{"text":str?,"id":str?,"wait":bool?}"#, replan, false),
        spec("drama.note", "Direct Drama", r#"{"text":str,"id":str?,"wait":bool?}"#, note, false),
        spec("drama.budget", "Set Drama Budget", r#"{"maxCredits":n,"id":str?,"wait":bool?}"#, budget, false),
        spec("drama.delete", "Delete Drama", r#"{"id":str,"wait":bool?}"#, delete, false),
        spec("drama.memory", "Drama Studio Memory", r#"{"wait":bool?}"#, memory, false),
        spec("drama.forget", "Forget Drama Memory", r#"{"id":str,"wait":bool?}"#, forget, false),
        spec("drama.remember", "Add Drama Memory", r#"{"text":str,"wait":bool?}"#, remember, false),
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
    pub(crate) fn drama_note(&mut self, _: &str, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_budget(&mut self, _: &str, _: i64) -> zorg::Result<Drama> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn delete_drama(&mut self, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_memory(&mut self) -> zorg::Result<Vec<Memory>> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_remember(&mut self, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn drama_forget(&mut self, _: &str) -> zorg::Result<()> {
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

    fn delta(agent: &str, kind: &str, text: &str) -> StreamItem {
        StreamItem::Delta { agent: agent.into(), kind: kind.into(), text: text.into() }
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
