//! Chat sessions, shared with ZorgSocial's web Direct Studio (`/scene-composer/sessions`).
//!
//! The web composer keeps each chat as a list of [`Message`]s: a user message (the prompt, model,
//! first/last frames and reference media) followed by an assistant message (the result, or what
//! went wrong). The editor works with [`Turn`]s, one request and its result each;
//! [`turns_to_messages`] and [`messages_to_turns`] convert between the two, so sessions started
//! in either place open in the other.

use serde::{Deserialize, Serialize};

use crate::{MediaKind, ReferenceRole};

/// A file a message points at (`FrameImageData` on the server).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaRef {
    pub gcs_url: Option<String>,
    pub gcs_uri: Option<String>,
    pub name: Option<String>,
}

/// What a generation made.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GenResult {
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    pub prompt: String,
    pub job_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frames {
    pub first_frame: Option<MediaRef>,
    pub last_frame: Option<MediaRef>,
}

/// One message of a session, as the server stores it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    pub id: String,
    /// `user` or `assistant`.
    #[serde(rename = "type")]
    pub role: String,
    pub content: String,
    pub generation_type: Option<String>,
    pub model: Option<String>,
    /// `pending`, `completed` or `failed`.
    pub status: Option<String>,
    pub job_id: Option<String>,
    /// ISO 8601.
    pub timestamp: String,
    pub result: Option<GenResult>,
    pub frames: Option<Frames>,
    pub reference_images: Option<Vec<MediaRef>>,
    pub reference_videos: Option<Vec<MediaRef>>,
    pub reference_audios: Option<Vec<MediaRef>>,
}

/// A session in the list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub generation_count: u64,
    /// ISO 8601, UTC.
    pub updated_at: String,
    /// The last result: its kind and address.
    pub preview: Option<(MediaKind, String)>,
}

/// A page of the session list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionPage {
    pub items: Vec<SessionSummary>,
    pub total: u64,
}

/// Where a turn is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnStatus {
    #[default]
    Pending,
    Done,
    Failed,
}

/// A reference of a turn: a local file (this editor) and/or the address Zorg has it at.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TurnRef {
    pub kind: Option<MediaKind>,
    pub role: ReferenceRole,
    pub url: Option<String>,
    pub path: Option<String>,
    pub name: String,
}

/// One request and what came of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Turn {
    pub id: String,
    pub kind: Option<MediaKind>,
    pub model: String,
    pub prompt: String,
    /// "Video · Seedance 2.5 · 16:9 · 5s" (kept by the editor only).
    pub settings: String,
    /// The aspect ratio asked for (the placeholder's shape while it runs).
    pub aspect: Option<String>,
    pub credits: Option<f64>,
    pub refs: Vec<TurnRef>,
    /// ISO 8601.
    pub created: String,
    pub status: TurnStatus,
    pub error: Option<String>,
    /// The result's address at Zorg.
    pub result_url: Option<String>,
    /// The generation job at Zorg.
    pub remote_job: Option<String>,
    /// This editor's job, while it runs.
    pub job: Option<u64>,
}

impl Turn {
    pub fn kind(&self) -> MediaKind {
        self.kind.unwrap_or(MediaKind::Video)
    }

    /// The `generation_type` the web composer uses for this request.
    pub fn generation_type(&self) -> &'static str {
        let frames = self.refs.iter().filter(|r| r.role != ReferenceRole::Reference).count();
        match self.kind() {
            MediaKind::Image => "image",
            MediaKind::Audio => "text-to-speech",
            MediaKind::Video if frames >= 2 => "frames-to-video",
            MediaKind::Video if frames == 1 => "image-to-video",
            MediaKind::Video if !self.refs.is_empty() => "reference-video",
            MediaKind::Video => "text-to-video",
        }
    }
}

/// The web composer names a model of these catalogues with its service in front
/// (`openrouter-image:google/gemini-3-pro-image`).
const WEB_PREFIXES: [(&str, MediaKind); 3] =
    [("openrouter-image:", MediaKind::Image), ("openrouter-video:", MediaKind::Video), ("openrouter-tts:", MediaKind::Audio)];

