//! Drama Studio: ZorgSocial's autopilot micro-drama agent (the `drama-studio-agent` service).
//!
//! A drama is planned, cast, shot scene by scene, scored and cut by the service; the editor follows
//! it live. [`StreamParser`] reads its production log (`GET /drama/projects/{id}/events`, server-sent
//! events): saved [`Event`]s (the user's messages, the agents' thoughts, tool calls, takes, reviews,
//! scene cuts), token [`StreamItem::Delta`]s of the thinking and text as it streams, and
//! [`Progress`] snapshots.
//!
//! The service is fixed by the build like the API ([`DRAMA_URL`]); `ZORG_DRAMA_URL` overrides it.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Drama Studio in production.
pub const PRODUCTION_DRAMA_URL: &str = "https://drama.zorgsocial.com";
/// A local Drama Studio (`uvicorn main:app --port 8010` in `drama-studio-agent/`).
pub const LOCAL_DRAMA_URL: &str = "http://127.0.0.1:8010";
/// The Drama Studio this build talks to: local in development builds, production in release builds.
pub const DRAMA_URL: &str = if cfg!(debug_assertions) { LOCAL_DRAMA_URL } else { PRODUCTION_DRAMA_URL };

/// The service address: [`DRAMA_URL`]; a development build also takes `ZORG_DRAMA_URL`. A release
/// build (what is distributed) always talks to production.
pub fn drama_url() -> String {
    let dev = if cfg!(debug_assertions) { std::env::var("ZORG_DRAMA_URL").ok().filter(|u| u.starts_with("http")) } else { None };
    dev.unwrap_or_else(|| DRAMA_URL.to_string())
}

/// How far a drama is (the service computes it).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub percent: f32,
    /// planning, awaiting_approval, casting, shooting, scoring, editing, completed.
    pub phase: String,
    pub status: String,
    pub detail: String,
    pub shots_done: u32,
    pub shots_total: u32,
    pub scenes_done: u32,
    pub scenes_total: u32,
    pub credits_spent: i64,
    pub max_credits: i64,
    pub eta_seconds: Option<i64>,
    /// A runner is working on it now (only in stream snapshots).
    pub running: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub aspect_ratio: String,
    pub target_seconds: u32,
    pub language: String,
    pub autopilot: bool,
    pub music: bool,
    pub max_credits: i64,
    /// Studio skills the user activated (empty: the agent chooses).
    pub skills: Vec<String>,
    /// On: the agent cuts the scenes and the final video. Off: the editor lays each generation on
    /// the drama's timeline. Missing on dramas made before the switch, which were always cut.
    pub auto_edit: Option<bool>,
    /// Shot render resolution (`768P` or `2K`); empty on dramas made before the choice (768P).
    pub resolution: String,
    /// Most takes a shot gets (1-3); missing on older dramas (the server's default).
    pub max_takes: Option<u32>,
    /// Shot video model (`minimax-h3` or `gemini-omni`); empty on older dramas (MiniMax).
    pub video_model: String,
}

/// A studio skill a drama can follow (`GET /drama/skills`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkillInfo {
    pub name: String,
    pub title: String,
    pub description: String,
    /// `style` (the user activates it) or `prompt` (always on).
    pub role: String,
}

/// A drama in the list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub brief: String,
    pub status: String,
    pub detail: String,
    pub final_url: Option<String>,
    pub running: bool,
    pub progress: Progress,
    pub settings: Settings,
    pub updated_at: String,
}

impl Summary {
    /// The title, or the start of the brief while there is none.
    pub fn label(&self) -> String {
        if !self.title.trim().is_empty() {
            return self.title.clone();
        }
        let b: String = self.brief.chars().take(48).collect();
        if self.brief.chars().count() > 48 { format!("{b}…") } else { b }
    }

    /// Stopped part way (paused, stopped or failed): a new message starts it again, following it.
    pub fn redirectable(&self) -> bool {
        matches!(self.status.as_str(), "paused" | "failed" | "cancelled")
    }

