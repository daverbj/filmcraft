//! The connection to a ZorgSocial account (the Direct Studio panel).
//!
//! - [`MediaKind`]: image, video or audio, and the Zorg API routes for each.
//! - [`Model`] / [`parse_models`]: the generation model catalogues, normalised across kinds.
//! - [`GenerateRequest`]: what a generation asks for, as the body Zorg expects.
//! - [`JobState`] / [`parse_status`]: a generation job's status.
//! - [`Asset`] / [`parse_assets`]: the user's Zorg asset library.
//! - [`sse`]: the prompt enhancer's server-sent event stream; [`restore_reference_tags`] keeps
//!   `@image1`-style tags intact through enhancement.
//! - [`sessions`]: chat sessions, shared with the web Direct Studio.
//! - [`Account`]: the signed-in account, kept in a private file.
//! - [`client`] (feature `net`): the HTTPS client that runs all of the above.
//!
//! Everything except [`client`] is pure and works in every build.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod account;
#[cfg(feature = "net")]
pub mod client;
pub mod drama;
pub mod retouch;
pub mod sessions;
pub mod sse;

pub use account::Account;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// ZorgSocial's production API.
pub const PRODUCTION_BASE_URL: &str = "https://api.zorgsocial.com";

/// The API a local development server (`uvicorn src.main:app --port 8000`) answers on.
pub const LOCAL_BASE_URL: &str = "http://localhost:8000";

/// The API this build talks to, fixed when it is compiled: development builds (`cargo run`,
/// `debug_assertions` on) use the local development server, release builds (`cargo build
/// --release`) use production. There is no runtime override.
pub const BASE_URL: &str = if cfg!(debug_assertions) { LOCAL_BASE_URL } else { PRODUCTION_BASE_URL };

/// Which API a build talks to, for the panel's badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Environment {
    Local,
    Production,
}

impl Environment {
    /// This build's environment.
    pub const fn current() -> Environment {
        if cfg!(debug_assertions) { Environment::Local } else { Environment::Production }
    }

    pub fn label(self) -> &'static str {
        match self {
            Environment::Local => "Local",
            Environment::Production => "Production",
        }
    }
}

/// The duration that lets the model choose the clip's length (Seedance 2.5 lists it as `-1`).
pub const AUTO_DURATION: f64 = -1.0;

/// Whether `d` is the "the model chooses" duration.
pub fn is_auto_duration(d: f64) -> bool {
    d < 0.0
}

/// Sent with each generation so Zorg can tell where it came from (`project_source`).
pub const PROJECT_SOURCE: &str = "zorg-drama-studio";

#[derive(Debug, thiserror::Error)]
pub enum ZorgError {
    /// Not signed in, or the session expired and could not be renewed.
    #[error("not signed in to Zorg")]
    SignedOut,
    #[error("Zorg answered {status}: {message}")]
    Http { status: u16, message: String },
    #[error("could not reach Zorg: {0}")]
    Network(String),
    #[error("unexpected answer from Zorg: {0}")]
    Protocol(String),
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// This build has no network client (feature `net`).
    #[error("this build cannot connect to Zorg")]
    Unavailable,
}

pub type Result<T> = std::result::Result<T, ZorgError>;

/// What a generation makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

impl MediaKind {
    pub const ALL: [MediaKind; 3] = [MediaKind::Image, MediaKind::Video, MediaKind::Audio];

    pub fn id(self) -> &'static str {
        match self {
            MediaKind::Image => "image",
            MediaKind::Video => "video",
            MediaKind::Audio => "audio",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Image => "Image",
            MediaKind::Video => "Video",
            MediaKind::Audio => "Audio",
        }
    }

    pub fn parse(s: &str) -> Option<MediaKind> {
        MediaKind::ALL.into_iter().find(|k| k.id().eq_ignore_ascii_case(s.trim()))
    }

    /// The kind of a MIME type or a Zorg asset `type` (`image/png` is an image).
    pub fn from_type(t: &str) -> Option<MediaKind> {
        let t = t.trim().to_ascii_lowercase();
        MediaKind::parse(t.split('/').next().unwrap_or_default())
    }

    /// The route prefix of this kind's generation service.
    fn service(self) -> &'static str {
        match self {
            MediaKind::Image => "/openrouter-image",
            MediaKind::Video => "/video-gen",
            MediaKind::Audio => "/openrouter-tts",
        }
    }

    pub fn models_path(self) -> String {
        format!("{}/models", self.service())
    }

    pub fn generate_path(self) -> String {
        format!("{}/generate", self.service())
    }

    /// The status route of job `job` (`None` when the id could not be a single path segment).
    pub fn status_path(self, job: &str) -> Option<String> {
        let ok = !job.is_empty() && job.len() <= 128 && job.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        ok.then(|| format!("{}/status/{job}", self.service()))
    }

    /// The file extension used when a download names no type.
    pub fn default_extension(self) -> &'static str {
        match self {
            MediaKind::Image => "png",
            MediaKind::Video => "mp4",
            MediaKind::Audio => "mp3",
        }
    }
}

/// A generation model, normalised across the three catalogues.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Aspect ratios the model takes (empty: it takes none).
    pub aspect_ratios: Vec<String>,
    pub resolutions: Vec<String>,
    /// Clip lengths in seconds (video); [`AUTO_DURATION`] lets the model choose.
    pub durations: Vec<f64>,
    /// Voices (audio); empty when the model lists none.
    pub voices: Vec<String>,
    /// The model can add sound to a video.
    pub generate_audio: bool,
    /// What it takes as reference media (input references): images, and for some video models
    /// also videos and audio.
    pub reference_kinds: Vec<MediaKind>,
    /// Most reference files per generation, in all and of each kind (None: no published limit).
    pub reference_limits: ReferenceLimits,
    /// A reference kind the model cannot work without (an avatar model needs its face image).
    pub required_reference: Option<MediaKind>,
    /// Reference audio needs a reference image or video beside it.
    pub audio_needs_visual: bool,
    /// Exact frames a video model animates from: `first_frame`, `last_frame`.
    pub frames: Vec<String>,
}

/// Published caps on a model's reference files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReferenceLimits {
    pub total: Option<u32>,
    pub images: Option<u32>,
    pub videos: Option<u32>,
    pub audios: Option<u32>,
}

impl ReferenceLimits {
    pub fn of(&self, kind: MediaKind) -> Option<u32> {
        match kind {
            MediaKind::Image => self.images,
            MediaKind::Video => self.videos,
            MediaKind::Audio => self.audios,
        }
    }
}

impl Model {
    /// The model takes reference media or frames at all.
    pub fn takes_references(&self) -> bool {
        !self.reference_kinds.is_empty() || !self.frames.is_empty()
    }
}