/// A model id as the web composer stores it.
pub fn web_model_id(kind: MediaKind, id: &str) -> String {
    if id.is_empty() || WEB_PREFIXES.iter().any(|(p, _)| id.starts_with(p)) {
        return id.to_string();
    }
    let prefix = WEB_PREFIXES.iter().find(|(_, k)| *k == kind).map_or("", |(p, _)| p);
    format!("{prefix}{id}")
}

/// A stored model id as the editor's catalogues name it, and the kind its prefix says (older web
/// models such as `nano-banana` stay as they are).
pub fn editor_model_id(id: &str) -> (Option<MediaKind>, String) {
    match WEB_PREFIXES.iter().find(|(p, _)| id.starts_with(p)) {
        Some((p, k)) => (Some(*k), id[p.len()..].to_string()),
        None => (None, id.to_string()),
    }
}

fn media(r: &TurnRef) -> Option<MediaRef> {
    r.url.as_ref().map(|u| MediaRef { gcs_url: Some(u.clone()), gcs_uri: None, name: Some(r.name.clone()).filter(|n| !n.is_empty()) })
}

/// The messages a session stores for `turns` (references without an address yet are left out).
pub fn turns_to_messages(turns: &[Turn]) -> Vec<Message> {
    let mut out = Vec::with_capacity(turns.len() * 2);
    for t in turns {
        let of = |kind: MediaKind| -> Option<Vec<MediaRef>> {
            let v: Vec<MediaRef> = t.refs.iter().filter(|r| r.role == ReferenceRole::Reference && r.kind == Some(kind)).filter_map(media).collect();
            (!v.is_empty()).then_some(v)
        };
        let frame = |role: ReferenceRole| t.refs.iter().find(|r| r.role == role).and_then(media);
        let frames = Frames { first_frame: frame(ReferenceRole::FirstFrame), last_frame: frame(ReferenceRole::LastFrame) };
        let model = (!t.model.is_empty()).then(|| web_model_id(t.kind(), &t.model));
        out.push(Message {
            id: format!("{}-user", t.id),
            role: "user".into(),
            content: t.prompt.clone(),
            generation_type: Some(t.generation_type().into()),
            model: model.clone(),
            timestamp: t.created.clone(),
            frames: (frames.first_frame.is_some() || frames.last_frame.is_some()).then_some(frames),
            reference_images: of(MediaKind::Image),
            reference_videos: of(MediaKind::Video),
            reference_audios: of(MediaKind::Audio),
            ..Default::default()
        });
        let (status, content) = match t.status {
            TurnStatus::Pending => ("pending", "Generating…".to_string()),
            TurnStatus::Done => ("completed", format!("Your {} is ready.", t.kind().id())),
            TurnStatus::Failed => ("failed", t.error.clone().unwrap_or_else(|| "The generation failed".into())),
        };
        out.push(Message {
            id: format!("{}-assistant", t.id),
            role: "assistant".into(),
            content,
            generation_type: Some(t.generation_type().into()),
            model,
            status: Some(status.into()),
            job_id: t.remote_job.clone(),
            timestamp: t.created.clone(),
            result: t.result_url.as_ref().filter(|_| t.status == TurnStatus::Done).map(|u| GenResult {
                kind: t.kind().id().into(),
                url: u.clone(),
                prompt: t.prompt.clone(),
                job_id: t.remote_job.clone(),
            }),
            ..Default::default()
        });
    }
    out
}

/// The kind a web `generation_type` makes.
fn kind_of_generation(t: &str) -> Option<MediaKind> {
    let t = t.to_ascii_lowercase();
    if t.contains("video") {
        Some(MediaKind::Video)
    } else if t.contains("speech") || t.contains("tts") || t.contains("audio") {
        Some(MediaKind::Audio)
    } else if t.contains("image") {
        Some(MediaKind::Image)
    } else {
        None
    }
}