    /// Still being made (or queued to be).
    pub fn active(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "planning" | "casting" | "shooting" | "scoring" | "editing")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CastRef {
    pub kind: String,
    pub name: String,
    pub url: String,
    /// A character's recorded voice sample.
    pub voice_url: Option<String>,
}

/// What a drama's own timeline holds while auto edit is off, each with its clip name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// The kept takes in story order, up to the first one not made yet (V1 and A1, back to back).
    pub shots: Vec<(String, String)>,
    /// The score (A2, from the start).
    pub score: Option<(String, String)>,
    /// Character sheets and set plates (a hidden V2, back to back).
    pub stills: Vec<(String, String)>,
    /// Voice samples (a muted A3, back to back).
    pub voices: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    pub passed: bool,
    pub score: i32,
    pub issues: Vec<String>,
    pub fix: String,
}

/// The kept take of a shot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Take {
    pub status: String,
    pub video_url: String,
    pub keyframe_url: String,
    pub last_frame_url: String,
    pub attempts: u32,
    pub review: Option<Review>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotPlan {
    pub id: String,
    pub seconds: u32,
    pub shot_type: String,
    pub camera: String,
    pub action: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScenePlan {
    pub shots: Vec<ShotPlan>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneRecord {
    pub status: String,
    pub plan: Option<ScenePlan>,
    pub shots: HashMap<String, Take>,
    pub video_url: Option<String>,
}

/// A whole drama: its summary, plan (as the service wrote it), cast, scenes and takes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drama {
    #[serde(flatten)]
    pub summary: Summary,
    pub plan: Option<Value>,
    pub cast: HashMap<String, CastRef>,
    pub scene_order: Vec<String>,
    pub scenes: HashMap<String, SceneRecord>,
    pub music_url: Option<String>,
    pub approved: bool,
    pub error: Option<String>,
    /// Autopilot off: generations proposed for the user's go-ahead, by key.
    pub proposals: HashMap<String, Proposal>,
    /// The user's own files attached to the drama (R1, R2…), in order.
    pub refs: Vec<UserRef>,
}

/// A file of the user's attached to a drama: a generation from their library or a link. The agents
/// call it by its handle (`R1`), and so can the user.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserRef {
    /// The handle, e.g. `R1`.
    pub id: String,
    pub url: String,
    /// `image`, `video` or `audio`.
    pub kind: String,
    pub name: String,
    /// `generation` or `link`.
    pub source: String,
    /// What the user wrote when attaching it.
    pub said: String,
}

/// A file attached to a message: one of the user's generations (`job_id`) or a link (`url`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl Attachment {
    /// One of the user's generations, by its job id (24 lowercase hex digits).
    pub fn job(job_id: &str, name: &str, kind: Option<&str>) -> Option<Attachment> {
        let ok = job_id.len() == 24 && job_id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        ok.then(|| Attachment { job_id: Some(job_id.to_string()), name: name.to_string(), kind: kind.map(str::to_string), url: None })
    }

    /// A remote file (`https://` or `gs://`).
    pub fn link(url: &str, name: &str, kind: Option<&str>) -> Option<Attachment> {
        let ok = (url.starts_with("https://") && url.len() > 8) || (url.starts_with("gs://") && url.len() > 5);
        ok.then(|| Attachment { url: Some(url.to_string()), name: name.to_string(), kind: kind.map(str::to_string), job_id: None })
    }
}

/// A finished generation in the user's library, to attach to a message.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryItem {
    pub job_id: String,
    pub url: String,
    pub kind: String,
    pub name: String,
    pub created_at: Option<String>,
}

/// A generation waiting for the user's go-ahead: what will be made, the prompt and the references.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Proposal {
    pub key: String,
    /// `character`, `location`, `voice`, `shot` or `music`.
    pub kind: String,
    pub label: String,
    pub model: String,
    pub prompt: String,
    pub references: Vec<String>,
    pub voices: Vec<ProposalVoice>,
    pub details: Value,
    /// `pending`, `revise` (a change was asked for) or `approved`.
    pub status: String,
    pub request: String,
    pub revision: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProposalVoice {
    pub name: String,
    pub url: String,
}

impl Proposal {
    /// Waits for the user (approve, edit or ask for a change).
    pub fn waiting(&self) -> bool {
        self.status == "pending"
    }
}

impl Drama {
    /// The generations waiting for the user's go-ahead, in a stable order (casting, voices, shots, score).
    pub fn waiting(&self) -> Vec<&Proposal> {
        let rank = |k: &str| match k {
            "character" => 0,
            "location" | "prop" => 1,
            "voice" => 2,
            "shot" => 3,
            _ => 4,
        };
        let mut out: Vec<&Proposal> = self.proposals.values().filter(|p| p.waiting()).collect();
        out.sort_by(|a, b| rank(&a.kind).cmp(&rank(&b.kind)).then_with(|| a.key.cmp(&b.key)));
        out
    }