/// What a reference file is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReferenceRole {
    /// Guides the subject, style or sound (`@image1`, `@video1`, `@audio1` in the prompt).
    #[default]
    Reference,
    /// The exact opening frame a video starts from.
    FirstFrame,
    /// The exact closing frame a video ends on.
    LastFrame,
}

impl ReferenceRole {
    pub fn id(self) -> &'static str {
        match self {
            ReferenceRole::Reference => "reference",
            ReferenceRole::FirstFrame => "firstFrame",
            ReferenceRole::LastFrame => "lastFrame",
        }
    }

    pub fn parse(s: &str) -> Option<ReferenceRole> {
        match s.trim() {
            "reference" | "" => Some(ReferenceRole::Reference),
            "firstFrame" | "first_frame" | "first" => Some(ReferenceRole::FirstFrame),
            "lastFrame" | "last_frame" | "last" => Some(ReferenceRole::LastFrame),
            _ => None,
        }
    }

    /// The frame type the video service names (`first_frame`, `last_frame`).
    pub fn frame_type(self) -> Option<&'static str> {
        match self {
            ReferenceRole::Reference => None,
            ReferenceRole::FirstFrame => Some("first_frame"),
            ReferenceRole::LastFrame => Some("last_frame"),
        }
    }
}

/// A reference file a generation sends, already at an http(s) address Zorg can fetch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub url: String,
    pub kind: MediaKind,
    #[serde(default)]
    pub role: ReferenceRole,
}