fn turn_refs(m: &Message) -> Vec<TurnRef> {
    let mut refs = Vec::new();
    let mut push = |r: &MediaRef, kind: MediaKind, role: ReferenceRole| {
        if let Some(u) = r.gcs_url.as_ref().filter(|u| crate::is_http_url(u)) {
            let name = r.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| crate::file_name_for(None, u, None, kind));
            refs.push(TurnRef { kind: Some(kind), role, url: Some(u.clone()), path: None, name });
        }
    };
    if let Some(f) = &m.frames {
        if let Some(r) = &f.first_frame {
            push(r, MediaKind::Image, ReferenceRole::FirstFrame);
        }
        if let Some(r) = &f.last_frame {
            push(r, MediaKind::Image, ReferenceRole::LastFrame);
        }
    }
    for (list, kind) in [(&m.reference_images, MediaKind::Image), (&m.reference_videos, MediaKind::Video), (&m.reference_audios, MediaKind::Audio)] {
        for r in list.iter().flatten() {
            push(r, kind, ReferenceRole::Reference);
        }
    }
    refs
}

/// The turns of a stored session: each user message with the assistant message after it.
/// Assistant messages without a request (the web composer's welcome) are skipped; a result of a
/// kind the editor cannot show (motion graphics) leaves its turn without one.
pub fn messages_to_turns(messages: &[Message]) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut open: Option<usize> = None;
    for m in messages {
        if m.role == "user" {
            let (model_kind, model) = editor_model_id(m.model.as_deref().unwrap_or_default());
            turns.push(Turn {
                id: m.id.trim_end_matches("-user").to_string(),
                kind: m.generation_type.as_deref().and_then(kind_of_generation).or(model_kind),
                model,
                prompt: m.content.clone(),
                refs: turn_refs(m),
                created: m.timestamp.clone(),
                status: TurnStatus::Pending,
                ..Default::default()
            });
            open = Some(turns.len() - 1);
            continue;
        }
        let result = m.result.as_ref().filter(|r| crate::is_http_url(&r.url));
        let idx = match open.take() {
            Some(i) => i,
            // a result with no request before it: its own turn, from the result's prompt
            None if result.is_some() => {
                turns.push(Turn {
                    id: m.id.clone(),
                    prompt: result.map(|r| r.prompt.clone()).unwrap_or_default(),
                    created: m.timestamp.clone(),
                    ..Default::default()
                });
                turns.len() - 1
            }
            None => continue,
        };
        let t = &mut turns[idx];
        if t.model.is_empty() {
            t.model = editor_model_id(m.model.as_deref().unwrap_or_default()).1;
        }
        t.remote_job = m.job_id.clone().or_else(|| result.and_then(|r| r.job_id.clone()));
        match result {
            Some(r) => match MediaKind::parse(&r.kind) {
                Some(k) => {
                    t.kind = Some(k);
                    t.result_url = Some(r.url.clone());
                    t.status = TurnStatus::Done;
                }
                None => {
                    t.status = TurnStatus::Failed;
                    t.error = Some(format!("A {} result, which the editor can't show", r.kind));
                }
            },
            None if m.status.as_deref() == Some("pending") => {
                t.status = TurnStatus::Failed;
                t.error = Some("This generation didn't finish".into());
            }
            None => {
                t.status = TurnStatus::Failed;
                t.error = Some(if m.content.trim().is_empty() { "The generation failed".into() } else { m.content.clone() });
            }
        }
    }
    // a request still waiting at the end was left unfinished
    for t in &mut turns {
        if t.status == TurnStatus::Pending {
            t.status = TurnStatus::Failed;
            t.error = Some("This generation didn't finish".into());
        }
    }
    turns
}

