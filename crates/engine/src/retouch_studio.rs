//! Retouch Studio: an AI editor (on the Zorg service) that edits the user's clips.
//!
//! `retouch.send` asks for an edit with what the editor shows (the selected clips, the clip at the
//! playhead, the active sequence) and follows the session's log in the background. The agent asks
//! the editor for actions ([`Action`]); those that touch the project run on the main thread through
//! `retouch.pump` (the panel calls it every frame while actions wait): an allowlisted editor command,
//! uploading a clip's media for an AI edit, or bringing a finished edit in (it replaces the clip, or is
//! placed above or after it). Each action is answered to the agent with its result or its error.
//!
//! Commands: `retouch.models`, `retouch.setModel {model}`, `retouch.new`, `retouch.send {text}`,
//! `retouch.stop`, `retouch.pump`, `retouch.context`, `retouch.state`; conversations:
//! `retouch.sessions`, `retouch.open {id}`, `retouch.rename {id?, title}`, `retouch.delete {id}`;
//! proposed cuts (the agent suggests, the user decides): `retouch.proposeCuts`, `retouch.toggleCut
//! {index}`, `retouch.applyCuts`, `retouch.discardCuts`; references the user attaches to the next
//! request (images, videos or sounds the agent may give an AI edit to follow), from their ZorgSocial
//! media (`retouch.library {kind?, search?, more?}`) or from the computer: `retouch.addReference {url,
//! name, kind} | {path}`, `retouch.noteReference {id, note}`, `retouch.removeReference {id}`,
//! `retouch.clearReferences`. A file from the computer is uploaded only if the agent uses it, and the
//! agent can upload no other file of the computer.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use filmcraft_zorg::retouch::{Action, Approval, ModelInfo, RetouchEvent, RetouchSession, allowed};
use filmcraft_zorg::{self as zorg};

use crate::commands::{CommandSpec, bad, str_p};
use crate::narration::{finish, new_job, spawn};
use crate::zorg_studio::{Net, Shared, ZorgState, err_text, lock, session_job, signed_in, spec, state, with_client};
use crate::{Result, Session};

/// Ticks per second (`filmcraft_time::Tick`).
const TICKS: f64 = 254_016_000_000.0;
/// How often the session's log is read while the agent works.
const POLL: Duration = Duration::from_millis(600);
/// How long the log is retried after the connection to the service drops (a network hiccup, the
/// service restarting) before the conversation is given up on.
const RECONNECT_FOR: Duration = Duration::from_secs(30 * 60);
/// Shown while the connection is lost; cleared when it is back.
pub const RECONNECTING: &str = "Lost the connection to Zorg. Reconnecting…";
/// Label of the background job that follows a session (see [`crate::Job::is_background`]).
pub const FOLLOW_LABEL: &str = "Following Retouch Studio";
/// The bin finished edits are imported into.
const BIN: &str = "Retouch Studio";
/// Clips of the sequence described to the agent (the rest are counted).
const MAX_CLIPS: usize = 120;
/// Events kept for the panel.
const MAX_EVENTS: usize = 1_000;

/// A cut the agent proposes: a range of the sequence, marked on the timeline until the user applies
/// or discards the proposal. `keep` is a cut the user unticked (it stays in the edit).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cut {
    pub start: u64,
    pub end: u64,
    pub label: String,
    pub keep: bool,
    #[serde(skip)]
    pub marker: Option<u64>,
}

impl Cut {
    pub fn seconds(&self) -> f64 {
        (self.end.saturating_sub(self.start)) as f64 / TICKS
    }
}

/// Colour of a proposed cut's marker.
const CUT_COLOR: &str = "#E5484D";
/// A proposed cut left for the user to decide (not ticked): marked, in amber.
const CHECK_COLOR: &str = "#F5A524";

/// At most this many references go with a request (MiniMax takes 9 images; Gemini Omni 6).
pub const MAX_REFERENCES: usize = 9;

/// Media the user attaches to the next request: one of their ZorgSocial files (`url`), or a file
/// of the computer (`path`, uploaded only when the agent uses it).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    /// "r1", "r2"… (stable while the editor runs).
    pub id: String,
    pub name: String,
    /// "image", "video" or "audio".
    pub kind: String,
    pub url: Option<String>,
    pub path: Option<String>,
    /// What it is for, in the user's words ("her jacket", "this voice").
    pub note: String,
}

impl Reference {
    /// As the agent reads it (never the computer's path).
    pub fn to_context(&self) -> Value {
        let mut v = json!({"id": self.id, "name": self.name, "kind": self.kind, "from": if self.url.is_some() { "zorgsocial" } else { "computer" }});
        if let Some(u) = &self.url {
            v["url"] = json!(u);
        }
        if !self.note.is_empty() {
            v["note"] = json!(self.note);
        }
        v
    }
}

/// A finished edit downloaded and waiting to be placed (main thread).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Ready {
    pub action: String,
    pub path: String,
    pub clip: u64,
    pub how: String,
    pub url: String,
}

/// Everything Retouch Studio shows.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetouchState {
    pub models: Vec<ModelInfo>,
    /// The user's conversations, once listed (most recent first).
    pub sessions: Option<Vec<RetouchSession>>,
    /// The chosen model (the session's, or the one the next session starts on).
    pub model: String,
    pub session: Option<RetouchSession>,
    pub events: Vec<RetouchEvent>,
    pub last_seq: u64,
    /// The agent is working on a request.
    pub running: bool,
    /// Actions the agent asked for, to run on the main thread.
    #[serde(skip)]
    pub pending: VecDeque<(String, Action)>,
    /// Downloaded edits to place (main thread).
    #[serde(skip)]
    pub ready: VecDeque<Ready>,
    #[serde(skip)]
    pub seen: HashSet<String>,
    /// The job following the session.
    #[serde(skip)]
    pub following: Option<u64>,
    /// An opened conversation whose turn is still under way: follow it again (`retouch.resume`).
    #[serde(skip)]
    pub resume: bool,
    pub error: Option<String>,
    /// Cuts proposed for the user's go-ahead (marked on the timeline meanwhile).
    pub cuts: Vec<Cut>,
    /// What the proposal is ("Pauses longer than 0.6 s"), for the panel.
    pub cuts_title: String,
    /// Paid AI steps waiting for the user to approve their estimated credits.
    pub approvals: Vec<Approval>,
    /// Media attached to the next request.
    pub references: Vec<Reference>,
    /// The last reference id given out.
    #[serde(skip)]
    pub next_reference: u64,
    /// Files of the computer sent as references, by reference id: the only files of the computer the
    /// agent may upload besides the clips it edits.
    #[serde(skip)]
    pub sent_files: std::collections::HashMap<String, String>,
    /// The user's ZorgSocial media, as listed for picking references (newest first).
    pub library: Vec<zorg::MediaJob>,
    pub library_more: bool,
    /// The kind ("" for all) and search the library was listed for.
    pub library_kind: String,
    pub library_search: String,
    /// Previews of the library, downloaded: picture URL -> the small copy the list shows, and the
    /// original the large view shows.
    pub library_thumbs: std::collections::HashMap<String, String>,
    pub library_full: std::collections::HashMap<String, String>,
    /// The latest preview request: an older one stops when a newer starts.
    #[serde(skip)]
    pub library_thumbs_gen: u64,
    #[serde(skip)]
    pub library_thumbs_failed: HashSet<String>,
    #[serde(skip)]
    pub library_thumbs_busy: bool,
}

/// What stays when another conversation opens or a new one starts: the model list, the conversation
/// list, proposed cuts (on the timeline), the references waiting for the next request and the media
/// listed to pick them from.
fn carry(from: &mut RetouchState) -> RetouchState {
    RetouchState {
        models: std::mem::take(&mut from.models),
        sessions: from.sessions.take(),
        cuts: std::mem::take(&mut from.cuts),
        cuts_title: std::mem::take(&mut from.cuts_title),
        references: std::mem::take(&mut from.references),
        next_reference: from.next_reference,
        sent_files: std::mem::take(&mut from.sent_files),
        library: std::mem::take(&mut from.library),
        library_more: from.library_more,
        library_kind: std::mem::take(&mut from.library_kind),
        library_search: std::mem::take(&mut from.library_search),
        library_thumbs: std::mem::take(&mut from.library_thumbs),
        library_full: std::mem::take(&mut from.library_full),
        library_thumbs_gen: from.library_thumbs_gen,
        library_thumbs_failed: std::mem::take(&mut from.library_thumbs_failed),
        library_thumbs_busy: from.library_thumbs_busy,
        ..RetouchState::default()
    }
}

impl RetouchState {
    /// Show an opened conversation: its log and its model. Its actions were answered when they were
    /// asked: they are shown, never run again.
    pub fn load(&mut self, session: RetouchSession, events: Vec<RetouchEvent>) {
        // only a turn still under way can wait for an answer
        let waiting = session.running || session.status == "waiting_editor";
        *self = RetouchState { model: session.model.clone(), session: Some(session), ..carry(self) };
        for e in &events {
            if let Some((id, action)) = e.action() {
                // an approval nobody answered yet (the agent still waits for it) is asked again
                if let Action::Approval(a) = action
                    && waiting
                    && !events.iter().any(|x| x.seq > e.seq && x.data["action_id"].as_str() == Some(id.as_str()))
                {
                    self.approvals.push(a);
                }
                self.seen.insert(id);
            }
        }
        self.last_seq = events.last().map_or(0, |e| e.seq);
        self.events = events;
        self.resume = waiting;
    }

    /// Whether actions wait for `retouch.pump`.
    pub fn has_work(&self) -> bool {
        !self.pending.is_empty() || !self.ready.is_empty()
    }

    /// Take in new log entries; actions not seen before are queued for the main thread.
    fn take(&mut self, events: Vec<RetouchEvent>) {
        for e in events {
            if e.seq <= self.last_seq {
                continue;
            }
            // the service's copy of the request replaces the one shown as it was sent
            if e.kind == "user" {
                self.events.retain(|x| !x.data["local"].as_bool().unwrap_or(false));
            }
            self.last_seq = e.seq;
            if let Some((id, action)) = e.action()
                && self.seen.insert(id.clone())
            {
                self.pending.push_back((id, action));
            }
            self.events.push(e);
        }
        if self.events.len() > MAX_EVENTS {
            let cut = self.events.len() - MAX_EVENTS;
            self.events.drain(..cut);
        }
    }
}

/// The attached references as sent with a request, and the attachment cleared (their files stay
/// uploadable for the rest of the conversation).
fn take_references(st: &mut RetouchState) -> Vec<Value> {
    let refs = std::mem::take(&mut st.references);
    st.sent_files.extend(refs.iter().filter_map(|r| r.path.clone().map(|p| (r.id.clone(), p))));
    refs.iter().map(Reference::to_context).collect()
}

fn rs(s: &Session) -> std::sync::MutexGuard<'_, ZorgState> {
    state(s)
}

// ---------------------------------------------------------------------------------------------
// What the editor shows

fn secs(ticks: &Value) -> f64 {
    ticks.as_f64().map_or(0.0, |t| (t / TICKS * 1000.0).round() / 1000.0)
}

/// The active sequence's clips as the agent reads them (`sequence.inspect` without effects).
fn clips(s: &mut Session) -> (Value, Vec<Value>) {
    let Ok(seq) = s.execute("sequence.inspect", json!({})) else { return (Value::Null, Vec::new()) };
    let mut out = Vec::new();
    for (kind, letter) in [("video", "V"), ("audio", "A")] {
        for (n, track) in seq[kind].as_array().into_iter().flatten().enumerate() {
            for it in track["items"].as_array().into_iter().flatten() {
                out.push(json!({
                    "clip": it["clip"], "name": it["name"], "track": format!("{letter}{}", n + 1), "item": it["item"],
                    "start": secs(&it["start"]), "end": secs(&it["end"]),
                    "source_in": secs(&it["sourceIn"]), "source_out": secs(&it["sourceOut"]),
                    "speed": it["speed"], "enabled": it["enabled"],
                }));
            }
        }
    }
    (seq, out)
}