/// The prompt tag of each reference: `@image1` is the first reference image, `@video1` the first
/// reference video, and so on (frames get none: they are not referred to in the prompt).
pub fn reference_tag_list<'a>(refs: impl IntoIterator<Item = (MediaKind, ReferenceRole)> + 'a) -> Vec<Option<String>> {
    let mut n: std::collections::HashMap<MediaKind, u32> = std::collections::HashMap::new();
    refs.into_iter()
        .map(|(k, role)| {
            (role == ReferenceRole::Reference).then(|| {
                let c = n.entry(k).or_insert(0);
                *c += 1;
                format!("@{}{}", k.id(), c)
            })
        })
        .collect()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Values of an image model's capability descriptor (`{"type": "enum", "values": [...]}`).
fn enum_values(params: &Value, key: &str) -> Vec<String> {
    let d = &params[key];
    if d["type"].as_str() == Some("enum") { strings(&d["values"]) } else { Vec::new() }
}

/// The models of a `/<service>/models` answer (`{"models": [...]}`); entries without an id are skipped.
pub fn parse_models(kind: MediaKind, v: &Value) -> Vec<Model> {
    let Some(list) = v["models"].as_array() else { return Vec::new() };
    list.iter()
        .filter_map(|m| {
            let id = m["id"].as_str().filter(|s| !s.is_empty())?.to_string();
            let name = m["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(&id).to_string();
            let mut out = Model { id, name, description: m["description"].as_str().unwrap_or_default().to_string(), ..Default::default() };
            match kind {
                MediaKind::Image => {
                    let p = &m["supported_parameters"];
                    out.aspect_ratios = enum_values(p, "aspect_ratio");
                    out.resolutions = enum_values(p, "resolution");
                    let r = &p["input_references"];
                    if r.is_object() {
                        out.reference_kinds = vec![MediaKind::Image];
                        let max = r["max"].as_u64().map(|n| n.min(u64::from(u32::MAX)) as u32);
                        out.reference_limits = ReferenceLimits { total: max, images: max, ..Default::default() };
                    }
                }
                MediaKind::Video => {
                    out.aspect_ratios = strings(&m["supported_aspect_ratios"]);
                    out.resolutions = strings(&m["supported_resolutions"]);
                    out.durations = m["supported_durations"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
                    out.generate_audio = m["generate_audio"].as_bool().unwrap_or(false);
                    out.frames = strings(&m["supported_frame_images"]).into_iter().filter(|f| f == "first_frame" || f == "last_frame").collect();
                    out.reference_kinds =
                        strings(&m["supported_reference_modalities"]).iter().filter_map(|t| MediaKind::parse(t.trim_end_matches("_url"))).collect();
                    out.required_reference = m["required_reference_modality"].as_str().and_then(|t| MediaKind::parse(t.trim_end_matches("_url")));
                    let l = &m["reference_limits"];
                    let n = |k: &str| l[k].as_u64().map(|n| n.min(u64::from(u32::MAX)) as u32);
                    out.reference_limits = ReferenceLimits { total: n("total"), images: n("images"), videos: n("videos"), audios: n("audios") };
                    out.audio_needs_visual = l["audio_needs_visual"].as_bool().unwrap_or(false);
                }
                MediaKind::Audio => out.voices = strings(&m["supported_voices"]),
            }
            Some(out)
        })
        .collect()
}

/// A generation: the prompt and the settings the model takes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GenerateRequest {
    pub model: String,
    pub prompt: String,
    pub aspect_ratio: Option<String>,
    pub resolution: Option<String>,
    /// Seconds (video).
    pub duration: Option<f64>,
    /// Add sound to a video.
    pub generate_audio: Option<bool>,
    /// Voice id (audio).
    pub voice: Option<String>,
    /// Speaking speed (audio, 1 = normal).
    pub speed: Option<f64>,
    /// Reference media and frames (images and videos only), at addresses Zorg can fetch.
    pub references: Vec<Reference>,
}

impl GenerateRequest {
    /// Check what every kind needs.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.model.trim().is_empty() {
            return Err("choose a model".into());
        }
        if self.prompt.trim().is_empty() {
            return Err("write a prompt".into());
        }
        if self.duration.is_some_and(|d| !d.is_finite() || (d <= 0.0 && !is_auto_duration(d))) {
            return Err("the duration must be a positive number of seconds (or auto)".into());
        }
        if self.speed.is_some_and(|s| !s.is_finite() || !(0.25..=4.0).contains(&s)) {
            return Err("the speed must be between 0.25 and 4".into());
        }
        Ok(())
    }

    /// Whether `model` takes these references: kinds, frames, counts and combinations, as the
    /// service checks them, so the panel can say what is wrong before anything is sent.
    pub fn check_references(&self, kind: MediaKind, model: &Model) -> std::result::Result<(), String> {
        let refs: Vec<&Reference> = self.references.iter().filter(|r| r.role == ReferenceRole::Reference).collect();
        let frames: Vec<&Reference> = self.references.iter().filter(|r| r.role != ReferenceRole::Reference).collect();
        if kind == MediaKind::Audio && !self.references.is_empty() {
            return Err("speech takes no reference media".into());
        }
        if !self.references.is_empty() && !model.takes_references() {
            return Err(format!("{} takes no reference media", model.name));
        }
        if let Some(r) = refs.iter().find(|r| !model.reference_kinds.contains(&r.kind)) {
            let takes: Vec<&str> = model.reference_kinds.iter().map(|k| k.id()).collect();
            return Err(if takes.is_empty() {
                format!("{} takes no reference {}s; use it as a frame instead", model.name, r.kind.id())
            } else {
                format!("{} takes reference {} only, not {}", model.name, takes.join(", "), r.kind.id())
            });
        }
        for f in &frames {
            let Some(t) = f.role.frame_type() else { continue };
            if f.kind != MediaKind::Image {
                return Err("a first or last frame must be an image".into());
            }
            if !model.frames.iter().any(|m| m == t) {
                return Err(format!("{} cannot start or end on a given {}", model.name, t.replace('_', " ")));
            }
            if frames.iter().filter(|o| o.role == f.role).count() > 1 {
                return Err(format!("only one {}", t.replace('_', " ")));
            }
        }
        if !refs.is_empty() && !frames.is_empty() {
            return Err("use either first/last frames or references, not both".into());
        }
        let l = model.reference_limits;
        if let Some(max) = l.total
            && refs.len() > max as usize
        {
            return Err(format!("{} takes at most {max} reference file{}", model.name, if max == 1 { "" } else { "s" }));
        }
        for k in MediaKind::ALL {
            let n = refs.iter().filter(|r| r.kind == k).count();
            if let Some(max) = l.of(k)
                && n > max as usize
            {
                return Err(format!("{} takes at most {max} reference {}{}", model.name, k.id(), if max == 1 { "" } else { "s" }));
            }
        }
        let has = |k: MediaKind| refs.iter().any(|r| r.kind == k);
        if model.audio_needs_visual && has(MediaKind::Audio) && !has(MediaKind::Image) && !has(MediaKind::Video) {
            return Err("reference audio needs a reference image or video beside it".into());
        }
        if let Some(k) = model.required_reference
            && !has(k)
        {
            return Err(format!("{} needs a reference {}", model.name, k.id()));
        }
        Ok(())
    }

    /// The JSON body of `POST /<service>/generate` for `kind`.
    pub fn body(&self, kind: MediaKind) -> Value {
        let mut b = match kind {
            // text to speech reads `text`, the others `prompt`
            MediaKind::Audio => json!({"model": self.model, "text": self.prompt, "response_format": "mp3"}),
            _ => json!({"model": self.model, "prompt": self.prompt}),
        };
        b["project_source"] = json!(PROJECT_SOURCE);
        let nonempty = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|s| json!(s));
        let mut set = |k: &str, v: Option<Value>| {
            if let Some(v) = v {
                b[k] = v;
            }
        };
        match kind {
            MediaKind::Image => {
                set("aspect_ratio", nonempty(&self.aspect_ratio));
                set("resolution", nonempty(&self.resolution));
                let refs: Vec<Value> = self.references.iter().filter(|r| r.kind == MediaKind::Image).map(|r| json!({"url": r.url})).collect();
                set("input_references", (!refs.is_empty()).then(|| json!(refs)));
            }
            MediaKind::Video => {
                set("aspect_ratio", nonempty(&self.aspect_ratio));
                set("resolution", nonempty(&self.resolution));
                // the video service takes whole seconds
                // whole seconds; -1 asks the model to choose
                set("duration", self.duration.map(|d| json!(if is_auto_duration(d) { -1 } else { d.round().max(1.0) as i64 })));
                set("generate_audio", self.generate_audio.map(Value::Bool));
                let frames: Vec<Value> = self.references.iter().filter_map(|r| r.role.frame_type().map(|t| json!({"url": r.url, "frame_type": t}))).collect();
                let refs: Vec<Value> = self
                    .references
                    .iter()
                    .filter(|r| r.role == ReferenceRole::Reference)
                    .map(|r| json!({"url": r.url, "type": format!("{}_url", r.kind.id())}))
                    .collect();
                set("frame_images", (!frames.is_empty()).then(|| json!(frames)));
                set("input_references", (!refs.is_empty()).then(|| json!(refs)));
            }
            MediaKind::Audio => {
                set("voice", nonempty(&self.voice));
                set("speed", self.speed.map(|s| json!(s)));
            }
        }
        b
    }

    /// The settings the prompt enhancer weaves into its rephrasing.
    pub fn enhance_parameters(&self, kind: MediaKind) -> Value {
        let mut p = json!({"mode": kind.id(), "model": self.model});
        if kind != MediaKind::Audio {
            if let Some(a) = self.aspect_ratio.as_deref().filter(|s| !s.is_empty()) {
                p["aspect_ratio"] = json!(a);
            }
            if let Some(r) = self.resolution.as_deref().filter(|s| !s.is_empty()) {
                p["resolution"] = json!(r);
            }
        }
        if kind == MediaKind::Video {
            // how the attached pictures are used, as the web composer tells the enhancer
            if !self.references.is_empty() {
                let frames = self.references.iter().any(|r| r.role != ReferenceRole::Reference);
                p["image_mode"] = json!(if frames { "frames" } else { "reference" });
            }
            if let Some(d) = self.duration {
                p["duration"] = json!(if is_auto_duration(d) { "auto".to_string() } else { format!("{}s", d.round() as i64) });
            }
            if let Some(a) = self.generate_audio {
                p["audio"] = json!(if a { "on" } else { "off" });
            }
        }
        if kind == MediaKind::Audio
            && let Some(v) = self.voice.as_deref().filter(|s| !s.is_empty())
        {
            p["voice"] = json!(v);
        }
        p
    }
}

/// A finished generation's file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub url: String,
    pub name: Option<String>,
    pub content_type: Option<String>,
}

/// Where a generation job is.
#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    /// Still running; the service's status word (`pending`, `processing`, …).
    Running(String),
    Done {
        files: Vec<RemoteFile>,
        credits: Option<f64>,
    },
    Failed(String),
}

