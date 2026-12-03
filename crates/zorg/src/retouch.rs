//! Retouch Studio: a conversation with an AI editor that works on the user's clips.
//!
//! The service runs the agent; the editor sends each request with what it shows (the selected
//! clips, the clip at the playhead, the sequence) and runs the actions the agent asks for
//! ([`Action`]): an allowlisted editor command, uploading a clip's media for an AI edit, or bringing
//! a finished edit in. The editor answers each action; the agent waits for that answer.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Editor commands the agent may ask for: reading the project and editing clips on the timeline.
/// The service checks the same list; anything else is refused here too.
pub const ALLOWED_COMMANDS: &[&str] = &[
    "sequence.inspect",
    "project.inspect",
    "effects.list",
    "timeline.razor",
    "timeline.trim",
    "timeline.move",
    "timeline.delete",
    "timeline.place",
    "timeline.select",
    "timeline.slip",
    "timeline.slide",
    "timeline.roll",
    "timeline.rateStretch",
    "clip.speedDuration",
    "clip.audioGain",
    "clip.rename",
    "clip.enable",
    "clip.frameHold",
    "clip.replaceFromBin",
    "sequence.lift",
    "sequence.extract",
    "effects.apply",
    "effects.setParam",
    "effects.setKeyframe",
    "effects.addKeyframe",
    "effects.remove",
    "effects.reset",
    "effects.toggleEnabled",
    "essentialSound.inspect",
    "essentialSound.setType",
    "essentialSound.set",
    "essentialSound.generateDucking",
    "essentialSound.autoMatch",
    "transcript.inspect",
    "transcript.search",
    "transcript.set",
    "transcript.select",
    "transcript.createCaptions",
    "sequence.closeGap",
    // cuts by what is said are proposed, marked on the timeline, and made only when the user applies them
    "retouch.proposeCuts",
    "retouch.words",
    // on-device speech noise reduction (free; the cleaned sound replaces the clips' sound)
    "audio.cleanVoice",
];

/// A model a session can run on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub maker: String,
}

/// A retouch session (one conversation).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetouchSession {
    pub id: String,
    /// Named after the first request (renamable); empty until then.
    pub title: String,
    pub model: String,
    /// ISO time of the last change.
    pub updated_at: String,
    /// `idle`, `working`, `waiting_editor` or `failed`.
    pub status: String,
    pub running: bool,
}

/// One entry of a session's log.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetouchEvent {
    pub seq: u64,
    /// `user`, `say`, `thought`, `action`, `action_done`, `action_failed`, `ai`, `ai_failed`,
    /// `result`, `done`, `stopped`, `failed`.
    #[serde(rename = "type")]
    pub kind: String,
    pub message: String,
    pub data: Value,
}

/// What the agent asks the editor to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Run an editor command (only [`ALLOWED_COMMANDS`]).
    Command { command: String, params: Value },
    /// Upload a timeline clip's media and answer with its URL and the range the clip uses.
    Upload { clip: u64 },
    /// Upload a file of the computer the user attached as a reference (by its id, "r2"); answered
    /// with its URL.
    UploadReference { reference: String },
    /// Bring a finished edit in: `replace` the clip's media, place it `above` / `after` it, or only
    /// import it (`bin`).
    Apply { url: String, clip: u64, how: String },
    /// Ask the user to approve a paid AI step (its estimated credits); answered with
    /// `{"approved": bool}`.
    Approval(Approval),
}

/// A paid AI step waiting for the user's go-ahead.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Approval {
    /// The action it answers.
    pub action: String,
    /// The media tool it would run.
    pub tool: String,
    /// What it does, in plain words.
    pub what: String,
    /// Estimated credits (None: no estimate).
    pub credits: Option<i64>,
    /// What the estimate is based on ("8 s at 720p").
    pub basis: String,
    /// The user's credit balance, when known.
    pub balance: Option<f64>,
    /// The prompt the AI gets, in full.
    pub prompt: String,
    /// The media it is sent: the clip's part, the references, frames, sound.
    pub media: Vec<SentMedia>,
}

/// One piece of media a paid AI step sends, shown before the user approves it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SentMedia {
    /// What it is to the step ("The clip", "Reference image").
    pub label: String,
    /// The user's name for it (a reference), if any.
    pub name: String,
    /// The user's note on it.
    pub note: String,
    /// "image", "video" or "audio".
    pub kind: String,
    pub url: String,
}

impl RetouchEvent {
    /// The action this event asks for, with its id (an `action` event).
    pub fn action(&self) -> Option<(String, Action)> {
        if self.kind != "action" {
            return None;
        }
        let d = &self.data;
        let id = d["action_id"].as_str()?.to_string();
        let action = match d["kind"].as_str()? {
            "command" => Action::Command { command: d["command"].as_str()?.to_string(), params: d["params"].clone() },
            "upload" => Action::Upload { clip: d["clip"].as_u64()? },
            "upload_reference" => Action::UploadReference { reference: d["reference"].as_str()?.to_string() },
            "apply" => Action::Apply { url: d["url"].as_str()?.to_string(), clip: d["clip"].as_u64()?, how: d["how"].as_str()?.to_string() },
            "approval" => Action::Approval(Approval {
                action: id.clone(),
                tool: d["tool"].as_str().unwrap_or_default().to_string(),
                what: d["what"].as_str().unwrap_or_default().to_string(),
                credits: d["credits"].as_i64(),
                basis: d["basis"].as_str().unwrap_or_default().to_string(),
                balance: d["balance"].as_f64(),
                prompt: d["prompt"].as_str().unwrap_or_default().to_string(),
                media: d["media"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| {
                        let url = m["url"].as_str().filter(|u| crate::is_http_url(u))?.to_string();
                        let text = |k: &str| m[k].as_str().unwrap_or_default().to_string();
                        Some(SentMedia { label: text("label"), name: text("name"), note: text("note"), kind: text("kind"), url })
                    })
                    .collect(),
            }),
            _ => return None,
        };
        Some((id, action))
    }

    /// The URL of a finished AI edit (a `result` event).
    pub fn result_url(&self) -> Option<&str> {
        (self.kind == "result").then(|| self.data["url"].as_str()).flatten()
    }
}

/// Whether the agent may run `command` in the editor.
pub fn allowed(command: &str) -> bool {
    ALLOWED_COMMANDS.contains(&command)
}

/// A session or action id goes into a path: the service makes them hexadecimal.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn actions_are_read_from_their_events_and_unknown_ones_are_ignored() {
        let e = |data| RetouchEvent { kind: "action".into(), data, ..Default::default() };
        let cut = e(json!({"action_id": "ab12", "kind": "command", "command": "timeline.razor", "params": {"seconds": 2}}));
        assert!(matches!(cut.action(), Some((id, Action::Command { command, .. })) if id == "ab12" && command == "timeline.razor"));
        assert!(e(json!({"action_id": "ab12", "kind": "format_disk"})).action().is_none());
        assert!(!allowed("file.save") && allowed("timeline.trim"));
        assert!(valid_id("6b10ab") && !valid_id("../x"));
    }
}