fn aspect(seq: &Value) -> &'static str {
    let (w, h) = (seq["settings"]["width"].as_f64().unwrap_or(16.0), seq["settings"]["height"].as_f64().unwrap_or(9.0));
    if (w - h).abs() < 1.0 {
        "1:1"
    } else if h > w {
        "9:16"
    } else {
        "16:9"
    }
}

/// The context sent with a request: the selected clips, the clip under the playhead, the sequence.
pub fn context(s: &mut Session) -> Value {
    let (seq, all) = clips(s);
    if seq.is_null() {
        return json!({"sequence": null, "note": "No sequence is open"});
    }
    let selected: HashSet<u64> = s.state.selection.iter().map(|c| c.0).collect();
    let playhead = s.playhead().0 as f64 / TICKS;
    let selection: Vec<&Value> = all.iter().filter(|c| c["clip"].as_u64().is_some_and(|id| selected.contains(&id))).collect();
    // the clip under the playhead on the highest enabled video track
    let under = all
        .iter()
        .filter(|c| c["track"].as_str().is_some_and(|t| t.starts_with('V')) && c["enabled"] != json!(false))
        .filter(|c| c["start"].as_f64().unwrap_or(0.0) <= playhead && playhead < c["end"].as_f64().unwrap_or(0.0))
        .max_by_key(|c| c["track"].as_str().and_then(|t| t[1..].parse::<u32>().ok()).unwrap_or(0));
    json!({
        "sequence": {"name": seq["name"], "duration": secs(&seq["duration"]), "clips": all.iter().take(MAX_CLIPS).collect::<Vec<_>>(), "more_clips": all.len().saturating_sub(MAX_CLIPS)},
        "aspect_ratio": aspect(&seq),
        "playhead": (playhead * 1000.0).round() / 1000.0,
        "selection": selection,
        "clip_at_playhead": under,
        "references": rs(s).retouch.references.iter().map(Reference::to_context).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------------------------
// Commands

fn models(s: &mut Session, p: &Value) -> Result<Value> {
    session_job(
        s,
        "retouch.models",
        p,
        "Loading Retouch Studio models".into(),
        |c| c.retouch_models(),
        |st, (items, default)| {
            let n = items.len();
            if st.retouch.model.is_empty() || !items.iter().any(|m| m.id == st.retouch.model) {
                st.retouch.model = st.retouch.session.as_ref().map_or(default, |x| x.model.clone());
            }
            st.retouch.models = items;
            format!("{n} models")
        },
    )
}

fn set_model(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.setModel";
    let model = str_p(p, "model").ok_or_else(|| bad(cmd, "need `model`"))?.to_string();
    let session = {
        let st = rs(s);
        if !st.retouch.models.is_empty() && !st.retouch.models.iter().any(|m| m.id == model) {
            return Err(bad(cmd, format!("{model} is not a Retouch Studio model")));
        }
        st.retouch.session.as_ref().map(|x| x.id.clone())
    };
    rs(s).retouch.model.clone_from(&model);
    match session {
        // the next session starts on it
        None => Ok(json!({"model": model})),
        Some(id) => session_job(
            s,
            cmd,
            p,
            "Switching the Retouch Studio model".into(),
            move |c| c.retouch_set_model(&id, &model),
            |st, x| {
                st.retouch.model.clone_from(&x.model);
                st.retouch.session = Some(x);
                "Model switched".into()
            },
        ),
    }
}

/// Start a new conversation (the next request opens a new session).
fn new_session(s: &mut Session, _: &Value) -> Result<Value> {
    let mut st = rs(s);
    if st.retouch.running {
        return Err(bad("retouch.new", "the retoucher is still working; stop it first"));
    }
    let model = std::mem::take(&mut st.retouch.model);
    st.retouch = RetouchState { model, ..carry(&mut st.retouch) };
    Ok(json!({"new": true}))
}

fn send(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.send";
    let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(cmd, "write what to edit"))?.chars().take(4000).collect::<String>();
    // a reply while a paid step waits for approval answers it: not approved, and what the user wrote
    // instead goes to the agent, which carries on with it in the same turn
    let waiting = {
        let mut st = rs(s);
        if st.retouch.approvals.is_empty() {
            None
        } else {
            let a = st.retouch.approvals.remove(0);
            let refs = take_references(&mut st.retouch);
            st.retouch.events.push(RetouchEvent { seq: 0, kind: "user".into(), message: text.clone(), data: json!({"local": true, "references": refs}) });
            Some((a.action, st.retouch.session.as_ref().map(|x| x.id.clone()), refs))
        }
    };
    if let Some((action, sid, refs)) = waiting {
        let sid = sid.ok_or_else(|| bad(cmd, "no conversation is open"))?;
        answer_later(s, &sid, &action, json!({"ok": true, "result": {"approved": false, "reply": text, "references": refs}}));
        return Ok(json!({"replied": action}));
    }
    let account = signed_in(s, cmd)?;
    let ctx = context(s);
    let (session, model) = {
        let mut st = rs(s);
        if st.retouch.running {
            return Err(bad(cmd, "the retoucher is still working on the last request"));
        }
        st.retouch.running = true;
        st.retouch.error = None;
        // the references go with this request (they are in `ctx`); the next one starts without
        let refs = take_references(&mut st.retouch);
        // shown at once, before the service has it (replaced by its copy)
        st.retouch.events.push(RetouchEvent { seq: 0, kind: "user".into(), message: text.clone(), data: json!({"local": true, "references": refs}) });
        (st.retouch.session.as_ref().map(|x| x.id.clone()), st.retouch.model.clone())
    };
    follow_job(s, move |shared, cancel| run_request(shared, account, session, &model, &text, &ctx, cancel))
}

/// Follow an opened conversation whose turn is still under way (after the editor lost it: a
/// dropped connection, a restart): its new log entries, its approvals and the actions it asks for.
fn resume(s: &mut Session, _: &Value) -> Result<Value> {
    let cmd = "retouch.resume";
    let account = signed_in(s, cmd)?;
    let sid = {
        let mut st = rs(s);
        st.retouch.resume = false;
        if st.retouch.running {
            return Ok(json!({"following": st.retouch.following}));
        }
        let sid = st.retouch.session.as_ref().map(|x| x.id.clone()).ok_or_else(|| bad(cmd, "no conversation is open"))?;
        st.retouch.running = true;
        st.retouch.error = None;
        sid
    };
    follow_job(s, move |shared, cancel| follow_log(shared, account, &sid, cancel))
}

/// The background job that runs `work` (`retouch.running` is set) and tidies up after it.
fn follow_job(
    s: &mut Session,
    work: impl FnOnce(&Shared, &std::sync::atomic::AtomicBool) -> std::result::Result<(), String> + Send + 'static,
) -> Result<Value> {
    let job = new_job(s, FOLLOW_LABEL.into());
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let spawned = spawn(s, job, false, "retouch-follow", move || {
        let t0 = web_time::Instant::now();
        let out = work(&shared, &prog.cancel);
        {
            let mut st = lock(&shared);
            st.retouch.running = false;
            st.retouch.following = None;
            // the agent's turn is over (or stopped): nothing waits for an approval any more
            st.retouch.approvals.clear();
            if let Err(e) = &out {
                st.retouch.error = Some(e.clone());
                // not sent: the request shown as it was sent goes
                st.retouch.events.retain(|x| !x.data["local"].as_bool().unwrap_or(false));
            }
        }
        finish(&prog, &res, out.map(|()| "Done".to_string()), t0);
    });
    let id = match spawned {
        Ok(id) => id,
        Err(e) => {
            rs(s).retouch.running = false;
            return Err(e);
        }
    };
    rs(s).retouch.following = Some(id);
    Ok(json!({"job": id}))
}

/// A failure worth waiting out: the connection dropped, or the service is restarting.
fn passing(e: &zorg::ZorgError) -> bool {
    matches!(e, zorg::ZorgError::Network(_) | zorg::ZorgError::Http { status: 502..=504, .. })
}

/// Open a session if needed, send the request, then follow the log until the agent is done.
fn run_request(
    shared: &Shared,
    account: zorg::Account,
    session: Option<String>,
    model: &str,
    text: &str,
    ctx: &Value,
    cancel: &std::sync::atomic::AtomicBool,
) -> std::result::Result<(), String> {
    let sid = match session {
        Some(id) => id,
        None => {
            let made = with_client(shared, account.clone(), |c| c.retouch_start(model)).map_err(|e| err_text(&e))?;
            let id = made.id.clone();
            let mut st = lock(shared);
            st.retouch.model.clone_from(&made.model);
            st.retouch.session = Some(made);
            id
        }
    };
    with_client(shared, account.clone(), |c| c.retouch_send(&sid, text, ctx)).map_err(|e| err_text(&e))?;
    follow_log(shared, account, &sid, cancel)
}

/// Read the conversation's log until the agent is done and every action it asked for is answered.
/// A dropped connection is waited out (up to [`RECONNECT_FOR`]): the agent keeps working meanwhile.
fn follow_log(shared: &Shared, account: zorg::Account, sid: &str, cancel: &std::sync::atomic::AtomicBool) -> std::result::Result<(), String> {
    let mut quiet = 0u32;
    let mut lost: Option<web_time::Instant> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let after = lock(shared).retouch.last_seq;
        let (events, running) = match with_client(shared, account.clone(), |c| c.retouch_events(sid, after)) {
            Ok(v) => v,
            Err(e) if passing(&e) => {
                let since = *lost.get_or_insert_with(web_time::Instant::now);
                if since.elapsed() > RECONNECT_FOR {
                    return Err(err_text(&e));
                }
                lock(shared).retouch.error = Some(RECONNECTING.into());
                std::thread::sleep(POLL * 4);
                continue;
            }
            Err(e) => return Err(err_text(&e)),
        };
        let busy = {
            let mut st = lock(shared);
            if lost.take().is_some() && st.retouch.error.as_deref() == Some(RECONNECTING) {
                st.retouch.error = None;
            }
            st.retouch.take(events);
            st.retouch.has_work()
        };
        quiet = if running || busy { 0 } else { quiet + 1 };
        // the agent posts its last words just before it stops: read once more after that
        if quiet >= 2 {
            // the conversation's title (named after its first request) and its place in the list
            if let Ok(fresh) = with_client(shared, account.clone(), |c| c.retouch_session(sid)) {
                let mut st = lock(shared);
                if let Some(list) = st.retouch.sessions.as_mut() {
                    list.retain(|r| r.id != fresh.id);
                    list.insert(0, fresh.clone());
                }
                st.retouch.session = Some(fresh);
            }
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
}

fn sessions(s: &mut Session, p: &Value) -> Result<Value> {
    session_job(
        s,
        "retouch.sessions",
        p,
        "Loading Retouch Studio conversations".into(),
        |c| c.retouch_sessions(),
        |st, list| {
            let n = list.len();
            st.retouch.sessions = Some(list);
            format!("{n} conversations")
        },
    )
}

/// Open a conversation: its log and its model; a request continues it.
fn open(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.open";
    let id = str_p(p, "id").filter(|i| zorg::retouch::valid_id(i)).ok_or_else(|| bad(cmd, "need the conversation's `id`"))?.to_string();
    if rs(s).retouch.running {
        return Err(bad(cmd, "the retoucher is still working; stop it first"));
    }
    session_job(
        s,
        cmd,
        p,
        "Opening a Retouch Studio conversation".into(),
        move |c| {
            let session = c.retouch_session(&id)?;
            let (events, _) = c.retouch_events(&id, 0)?;
            Ok((session, events))
        },
        |st, (session, events)| {
            let title = session.title.clone();
            st.retouch.load(session, events);
            if title.is_empty() { "Opened".into() } else { title }
        },
    )
}

fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.rename";
    let title = str_p(p, "title").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(cmd, "need `title`"))?.chars().take(80).collect::<String>();
    let id = match str_p(p, "id") {
        Some(i) => i.to_string(),
        None => rs(s).retouch.session.as_ref().map(|x| x.id.clone()).ok_or_else(|| bad(cmd, "no conversation is open"))?,
    };
    session_job(
        s,
        cmd,
        p,
        "Renaming a Retouch Studio conversation".into(),
        move |c| c.retouch_rename(&id, &title),
        |st, x| {
            if let Some(list) = st.retouch.sessions.as_mut()
                && let Some(row) = list.iter_mut().find(|r| r.id == x.id)
            {
                row.title.clone_from(&x.title);
            }
            if st.retouch.session.as_ref().is_some_and(|c| c.id == x.id) {
                st.retouch.session = Some(x);
            }
            "Renamed".into()
        },
    )
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.delete";
    let id = str_p(p, "id").filter(|i| zorg::retouch::valid_id(i)).ok_or_else(|| bad(cmd, "need the conversation's `id`"))?.to_string();
    {
        let st = rs(s);
        if st.retouch.running && st.retouch.session.as_ref().is_some_and(|c| c.id == id) {
            return Err(bad(cmd, "the retoucher is still working in this conversation; stop it first"));
        }
    }
    let gone = id.clone();
    session_job(
        s,
        cmd,
        p,
        "Deleting a Retouch Studio conversation".into(),
        move |c| c.retouch_delete(&id),
        move |st, ()| {
            if let Some(list) = st.retouch.sessions.as_mut() {
                list.retain(|r| r.id != gone);
            }
            if st.retouch.session.as_ref().is_some_and(|c| c.id == gone) {
                let (models, model, list) = (std::mem::take(&mut st.retouch.models), std::mem::take(&mut st.retouch.model), st.retouch.sessions.take());
                let (cuts, cuts_title) = (std::mem::take(&mut st.retouch.cuts), std::mem::take(&mut st.retouch.cuts_title));
                st.retouch = RetouchState { models, model, sessions: list, cuts, cuts_title, ..RetouchState::default() };
            }
            "Deleted".into()
        },
    )
}

fn stop(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.stop";
    let id = rs(s).retouch.session.as_ref().map(|x| x.id.clone()).ok_or_else(|| bad(cmd, "nothing is running"))?;
    session_job(s, cmd, p, "Stopping Retouch Studio".into(), move |c| c.retouch_stop(&id), |_, ()| "Stopped".into())
}

/// Run the actions the agent asked for (main thread): commands now, uploads and downloads as jobs,
/// downloaded edits placed when they are here.
fn pump(s: &mut Session, _: &Value) -> Result<Value> {
    let (actions, ready, session) = {
        let mut st = rs(s);
        let a: Vec<_> = st.retouch.pending.drain(..).collect();
        let r: Vec<_> = st.retouch.ready.drain(..).collect();
        (a, r, st.retouch.session.as_ref().map(|x| x.id.clone()))
    };
    let Some(sid) = session else { return Ok(json!({"ran": 0})) };
    let mut ran = 0;
    for (action_id, action) in actions {
        ran += 1;
        match action {
            Action::Command { command, params } => {
                let answer = if allowed(&command) {
                    match s.execute(&command, params) {
                        Ok(v) => json!({"ok": true, "result": trimmed(v)}),
                        Err(e) => json!({"ok": false, "error": e.to_string()}),
                    }
                } else {
                    json!({"ok": false, "error": format!("{command} is not allowed in Retouch Studio")})
                };
                answer_later(s, &sid, &action_id, answer);
            }
            Action::Upload { clip } => upload(s, &sid, &action_id, clip),
            Action::UploadReference { reference } => upload_reference(s, &sid, &action_id, reference),
            Action::Apply { url, clip, how } => download(s, &sid, &action_id, url, clip, how),
            // a paid step waits for the user (retouch.approve)
            Action::Approval(a) => rs(s).retouch.approvals.push(a),
        }
    }
    for r in ready {
        ran += 1;
        let answer = match place(s, &r) {
            Ok(v) => json!({"ok": true, "result": v}),
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        };
        answer_later(s, &sid, &r.action, answer);
    }
    Ok(json!({"ran": ran}))
}

/// The user's answer to a paid AI step: go ahead or not. `action` defaults to the oldest waiting.
fn approve(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.approve";
    let approved = p.get("approved").and_then(Value::as_bool).ok_or_else(|| bad(cmd, "need `approved`"))?;
    let (a, sid) = {
        let mut st = rs(s);
        let at = match str_p(p, "action") {
            Some(id) => st.retouch.approvals.iter().position(|a| a.action == id),
            None => (!st.retouch.approvals.is_empty()).then_some(0),
        };
        let a = at.map(|i| st.retouch.approvals.remove(i)).ok_or_else(|| bad(cmd, "nothing waits for approval"))?;
        (a, st.retouch.session.as_ref().map(|x| x.id.clone()))
    };
    let sid = sid.ok_or_else(|| bad(cmd, "no conversation is open"))?;
    answer_later(s, &sid, &a.action, json!({"ok": true, "result": {"approved": approved}}));
    Ok(json!({"action": a.action, "approved": approved, "credits": a.credits}))
}

/// A command's result, small enough to send back (no effect parameter dumps).
fn trimmed(v: Value) -> Value {
    fn strip(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.remove("effects");
                m.values_mut().for_each(strip);
            }
            Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let mut v = v;
    strip(&mut v);
    let text = v.to_string();
    if text.len() > 60_000 { json!({"truncated": true, "text": text.chars().take(60_000).collect::<String>()}) } else { v }
}

fn answer_later(s: &mut Session, sid: &str, action: &str, answer: Value) {
    let (sid, action) = (sid.to_string(), action.to_string());
    if let Err(e) = session_job(
        s,
        "retouch.answer",
        &json!({}),
        "Answering Retouch Studio".into(),
        move |c| {
            // the answer is what the agent waits for: a dropped connection is tried again
            let mut tries = 0u32;
            loop {
                match c.retouch_answer(&sid, &action, &answer) {
                    // an earlier try got there after all
                    Err(zorg::ZorgError::Http { status: 410, .. }) if tries > 0 => return Ok(()),
                    Err(e) if passing(&e) && tries < 6 => {
                        tries += 1;
                        std::thread::sleep(Duration::from_secs(2 * u64::from(tries)));
                    }
                    r => return r,
                }
            }
        },
        |_, ()| "Answered".into(),
    ) {
        rs(s).retouch.error = Some(e.to_string());
    }
}

/// The clip `clip` of the active sequence: its item and the media range it uses (seconds).
fn clip_info(s: &mut Session, clip: u64) -> Option<Value> {
    clips(s).1.into_iter().find(|c| c["clip"].as_u64() == Some(clip))
}

fn upload(s: &mut Session, sid: &str, action: &str, clip: u64) {
    let found = clip_info(s, clip).and_then(|c| {
        let item = c["item"].as_u64()?;
        let it = s.project.item(filmcraft_project::ItemId(item))?;
        let path = match &it.as_media()?.media {
            filmcraft_project::MediaRef::File { path } => path.clone(),
            filmcraft_project::MediaRef::Generator(_) => return None,
        };
        Some((c, path, it.name.clone()))
    });
    let Some((c, path, name)) = found else {
        answer_later(
            s,
            sid,
            action,
            json!({"ok": false, "error": format!("clip {clip} is not on the timeline, or is generated (bars, matte) and has no file to upload")}),
        );
        return;
    };
    let (sid, action) = (sid.to_string(), action.to_string());
    let p = json!({});
    let r = session_job(
        s,
        "retouch.upload",
        &p,
        format!("Uploading {name} for Retouch Studio"),
        move |net| {
            // a failed upload is told to the agent at once, not left for it to time out on
            let url = match upload_file(net, &path) {
                Ok(url) => url,
                Err(e) => {
                    let _ = net.retouch_answer(&sid, &action, &json!({"ok": false, "error": format!("the upload failed: {e}")}));
                    return Err(e);
                }
            };
            let kind = zorg::upload_type(&path).map(|t| t.1.id().to_string());
            let answer = json!({"ok": true, "result": {
                "url": url, "name": name, "kind": kind, "item": c["item"],
                "source_in": c["source_in"], "source_out": c["source_out"], "duration": c["end"].as_f64().unwrap_or(0.0) - c["start"].as_f64().unwrap_or(0.0),
            }});
            net.retouch_answer(&sid, &action, &answer)
        },
        |_, ()| "Uploaded".into(),
    );
    if let Err(e) = r {
        rs(s).retouch.error = Some(e.to_string());
    }
}

/// The local file a preview picture is cached in (by its URL).
fn preview_file(dir: &std::path::Path, url: &str) -> std::path::PathBuf {
    let key = url.split(['?', '#']).next().unwrap_or(url);
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    let ext = key.rsplit('/').next().and_then(|f| f.rsplit_once('.')).map(|(_, e)| e.to_ascii_lowercase()).filter(|e| e.len() <= 4 && !e.is_empty());
    dir.join(format!("retouch-{h:016x}.{}", ext.unwrap_or_else(|| "jpg".into())))
}

/// The small copy of a preview picture the list shows (decoded in a blink, unlike the original).
fn small_file(full: &std::path::Path) -> std::path::PathBuf {
    full.with_extension("small.png")
}

/// Write the small copy of a downloaded picture; false when it cannot be read as a picture.
#[cfg(any(feature = "zorg", test))]
fn make_small(full: &std::path::Path) -> bool {
    match image::ImageReader::open(full).and_then(|r| r.with_guessed_format()).map(image::ImageReader::decode) {
        Ok(Ok(img)) => img.thumbnail(320, 200).save(small_file(full)).is_ok(),
        _ => false,
    }
}

/// Whether a preview URL is a picture (else a video to take a frame of).
fn is_picture(url: &str) -> bool {
    zorg::upload_type(url.split(['?', '#']).next().unwrap_or(url)).is_none_or(|t| t.1 == zorg::MediaKind::Image)
}

/// Record a downloaded preview: the list shows the small copy of a picture (or the video itself), the
/// large view the original.
fn note_preview(r: &mut RetouchState, url: &str, full: &std::path::Path) {
    let small = small_file(full);
    let shown = if small.is_file() { small } else { full.to_path_buf() };
    r.library_thumbs.insert(url.to_string(), shown.to_string_lossy().into_owned());
    r.library_full.insert(url.to_string(), full.to_string_lossy().into_owned());
}

/// Fetch the previews of what the panel lists (the ZorgSocial media, and what a paid step waiting for
/// approval sends): several at once, pictures first, each shown as soon as it lands. A newer request
/// (another list, a search) takes over: the older one stops.
fn library_thumbs(s: &mut Session, _: &Value) -> Result<Value> {
    let cmd = "retouch.libraryThumbs";
    let dir = crate::zorg_studio::thumb_dir().ok_or_else(|| bad(cmd, "no folder for previews"))?;
    let (todo, generation) = {
        let mut st = rs(s);
        let r = &mut st.retouch;
        let mut wanted: Vec<String> = r.library.iter().filter_map(|m| m.thumb.clone()).collect();
        wanted.extend(r.approvals.iter().flat_map(|a| &a.media).filter(|m| m.kind != "audio").map(|m| m.url.clone()));
        let mut todo = Vec::new();
        for u in wanted {
            if r.library_thumbs.contains_key(&u) || r.library_thumbs_failed.contains(&u) || todo.contains(&u) {
                continue;
            }
            let full = preview_file(&dir, &u);
            if full.is_file() && (!is_picture(&u) || small_file(&full).is_file()) {
                note_preview(r, &u, &full);
            } else {
                todo.push(u);
            }
        }
        // pictures first: they are small; a video waits its turn
        todo.sort_by_key(|u| !is_picture(u));
        r.library_thumbs_gen += 1;
        r.library_thumbs_busy = !todo.is_empty();
        (todo, r.library_thumbs_gen)
    };
    if todo.is_empty() {
        return Ok(json!({"job": null}));
    }
    let job = new_job(s, "Fetching previews of your ZorgSocial media".into());
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let id = spawn(s, job, false, "retouch-previews", move || {
        let t0 = web_time::Instant::now();
        let n = fetch_previews(&shared, &todo, &dir, &prog, generation);
        {
            let mut st = lock(&shared);
            if st.retouch.library_thumbs_gen == generation {
                st.retouch.library_thumbs_busy = false;
            }
        }
        finish(&prog, &res, Ok(format!("{n} previews")), t0);
    })?;
    Ok(json!({"job": id}))
}

#[cfg(feature = "zorg")]
fn fetch_previews(shared: &Shared, list: &[String], dir: &std::path::Path, prog: &filmcraft_export::Progress, generation: u64) -> usize {
    use std::sync::atomic::AtomicUsize;
    /// Downloads at once.
    const WORKERS: usize = 6;
    /// Largest picture, and largest video (to take a frame of), downloaded for a preview.
    const MAX_PICTURE: u64 = 25 << 20;
    const MAX_VIDEO: u64 = 15 << 20;
    if std::fs::create_dir_all(dir).is_err() {
        return 0;
    }
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let current = || lock(shared).retouch.library_thumbs_gen == generation && !prog.cancel.load(Ordering::Relaxed);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(list.len()) {
            scope.spawn(|| {
                let client = zorg::client::Client::new(zorg::Account::default());
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(u) = list.get(i) else { break };
                    if !current() {
                        break;
                    }
                    let full = preview_file(dir, u);
                    let picture = is_picture(u);
                    let limit = if picture { MAX_PICTURE } else { MAX_VIDEO };
                    let ok = full.is_file() || client.download(u, &full, &mut |got, _| got <= limit && current()).is_ok();
                    if ok && picture && !small_file(&full).is_file() {
                        make_small(&full);
                    }
                    let mut st = lock(shared);
                    if ok {
                        note_preview(&mut st.retouch, u, &full);
                        done.fetch_add(1, Ordering::Relaxed);
                    } else if st.retouch.library_thumbs_gen == generation {
                        // too large, gone or refused: the list keeps the kind's mark
                        st.retouch.library_thumbs_failed.insert(u.clone());
                    }
                }
            });
        }
    });
    done.load(Ordering::Relaxed)
}