/// A `/<service>/status/<job>` answer.
pub fn parse_status(v: &Value) -> JobState {
    let status = v["status"].as_str().unwrap_or("pending").to_ascii_lowercase();
    match status.as_str() {
        "completed" | "succeeded" | "success" | "done" => {
            let files: Vec<RemoteFile> = v["uploaded_files"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|f| {
                            let url = f["gcs_url"].as_str().or(f["url"].as_str()).filter(|u| is_http_url(u))?.to_string();
                            let name = f["original_filename"].as_str().or(f["filename"].as_str()).map(str::to_string);
                            Some(RemoteFile { url, name, content_type: f["content_type"].as_str().map(str::to_string) })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if files.is_empty() {
                JobState::Failed("the generation finished without a file".into())
            } else {
                JobState::Done { files, credits: v["credits_deducted"].as_f64() }
            }
        }
        "failed" | "error" | "cancelled" | "canceled" => {
            JobState::Failed(v["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("the generation failed").to_string())
        }
        other => JobState::Running(other.to_string()),
    }
}

/// An asset in the user's Zorg library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub id: String,
    pub name: String,
    /// None: a kind the editor cannot import (fonts, posts, palettes…).
    pub kind: Option<MediaKind>,
    pub url: String,
    pub mime: Option<String>,
    pub size: Option<u64>,
    /// When it was uploaded or made (ISO), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// A picture to preview it by (a generation's thumbnail), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
}

/// One page of the asset library.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetPage {
    pub items: Vec<Asset>,
    pub total: u64,
    pub page: u32,
    pub has_more: bool,
}

/// A `GET /assets` answer (`{"items": [...]}`, or a bare array from older servers). Assets without
/// a downloadable URL are left out.
pub fn parse_assets(v: &Value, page: u32) -> AssetPage {
    let list = v["items"].as_array().or_else(|| v.as_array());
    let items: Vec<Asset> = list
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let url = x["url"].as_str().or(x["image_url"].as_str()).filter(|u| is_http_url(u))?.to_string();
                    let id = x["id"].as_str().or(x["_id"].as_str()).unwrap_or(&url).to_string();
                    let name = x["name"].as_str().or(x["filename"].as_str()).filter(|s| !s.is_empty()).unwrap_or(&id).to_string();
                    let mime = x["mime_type"].as_str().or(x["content_type"].as_str()).map(str::to_string);
                    let kind = x["type"].as_str().and_then(MediaKind::from_type).or_else(|| mime.as_deref().and_then(MediaKind::from_type));
                    let created = x["uploaded_at"].as_str().or(x["created_at"].as_str()).filter(|d| !d.is_empty()).map(str::to_string);
                    Some(Asset { id, name, kind, url, mime, size: x["size"].as_u64(), created, thumb: None })
                })
                .collect()
        })
        .unwrap_or_default();
    let total = v["total"].as_u64().unwrap_or(items.len() as u64);
    AssetPage { has_more: v["has_more"].as_bool().unwrap_or(false), total, page, items }
}

/// The library as the user sees it: their generations (`/comfyui/jobs`) and their uploaded assets,
/// newest first. Generated files are not copied into the asset library, so without them the latest
/// videos and pictures would be missing. A file in both shows once; undated assets go last.
pub fn merge_library(assets: AssetPage, jobs: (Vec<MediaJob>, bool)) -> AssetPage {
    let (jobs, more_jobs) = jobs;
    let mut seen = std::collections::HashSet::new();
    let mut items: Vec<Asset> = jobs
        .into_iter()
        .map(|j| Asset {
            id: j.job,
            name: j.name,
            kind: Some(j.kind),
            url: j.url,
            mime: None,
            size: None,
            created: Some(j.created).filter(|c| !c.is_empty()),
            thumb: j.thumb,
        })
        .chain(assets.items)
        .filter(|a| seen.insert(a.url.split('?').next().unwrap_or(&a.url).to_string()))
        .collect();
    // ISO dates sort as text; an undated one sorts after every dated one
    items.sort_by(|a, b| b.created.as_deref().unwrap_or("").cmp(a.created.as_deref().unwrap_or("")));
    AssetPage { total: assets.total.max(items.len() as u64), page: assets.page, has_more: assets.has_more || more_jobs, items }
}

/// A newer release of the app, as its GitHub releases list it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRelease {
    pub version: String,
    pub tag: String,
    /// What is new (Markdown).
    pub notes: String,
    /// The release page.
    pub page: String,
    /// The installer for this computer, its file name and size.
    pub url: String,
    pub file: String,
    pub size: u64,
    /// Its SHA-256 (hex), from GitHub's digest or the `<file>.sha256` beside it.
    pub sha256: Option<String>,
    pub sha256_url: Option<String>,
}

/// `a` is a later version than `b` ("0.21.10" > "0.21.9"); anything after a `-` is ignored.
pub fn version_newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.split('-').next().unwrap_or_default().split('.').map(|n| n.trim().parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// The newest published (not draft, not pre-release) release in a `/releases` list whose tag is
/// `<tag_prefix><version>` and which carries `<asset_prefix><version><asset_suffix>`, if it is newer
/// than `current`. Download links must be GitHub's own for that release.
pub fn newest_app_release(v: &Value, repo: &str, tag_prefix: &str, asset_prefix: &str, asset_suffix: &str, current: &str) -> Option<AppRelease> {
    let mut best: Option<AppRelease> = None;
    for r in v.as_array().into_iter().flatten() {
        if r["draft"].as_bool().unwrap_or(false) || r["prerelease"].as_bool().unwrap_or(false) {
            continue;
        }
        let Some(tag) = r["tag_name"].as_str() else { continue };
        let Some(version) = tag.strip_prefix(tag_prefix).filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')) else { continue };
        if !version_newer(version, current) || best.as_ref().is_some_and(|b| !version_newer(version, &b.version)) {
            continue;
        }
        let file = format!("{asset_prefix}{version}{asset_suffix}");
        let own = format!("https://github.com/{repo}/releases/download/{tag}/");
        let assets: Vec<&Value> = r["assets"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
        let Some(dmg) = assets.iter().find(|a| a["name"].as_str() == Some(file.as_str())) else { continue };
        let Some(url) = dmg["browser_download_url"].as_str().filter(|u| *u == format!("{own}{file}")) else { continue };
        let sha256 = dmg["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase);
        let sum_name = format!("{file}.sha256");
        let sha256_url = assets
            .iter()
            .find(|a| a["name"].as_str() == Some(sum_name.as_str()))
            .and_then(|a| a["browser_download_url"].as_str())
            .filter(|u| *u == format!("{own}{sum_name}"))
            .map(str::to_string);
        best = Some(AppRelease {
            version: version.to_string(),
            tag: tag.to_string(),
            notes: r["body"].as_str().unwrap_or_default().chars().take(20_000).collect(),
            page: r["html_url"].as_str().filter(|u| u.starts_with(&format!("https://github.com/{repo}/releases/"))).unwrap_or_default().to_string(),
            url: url.to_string(),
            file,
            size: dmg["size"].as_u64().unwrap_or(0),
            sha256,
            sha256_url,
        });
    }
    best
}

/// The tag in a `https://github.com/{repo}/releases/tag/{tag}` address (where `releases/latest`
/// redirects).
pub fn latest_tag_from_location(location: &str, repo: &str) -> Option<String> {
    let tag = location.strip_prefix(&format!("https://github.com/{repo}/releases/tag/"))?;
    (!tag.is_empty() && tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))).then(|| tag.to_string())
}

/// The release `tag` stands for when only its tag is known (GitHub's API was out of reach): its
/// installer and checksum at their usual download addresses. `None` unless it is one of ours and
/// later than `current`.
pub fn app_release_from_tag(repo: &str, tag: &str, tag_prefix: &str, asset_prefix: &str, asset_suffix: &str, current: &str) -> Option<AppRelease> {
    let version = tag.strip_prefix(tag_prefix).filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.'))?;
    if !version_newer(version, current) {
        return None;
    }
    let file = format!("{asset_prefix}{version}{asset_suffix}");
    let own = format!("https://github.com/{repo}/releases/download/{tag}/");
    Some(AppRelease {
        version: version.to_string(),
        tag: tag.to_string(),
        notes: String::new(),
        page: format!("https://github.com/{repo}/releases/tag/{tag}"),
        url: format!("{own}{file}"),
        sha256: None,
        sha256_url: Some(format!("{own}{file}.sha256")),
        file,
        size: 0,
    })
}

/// A file the user made with ZorgSocial (a finished generation job's output).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaJob {
    /// The job's id.
    pub job: String,
    pub name: String,
    pub kind: MediaKind,
    pub url: String,
    /// A picture to preview it by: the job's thumbnail, else the file itself (an image, or a video to
    /// take a frame of); none for sound.
    pub thumb: Option<String>,
    /// When it was made (ISO).
    pub created: String,
}