    /// Scene id and title, in story order.
    pub fn scenes_in_order(&self) -> Vec<(String, String)> {
        let titles: HashMap<String, String> = self
            .plan
            .as_ref()
            .and_then(|p| p["scenes"].as_array())
            .map(|a| a.iter().map(|s| (s["id"].as_str().unwrap_or_default().to_string(), s["title"].as_str().unwrap_or_default().to_string())).collect())
            .unwrap_or_default();
        self.scene_order.iter().map(|id| (id.clone(), titles.get(id).cloned().unwrap_or_else(|| id.clone()))).collect()
    }

    /// What a media address of this drama is, as a clip name: "Final cut · <title>", "Scene 2, shot 1,
    /// take 1 · <title>", "Maya · character sheet · <title>"; None when the drama does not have it.
    pub fn name_of(&self, url: &str) -> Option<String> {
        let what = if self.summary.final_url.as_deref() == Some(url) {
            Some("Final cut".to_string())
        } else if self.music_url.as_deref() == Some(url) {
            Some("Score".to_string())
        } else if let Some(c) = self.cast.values().find(|c| c.url == url) {
            let what = match c.kind.as_str() {
                "character" => "character sheet",
                "prop" => "prop sheet",
                _ => "set",
            };
            Some(format!("{} · {what}", c.name))
        } else if let Some(c) = self.cast.values().find(|c| c.voice_url.as_deref() == Some(url)) {
            Some(format!("{} · voice", c.name))
        } else {
            self.scenes_in_order().iter().enumerate().find_map(|(i, (id, title))| {
                let s = self.scenes.get(id)?;
                if s.video_url.as_deref() == Some(url) {
                    return Some(format!("Scene {}: {title}", i + 1));
                }
                s.plan.iter().flat_map(|p| p.shots.iter().enumerate()).find_map(|(k, shot)| {
                    let t = s.shots.get(&shot.id)?;
                    let base = format!("Scene {}, shot {}, take {}", i + 1, k + 1, t.attempts.max(1));
                    if t.video_url == url {
                        Some(base)
                    } else if t.last_frame_url == url {
                        Some(format!("{base} · last frame"))
                    } else {
                        None
                    }
                })
            })
        }?;
        Some(format!("{what} · {}", self.summary.label()))
    }

    /// The agent cuts and mixes this drama itself (dramas made before the switch: yes).
    /// Most takes a shot gets (1-3; older dramas: 2).
    pub fn max_takes(&self) -> u32 {
        self.summary.settings.max_takes.unwrap_or(2).clamp(1, 3)
    }

    pub fn auto_edit(&self) -> bool {
        self.summary.settings.auto_edit.unwrap_or(true)
    }