/// A `GET /scene-composer/sessions` answer.
pub fn parse_session_list(v: &serde_json::Value) -> SessionPage {
    let items = v["sessions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let id = s["_id"].as_str().or(s["id"].as_str()).filter(|i| valid_id(i))?.to_string();
                    let preview = s["preview"]["url"]
                        .as_str()
                        .filter(|u| crate::is_http_url(u))
                        .and_then(|u| MediaKind::parse(s["preview"]["type"].as_str().unwrap_or_default()).map(|k| (k, u.to_string())));
                    Some(SessionSummary {
                        id,
                        title: s["title"].as_str().unwrap_or("Untitled").to_string(),
                        generation_count: s["generation_count"].as_u64().unwrap_or(0),
                        updated_at: s["updated_at"].as_str().unwrap_or_default().to_string(),
                        preview,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    SessionPage { total: v["total"].as_u64().unwrap_or(items.len() as u64), items }
}

/// A session id the server issues (a MongoDB ObjectId: 24 hex digits), safe in a path.
pub fn valid_id(id: &str) -> bool {
    id.len() == 24 && id.chars().all(|c| c.is_ascii_hexdigit())
}

/// A time (milliseconds since 1970, UTC) as the ISO 8601 timestamp messages carry. The caller
/// reads the clock (`web_time` works in the browser build too).
pub fn iso_from_millis(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A time (milliseconds since 1970, UTC) for [`ago`].
pub fn utc_from_millis(ms: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

/// "just now", "5 min ago", "3 h ago", "yesterday", "4 days ago", or the date, for `iso` (UTC,
/// with or without an offset) seen at `now`.
pub fn ago(iso: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let parsed = chrono::DateTime::parse_from_rfc3339(iso)
        .map(|d| d.with_timezone(&chrono::Utc))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f").map(|n| n.and_utc()));
    let Ok(t) = parsed else { return String::new() };
    let secs = (now - t).num_seconds();
    match secs {
        s if s < 60 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3600),
        s if s < 2 * 86_400 => "yesterday".into(),
        s if s < 7 * 86_400 => format!("{} days ago", s / 86_400),
        _ => t.format("%-d %b %Y").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn r(kind: MediaKind, role: ReferenceRole, url: &str) -> TurnRef {
        TurnRef { kind: Some(kind), role, url: Some(url.into()), path: None, name: format!("{}.x", kind.id()) }
    }

    #[test]
    fn a_turn_round_trips_through_the_web_format() {
        let t = Turn {
            id: "t1".into(),
            kind: Some(MediaKind::Video),
            model: "bytedance/seedance-2.5".into(),
            prompt: "a hiker".into(),
            refs: vec![r(MediaKind::Image, ReferenceRole::FirstFrame, "https://s/a.png"), r(MediaKind::Image, ReferenceRole::LastFrame, "https://s/b.png")],
            created: "2026-11-30T10:00:00.000Z".into(),
            status: TurnStatus::Done,
            result_url: Some("https://s/out.mp4".into()),
            remote_job: Some("j1".into()),
            ..Default::default()
        };
        let msgs = turns_to_messages(std::slice::from_ref(&t));
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].generation_type.as_deref(), Some("frames-to-video"));
        assert!(msgs[0].frames.as_ref().is_some_and(|f| f.last_frame.is_some()));
        assert_eq!(msgs[1].result.as_ref().map(|r| r.kind.as_str()), Some("video"));
        assert_eq!(msgs[0].model.as_deref(), Some("openrouter-video:bytedance/seedance-2.5"), "stored as the web names it");
        let back = messages_to_turns(&msgs);
        assert_eq!(back[0].model, "bytedance/seedance-2.5", "opened as the editor's catalogue names it");
        assert_eq!(back.len(), 1);
        assert_eq!((back[0].kind, back[0].status), (Some(MediaKind::Video), TurnStatus::Done));
        assert_eq!(back[0].result_url, t.result_url);
        assert_eq!(back[0].refs.iter().map(|r| r.role).collect::<Vec<_>>(), vec![ReferenceRole::FirstFrame, ReferenceRole::LastFrame]);
        // the JSON is the server's shape
        let v = serde_json::to_value(&msgs[1]).unwrap();
        assert!(v["type"] == "assistant" && v["result"]["type"] == "video" && v.get("role").is_none());
    }

    #[test]
    fn web_sessions_open_with_their_welcome_skipped_and_unfinished_work_said() {
        let msgs: Vec<Message> = serde_json::from_value(json!([
            {"id": "welcome", "type": "assistant", "content": "Welcome to Advanced Scene Composer!", "timestamp": "2026-01-01T00:00:00Z"},
            {"id": "u1", "type": "user", "content": "a cat", "generation_type": "image", "model": "nano-banana", "timestamp": "2026-01-01T00:00:01Z",
             "reference_images": [{"gcs_url": "https://s/ref.png", "name": "ref.png"}]},
            {"id": "a1", "type": "assistant", "content": "", "status": "completed", "timestamp": "2026-01-01T00:00:09Z",
             "result": {"type": "image", "url": "https://s/cat.png", "prompt": "a cat"}},
            {"id": "u2", "type": "user", "content": "a dog", "generation_type": "text-to-video", "timestamp": "2026-01-01T00:01:00Z"},
            {"id": "a2", "type": "assistant", "content": "Video generation in progress...", "status": "pending", "timestamp": "2026-01-01T00:01:00Z"},
            {"id": "u3", "type": "user", "content": "a motion graphic", "timestamp": "2026-01-01T00:02:00Z"},
            {"id": "a3", "type": "assistant", "status": "completed", "timestamp": "2026-01-01T00:02:30Z", "result": {"type": "motion-graphic", "url": "https://s/m.json", "prompt": "x"}}
        ]))
        .unwrap();
        let turns = messages_to_turns(&msgs);
        assert_eq!(turns.len(), 3, "the welcome is not a turn");
        assert_eq!(turns[0].status, TurnStatus::Done);
        assert_eq!(turns[0].refs.len(), 1);
        assert_eq!(turns[0].model, "nano-banana", "an older web model keeps its name");
        assert_eq!((turns[1].kind, turns[1].status), (Some(MediaKind::Video), TurnStatus::Failed), "pending on the server never finished");
        assert!(turns[2].result_url.is_none() && turns[2].status == TurnStatus::Failed, "a result the editor can't show");
    }

    #[test]
    fn references_without_an_address_are_not_stored() {
        let t = Turn {
            id: "t".into(),
            kind: Some(MediaKind::Image),
            refs: vec![TurnRef { kind: Some(MediaKind::Image), path: Some("/local.png".into()), ..Default::default() }],
            ..Default::default()
        };
        assert!(turns_to_messages(&[t])[0].reference_images.is_none());
    }

    #[test]
    fn session_lists_keep_only_safe_ids() {
        let p = parse_session_list(&json!({"sessions": [
            {"_id": "507f1f77bcf86cd799439011", "title": "Mountains", "generation_count": 3, "updated_at": "2026-11-30T10:00:00", "preview": {"type": "video", "url": "https://s/v.mp4"}},
            {"_id": "../../users", "title": "bad"}
        ], "total": 2}));
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].preview.as_ref().map(|x| x.0), Some(MediaKind::Video));
    }

    #[test]
    fn times_read_as_how_long_ago() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-30T12:00:00Z").unwrap().with_timezone(&chrono::Utc);
        assert_eq!(utc_from_millis(now.timestamp_millis()), now);
        assert_eq!(iso_from_millis(now.timestamp_millis()), "2026-11-30T12:00:00.000Z");
        assert_eq!(ago("2026-11-30T11:55:00", now), "5 min ago", "the server's naive UTC times");
        assert_eq!(ago("2026-11-30T09:00:00.000Z", now), "3 h ago");
        assert_eq!(ago("2026-11-29T10:00:00Z", now), "yesterday");
        assert_eq!(ago("2026-10-01T10:00:00Z", now), "1 Oct 2026");
        assert_eq!(ago("not a date", now), "");
    }
}