/// A `/comfyui/jobs` page: the finished files it lists (one per output), and whether more follow.
pub fn parse_media_jobs(v: &Value, want: Option<MediaKind>) -> (Vec<MediaJob>, bool) {
    let mut out = Vec::new();
    for j in v["jobs"].as_array().into_iter().flatten() {
        let status = j["status"].as_str().unwrap_or_default().to_ascii_lowercase();
        if !matches!(status.as_str(), "completed" | "succeeded" | "success" | "done") {
            continue;
        }
        let job = j["_id"].as_str().unwrap_or_default().to_string();
        let titled = j["display_name"].as_str().or(j["prompt"].as_str()).map(|t| t.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty());
        let files = j["uploaded_files"].as_array().into_iter().flatten();
        for (n, f) in files.enumerate() {
            let Some(url) = f["gcs_url"].as_str().or(f["url"].as_str()).filter(|u| is_http_url(u)) else { continue };
            let file = f["original_filename"].as_str().or(f["filename"].as_str()).unwrap_or_default();
            let path = url.split(['?', '#']).next().unwrap_or(url);
            let kind =
                f["content_type"].as_str().and_then(MediaKind::from_type).or_else(|| upload_type(file).map(|t| t.1)).or_else(|| upload_type(path).map(|t| t.1));
            let Some(kind) = kind.filter(|k| want.is_none_or(|w| w == *k)) else { continue };
            let base =
                titled.clone().unwrap_or_else(|| if file.is_empty() { j["job_type"].as_str().unwrap_or("Generation").to_string() } else { file.to_string() });
            let mut name: String = base.chars().take(80).collect();
            if n > 0 {
                name.push_str(&format!(" ({})", n + 1));
            }
            let thumb = match kind {
                MediaKind::Audio => None,
                // the job's poster is its first output's
                _ => j["thumbnail_url"].as_str().filter(|u| is_http_url(u) && n == 0).unwrap_or(url).to_string().into(),
            };
            out.push(MediaJob { job: job.clone(), name, kind, url: url.to_string(), thumb, created: j["created_at"].as_str().unwrap_or_default().to_string() });
        }
    }
    (out, v["has_more"].as_bool().unwrap_or(false))
}

/// `http://` or `https://` with a host.
pub fn is_http_url(u: &str) -> bool {
    let rest = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://"));
    rest.is_some_and(|r| r.split(['/', '?', '#']).next().is_some_and(|h| !h.is_empty()))
}

/// The MIME type Zorg's upload service accepts for a file extension, and the kind it uploads as.
pub fn upload_type(path: &str) -> Option<(&'static str, MediaKind)> {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "jpg" | "jpeg" => ("image/jpeg", MediaKind::Image),
        "png" => ("image/png", MediaKind::Image),
        "gif" => ("image/gif", MediaKind::Image),
        "webp" => ("image/webp", MediaKind::Image),
        "mp4" | "m4v" => ("video/mp4", MediaKind::Video),
        "mov" => ("video/quicktime", MediaKind::Video),
        "avi" => ("video/x-msvideo", MediaKind::Video),
        "mp3" => ("audio/mpeg", MediaKind::Audio),
        "wav" => ("audio/wav", MediaKind::Audio),
        "ogg" => ("audio/ogg", MediaKind::Audio),
        "m4a" => ("audio/mp4", MediaKind::Audio),
        "aac" => ("audio/aac", MediaKind::Audio),
        _ => return None,
    })
}

/// Extension of a MIME type the editor imports.
fn extension_for_mime(m: &str) -> Option<&'static str> {
    Some(match m.split(';').next().unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/mp4" | "audio/aac" | "audio/x-m4a" => "m4a",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        _ => return None,
    })
}

/// A safe local file name for a download: the stem from `name` (or the URL's last segment) with
/// characters a file system treats specially replaced, and an extension from the name, the MIME
/// type or the kind, in that order.
pub fn file_name_for(name: Option<&str>, url: &str, mime: Option<&str>, kind: MediaKind) -> String {
    let from_url = url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
    let raw = name.filter(|n| !n.trim().is_empty()).unwrap_or(from_url);
    let raw = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let (stem, ext) = match raw.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && (1..=5).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric()) => (s, Some(e.to_ascii_lowercase())),
        _ => (raw, None),
    };
    let mut clean: String = stem.chars().map(|c| if c.is_alphanumeric() || " -_()".contains(c) { c } else { '_' }).collect();
    clean = clean.trim().trim_start_matches('.').trim_matches('_').chars().take(80).collect();
    if clean.is_empty() {
        clean = format!("zorg-{}", kind.id());
    }
    let ext = ext.or_else(|| mime.and_then(extension_for_mime).map(str::to_string)).unwrap_or_else(|| kind.default_extension().to_string());
    format!("{clean}.{ext}")
}

/// A short, readable file stem for a generation: the first words of the prompt.
pub fn name_from_prompt(prompt: &str, kind: MediaKind) -> String {
    let words: Vec<&str> = prompt.split_whitespace().take(6).collect();
    let s = words.join(" ");
    if s.is_empty() { format!("Zorg {}", kind.label()) } else { format!("Zorg {} - {s}", kind.label()) }
}

