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
//! {index}`, `retouch.applyCuts`, `retouch.discardCuts`.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use filmcraft_zorg::retouch::{Action, ModelInfo, RetouchEvent, RetouchSession, allowed};
use filmcraft_zorg::{self as zorg};

use crate::commands::{CommandSpec, bad, str_p};
use crate::narration::{finish, new_job, spawn};
use crate::zorg_studio::{Net, Shared, ZorgState, err_text, lock, session_job, signed_in, spec, state, with_client};
use crate::{Result, Session};

/// Ticks per second (`filmcraft_time::Tick`).
const TICKS: f64 = 254_016_000_000.0;
/// How often the session's log is read while the agent works.
const POLL: Duration = Duration::from_millis(600);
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
    pub error: Option<String>,
    /// Cuts proposed for the user's go-ahead (marked on the timeline meanwhile).
    pub cuts: Vec<Cut>,
    /// What the proposal is ("Pauses longer than 0.6 s"), for the panel.
    pub cuts_title: String,
}

impl RetouchState {
    /// Show an opened conversation: its log and its model. Its actions were answered when they were
    /// asked: they are shown, never run again.
    pub fn load(&mut self, session: RetouchSession, events: Vec<RetouchEvent>) {
        let (models, sessions) = (std::mem::take(&mut self.models), self.sessions.take());
        // proposed cuts belong to the timeline (their markers are on it), not to a conversation
        let (cuts, cuts_title) = (std::mem::take(&mut self.cuts), std::mem::take(&mut self.cuts_title));
        *self = RetouchState { models, sessions, cuts, cuts_title, model: session.model.clone(), session: Some(session), ..RetouchState::default() };
        for e in &events {
            if let Some((id, _)) = e.action() {
                self.seen.insert(id);
            }
        }
        self.last_seq = events.last().map_or(0, |e| e.seq);
        self.events = events;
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
    let keep = (std::mem::take(&mut st.retouch.models), std::mem::take(&mut st.retouch.model), st.retouch.sessions.take());
    let (cuts, cuts_title) = (std::mem::take(&mut st.retouch.cuts), std::mem::take(&mut st.retouch.cuts_title));
    st.retouch = RetouchState { models: keep.0, model: keep.1, sessions: keep.2, cuts, cuts_title, ..RetouchState::default() };
    Ok(json!({"new": true}))
}

fn send(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.send";
    let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(cmd, "write what to edit"))?.chars().take(4000).collect::<String>();
    let account = signed_in(s, cmd)?;
    let ctx = context(s);
    let (session, model) = {
        let mut st = rs(s);
        if st.retouch.running {
            return Err(bad(cmd, "the retoucher is still working on the last request"));
        }
        st.retouch.running = true;
        st.retouch.error = None;
        // shown at once, before the service has it (replaced by its copy)
        st.retouch.events.push(RetouchEvent { seq: 0, kind: "user".into(), message: text.clone(), data: json!({"local": true}) });
        (st.retouch.session.as_ref().map(|x| x.id.clone()), st.retouch.model.clone())
    };
    let job = new_job(s, FOLLOW_LABEL.into());
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let id = spawn(s, job, false, "retouch-follow", move || {
        let t0 = web_time::Instant::now();
        let out = run_request(&shared, account, session, &model, &text, &ctx, &prog.cancel);
        {
            let mut st = lock(&shared);
            st.retouch.running = false;
            st.retouch.following = None;
            if let Err(e) = &out {
                st.retouch.error = Some(e.clone());
                // not sent: the request shown as it was sent goes
                st.retouch.events.retain(|x| !x.data["local"].as_bool().unwrap_or(false));
            }
        }
        finish(&prog, &res, out.map(|()| "Done".to_string()), t0);
    })?;
    rs(s).retouch.following = Some(id);
    Ok(json!({"job": id}))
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
    // follow until the agent stops working and every action it asked for is answered
    let mut quiet = 0u32;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let after = lock(shared).retouch.last_seq;
        let (events, running) = with_client(shared, account.clone(), |c| c.retouch_events(&sid, after)).map_err(|e| err_text(&e))?;
        let busy = {
            let mut st = lock(shared);
            st.retouch.take(events);
            st.retouch.has_work()
        };
        quiet = if running || busy { 0 } else { quiet + 1 };
        // the agent posts its last words just before it stops: read once more after that
        if quiet >= 2 {
            // the conversation's title (named after its first request) and its place in the list
            if let Ok(fresh) = with_client(shared, account.clone(), |c| c.retouch_session(&sid)) {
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
            Action::Apply { url, clip, how } => download(s, &sid, &action_id, url, clip, how),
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
        move |c| c.retouch_answer(&sid, &action, &answer),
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
            let url = upload_file(net, &path)?;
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
            s.execute("clip.replaceFromBin", json!({"clips": [r.clip], "item": item}))?;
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
        json!({"target": "program", "time": c.start, "name": format!("Cut: {}", c.label), "color": CUT_COLOR, "durationFrames": frames.max(1), "comment": "Proposed by Retouch Studio"}),
    )?;
    r["marker"].as_u64().ok_or_else(|| bad("retouch.proposeCuts", "could not mark the cut"))
}

fn unmark(s: &mut Session, ids: &[u64]) {
    if !ids.is_empty() {
        // markers the user removed by hand are already gone: nothing to do then
        let _ = s.execute("markers.delete", json!({"target": "program", "markers": ids}));
    }
}

/// Silent stretches in the sound of audio clips (sequence time), found from the audio itself: a level
/// envelope (10 ms hops) against a threshold set from each clip's own noise floor and speech level, so a
/// noisy room still shows its pauses. Each pause of at least `min` keeps `keep` of breathing room at
/// both ends. Word timings cannot do this: speech recognisers stretch words over the pauses after them.
fn silences(s: &Session, clips: &[filmcraft_project::ClipId], min: f64, keep: f64) -> Vec<(filmcraft_time::Tick, filmcraft_time::Tick, String)> {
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
            let (a, b) = (pair[0], pair[1]);
            if b - a >= min {
                let (ca, cb) = (a + keep, b - keep);
                if cb > ca {
                    let (ta, tb) = (Tick::from_seconds_f64(ca).clamp(it.start, it.end()), Tick::from_seconds_f64(cb).clamp(it.start, it.end()));
                    out.push((ta, tb, format!("silence {:.1} s", b - a)));
                }
            }
        }
    }
    out.sort_by_key(|c| c.0);
    // two clips heard together (a stereo pair, a linked mic) report the same pause once
    out.dedup_by(|b, a| b.0 < a.1);
    out
}