#[cfg(not(feature = "zorg"))]
fn fetch_previews(_: &Shared, _: &[String], _: &std::path::Path, _: &filmcraft_export::Progress, _: u64) -> usize {
    0
}

/// Upload a file of the computer the user sent as a reference (and only such a file).
fn upload_reference(s: &mut Session, sid: &str, action: &str, reference: String) {
    let path = rs(s).retouch.sent_files.get(&reference).cloned();
    let Some(path) = path else {
        answer_later(s, sid, action, json!({"ok": false, "error": format!("{reference} is not a file the user attached from the computer")}));
        return;
    };
    let name = std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
    let (sid, action) = (sid.to_string(), action.to_string());
    let p = json!({});
    let r = session_job(
        s,
        "retouch.upload",
        &p,
        format!("Uploading the reference {name}"),
        move |net| {
            let url = match upload_file(net, &path) {
                Ok(url) => url,
                Err(e) => {
                    let _ = net.retouch_answer(&sid, &action, &json!({"ok": false, "error": format!("the upload failed: {e}")}));
                    return Err(e);
                }
            };
            let kind = zorg::upload_type(&path).map(|t| t.1.id().to_string());
            net.retouch_answer(&sid, &action, &json!({"ok": true, "result": {"url": url, "name": name, "kind": kind}}))
        },
        |_, ()| "Uploaded".into(),
    );
    if let Err(e) = r {
        rs(s).retouch.error = Some(e.to_string());
    }
}