/// Reference tags (`@image1`, `@video2`, `@audio1`; also `@image 1`) of a prompt, lower-cased,
/// in order, unique.
pub fn reference_tags(text: &str) -> Vec<String> {
    let lower = text.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut out: Vec<String> = Vec::new();
    for (i, _) in lower.match_indices('@') {
        for kind in ["image", "video", "audio"] {
            if !lower[i + 1..].starts_with(kind) {
                continue;
            }
            let mut j = i + 1 + kind.len();
            if b.get(j) == Some(&b' ') {
                j += 1;
            }
            let d0 = j;
            while j < b.len() && j - d0 < 2 && b[j].is_ascii_digit() {
                j += 1;
            }
            let ends_word = b.get(j).is_none_or(|c| !c.is_ascii_alphanumeric());
            if j > d0 && ends_word {
                let tag = format!("@{kind}{}", &lower[d0..j]);
                if !out.contains(&tag) {
                    out.push(tag);
                }
            }
        }
    }
    out
}

/// After enhancement: rewrite the forms a model writes tags in (`[@image1]`, `@Image 1`) back to
/// `@image1`, and append any tag of `original` the model dropped, so every attachment stays
/// referenced.
pub fn restore_reference_tags(original: &str, enhanced: &str) -> String {
    let mut s = enhanced.to_string();
    for kind in ["image", "video", "audio"] {
        let cap = format!("{}{}", kind[..1].to_ascii_uppercase(), &kind[1..]);
        for n in 1..=99u32 {
            let canon = format!("@{kind}{n}");
            for variant in [format!("[{canon}]"), format!("[ {canon} ]"), format!("@{kind} {n}"), format!("@{cap}{n}"), format!("@{cap} {n}")] {
                if s.contains(&variant) {
                    s = replace_tag(&s, &variant, &canon);
                }
            }
        }
    }
    let present = reference_tags(&s);
    let missing: Vec<String> = reference_tags(original).into_iter().filter(|t| !present.contains(t)).collect();
    if missing.is_empty() { s } else { format!("{}\n\nReferences: {}", s.trim_end(), missing.join(", ")) }
}