/// Propose cuts without making them: `kind` `silences` (`clips`, `minSeconds`, `keepSeconds`: from the
/// sound itself), `pauses` (`minSeconds`, `keepSeconds`: between transcript words), `fillers`
/// (`fillers`), `phrase` (`text`: every place it is said) or `ranges` (`ranges`: [[from, to, label]] in
/// sequence seconds). They are marked on the timeline; the user applies or discards them.
fn propose_cuts(s: &mut Session, p: &Value) -> Result<Value> {
    use filmcraft_edit::transcript as tx;
    use filmcraft_time::Tick;
    let cmd = "retouch.proposeCuts";
    let kind = str_p(p, "kind").unwrap_or("pauses").to_string();
    let words = crate::transcript::sequence_words(s);
    let rate = s.sequence_rate();
    let secs_p = |k: &str, d: f64| p.get(k).and_then(Value::as_f64).unwrap_or(d);
    let (title, found): (String, Vec<(Tick, Tick, String)>) = match kind.as_str() {
        "silences" => {
            let (min, keep) = (secs_p("minSeconds", 0.6), secs_p("keepSeconds", 0.15));
            // the clips named, else the selected audio clips, else every audio clip
            let mut wanted: Vec<filmcraft_project::ClipId> = p
                .get("clips")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).map(filmcraft_project::ClipId).collect())
                .unwrap_or_default();
            if wanted.is_empty() {
                let audio: HashSet<u64> =
                    s.active_sequence().map(|q| q.audio_tracks.iter().flat_map(|t| t.items.iter().map(|i| i.id.0)).collect()).unwrap_or_default();
                wanted = s.state.selection.iter().copied().filter(|c| audio.contains(&c.0)).collect();
            }
            (format!("Silences longer than {min:.1} s"), silences(s, &wanted, min, keep))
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
        _ => return Err(bad(cmd, "kind is silences, pauses, fillers, phrase or ranges")),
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
        for (a, b, label) in found {
            let mut c = Cut { start: a.0.max(0) as u64, end: b.0.max(0) as u64, label, keep: false, marker: None };
            c.marker = Some(mark(s, &c)?);
            cuts.push(c);
        }
        Ok(cuts)
    })?;
    let total: f64 = cuts.iter().map(Cut::seconds).sum();
    let list: Vec<Value> = cuts.iter().map(|c| json!({"from": c.start as f64 / TICKS, "to": c.end as f64 / TICKS, "label": c.label})).collect();
    let mut st = rs(s);
    st.retouch.cuts = cuts;
    st.retouch.cuts_title = title;
    Ok(
        json!({"proposed": list.len(), "seconds": (total * 100.0).round() / 100.0, "cuts": list, "note": "marked on the timeline; the user applies or discards them in Retouch Studio"}),
    )
}

/// Keep (untick) or cut (tick) one proposed cut; its marker goes and comes back with it.
fn toggle_cut(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "retouch.toggleCut";
    let i = p.get("index").and_then(Value::as_u64).ok_or_else(|| bad(cmd, "need `index`"))? as usize;
    let c = rs(s).retouch.cuts.get(i).cloned().ok_or_else(|| bad(cmd, "no such cut"))?;
    let marker = if c.keep {
        Some(mark(s, &c)?)
    } else {
        unmark(s, &c.marker.into_iter().collect::<Vec<_>>());
        None
    };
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
        s.edit_sequence("Apply Retouch Cuts", |q, ctx, _| Ok(filmcraft_edit::transcript::ripple_delete_ranges(q, ranges, ctx)))
    })?;
    rs(s).retouch.cuts_title.clear();
    Ok(json!({"cut": n, "seconds": removed.0 as f64 / TICKS}))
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
            r#"{"kind":"silences|pauses|fillers|phrase|ranges","clips":[id]?,"minSeconds":f?,"keepSeconds":f?,"fillers":[str]?,"text":str?,"ranges":[[from,to,label]]?,"title":str?}"#,
            propose_cuts,
            true,
        ),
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