fn download(s: &mut Session, sid: &str, action: &str, url: String, clip: u64, how: String) {
    let Some(dir) = crate::zorg_studio::thumb_dir().map(|d| d.join("retouch")) else {
        answer_later(s, sid, action, json!({"ok": false, "error": "no folder to save the edit in"}));
        return;
    };
    let (action_id, action2) = (action.to_string(), action.to_string());
    let p = json!({});
    let r = session_job(
        s,
        "retouch.download",
        &p,
        "Downloading a Retouch Studio edit".into(),
        move |net| {
            std::fs::create_dir_all(&dir).map_err(|e| zorg::ZorgError::Protocol(e.to_string()))?;
            let file = url.split('?').next().unwrap_or(&url).rsplit('/').next().unwrap_or("edit.mp4").to_string();
            let dest = dir.join(format!("{}-{file}", &action2[..action2.len().min(8)]));
            download_file(net, &url, &dest)?;
            Ok((dest.to_string_lossy().into_owned(), url))
        },
        move |st, (path, url)| {
            st.retouch.ready.push_back(Ready { action: action_id, path, clip, how, url });
            "Downloaded".into()
        },
    );
    if let Err(e) = r {
        answer_later(s, sid, action, json!({"ok": false, "error": e.to_string()}));
    }
}

/// Bring a downloaded edit in: into the Retouch Studio bin, then replace the clip or place it.
fn place(s: &mut Session, r: &Ready) -> Result<Value> {
    use filmcraft_project::BinEntry;
    let cmd = "retouch.apply";
    let bin = s.project.root.children.iter().find_map(|c| match c {
        BinEntry::Bin(b) if b.name == BIN => Some(b.id.0),
        _ => None,
    });
    let bin = match bin {
        Some(b) => b,
        None => s.execute("file.newBin", json!({"name": BIN}))?["bin"].as_u64().ok_or_else(|| bad(cmd, "could not make the Retouch Studio bin"))?,
    };
    let imported = s.execute("file.import", json!({"paths": [r.path], "bin": bin}))?;
    let item = imported["items"].get(0).and_then(Value::as_u64).ok_or_else(|| bad(cmd, "the edit could not be imported"))?;
    if r.how == "bin" {
        return Ok(json!({"item": item, "how": "bin"}));
    }
    let c = clip_info(s, r.clip).ok_or_else(|| bad(cmd, format!("clip {} is no longer on the timeline; the edit is in the {BIN} bin", r.clip)))?;
    let track = c["track"].as_str().unwrap_or("V1").to_string();
    let number: usize = track[1..].parse().unwrap_or(1);
    let at = |key: &str| (c[key].as_f64().unwrap_or(0.0) * TICKS).round() as u64;
    match r.how.as_str() {
        "replace" => {
            // a separated or cleaned sound lines up with the whole recording: keep the clip's place in
            // it; a new picture (an AI video edit) starts where the clip did
            let audio = matches!(
                std::path::Path::new(&r.path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
                Some("wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg")
            );
            s.execute("clip.replaceFromBin", json!({"clips": [r.clip], "item": item, "keepSourceIn": audio}))?;
        }
        "above" => {
            // the track above, or a new one when the clip is on the top track
            let tracks = s.active_sequence().map_or(0, |q| q.video_tracks.len());
            let above = if number >= tracks { "new".to_string() } else { format!("V{}", number + 1) };
            s.execute("timeline.place", json!({"item": item, "track": above, "time": at("start")}))?;
        }
        _ => {
            s.execute("timeline.place", json!({"item": item, "track": track, "time": at("end")}))?;
        }
    }
    Ok(json!({"item": item, "how": r.how, "clip": r.clip}))
}

// ---------------------------------------------------------------------------------------------
// Proposed cuts

/// Mark one cut on the timeline (a red range marker named for what it removes).
fn mark(s: &mut Session, c: &Cut) -> Result<u64> {
    let frame = s.sequence_rate().frame_duration().0.max(1);
    let frames = ((c.end - c.start) as i64 + frame - 1) / frame;
    let r = s.execute(
        "markers.add",
        json!({"target": "program", "time": c.start, "name": format!("{}: {}", if c.keep { "Check" } else { "Cut" }, c.label), "color": if c.keep { CHECK_COLOR } else { CUT_COLOR }, "durationFrames": frames.max(1), "comment": "Proposed by Retouch Studio"}),
    )?;
    r["marker"].as_u64().ok_or_else(|| bad("retouch.proposeCuts", "could not mark the cut"))
}

fn unmark(s: &mut Session, ids: &[u64]) {
    if !ids.is_empty() {
        // markers the user removed by hand are already gone: nothing to do then
        let _ = s.execute("markers.delete", json!({"target": "program", "markers": ids}));
    }
}

/// The audio clips to listen to: the clips named, else the selected audio clips, else every audio clip.
fn audio_clips(s: &Session, p: &Value) -> Vec<filmcraft_project::ClipId> {
    let wanted: Vec<filmcraft_project::ClipId> =
        p.get("clips").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(filmcraft_project::ClipId).collect()).unwrap_or_default();
    if !wanted.is_empty() {
        return wanted;
    }
    let audio: HashSet<u64> = s.active_sequence().map(|q| q.audio_tracks.iter().flat_map(|t| t.items.iter().map(|i| i.id.0)).collect()).unwrap_or_default();
    s.state.selection.iter().copied().filter(|c| audio.contains(&c.0)).collect()
}

/// Silent stretches in the sound of audio clips (sequence time, sorted, merged), found from the audio
/// itself: a level envelope (10 ms hops) against a threshold set from each clip's own noise floor and
/// speech level, so a noisy room still shows its pauses. Word timings cannot do this: speech
/// recognisers stretch words over the pauses after them.
fn quiet(s: &Session, clips: &[filmcraft_project::ClipId]) -> Vec<(filmcraft_time::Tick, filmcraft_time::Tick)> {
    use filmcraft_time::Tick;
    let Some(seq) = s.active_sequence() else { return Vec::new() };
    let sr = seq.settings.sample_rate.max(1);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let hop = crate::essential_sound::DUCK_HOP_S;
    let mut out = Vec::new();
    for it in seq.audio_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| i.enabled && (clips.is_empty() || clips.contains(&i.id))) {
        let (a0, a1) = (it.start.to_units_floor(sr as i64), it.end().to_units_floor(sr as i64));
        let env = crate::essential_sound::trigger_envelope(&[it], a0, a1, sr, &provider);
        // the clip's quiet floor and speech level, from its own levels
        let mut sorted: Vec<f32> = env.iter().copied().filter(|v| *v > -119.0).collect();
        if sorted.len() < 10 {
            continue;
        }
        sorted.sort_by(f32::total_cmp);
        let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q) as usize];
        let (floor, speech) = (at(0.10), at(0.90));
        if speech - floor < 6.0 {
            continue; // talking and not talking sound alike: nothing to tell apart
        }
        let threshold = floor + (speech - floor) * 0.35;
        let regions = filmcraft_audio_dsp::ducking::activity(&env, hop as f32, threshold, 0.08, 0.12);
        let start_s = a0 as f64 / sr as f64;
        let end_s = a1 as f64 / sr as f64;
        // gaps between the sounding regions, and before the first / after the last
        let mut edges = vec![start_s];
        for (x, y) in &regions {
            edges.push(start_s + x);
            edges.push(start_s + y);
        }
        edges.push(end_s);
        for pair in edges.chunks(2) {
            if pair[1] > pair[0] {
                let (ta, tb) = (Tick::from_seconds_f64(pair[0]).clamp(it.start, it.end()), Tick::from_seconds_f64(pair[1]).clamp(it.start, it.end()));
                if tb > ta {
                    out.push((ta, tb));
                }
            }
        }
    }
    out.sort_by_key(|c| c.0);
    // two clips heard together (a stereo pair, a linked mic) report the same pause once
    out.dedup_by(|b, a| b.0 < a.1);
    out
}