    /// What its timeline holds while auto edit is off, named for the bin.
    pub fn layout(&self) -> Layout {
        let named = |u: &str| (u.to_string(), self.name_of(u).unwrap_or_else(|| u.rsplit('/').next().unwrap_or(u).to_string()));
        let mut shots = Vec::new();
        'story: for (id, _) in self.scenes_in_order() {
            let Some(s) = self.scenes.get(&id) else { break };
            let Some(plan) = &s.plan else { break };
            for shot in &plan.shots {
                match s.shots.get(&shot.id).filter(|t| t.video_url.starts_with("http")) {
                    Some(t) => shots.push(named(&t.video_url)),
                    None => break 'story, // the timeline follows the story: later shots wait for this one
                }
            }
        }
        let mut cast: Vec<&CastRef> = self.cast.values().collect();
        cast.sort_by(|a, b| (a.kind != "character", &a.name).cmp(&(b.kind != "character", &b.name)));
        Layout {
            shots,
            score: self.music_url.as_deref().filter(|u| u.starts_with("http")).map(named),
            stills: cast.iter().filter(|c| c.url.starts_with("http")).map(|c| named(&c.url)).collect(),
            voices: cast.iter().filter_map(|c| c.voice_url.as_deref()).filter(|u| u.starts_with("http")).map(named).collect(),
        }
    }

    /// Every media address the drama has (cast, takes, keyframes, scene cuts, the final), for previews.
    pub fn media(&self) -> Vec<(String, crate::MediaKind)> {
        let mut out = Vec::new();
        let mut add = |u: &str, k: crate::MediaKind| {
            if u.starts_with("http") && !out.iter().any(|(x, _): &(String, _)| x == u) {
                out.push((u.to_string(), k));
            }
        };
        let mut cast: Vec<&CastRef> = self.cast.values().collect();
        cast.sort_by(|a, b| a.name.cmp(&b.name));
        for c in cast {
            add(&c.url, crate::MediaKind::Image);
        }
        // the user's own files
        for r in &self.refs {
            if let Some(k) = crate::MediaKind::parse(&r.kind) {
                add(&r.url, k);
            }
        }
        // what a proposal waiting for the go-ahead would send
        for p in self.waiting() {
            for r in &p.references {
                add(r, crate::MediaKind::Image);
            }
            for v in &p.voices {
                add(&v.url, crate::MediaKind::Audio);
            }
        }
        for id in &self.scene_order {
            if let Some(s) = self.scenes.get(id) {
                for shot in s.plan.iter().flat_map(|p| &p.shots) {
                    if let Some(t) = s.shots.get(&shot.id) {
                        add(&t.video_url, crate::MediaKind::Video);
                    }
                }
                if let Some(u) = &s.video_url {
                    add(u, crate::MediaKind::Video);
                }
            }
        }
        if let Some(u) = &self.summary.final_url {
            add(u, crate::MediaKind::Video);
        }
        // sound for the timeline (auto edit off): the score and the cast voices
        if let Some(u) = &self.music_url {
            add(u, crate::MediaKind::Audio);
        }
        for c in self.cast.values() {
            if let Some(u) = &c.voice_url {
                add(u, crate::MediaKind::Audio);
            }
        }
        out
    }
}

/// A saved entry of the production log.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    pub seq: u64,
    #[serde(rename = "type")]
    pub kind: String,
    pub message: String,
    pub data: Value,
    pub at: String,
}

impl Event {
    /// The agent it came from, when it has one.
    pub fn agent(&self) -> Option<&str> {
        self.data["agent"].as_str()
    }

    /// The media address it carries (a take, a scene cut, the final, a cast picture).
    pub fn url(&self) -> Option<&str> {
        self.data["url"].as_str().filter(|u| u.starts_with("http"))
    }
}

/// Something learned about the user's taste, used when planning their dramas.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub id: String,
    pub text: String,
    pub source: Option<String>,
}

/// A new drama.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewDrama {
    pub brief: String,
    pub aspect_ratio: String,
    pub target_seconds: u32,
    pub language: String,
    pub autopilot: bool,
    pub music: bool,
    pub max_credits: Option<i64>,
    /// Files attached to the brief.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub attachments: Vec<Attachment>,
    /// Studio skills to activate (empty: the agent chooses).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub skills: Vec<String>,
    /// The agent cuts and mixes (else each generation goes to the timeline).
    #[serde(default)]
    pub auto_edit: bool,
    /// Shot render resolution: `768P` or `2K`.
    pub resolution: String,
    /// Most takes a shot gets (the first plus retakes), 1-3.
    pub max_takes: u32,
    /// Shot video model: `minimax-h3` or `gemini-omni`.
    pub video_model: String,
    /// Standing instructions the drama remembers from the start.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub memory: Vec<String>,
}

/// One item of the live stream.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamItem {
    Event(Event),
    /// A piece of an agent's thinking (`thought`) or text (`text`), live only.
    Delta {
        agent: String,
        kind: String,
        text: String,
    },
    Progress(Progress),
    /// The drama stopped running (finished, paused, failed, waiting for approval…).
    End {
        status: String,
    },
}

/// Media addresses written in a message (agents sometimes list their outputs), with their kind, in
/// order and once each. Only `https://` addresses of files the editor imports count.
pub fn media_in_text(text: &str) -> Vec<(String, crate::MediaKind)> {
    let mut out: Vec<(String, crate::MediaKind)> = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || matches!(c, '`' | '(' | ')' | '<' | '>' | '"' | '\'' | '[' | ']')) {
        let url = raw.trim_end_matches(['.', ',', ';', ':', '!', '?', '*']);
        if !url.starts_with("https://") || out.iter().any(|(u, _)| u == url) {
            continue;
        }
        if let Some((_, kind)) = crate::upload_type(url.split(['?', '#']).next().unwrap_or(url)) {
            out.push((url.to_string(), kind));
        }
    }
    out
}