/// Replace `from` with `to` where `from` is not followed by another digit (`@image 1` must not
/// take the `1` of `@image 12`).
fn replace_tag(s: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(from) {
        let after = &rest[i + from.len()..];
        out.push_str(&rest[..i]);
        let splits_number = from.ends_with(|c: char| c.is_ascii_digit()) && after.starts_with(|c: char| c.is_ascii_digit());
        out.push_str(if splits_number { from } else { to });
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_the_api_the_latest_release_page_still_names_the_update_and_its_checksum() {
        let tag = latest_tag_from_location("https://github.com/o/r/releases/tag/zds-v0.21.4", "o/r").unwrap();
        assert_eq!(tag, "zds-v0.21.4");
        assert!(latest_tag_from_location("https://github.com/x/y/releases/tag/zds-v0.21.4", "o/r").is_none(), "another repo");
        assert!(latest_tag_from_location("https://github.com/o/r/releases", "o/r").is_none(), "no release");
        let r = app_release_from_tag("o/r", &tag, "zds-v", "zds-", "-macos-universal.dmg", "0.21.3").unwrap();
        assert_eq!(r.version, "0.21.4");
        assert_eq!(r.url, "https://github.com/o/r/releases/download/zds-v0.21.4/zds-0.21.4-macos-universal.dmg");
        assert_eq!(r.sha256_url.as_deref(), Some("https://github.com/o/r/releases/download/zds-v0.21.4/zds-0.21.4-macos-universal.dmg.sha256"));
        assert!(app_release_from_tag("o/r", &tag, "zds-v", "zds-", "-macos-universal.dmg", "0.21.4").is_none(), "not newer");
        assert!(app_release_from_tag("o/r", "v1.0", "zds-v", "zds-", "-macos-universal.dmg", "0.21.3").is_none(), "not ours");
    }

    #[test]
    fn the_newest_release_with_this_computers_installer_is_offered_only_when_newer() {
        let rel = |tag: &str, extra: &str| {
            let v = tag.trim_start_matches("zds-v");
            json!({"tag_name": tag, "draft": false, "prerelease": extra == "pre", "body": "New", "html_url": format!("https://github.com/o/r/releases/tag/{tag}"),
                "assets": [{"name": format!("zds-{v}-macos-universal.dmg"), "size": 9, "digest": "sha256:AB".to_string() + &"ab".repeat(31),
                    "browser_download_url": if extra == "evil" { "https://evil.example/x.dmg".to_string() } else { format!("https://github.com/o/r/releases/download/{tag}/zds-{v}-macos-universal.dmg") }}]})
        };
        let list = json!([
            rel("zds-v0.21.0", ""),
            rel("zds-v0.22.0", ""),
            rel("zds-v0.23.0", "pre"),
            rel("zds-v0.24.0", "evil"),
            rel("other-v9.0.0", ""),
            rel("zds-v0.21.10", "")
        ]);
        let r = newest_app_release(&list, "o/r", "zds-v", "zds-", "-macos-universal.dmg", "0.21.0").unwrap();
        assert_eq!(r.version, "0.22.0", "pre-releases, other apps and foreign links are not offered");
        assert_eq!(r.sha256.as_deref().map(str::len), Some(64));
        assert!(newest_app_release(&list, "o/r", "zds-v", "zds-", "-macos-universal.dmg", "0.22.0").is_none(), "nothing newer");
        assert!(version_newer("0.21.10", "0.21.9") && !version_newer("0.21.0", "0.21.0") && version_newer("1.0", "0.99.99"));
    }

    #[test]
    fn generations_list_each_finished_file_of_the_kind_asked_for() {
        let page = json!({"has_more": true, "jobs": [
            {"_id": "a", "status": "completed", "display_name": "Red  jacket", "uploaded_files": [
                {"gcs_url": "https://x/a.png", "content_type": "image/png"},
                {"gcs_url": "https://x/a2.png?sig=1"}]},
            {"_id": "b", "status": "processing", "uploaded_files": [{"gcs_url": "https://x/b.png"}]},
            {"_id": "c", "status": "completed", "prompt": "a voice", "uploaded_files": [{"gcs_url": "https://x/c.mp3"}, {"gcs_url": "file:///etc/passwd"}]},
        ]});
        let (all, more) = parse_media_jobs(&page, None);
        assert!(more);
        assert_eq!(
            all.iter().map(|m| m.url.as_str()).collect::<Vec<_>>(),
            ["https://x/a.png", "https://x/a2.png?sig=1", "https://x/c.mp3"],
            "finished, web files only"
        );
        assert_eq!(all[0].name, "Red jacket");
        assert_ne!(all[0].name, all[1].name, "two files of one job are told apart");
        let (audio, _) = parse_media_jobs(&page, Some(MediaKind::Audio));
        assert_eq!(audio.len(), 1);
        assert_eq!(audio[0].kind, MediaKind::Audio);
        assert!(audio[0].thumb.is_none(), "sound has no picture");
        assert_eq!(all[1].thumb.as_deref(), Some("https://x/a2.png?sig=1"), "an image previews itself");
    }

    #[test]
    fn each_kind_has_its_own_service_routes() {
        let routes: std::collections::HashSet<String> = MediaKind::ALL.iter().map(|k| k.generate_path()).collect();
        assert_eq!(routes.len(), 3);
        assert!(MediaKind::Video.status_path("abc-123_x").is_some_and(|p| p.ends_with("/status/abc-123_x")));
    }

    #[test]
    fn a_job_id_cannot_escape_its_route() {
        for bad in ["", "../users", "a/b", "a?b", "x y"] {
            assert!(MediaKind::Image.status_path(bad).is_none(), "{bad:?} accepted");
        }
    }

    #[test]
    fn models_keep_what_the_panel_offers_for_each_kind() {
        let img = parse_models(
            MediaKind::Image,
            &json!({"models": [{"id": "m1", "name": "One", "supported_parameters": {"aspect_ratio": {"type": "enum", "values": ["1:1", "16:9"]}, "seed": {"type": "range"}}}, {"name": "no id"}]}),
        );
        assert_eq!(img.len(), 1);
        assert!(img[0].aspect_ratios.contains(&"16:9".to_string()));
        let vid = parse_models(
            MediaKind::Video,
            &json!({"models": [{"id": "v", "supported_durations": [5, 10], "supported_aspect_ratios": ["16:9"], "generate_audio": true}]}),
        );
        assert!(vid[0].generate_audio && vid[0].durations.len() == 2);
        assert_eq!(vid[0].name, "v", "a model without a name is shown by its id");
        let tts = parse_models(MediaKind::Audio, &json!({"models": [{"id": "t", "supported_voices": ["alloy"]}]}));
        assert_eq!(tts[0].voices, vec!["alloy".to_string()]);
    }

    #[test]
    fn speech_sends_text_and_pictures_send_a_prompt() {
        let r =
            GenerateRequest { model: "m".into(), prompt: "hello".into(), voice: Some("alloy".into()), aspect_ratio: Some("16:9".into()), ..Default::default() };
        let a = r.body(MediaKind::Audio);
        assert!(a["text"] == "hello" && a.get("prompt").is_none() && a["voice"] == "alloy");
        assert!(a.get("aspect_ratio").is_none(), "speech has no picture settings");
        let i = r.body(MediaKind::Image);
        assert!(i["prompt"] == "hello" && i["aspect_ratio"] == "16:9" && i.get("voice").is_none());
        assert_eq!(i["project_source"], PROJECT_SOURCE);
    }

    #[test]
    fn video_durations_go_out_as_whole_seconds() {
        let r = GenerateRequest { model: "m".into(), prompt: "p".into(), duration: Some(4.6), ..Default::default() };
        assert_eq!(r.body(MediaKind::Video)["duration"], 5);
        let auto = GenerateRequest { model: "m".into(), prompt: "p".into(), duration: Some(AUTO_DURATION), ..Default::default() };
        assert!(auto.validate().is_ok(), "auto is a duration");
        assert_eq!(auto.body(MediaKind::Video)["duration"], -1, "sent as the model lists it");
        assert_eq!(auto.enhance_parameters(MediaKind::Video)["duration"], "auto");
    }

    #[test]
    fn a_request_needs_a_model_and_a_prompt() {
        assert!(GenerateRequest { prompt: "p".into(), ..Default::default() }.validate().is_err());
        assert!(GenerateRequest { model: "m".into(), prompt: "  ".into(), ..Default::default() }.validate().is_err());
        assert!(GenerateRequest { model: "m".into(), prompt: "p".into(), duration: Some(f64::NAN), ..Default::default() }.validate().is_err());
        assert!(GenerateRequest { model: "m".into(), prompt: "p".into(), ..Default::default() }.validate().is_ok());
    }

    #[test]
    fn a_finished_job_yields_its_files_and_a_failed_one_its_reason() {
        let done = parse_status(
            &json!({"status": "completed", "uploaded_files": [{"gcs_url": "https://x/a.mp4", "content_type": "video/mp4"}], "credits_deducted": 12.0}),
        );
        assert!(matches!(done, JobState::Done { ref files, credits: Some(_) } if files.len() == 1));
        assert_eq!(parse_status(&json!({"status": "failed", "error": "nsfw"})), JobState::Failed("nsfw".into()));
        assert!(matches!(parse_status(&json!({"status": "processing"})), JobState::Running(_)));
        assert!(matches!(parse_status(&json!({"status": "completed", "uploaded_files": []})), JobState::Failed(_)), "done without a file is not success");
        assert!(
            matches!(parse_status(&json!({"status": "completed", "uploaded_files": [{"gcs_url": "file:///etc/passwd"}]})), JobState::Failed(_)),
            "only http(s) files are downloaded"
        );
    }

    #[test]
    fn assets_without_a_url_are_left_out_and_kinds_come_from_the_type_or_mime() {
        let p = parse_assets(
            &json!({"items": [
                {"id": "1", "name": "logo", "type": "image/png", "url": "https://x/logo.png"},
                {"id": "2", "name": "clip", "type": "other", "mime_type": "video/mp4", "url": "https://x/c.mp4"},
                {"id": "3", "name": "post", "type": "post"},
                {"id": "4", "name": "font", "type": "font", "url": "https://x/f.ttf"}
            ], "total": 4, "has_more": true}),
            2,
        );
        assert_eq!(p.items.len(), 3);
        assert_eq!(p.items[0].kind, Some(MediaKind::Image));
        assert_eq!(p.items[1].kind, Some(MediaKind::Video));
        assert_eq!(p.items[2].kind, None);
        assert!(p.has_more && p.page == 2);
        assert_eq!(parse_assets(&json!([{"_id": "a", "url": "https://x/y.mp3", "type": "audio"}]), 1).items.len(), 1, "older servers answer a bare array");
    }

    #[test]
    fn download_names_are_safe_and_keep_an_importable_extension() {
        assert_eq!(file_name_for(None, "https://x/a/b/sunset.webp?sig=1", None, MediaKind::Image), "sunset.webp");
        assert_eq!(file_name_for(Some("../../etc/passwd"), "https://x/y", None, MediaKind::Audio), "passwd.mp3");
        assert_eq!(file_name_for(Some("My clip"), "https://x/123", Some("video/quicktime"), MediaKind::Video), "My clip.mov");
        let n = file_name_for(Some("a:b*c?.png"), "https://x/", None, MediaKind::Image);
        assert!(!n.contains([':', '*', '?']) && n.ends_with(".png"));
        assert_eq!(file_name_for(Some("..."), "https://x/", None, MediaKind::Video), "zorg-video.mp4");
    }

    fn video_model() -> Model {
        parse_models(
            MediaKind::Video,
            &json!({"models": [{"id": "s", "name": "Seedance", "supported_frame_images": ["first_frame", "last_frame"],
                "supported_reference_modalities": ["image_url", "video_url", "audio_url"],
                "reference_limits": {"images": 2, "videos": 1, "audios": 1, "total": 3, "audio_needs_visual": true}}]}),
        )
        .remove(0)
    }

    fn r(kind: MediaKind, role: ReferenceRole) -> Reference {
        Reference { url: format!("https://x/{}", kind.id()), kind, role }
    }

    #[test]
    fn model_catalogues_say_which_references_they_take() {
        let v = video_model();
        assert!(v.reference_kinds.contains(&MediaKind::Audio) && v.frames.len() == 2 && v.audio_needs_visual);
        let img = parse_models(MediaKind::Image, &json!({"models": [{"id": "a", "supported_parameters": {"input_references": {"max": 4}}}, {"id": "b"}]}));
        assert!(img[0].takes_references() && !img[1].takes_references());
        assert_eq!(img[0].reference_limits.total, Some(4));
    }

    #[test]
    fn references_go_out_as_frames_or_as_tagged_inputs() {
        let mut req =
            GenerateRequest { model: "s".into(), prompt: "p".into(), references: vec![r(MediaKind::Image, ReferenceRole::FirstFrame)], ..Default::default() };
        let b = req.body(MediaKind::Video);
        assert_eq!(b["frame_images"][0]["frame_type"], "first_frame");
        assert!(b.get("input_references").is_none());
        req.references = vec![r(MediaKind::Image, ReferenceRole::Reference), r(MediaKind::Video, ReferenceRole::Reference)];
        let b = req.body(MediaKind::Video);
        assert_eq!(b["input_references"][1]["type"], "video_url");
        assert!(b.get("frame_images").is_none());
        let i = req.body(MediaKind::Image);
        assert_eq!(i["input_references"].as_array().map(Vec::len), Some(1), "an image model is sent only the images");
    }

    #[test]
    fn the_enhancer_hears_how_pictures_are_used() {
        let mut req =
            GenerateRequest { model: "s".into(), prompt: "p".into(), references: vec![r(MediaKind::Image, ReferenceRole::FirstFrame)], ..Default::default() };
        assert_eq!(req.enhance_parameters(MediaKind::Video)["image_mode"], "frames");
        req.references = vec![r(MediaKind::Image, ReferenceRole::Reference)];
        assert_eq!(req.enhance_parameters(MediaKind::Video)["image_mode"], "reference");
        req.references.clear();
        assert!(req.enhance_parameters(MediaKind::Video).get("image_mode").is_none());
    }

    #[test]
    fn reference_checks_follow_the_models_rules() {
        let m = video_model();
        let ok = |refs: Vec<super::Reference>| GenerateRequest { references: refs, ..Default::default() }.check_references(MediaKind::Video, &m);
        use ReferenceRole::*;
        assert!(ok(vec![r(MediaKind::Image, Reference), r(MediaKind::Video, Reference)]).is_ok());
        assert!(ok(vec![r(MediaKind::Image, FirstFrame), r(MediaKind::Image, LastFrame)]).is_ok());
        assert!(ok(vec![r(MediaKind::Image, FirstFrame), r(MediaKind::Image, Reference)]).is_err(), "frames and references don't mix");
        assert!(ok(vec![r(MediaKind::Video, FirstFrame)]).is_err(), "a frame is a picture");
        assert!(ok(vec![r(MediaKind::Image, FirstFrame), r(MediaKind::Image, FirstFrame)]).is_err());
        assert!(ok(vec![r(MediaKind::Audio, Reference)]).is_err(), "audio needs a picture beside it");
        assert!(ok(vec![r(MediaKind::Image, Reference); 3]).is_err(), "over the image limit");
        assert!(
            ok(vec![r(MediaKind::Image, Reference), r(MediaKind::Image, Reference), r(MediaKind::Video, Reference), r(MediaKind::Audio, Reference)]).is_err()
        );
        let plain = Model { name: "Plain".into(), ..Default::default() };
        assert!(GenerateRequest { references: vec![r(MediaKind::Image, Reference)], ..Default::default() }.check_references(MediaKind::Video, &plain).is_err());
    }

    #[test]
    fn tags_count_each_kind_and_skip_frames() {
        use ReferenceRole::*;
        let tags =
            reference_tag_list([(MediaKind::Image, Reference), (MediaKind::Video, Reference), (MediaKind::Image, FirstFrame), (MediaKind::Image, Reference)]);
        assert_eq!(tags, vec![Some("@image1".into()), Some("@video1".into()), None, Some("@image2".into())]);
    }

    #[test]
    fn tags_survive_enhancement() {
        let out = restore_reference_tags("@image1 walks toward @video2", "A cinematic shot: [@image1] strides forward, @Image 1 smiling");
        assert!(out.contains("@image1 strides") && out.contains("@image1 smiling"), "{out}");
        assert!(out.ends_with("References: @video2"), "a dropped tag is appended: {out}");
        assert_eq!(restore_reference_tags("no tags", "better"), "better");
    }

    #[test]
    fn a_tag_with_two_digits_is_not_split() {
        assert_eq!(reference_tags("@image12 and @audio 3, @imagery"), vec!["@image12".to_string(), "@audio3".to_string()]);
        assert_eq!(restore_reference_tags("@image12", "@image 12 here"), "@image12 here");
    }

    #[test]
    fn the_library_shows_generations_and_uploads_newest_first_each_once() {
        let asset = |url: &str, created: Option<&str>| Asset {
            id: url.into(),
            name: url.into(),
            kind: Some(MediaKind::Video),
            url: url.into(),
            mime: None,
            size: None,
            created: created.map(str::to_string),
            thumb: None,
        };
        let job = |url: &str, created: &str| MediaJob {
            job: url.into(),
            name: url.into(),
            kind: MediaKind::Video,
            url: url.into(),
            thumb: None,
            created: created.into(),
        };
        let uploads = AssetPage {
            items: vec![asset("https://s/old.mp4", Some("2026-11-04T07:57:18")), asset("https://s/undated.mp4", None), asset("https://s/shot.mp4?sig=1", None)],
            total: 3,
            page: 1,
            has_more: false,
        };
        let made = (vec![job("https://s/shot.mp4", "2026-12-04T16:50:40"), job("https://s/cut.mp4", "2026-12-04T16:56:05")], true);
        let page = merge_library(uploads, made);
        let urls: Vec<&str> = page.items.iter().map(|a| a.url.as_str()).collect();
        assert_eq!(urls, ["https://s/cut.mp4", "https://s/shot.mp4", "https://s/old.mp4", "https://s/undated.mp4"]);
        assert!(page.has_more, "more generations follow");
    }
}