/// Silences of at least `min`, each keeping `keep` of breathing room at both ends.
fn silences(s: &Session, clips: &[filmcraft_project::ClipId], min: f64, keep: f64) -> Vec<(filmcraft_time::Tick, filmcraft_time::Tick, String)> {
    use filmcraft_time::Tick;
    let keep = Tick::from_seconds_f64(keep);
    quiet(s, clips)
        .into_iter()
        .filter(|(a, b)| (*b - *a).0 as f64 / TICKS >= min)
        .filter(|&(a, b)| b - keep > a + keep)
        .map(|(a, b)| (a + keep, b - keep, format!("silence {:.1} s", (b - a).0 as f64 / TICKS)))
        .collect()
}

/// One stretch to take out: what is removed there (words and their reasons, or only silence).
struct Dead {
    start: filmcraft_time::Tick,
    end: filmcraft_time::Tick,
    said: Vec<String>,
    /// every word in it is a sure cut (fillers, exact repeats); otherwise the user decides
    sure: bool,
}

/// Unwanted words and pauses as one plan (`kind` `speech`). Each word span is merged with the silence
/// around it, so "pause, um, pause" becomes one gap; a gap is shortened, never closed: to `sentenceGap`
/// after a sentence's end, `wordGap` inside one, and never longer than the silence that was there.
/// Words are kept off their neighbours, the sound decides where a word really ends, and edges land on
/// frames on the side that keeps more sound.
fn speech_plan(s: &Session, p: &Value, words: &[filmcraft_edit::transcript::SeqWord]) -> Vec<(filmcraft_time::Tick, filmcraft_time::Tick, String, bool)> {
    use filmcraft_time::Tick;
    let secs = |k: &str, d: f64| p.get(k).and_then(Value::as_f64).unwrap_or(d);
    let (min, sentence_gap, word_gap) = (Tick::from_seconds_f64(secs("minSeconds", 0.6)), secs("sentenceGap", 0.4), secs("wordGap", 0.2));
    let with_silences = p.get("silences").and_then(Value::as_bool).unwrap_or(true);
    let frame = s.sequence_rate().frame_duration().0.max(1);
    let near = Tick::from_seconds_f64(0.02);
    // the word spans, each kept off the words around it
    let mut removed = vec![false; words.len()];
    let mut spans: Vec<Dead> = Vec::new();
    for r in p.get("words").and_then(Value::as_array).into_iter().flatten() {
        let Some(a) = r.get(0).and_then(Value::as_u64).map(|a| a as usize) else { continue };
        let b = r.get(1).and_then(Value::as_u64).map_or(a, |b| b as usize);
        if a > b || b >= words.len() {
            continue;
        }
        let why = r.get(2).and_then(Value::as_str).unwrap_or("").trim();
        let sure = r.get(3).and_then(Value::as_str) != Some("check");
        let mut start = words[a].start;
        let mut end = words[b].end;
        if a > 0 {
            start = start.max(words[a - 1].end);
        }
        if let Some(n) = words.get(b + 1) {
            end = end.min(n.start);
        }
        if end <= start {
            continue;
        }
        removed[a..=b].iter_mut().for_each(|x| *x = true);
        let said = words[a..=b].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
        spans.push(Dead { start, end, said: vec![if why.is_empty() { format!("\"{said}\"") } else { format!("\"{said}\" ({why})") }], sure });
    }
    let silent = quiet(s, &audio_clips(s, p));
    let mut all: Vec<Dead> = spans;
    if with_silences {
        all.extend(silent.iter().map(|(a, b)| Dead { start: *a, end: *b, said: Vec::new(), sure: true }));
    }
    all.sort_by_key(|d| d.start);
    // merge what touches into one stretch
    let mut merged: Vec<Dead> = Vec::new();
    for d in all {
        match merged.last_mut() {
            Some(m) if d.start <= m.end + near => {
                m.end = m.end.max(d.end);
                m.sure &= d.sure;
                m.said.extend(d.said);
            }
            _ => merged.push(d),
        }
    }
    let quiet_in = |a: Tick, b: Tick| -> Tick { silent.iter().map(|(x, y)| (b.min(*y) - a.max(*x)).max(Tick::ZERO)).fold(Tick::ZERO, |t, d| t + d) };
    let mut out = Vec::new();
    for d in merged {
        let len = d.end - d.start;
        if d.said.is_empty() && len < min {
            continue; // a short pause is part of speaking
        }
        // the word heard last before the stretch: a sentence's end leaves a longer gap
        let before = words.iter().enumerate().rev().find(|(i, w)| !removed[*i] && w.end <= d.start + near).map(|(_, w)| w.text.trim_end());
        let target = if before.is_some_and(|t| t.ends_with(['.', '?', '!'])) { sentence_gap } else { word_gap };
        let mut leave = Tick::from_seconds_f64(target).min(len);
        if !d.said.is_empty() {
            leave = leave.min(quiet_in(d.start, d.end)); // never a pause that was not there
        }
        // the gap left keeps more after the last sound than before the next (tails decay, onsets are sharp)
        let a = Tick(d.start.0 + leave.0 * 3 / 5);
        let b = Tick(d.end.0 - leave.0 * 2 / 5);
        let a = Tick((a.0 + frame - 1).div_euclid(frame) * frame);
        let b = Tick(b.0.div_euclid(frame) * frame);
        if b <= a {
            continue;
        }
        let label =
            if d.said.is_empty() { format!("pause {:.1} s → {:.1} s", len.0 as f64 / TICKS, (len - (b - a)).0 as f64 / TICKS) } else { d.said.join(" + ") };
        out.push((a, b, label, d.sure));
    }
    out
}