/// The message with those addresses replaced by a pointer to the previews shown under it.
pub fn without_media(text: &str) -> String {
    let mut s = text.to_string();
    for (url, _) in media_in_text(text) {
        s = s.replace(&format!("`{url}`"), &url).replace(&url, "*(preview below)*");
    }
    s
}

/// Splits the event stream into [`StreamItem`]s (`event:` names the kind, `data:` is JSON).
#[derive(Default)]
pub struct StreamParser {
    buf: String,
}

const MAX_EVENT: usize = 1 << 20;

impl StreamParser {
    pub fn push(&mut self, chunk: &str) -> Vec<StreamItem> {
        self.buf.push_str(&chunk.replace("\r\n", "\n"));
        let mut out = Vec::new();
        while let Some(i) = self.buf.find("\n\n") {
            let raw: String = self.buf.drain(..i + 2).collect();
            out.extend(parse_item(&raw));
        }
        if self.buf.len() > MAX_EVENT {
            self.buf.clear();
        }
        out
    }

    pub fn finish(&mut self) -> Vec<StreamItem> {
        let raw = std::mem::take(&mut self.buf);
        parse_item(&raw).into_iter().collect()
    }
}

fn parse_item(raw: &str) -> Option<StreamItem> {
    let mut name = "message";
    let mut data = Vec::new();
    for line in raw.lines() {
        if let Some(n) = line.strip_prefix("event:") {
            name = n.trim();
        } else if let Some(d) = line.strip_prefix("data:") {
            data.push(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    if data.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(&data.join("\n")).ok()?;
    match name {
        "delta" => Some(StreamItem::Delta {
            agent: v["agent"].as_str().unwrap_or_default().to_string(),
            kind: v["kind"].as_str().unwrap_or("text").to_string(),
            text: v["text"].as_str().filter(|t| !t.is_empty())?.to_string(),
        }),
        "progress" => serde_json::from_value(v).ok().map(StreamItem::Progress),
        "end" => Some(StreamItem::End { status: v["status"].as_str().unwrap_or_default().to_string() }),
        _ => serde_json::from_value::<Event>(v).ok().filter(|e| e.seq > 0).map(StreamItem::Event),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_clip_is_named_by_what_it_is_in_the_drama() {
        let d: Drama = serde_json::from_value(serde_json::json!({
            "title": "Kova", "final_url": "https://x/final.mp4", "scene_order": ["s1"],
            "plan": {"scenes": [{"id": "s1", "title": "Hero"}]},
            "cast": {"maya": {"kind": "character", "name": "Maya", "url": "https://x/maya.png"}},
            "scenes": {"s1": {"plan": {"shots": [{"id": "a"}, {"id": "b"}]}, "video_url": "https://x/s1.mp4",
                "shots": {"b": {"video_url": "https://x/b.mp4", "last_frame_url": "https://x/b.png", "attempts": 2}}}}
        }))
        .unwrap_or_default();
        let name = |u: &str| d.name_of(u).unwrap_or_default();
        assert!(name("https://x/b.mp4").starts_with("Scene 1, shot 2, take 2"), "what it is comes first");
        assert!(name("https://x/b.png").contains("last frame") && name("https://x/final.mp4").starts_with("Final cut"));
        assert!(name("https://x/maya.png").starts_with("Maya") && name("https://x/s1.mp4").contains("Hero"));
        assert!(d.name_of("https://elsewhere/clip.mp4").is_none());
    }

    #[test]
    fn attachments_send_only_what_they_name_and_refuse_local_or_malformed_addresses() {
        let job = Attachment::job("66f1c0aa11bb22cc33dd44ee", "Meera", Some("image")).map(|a| serde_json::to_value(a).ok());
        assert_eq!(job.flatten(), Some(serde_json::json!({"job_id": "66f1c0aa11bb22cc33dd44ee", "name": "Meera", "kind": "image"})));
        assert!(Attachment::job("../66f1c0aa11bb22cc33dd", "", None).is_none());
        assert!(Attachment::job("66F1C0AA11BB22CC33DD44EE", "", None).is_none(), "the service takes lowercase ids");
        assert!(Attachment::link("https://cdn/a.png", "", None).is_some());
        assert!(Attachment::link("gs://bucket/a.png", "", None).is_some());
        for bad in ["http://cdn/a.png", "file:///etc/passwd", "https://"] {
            assert!(Attachment::link(bad, "", None).is_none(), "{bad}");
        }
    }
    use super::*;

    #[test]
    fn the_stream_yields_saved_events_deltas_progress_and_its_end() {
        let mut p = StreamParser::default();
        let mut items = p.push(
            "id: 3\nevent: thought\ndata: {\"seq\":3,\"type\":\"thought\",\"message\":\"Hmm\",\"data\":{\"agent\":\"showrunner\"}}\n\n: ping\n\nevent: del",
        );
        items.extend(p.push("ta\ndata: {\"live\":\"delta\",\"agent\":\"showrunner\",\"kind\":\"thought\",\"text\":\"Con\"}\r\n\r\n"));
        items.extend(p.push("event: progress\ndata: {\"percent\":42.5,\"phase\":\"shooting\",\"shots_done\":3,\"shots_total\":8}\n\nevent: end\ndata: {\"status\":\"completed\"}"));
        items.extend(p.finish());

        assert!(matches!(&items[0], StreamItem::Event(e) if e.kind == "thought" && e.agent() == Some("showrunner")));
        assert!(matches!(&items[1], StreamItem::Delta { kind, text, .. } if kind == "thought" && text == "Con"));
        assert!(matches!(&items[2], StreamItem::Progress(pr) if pr.shots_total == 8 && pr.percent > 40.0));
        assert_eq!(items[3], StreamItem::End { status: "completed".into() });
    }

    #[test]
    fn media_written_in_a_message_is_found_once_and_replaced() {
        let text = "Shot done.\n- Keyframe: `https://x/a/key.png`\n- Video: https://x/v.mp4.\n- Again https://x/v.mp4 and https://x/page";
        let found = media_in_text(text);
        assert_eq!(found, vec![("https://x/a/key.png".to_string(), crate::MediaKind::Image), ("https://x/v.mp4".to_string(), crate::MediaKind::Video)]);
        let shown = without_media(text);
        assert!(!shown.contains("key.png") && !shown.contains("v.mp4"));
        assert!(shown.contains("https://x/page"), "other links stay");
    }

    #[test]
    fn a_drama_lists_its_media_in_story_order_once() {
        let d: Drama = serde_json::from_value(serde_json::json!({
            "id": "a", "scene_order": ["s1"], "final_url": "https://x/final.mp4",
            "cast": {"maya": {"kind": "character", "name": "Maya", "url": "https://x/maya.png"}},
            "scenes": {"s1": {"status": "done", "video_url": "https://x/s1.mp4",
                "plan": {"shots": [{"id": "s1_sh1"}, {"id": "s1_sh2"}]},
                "shots": {"s1_sh2": {"video_url": "https://x/b.mp4"}, "s1_sh1": {"video_url": "https://x/a.mp4"}}}},
            "progress": {"percent": 50}
        }))
        .unwrap();
        let urls: Vec<String> = d.media().into_iter().map(|(u, _)| u).collect();
        assert_eq!(urls, ["https://x/maya.png", "https://x/a.mp4", "https://x/b.mp4", "https://x/s1.mp4", "https://x/final.mp4"]);
    }

    #[test]
    fn generations_waiting_for_a_go_ahead_are_listed_casting_first_and_their_references_fetched() {
        let d: Drama = serde_json::from_value(serde_json::json!({
            "id": "x", "status": "awaiting_go",
            "proposals": {
                "music": {"key": "music", "kind": "music", "prompt": "piano", "status": "pending"},
                "shot_s1_sh1_1": {"key": "shot_s1_sh1_1", "kind": "shot", "prompt": "p", "status": "pending",
                    "references": ["https://x/maya.png"], "voices": [{"name": "Maya", "url": "https://x/maya.wav"}], "details": {"seconds": 6}},
                "character_maya": {"key": "character_maya", "kind": "character", "prompt": "sheet", "status": "approved"},
                "location_cafe": {"key": "location_cafe", "kind": "location", "prompt": "plate", "status": "pending"}
            }
        }))
        .unwrap();
        let kinds: Vec<&str> = d.waiting().iter().map(|p| p.kind.as_str()).collect();
        assert_eq!(kinds, ["location", "shot", "music"], "approved ones are not waiting; casting comes first");
        let urls: Vec<String> = d.media().into_iter().map(|(u, _)| u).collect();
        assert!(urls.contains(&"https://x/maya.png".to_string()) && urls.contains(&"https://x/maya.wav".to_string()));
    }
}
