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

/// The service address: `ZORG_DRAMA_URL` when set, else [`DRAMA_URL`].
pub fn drama_url() -> String {
    std::env::var("ZORG_DRAMA_URL").ok().filter(|u| u.starts_with("http")).unwrap_or_else(|| DRAMA_URL.to_string())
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
}

impl Drama {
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
}