/// Propose cuts without making them: `kind` `silences` (`clips`, `minSeconds`, `keepSeconds`: from the
/// sound itself), `pauses` (`minSeconds`, `keepSeconds`: between transcript words), `fillers`
/// (`fillers`), `phrase` (`text`: every place it is said), `words` (`words`: [[from, to, reason]] numbered
/// as in `retouch.words`, the words the agent judged unwanted) or `ranges` (`ranges`: [[from, to, label]] in
/// sequence seconds). They are marked on the timeline; the user applies or discards them.
fn propose_cuts(s: &mut Session, p: &Value) -> Result<Value> {
    use filmcraft_edit::transcript as tx;
    use filmcraft_time::Tick;
    let cmd = "retouch.proposeCuts";
    let kind = str_p(p, "kind").unwrap_or("pauses").to_string();
    let words = crate::transcript::sequence_words(s);
    let rate = s.sequence_rate();
    let secs_p = |k: &str, d: f64| p.get(k).and_then(Value::as_f64).unwrap_or(d);
    let mut checks: Vec<bool> = Vec::new();
    let (title, found): (String, Vec<(Tick, Tick, String)>) = match kind.as_str() {
        "speech" => {
            let plan = speech_plan(s, p, &words);
            checks = plan.iter().map(|c| !c.3).collect();
            (str_p(p, "title").unwrap_or("Tighten the speech").to_string(), plan.into_iter().map(|(a, b, l, _)| (a, b, l)).collect())
        }
        "silences" => {
            let (min, keep) = (secs_p("minSeconds", 0.6), secs_p("keepSeconds", 0.15));
            (format!("Silences longer than {min:.1} s"), silences(s, &audio_clips(s, p), min, keep))
        }
        "pauses" => {
            let (min, keep) = (secs_p("minSeconds", 0.6), secs_p("keepSeconds", 0.15));
            let ranges = tx::find_pauses(&words, Tick::from_seconds_f64(min), Tick::from_seconds_f64(keep), rate);
            let list = ranges.iter().map(|r| (r.start, r.end(), format!("pause {:.1} s", (r.end() - r.start).0 as f64 / TICKS))).collect();
            (format!("Pauses longer than {min:.1} s"), list)
        }
        "fillers" => {
            let fillers: Vec<String> = match p.get("fillers").and_then(Value::as_array) {
                Some(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
                None => tx::DEFAULT_FILLERS.iter().map(|f| (*f).to_string()).collect(),
            };
            let hits = tx::find_fillers(&words, &fillers);
            let ranges = tx::filler_ranges(&words, &hits, rate);
            let list = ranges
                .iter()
                .zip(&hits)
                .map(|(r, h)| (r.start, r.end(), format!("\"{}\"", words[h.clone()].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "))))
                .collect();
            ("Filler words".to_string(), list)
        }
        "phrase" => {
            let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(cmd, "need the `text` to cut"))?;
            let norm = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            let want: Vec<String> = text.split_whitespace().map(norm).filter(|w| !w.is_empty()).collect();
            let mut list = Vec::new();
            if !want.is_empty() {
                for i in 0..words.len().saturating_sub(want.len() - 1) {
                    if (0..want.len()).all(|k| norm(&words[i + k].text) == want[k]) {
                        list.push((words[i].start, words[i + want.len() - 1].end, format!("\"{text}\"")));
                    }
                }
            }
            (format!("\"{text}\""), list)
        }
        "ranges" => {
            let list = p
                .get("ranges")
                .and_then(Value::as_array)
                .ok_or_else(|| bad(cmd, "need `ranges`: [[from, to, label]] in sequence seconds"))?
                .iter()
                .filter_map(|r| {
                    let a = r.get(0)?.as_f64()?;
                    let b = r.get(1)?.as_f64()?;
                    (b > a).then(|| (Tick::from_seconds_f64(a), Tick::from_seconds_f64(b), r.get(2).and_then(Value::as_str).unwrap_or("cut").to_string()))
                })
                .collect();
            (str_p(p, "title").unwrap_or("Proposed cuts").to_string(), list)
        }
        "words" => {
            // the words the agent judged unwanted, by their number in `retouch.words`: [[from, to, reason]]
            let spans: Vec<(usize, usize, String)> = p
                .get("words")
                .and_then(Value::as_array)
                .ok_or_else(|| bad(cmd, "need `words`: [[from, to, reason]] numbered as in retouch.words"))?
                .iter()
                .filter_map(|r| {
                    let a = r.get(0)?.as_u64()? as usize;
                    let b = r.get(1).and_then(Value::as_u64).map_or(a, |b| b as usize);
                    (a <= b && b < words.len()).then(|| (a, b, r.get(2).and_then(Value::as_str).unwrap_or("").trim().to_string()))
                })
                .collect();
            let hits: Vec<std::ops::Range<usize>> = spans.iter().map(|(a, b, _)| *a..*b + 1).collect();
            let ranges = tx::filler_ranges(&words, &hits, rate);
            let list = ranges
                .iter()
                .zip(&spans)
                .filter(|(r, _)| r.end() > r.start)
                .map(|(r, (a, b, why))| {
                    let said = words[*a..=*b].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                    (r.start, r.end(), if why.is_empty() { format!("\"{said}\"") } else { format!("\"{said}\" ({why})") })
                })
                .collect();
            (str_p(p, "title").unwrap_or("Unwanted words").to_string(), list)
        }
        _ => return Err(bad(cmd, "kind is speech, silences, pauses, fillers, phrase, words or ranges")),
    };
    if found.is_empty() {
        let note = if kind == "silences" {
            "no silences that long in the sound (try a smaller minSeconds)"
        } else if words.is_empty() {
            "no transcript in this sequence: transcribe the clips first"
        } else {
            "nothing to cut"
        };
        return Ok(json!({"proposed": 0, "note": note}));
    }
    // a new proposal replaces the one waiting
    let old: Vec<u64> = rs(s).retouch.cuts.iter().filter_map(|c| c.marker).collect();
    let cuts = s.edit_group("Propose Cuts", |s| {
        unmark(s, &old);
        let mut cuts = Vec::new();
        for (i, (a, b, label)) in found.into_iter().enumerate() {
            let keep = checks.get(i).copied().unwrap_or(false);
            let mut c = Cut { start: a.0.max(0) as u64, end: b.0.max(0) as u64, label, keep, marker: None };
            c.marker = Some(mark(s, &c)?);
            cuts.push(c);
        }
        Ok(cuts)
    })?;
    let total: f64 = cuts.iter().filter(|c| !c.keep).map(Cut::seconds).sum();
    let list: Vec<Value> =
        cuts.iter().map(|c| json!({"from": c.start as f64 / TICKS, "to": c.end as f64 / TICKS, "label": c.label, "ticked": !c.keep})).collect();
    let mut st = rs(s);
    st.retouch.cuts = cuts;
    st.retouch.cuts_title = title;
    Ok(
        json!({"proposed": list.len(), "seconds": (total * 100.0).round() / 100.0, "cuts": list, "note": "marked on the timeline; the user applies or discards them in Retouch Studio"}),
    )
}

/// The sequence's spoken words, numbered for `retouch.proposeCuts` kind `words`: [number, text, from,
/// to (sequence seconds), speaker]. `from` and `count` page through a long transcript.
fn words_cmd(s: &mut Session, p: &Value) -> Result<Value> {
    let words = crate::transcript::sequence_words(s);
    let from = p.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
    let count = p.get("count").and_then(Value::as_u64).unwrap_or(1500).clamp(1, 4000) as usize;
    let secs = |t: filmcraft_time::Tick| (t.0 as f64 / TICKS * 100.0).round() / 100.0;
    let list: Vec<Value> = words
        .iter()
        .enumerate()
        .skip(from)
        .take(count)
        .map(|(i, w)| json!([i, w.text, secs(w.start), secs(w.end), w.speaker.clone().unwrap_or_default()]))
        .collect();
    let next = (from + list.len() < words.len()).then_some(from + list.len());
    let note = if words.is_empty() { "no transcript in this sequence: transcribe the clips first" } else { "[number, text, from, to, speaker]" };
    Ok(json!({"total": words.len(), "words": list, "next": next, "note": note}))
}

/// Keep (untick) or cut (tick) one proposed cut; its marker goes and comes back with it.
fn toggle_cut(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.toggleCut";
    let i = p.get("index").and_then(Value::as_u64).ok_or_else(|| bad(cmd, "need `index`"))? as usize;
    let c = rs(s).retouch.cuts.get(i).cloned().ok_or_else(|| bad(cmd, "no such cut"))?;
    unmark(s, &c.marker.into_iter().collect::<Vec<_>>());
    let flipped = Cut { keep: !c.keep, ..c.clone() };
    let marker = Some(mark(s, &flipped)?);
    let mut st = rs(s);
    if let Some(x) = st.retouch.cuts.get_mut(i) {
        x.keep = !c.keep;
        x.marker = marker;
    }
    Ok(json!({"index": i, "cut": !c.keep}))
}

/// Make the ticked cuts (ripple: the timeline closes up), and clear the markers: one undo step.
fn apply_cuts(s: &mut Session, _: &Value) -> Result<Value> {
    use filmcraft_time::{Tick, TimeRange};
    let cuts = std::mem::take(&mut rs(s).retouch.cuts);
    if cuts.is_empty() {
        return Err(bad("retouch.applyCuts", "no cuts are proposed"));
    }
    let ranges: Vec<TimeRange> = cuts.iter().filter(|c| !c.keep).map(|c| TimeRange::from_bounds(Tick(c.start as i64), Tick(c.end as i64))).collect();
    let markers: Vec<u64> = cuts.iter().filter_map(|c| c.marker).collect();
    let n = ranges.len();
    let removed = s.edit_group("Apply Retouch Cuts", |s| {
        unmark(s, &markers);
        if ranges.is_empty() {
            return Ok(Tick::ZERO);
        }
        let edits = edit_points(&ranges);
        let removed = s.edit_sequence("Apply Retouch Cuts", |q, ctx, _| Ok(filmcraft_edit::transcript::ripple_delete_ranges(q, ranges, ctx)))?;
        crossfade(s, &edits);
        Ok(removed)
    })?;
    rs(s).retouch.cuts_title.clear();
    Ok(json!({"cut": n, "seconds": removed.0 as f64 / TICKS}))
}

/// Where the cuts join once made: each merged range's start, less what the cuts before it took out.
fn edit_points(ranges: &[filmcraft_time::TimeRange]) -> Vec<filmcraft_time::Tick> {
    use filmcraft_time::Tick;
    let mut sorted: Vec<(Tick, Tick)> = ranges.iter().map(|r| (r.start, r.end())).collect();
    sorted.sort_by_key(|r| r.0);
    let mut merged: Vec<(Tick, Tick)> = Vec::new();
    for (a, b) in sorted {
        match merged.last_mut() {
            Some(m) if a <= m.1 => m.1 = m.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let mut taken = Tick::ZERO;
    merged
        .into_iter()
        .map(|(a, b)| {
            let at = a - taken;
            taken += b - a;
            at
        })
        .collect()
}

/// A one-frame constant-power crossfade on each audio join the cuts made, so a cut mid-sound does not
/// click. A join without media to overlap is left as a plain cut.
fn crossfade(s: &mut Session, at: &[filmcraft_time::Tick]) {
    let Some(q) = s.active_sequence() else { return };
    let mut left: Vec<u64> = Vec::new();
    for tr in &q.audio_tracks {
        for w in tr.items.windows(2) {
            if w[0].end() == w[1].start && at.contains(&w[0].end()) && !tr.locked {
                left.push(w[0].id.0);
            }
        }
    }
    for clip in left {
        let _ = s.execute("sequence.applyAudioTransition", json!({"clip": clip, "edge": "out", "frames": 1, "effect": "constant_power", "align": "center"}));
    }
}

fn discard_cuts(s: &mut Session, _: &Value) -> Result<Value> {
    let cuts = std::mem::take(&mut rs(s).retouch.cuts);
    let markers: Vec<u64> = cuts.iter().filter_map(|c| c.marker).collect();
    if !markers.is_empty() {
        s.edit_group("Discard Proposed Cuts", |s| {
            unmark(s, &markers);
            Ok(())
        })?;
    }
    rs(s).retouch.cuts_title.clear();
    Ok(json!({"discarded": cuts.len()}))
}

fn references_json(st: &RetouchState) -> Value {
    json!(
        st.references
            .iter()
            .map(|r| json!({"id": r.id, "name": r.name, "kind": r.kind, "from": if r.url.is_some() { "zorgsocial" } else { "computer" }, "note": r.note}))
            .collect::<Vec<_>>()
    )
}

/// Attach media to the next request: one of the user's ZorgSocial files (`url`, `name`, `kind`), or a
/// file of the computer (`path`).
fn add_reference(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.addReference";
    let note = str_p(p, "note").map(|n| n.trim().chars().take(300).collect::<String>()).unwrap_or_default();
    let (name, kind, url, path) = if let Some(url) = str_p(p, "url") {
        if !zorg::is_http_url(url) {
            return Err(bad(cmd, "`url` is a web address of a ZorgSocial file"));
        }
        let kind = str_p(p, "kind").and_then(zorg::MediaKind::parse).ok_or_else(|| bad(cmd, "`kind` is image, video or audio"))?;
        let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("ZorgSocial media").chars().take(120).collect::<String>();
        (name, kind, Some(url.to_string()), None)
    } else if let Some(path) = str_p(p, "path") {
        let kind = zorg::upload_type(path).map(|t| t.1).ok_or_else(|| bad(cmd, "only an image, video or audio file can be a reference"))?;
        if !std::path::Path::new(path).is_file() {
            return Err(bad(cmd, format!("no file at {path}")));
        }
        let name = std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
        (name, kind, None, Some(path.to_string()))
    } else {
        return Err(bad(cmd, "give a ZorgSocial file (`url`, `name`, `kind`) or a file of the computer (`path`)"));
    };
    let mut st = rs(s);
    let r = &mut st.retouch;
    if let Some(same) = r.references.iter().find(|x| (url.is_some() && x.url == url) || (path.is_some() && x.path == path)) {
        return Ok(json!({"id": same.id, "references": references_json(r)}));
    }
    if r.references.len() >= MAX_REFERENCES {
        return Err(bad(cmd, format!("at most {MAX_REFERENCES} references go with a request")));
    }
    r.next_reference += 1;
    let id = format!("r{}", r.next_reference);
    r.references.push(Reference { id: id.clone(), name, kind: kind.id().to_string(), url, path, note });
    Ok(json!({"id": id, "references": references_json(r)}))
}

/// List the user's ZorgSocial media to pick references from: `kind` (image, video, audio; all
/// when absent), `search`, and `more` for the next page.
fn library(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.library";
    let kind = str_p(p, "kind").and_then(zorg::MediaKind::parse);
    let search = str_p(p, "search").unwrap_or_default().trim().chars().take(100).collect::<String>();
    let more = p["more"].as_bool() == Some(true);
    let skip = {
        let mut st = rs(s);
        let r = &mut st.retouch;
        let same = r.library_kind == kind.map_or("", |k| k.id()) && r.library_search == search;
        if !more || !same {
            r.library.clear();
        }
        r.library_kind = kind.map_or(String::new(), |k| k.id().to_string());
        r.library_search.clone_from(&search);
        // the service pages by job; a job gives one or more files
        let jobs: HashSet<&str> = r.library.iter().map(|m| m.job.as_str()).collect();
        jobs.len() as u32
    };
    session_job(
        s,
        cmd,
        p,
        "Listing your ZorgSocial media".into(),
        move |c| c.media_jobs(kind, &search, skip),
        |st, (items, more)| {
            let r = &mut st.retouch;
            let n = items.len();
            for m in items {
                if !r.library.iter().any(|x| x.url == m.url) {
                    r.library.push(m);
                }
            }
            r.library_more = more;
            format!("{n} files")
        },
    )
}

fn note_reference(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.noteReference";
    let id = str_p(p, "id").ok_or_else(|| bad(cmd, "need the reference's `id`"))?;
    let note = str_p(p, "note").unwrap_or_default().trim().chars().take(300).collect::<String>();
    let mut st = rs(s);
    let r = st.retouch.references.iter_mut().find(|r| r.id == id).ok_or_else(|| bad(cmd, format!("no reference {id}")))?;
    r.note = note;
    Ok(references_json(&st.retouch))
}

fn remove_reference(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.removeReference";
    let id = str_p(p, "id").ok_or_else(|| bad(cmd, "need the reference's `id`"))?;
    let mut st = rs(s);
    let before = st.retouch.references.len();
    st.retouch.references.retain(|r| r.id != id);
    if st.retouch.references.len() == before {
        return Err(bad(cmd, format!("no reference {id}")));
    }
    Ok(references_json(&st.retouch))
}

fn clear_references(s: &mut Session, _: &Value) -> Result<Value> {
    let mut st = rs(s);
    st.retouch.references.clear();
    Ok(references_json(&st.retouch))
}

fn context_cmd(s: &mut Session, _: &Value) -> Result<Value> {
    Ok(context(s))
}

fn snapshot(s: &mut Session, _: &Value) -> Result<Value> {
    Ok(serde_json::to_value(&rs(s).retouch).unwrap_or(Value::Null))
}

// ---------------------------------------------------------------------------------------------
// Network helpers (the offline build has none)

#[cfg(feature = "zorg")]
fn upload_file(net: &mut Net, path: &str) -> zorg::Result<String> {
    net.upload(std::path::Path::new(path))
}

#[cfg(feature = "zorg")]
fn download_file(net: &mut Net, url: &str, dest: &std::path::Path) -> zorg::Result<()> {
    net.download(url, dest, &mut |_, _| true).map(|_| ())
}

#[cfg(not(feature = "zorg"))]
fn upload_file(_: &mut Net, _: &str) -> zorg::Result<String> {
    Err(zorg::ZorgError::Unavailable)
}

#[cfg(not(feature = "zorg"))]
fn download_file(_: &mut Net, _: &str, _: &std::path::Path) -> zorg::Result<()> {
    Err(zorg::ZorgError::Unavailable)
}

#[cfg(not(feature = "zorg"))]
impl crate::zorg_studio::NoClient {
    pub(crate) fn retouch_models(&mut self) -> zorg::Result<(Vec<ModelInfo>, String)> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_start(&mut self, _: &str) -> zorg::Result<RetouchSession> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_set_model(&mut self, _: &str, _: &str) -> zorg::Result<RetouchSession> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn media_jobs(&mut self, _: Option<zorg::MediaKind>, _: &str, _: u32) -> zorg::Result<(Vec<zorg::MediaJob>, bool)> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_send(&mut self, _: &str, _: &str, _: &Value) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_events(&mut self, _: &str, _: u64) -> zorg::Result<(Vec<RetouchEvent>, bool)> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_answer(&mut self, _: &str, _: &str, _: &Value) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_stop(&mut self, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_sessions(&mut self) -> zorg::Result<Vec<RetouchSession>> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_session(&mut self, _: &str) -> zorg::Result<RetouchSession> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_rename(&mut self, _: &str, _: &str) -> zorg::Result<RetouchSession> {
        Err(zorg::ZorgError::Unavailable)
    }
    pub(crate) fn retouch_delete(&mut self, _: &str) -> zorg::Result<()> {
        Err(zorg::ZorgError::Unavailable)
    }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec("retouch.models", "Retouch Studio Models", r#"{"wait":bool?}"#, models, false),
        spec("retouch.setModel", "Retouch Studio Model", r#"{"model":str,"wait":bool?}"#, set_model, false),
        spec("retouch.new", "New Retouch Session", "{}", new_session, false),
        spec("retouch.send", "Ask Retouch Studio", r#"{"text":str}"#, send, false),
        spec("retouch.resume", "Follow Retouch Studio Again", "{}", resume, false),
        spec("retouch.stop", "Stop Retouch Studio", r#"{"wait":bool?}"#, stop, false),
        spec("retouch.pump", "Run Retouch Studio Actions", "{}", pump, true),
        spec("retouch.context", "Retouch Studio Context", "{}", context_cmd, false),
        spec("retouch.state", "Retouch Studio State", "{}", snapshot, false),
        spec("retouch.sessions", "Retouch Studio Conversations", r#"{"wait":bool?}"#, sessions, false),
        spec("retouch.open", "Open Retouch Studio Conversation", r#"{"id":str,"wait":bool?}"#, open, false),
        spec("retouch.rename", "Rename Retouch Studio Conversation", r#"{"title":str,"id":str?,"wait":bool?}"#, rename, false),
        spec("retouch.delete", "Delete Retouch Studio Conversation", r#"{"id":str,"wait":bool?}"#, delete, false),
        spec(
            "retouch.proposeCuts",
            "Propose Cuts",
            r#"{"kind":"speech|silences|pauses|fillers|phrase|words|ranges","sentenceGap":f?,"wordGap":f?,"silences":bool?,"clips":[id]?,"minSeconds":f?,"keepSeconds":f?,"fillers":[str]?,"text":str?,"words":[[from,to,reason,"sure|check"]]?,"ranges":[[from,to,label]]?,"title":str?}"#,
            propose_cuts,
            true,
        ),
        spec("retouch.words", "Retouch Studio Words", r#"{"from":n?,"count":n?}"#, words_cmd, false),
        spec("retouch.approve", "Approve a Retouch Studio AI Step", r#"{"approved":bool,"action":str?}"#, approve, false),
        spec(
            "retouch.addReference",
            "Add a Retouch Studio Reference",
            r#"{"url":str,"name":str?,"kind":"image|video|audio","note":str?}|{"path":str,"note":str?}"#,
            add_reference,
            false,
        ),
        spec(
            "retouch.library",
            "List ZorgSocial Media for References",
            r#"{"kind":"image|video|audio"?,"search":str?,"more":bool?,"wait":bool?}"#,
            library,
            false,
        ),
        spec("retouch.libraryThumbs", "Fetch Previews of ZorgSocial Media", "{}", library_thumbs, false),
        spec("retouch.noteReference", "Note a Retouch Studio Reference", r#"{"id":str,"note":str}"#, note_reference, false),
        spec("retouch.removeReference", "Remove a Retouch Studio Reference", r#"{"id":str}"#, remove_reference, false),
        spec("retouch.clearReferences", "Clear Retouch Studio References", "{}", clear_references, false),
        spec("retouch.toggleCut", "Keep or Cut a Proposed Cut", r#"{"index":n}"#, toggle_cut, true),
        spec("retouch.applyCuts", "Apply Proposed Cuts", "{}", apply_cuts, true),
        spec("retouch.discardCuts", "Discard Proposed Cuts", "{}", discard_cuts, true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(seq: u64, id: &str, command: &str) -> RetouchEvent {
        RetouchEvent { seq, kind: "action".into(), message: String::new(), data: json!({"action_id": id, "kind": "command", "command": command, "params": {}}) }
    }

    #[test]
    fn each_action_is_queued_once_even_when_the_log_is_read_again() {
        let mut st = RetouchState::default();
        st.take(vec![action(1, "a1", "sequence.inspect"), action(2, "a2", "timeline.razor")]);
        st.take(vec![action(2, "a2", "timeline.razor")]);
        assert_eq!(st.pending.len(), 2);
        assert_eq!(st.events.len(), 2, "an entry read twice is kept once");
    }

    #[test]
    fn an_opened_conversation_shows_its_log_and_runs_none_of_its_old_actions() {
        let mut st = RetouchState { models: vec![ModelInfo { id: "gpt-6.2-sol".into(), ..Default::default() }], ..Default::default() };
        let session = RetouchSession { id: "ab".into(), model: "claude-opus-5-5".into(), title: "Score ducking".into(), ..Default::default() };
        st.load(session, vec![action(1, "a1", "timeline.razor"), action(2, "a2", "essentialSound.generateDucking")]);
        assert!(st.pending.is_empty(), "nothing is run again");
        assert_eq!((st.events.len(), st.last_seq, st.model.as_str(), st.models.len()), (2, 2, "claude-opus-5-5", 1));
        // an entry read again after opening is not queued either
        st.take(vec![action(2, "a2", "essentialSound.generateDucking")]);
        assert!(st.pending.is_empty());
    }

    #[test]
    fn a_conversation_opened_while_its_turn_still_works_is_followed_again() {
        let mut st = RetouchState::default();
        let waiting = RetouchSession { id: "ab".into(), status: "waiting_editor".into(), ..Default::default() };
        st.load(waiting, vec![approval(1, "p1")]);
        // the unanswered approval is asked again, and the panel follows the turn again
        assert_eq!((st.approvals.len(), st.resume), (1, true));
        let idle = RetouchSession { id: "ab".into(), status: "idle".into(), ..Default::default() };
        st.load(idle, vec![approval(1, "p1")]);
        assert_eq!((st.approvals.len(), st.resume), (0, false));
    }

    #[test]
    fn only_a_dropped_connection_or_a_restarting_service_is_waited_out() {
        assert!(passing(&zorg::ZorgError::Network("io: unexpected end of file".into())));
        assert!(passing(&zorg::ZorgError::Http { status: 503, message: String::new() }));
        assert!(!passing(&zorg::ZorgError::Http { status: 404, message: String::new() }));
        assert!(!passing(&zorg::ZorgError::SignedOut));
    }

    #[test]
    fn a_transcript_attached_the_way_retouch_does_lets_remove_pauses_shorten_the_timeline() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let (seq, _) = clips(&mut s);
        // the words belong to the sound: a clip on an audio track (a shot's sound shares its media item)
        let first = seq["audio"].as_array().unwrap().iter().flat_map(|t| t["items"].as_array().unwrap()).next().expect("an audio clip");
        let item = first["item"].as_u64().unwrap();
        let before = seq["duration"].as_u64().unwrap();
        // what transcribe_clip sends: words in media ticks (inside the part of the media the clip uses),
        // with a 2 s pause between two lines
        let from = first["sourceIn"].as_f64().unwrap_or(0.0) / TICKS;
        let t = |sec: f64| ((from + sec) * TICKS) as u64;
        let words = json!([
            {"text": "Smart", "start": t(0.2), "end": t(0.6), "speaker": 0},
            {"text": "boy.", "start": t(0.6), "end": t(1.0), "speaker": 0},
            {"text": "Now", "start": t(3.0), "end": t(3.3), "speaker": 0},
            {"text": "eat.", "start": t(3.3), "end": t(3.7), "speaker": 0},
        ]);
        s.execute("transcript.set", json!({"item": item, "transcript": {"language": "en", "speakers": [{"name": "Speaker 1"}], "words": words}})).unwrap();
        let removed = s.execute("transcript.removePauses", json!({"minSeconds": 0.6, "keepSeconds": 0.15})).unwrap();
        assert!(removed["removed"].as_u64().unwrap_or(0) > 0, "{removed}");
        let after = s.execute("sequence.inspect", json!({})).unwrap()["duration"].as_u64().unwrap();
        assert!(after < before, "the pause is cut out: {before} -> {after}");
    }

    /// The demo project with a transcript on its first audio clip: three short lines with two pauses.
    fn transcribed() -> Session {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let (seq, _) = clips(&mut s);
        let first = seq["audio"].as_array().unwrap().iter().flat_map(|t| t["items"].as_array().unwrap()).next().unwrap().clone();
        let from = first["sourceIn"].as_f64().unwrap_or(0.0) / TICKS;
        let t = |sec: f64| ((from + sec) * TICKS) as u64;
        let w = |text: &str, a: f64, b: f64| json!({"text": text, "start": t(a), "end": t(b), "speaker": 0});
        let words = json!([w("Smart", 0.2, 0.6), w("boy.", 0.6, 1.0), w("um", 2.2, 2.5), w("Now", 2.6, 2.9), w("eat.", 2.9, 3.3), w("Go", 4.8, 5.0)]);
        let item = first["item"].as_u64().unwrap();
        s.execute("transcript.set", json!({"item": item, "transcript": {"language": "en", "speakers": [{"name": "Speaker 1"}], "words": words}})).unwrap();
        s
    }

    fn duration(s: &mut Session) -> u64 {
        s.execute("sequence.inspect", json!({})).unwrap()["duration"].as_u64().unwrap()
    }

    fn cut_markers(s: &mut Session) -> usize {
        let seq = s.execute("sequence.inspect", json!({})).unwrap();
        seq["markers"].as_array().map_or(0, |m| m.iter().filter(|x| x["name"].as_str().is_some_and(|n| n.starts_with("Cut: "))).count())
    }

    #[test]
    fn proposed_cuts_are_only_marked_until_the_user_applies_the_ones_left_ticked() {
        let mut s = transcribed();
        let before = duration(&mut s);
        let r = s.execute("retouch.proposeCuts", json!({"kind": "pauses", "minSeconds": 0.6, "keepSeconds": 0.1})).unwrap();
        let n = r["proposed"].as_u64().unwrap() as usize;
        assert!(n >= 2, "{r}");
        assert_eq!(duration(&mut s), before, "nothing is cut yet");
        assert_eq!(cut_markers(&mut s), n, "each cut is marked on the timeline");

        s.execute("retouch.toggleCut", json!({"index": 0})).unwrap();
        assert_eq!(cut_markers(&mut s), n - 1, "an unticked cut loses its marker");
        let kept = rs(&s).retouch.cuts[0].seconds();
        let all: f64 = rs(&s).retouch.cuts.iter().map(Cut::seconds).sum();

        let done = s.execute("retouch.applyCuts", json!({})).unwrap();
        let after = duration(&mut s);
        assert!(after < before, "the ticked cuts are made");
        let shorter = (before - after) as f64 / TICKS;
        assert!((shorter - (all - kept)).abs() < 0.1, "only the ticked ones: {shorter} vs {} ({done})", all - kept);
        assert_eq!(cut_markers(&mut s), 0, "the markers go");
        assert!(rs(&s).retouch.cuts.is_empty());

        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(duration(&mut s), before, "one undo puts the cuts back");
    }

    #[test]
    fn discarding_a_proposal_leaves_the_timeline_as_it_was() {
        let mut s = transcribed();
        let before = duration(&mut s);
        s.execute("retouch.proposeCuts", json!({"kind": "fillers"})).unwrap();
        assert_eq!(rs(&s).retouch.cuts.len(), 1, "the one \"um\"");
        s.execute("retouch.discardCuts", json!({})).unwrap();
        assert_eq!((duration(&mut s), cut_markers(&mut s)), (before, 0));
    }

    #[test]
    fn words_the_agent_picks_by_number_are_proposed_and_cut_only_when_applied() {
        let mut s = transcribed();
        let before = duration(&mut s);
        let listed = s.execute("retouch.words", json!({})).unwrap();
        let words = listed["words"].as_array().unwrap().clone();
        let total = words.len();
        assert!(total > 2);
        let r = s.execute("retouch.proposeCuts", json!({"kind": "words", "words": [[1, 1, "repeated"], [total + 5, total + 6, "out of range"]]})).unwrap();
        assert_eq!(r["proposed"], 1, "a number past the transcript is skipped");
        assert!(r["cuts"][0]["label"].as_str().unwrap().contains(words[1][1].as_str().unwrap()), "the cut names the word");
        assert_eq!(duration(&mut s), before, "only marked");
        s.execute("retouch.applyCuts", json!({})).unwrap();
        assert!(duration(&mut s) < before);
        let after = s.execute("retouch.words", json!({})).unwrap();
        assert_eq!(after["total"].as_u64().unwrap() as usize, total - 1, "the word is gone from what is heard");
    }

    #[test]
    fn references_come_from_zorgsocial_or_the_computer_and_go_with_the_next_request_only() {
        let dir = crate::media_test_util::tmp_dir("retouch-refs");
        let png = dir.join("jacket.png");
        std::fs::write(&png, b"not decoded here").unwrap();
        let mut s = Session::default();
        let web = json!({"url": "https://storage.example/u/voice.mp3", "name": "Narrator voice", "kind": "audio", "note": "this voice"});
        s.execute("retouch.addReference", web.clone()).unwrap();
        s.execute("retouch.addReference", json!({"path": png.to_string_lossy()})).unwrap();
        assert_eq!(s.execute("retouch.addReference", web).unwrap()["id"], "r1", "the same file twice is one reference");
        assert!(s.execute("retouch.addReference", json!({"url": "file:///etc/passwd", "kind": "image"})).is_err());
        assert!(s.execute("retouch.addReference", json!({"path": dir.join("notes.txt").to_string_lossy()})).is_err(), "media only");
        assert!(s.execute("retouch.addReference", json!({"path": dir.join("gone.png").to_string_lossy()})).is_err());
        let refs = rs(&s).retouch.references.iter().map(Reference::to_context).collect::<Vec<_>>();
        assert_eq!((refs[0]["from"].as_str(), refs[0]["url"].as_str()), (Some("zorgsocial"), Some("https://storage.example/u/voice.mp3")));
        assert_eq!(refs[1]["from"], "computer");
        assert!(!refs[1].to_string().contains(dir.to_string_lossy().as_ref()), "the computer's folders are not sent");

        // sent with a request: cleared from the composer; only the computer's file may be uploaded
        let sent = take_references(&mut rs(&s).retouch);
        assert_eq!(sent.len(), 2);
        assert!(rs(&s).retouch.references.is_empty());
        assert_eq!(rs(&s).retouch.sent_files.keys().cloned().collect::<Vec<_>>(), ["r2"]);
        s.execute("retouch.addReference", json!({"path": png.to_string_lossy()})).unwrap();
        s.execute("retouch.new", json!({})).unwrap();
        assert_eq!(rs(&s).retouch.references.len(), 1, "waiting references survive a new conversation");
    }

    #[test]
    fn a_preview_picture_gets_a_small_copy_the_list_can_draw_at_once() {
        let dir = crate::media_test_util::tmp_dir("retouch-previews");
        let full = preview_file(&dir, "https://x/big.png?sig=1");
        assert_eq!(full, preview_file(&dir, "https://x/big.png?sig=2"), "one file per picture, whatever its signature");
        image::RgbaImage::from_pixel(1600, 1000, image::Rgba([10, 20, 30, 255])).save(&full).unwrap();
        assert!(make_small(&full));
        let small = image::open(small_file(&full)).unwrap();
        assert!(small.width() <= 320 && small.height() <= 200, "{}x{}", small.width(), small.height());
        assert!(small.width() * 10 / small.height() == 16, "the shape is kept");
        let mut st = RetouchState::default();
        note_preview(&mut st, "https://x/big.png", &full);
        assert_eq!(st.library_thumbs["https://x/big.png"], small_file(&full).to_string_lossy());
        assert_eq!(st.library_full["https://x/big.png"], full.to_string_lossy(), "the large view gets the original");
        std::fs::write(dir.join("not-a-picture.png"), b"text").unwrap();
        assert!(!make_small(&dir.join("not-a-picture.png")));
        assert!(is_picture("https://x/a.webp") && !is_picture("https://x/a.mp4?x=1"));
    }

    fn approval(seq: u64, id: &str) -> RetouchEvent {
        RetouchEvent {
            seq,
            kind: "action".into(),
            message: "Asking to approve: Gemini Omni edit".into(),
            data: json!({"action_id": id, "kind": "approval", "tool": "gemini_omni_video", "what": "Gemini Omni edit", "credits": 280, "basis": "8 s at 720p", "balance": 5000.0,
                "prompt": "Fix the wand", "media": [
                    {"label": "The clip", "kind": "video", "url": "https://x/clip.mp4"},
                    {"label": "Reference image", "name": "Gloss tube", "kind": "image", "url": "https://x/tube.png"},
                    {"label": "Bad", "kind": "image", "url": "file:///etc/passwd"}]}),
        }
    }

    #[test]
    fn a_paid_step_waits_for_the_user_and_runs_only_on_their_answer() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        rs(&s).retouch.session = Some(RetouchSession { id: "ab".into(), ..Default::default() });
        rs(&s).retouch.take(vec![approval(1, "p1")]);
        s.execute("retouch.pump", json!({})).unwrap();
        let waiting = rs(&s).retouch.approvals.clone();
        assert_eq!(waiting.len(), 1, "shown to the user, not answered");
        assert_eq!((waiting[0].credits, waiting[0].basis.as_str()), (Some(280), "8 s at 720p"));
        assert_eq!(waiting[0].prompt, "Fix the wand", "the user sees what the AI is asked");
        let sent: Vec<(&str, &str)> = waiting[0].media.iter().map(|m| (m.label.as_str(), m.name.as_str())).collect();
        assert_eq!(sent, [("The clip", ""), ("Reference image", "Gloss tube")], "and what it is sent (web files only)");
        s.execute("retouch.pump", json!({})).unwrap();
        assert_eq!(rs(&s).retouch.approvals.len(), 1, "a second pass does not answer it either");
        // the user writes instead of choosing: that answers the approval, and goes to the agent
        rs(&s).retouch.take(vec![approval(2, "p2")]);
        s.execute("retouch.pump", json!({})).unwrap();
        let r = s.execute("retouch.send", json!({"text": "do it at 720p instead"})).unwrap();
        assert_eq!(r["replied"], "p1", "the oldest waiting step is the one answered");
        assert!(rs(&s).retouch.events.iter().any(|e| e.kind == "user" && e.message == "do it at 720p instead"), "the reply shows at once");
        assert_eq!(rs(&s).retouch.approvals.len(), 1, "the other one still waits");
        let r = s.execute("retouch.approve", json!({"approved": false})).unwrap();
        assert_eq!((r["action"].as_str(), r["approved"].as_bool()), (Some("p2"), Some(false)));
        assert!(rs(&s).retouch.approvals.is_empty());
        assert!(s.execute("retouch.approve", json!({"approved": true})).is_err(), "nothing left to approve");
    }

    #[test]
    fn a_reopened_conversation_asks_again_only_for_approvals_its_agent_still_waits_for() {
        let mut st = RetouchState::default();
        let answered = RetouchEvent { seq: 3, kind: "action_done".into(), message: String::new(), data: json!({"action_id": "p1"}) };
        let log = vec![approval(1, "p1"), approval(2, "p2"), answered];
        st.load(RetouchSession { id: "ab".into(), running: true, ..Default::default() }, log.clone());
        assert_eq!(st.approvals.iter().map(|a| a.action.as_str()).collect::<Vec<_>>(), ["p2"]);
        // an agent that stopped (restarted, failed) waits for nothing: no card to answer
        st.load(RetouchSession { id: "ab".into(), ..Default::default() }, log);
        assert!(st.approvals.is_empty());
        assert!(st.pending.is_empty(), "nothing is run from an old log");
    }

    #[test]
    fn a_command_outside_the_allowlist_is_answered_with_an_error_and_not_run() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let before = s.execute("project.inspect", json!({})).unwrap()["revision"].clone();
        rs(&s).retouch.session = Some(RetouchSession { id: "ab".into(), ..Default::default() });
        rs(&s).retouch.pending.push_back(("a1".into(), Action::Command { command: "file.save".into(), params: json!({"path": "/tmp/x"}) }));
        s.execute("retouch.pump", json!({})).unwrap();
        assert_eq!(s.execute("project.inspect", json!({})).unwrap()["revision"], before, "nothing ran");
        assert!(rs(&s).retouch.pending.is_empty());
    }

    #[test]
    fn the_context_names_the_selected_clip_and_the_clip_under_the_playhead() {
        let mut s = Session::default();
        s.execute("file.openDemoProject", json!({})).unwrap();
        let ctx = context(&mut s);
        let clips = ctx["sequence"]["clips"].as_array().cloned().unwrap_or_default();
        assert!(!clips.is_empty(), "{ctx}");
        let first = clips[0]["clip"].as_u64().unwrap();
        s.execute("timeline.select", json!({"clips": [first]})).unwrap();
        let ctx = context(&mut s);
        assert_eq!(ctx["selection"][0]["clip"].as_u64(), Some(first));
        assert!(ctx["clip_at_playhead"].is_object() || ctx["clip_at_playhead"].is_null());
    }
}
