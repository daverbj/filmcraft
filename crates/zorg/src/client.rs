//! The HTTPS client (feature `net`): sign in, list models, generate, poll, enhance prompts, list
//! assets and download files. Blocking; callers run it on worker threads. Pure-Rust TLS (rustls +
//! RustCrypto) with the operating system's certificate verifier, as the model downloads use.
//!
//! An expired session is renewed once with the refresh token, transparently; the renewed tokens
//! are in [`Client::account`] afterwards, for the caller to save.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::{Account, AssetPage, GenerateRequest, JobState, MediaKind, Model, Result, ZorgError, drama, sse};

/// Drama and memory ids are 24 hex digits (MongoDB ids); anything else never reaches a URL.
fn drama_id(id: &str) -> Result<&str> {
    if id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit()) { Ok(id) } else { Err(ZorgError::Protocol(format!("not a Drama Studio id: {id}"))) }
}

fn retouch_id(id: &str) -> Result<&str> {
    if crate::retouch::valid_id(id) { Ok(id) } else { Err(ZorgError::Protocol(format!("not a Retouch Studio id: {id}"))) }
}

/// A proposal key goes into the path: the service makes them from `[a-z0-9_]`.
fn proposal_key(key: &str) -> Result<&str> {
    if !key.is_empty() && key.len() <= 80 && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        Ok(key)
    } else {
        Err(ZorgError::Protocol(format!("not a proposal key: {key}")))
    }
}

/// Largest file a download accepts (a generated video is far smaller).
pub const MAX_DOWNLOAD: u64 = 2 << 30;

pub struct Client {
    agent: ureq::Agent,
    /// The API every request goes to ([`crate::BASE_URL`]).
    base: String,
    /// Drama Studio ([`crate::drama::drama_url`]): every `/drama/…` path goes there, with the same session.
    drama: String,
    pub account: Account,
}

enum Body<'a> {
    None,
    Json(&'a Value),
    /// A raw body and its content type (multipart uploads).
    Bytes(&'a str, &'a [u8]),
}

/// Largest reference file Zorg's upload service takes.
pub const MAX_UPLOAD: u64 = 100 << 20;

/// A file as uploaded: whose, which file, and its size and modification time when it was sent.
type UploadKey = (String, std::path::PathBuf, u64, std::time::SystemTime);

/// Addresses of the files uploaded while the app runs.
fn uploaded() -> std::sync::MutexGuard<'static, std::collections::HashMap<UploadKey, String>> {
    static UPLOADED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<UploadKey, String>>> = std::sync::OnceLock::new();
    UPLOADED.get_or_init(Default::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The key of `path` as it is now; none when its size or time cannot be read (it is then sent again).
fn upload_key(account: &Account, path: &Path) -> Option<UploadKey> {
    let meta = std::fs::metadata(path).ok()?;
    let full = std::fs::canonicalize(path).ok()?;
    Some((account.email.clone(), full, meta.len(), meta.modified().ok()?))
}

impl Client {
    /// A client for this build's API ([`crate::BASE_URL`]).
    pub fn new(account: Account) -> Client {
        Client::at(crate::BASE_URL, account)
    }

    /// A client for another API address (tests and tools).
    pub fn at(base: &str, account: Account) -> Client {
        let provider = std::sync::Arc::new(rustls_rustcrypto::provider());
        let agent = ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::Rustls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .unversioned_rustls_crypto_provider(provider)
                    .build(),
            )
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(120)))
            // a server that takes the connection but stops reading would hold an upload forever
            .timeout_send_request(Some(Duration::from_secs(60)))
            .timeout_send_body(Some(Duration::from_secs(300)))
            .user_agent(concat!("zorg-drama-studio/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Client { agent, base: base.trim_end_matches('/').to_string(), drama: crate::drama::drama_url().trim_end_matches('/').to_string(), account }
    }

    /// Use another Drama Studio address (tests and tools).
    pub fn with_drama(mut self, base: &str) -> Client {
        self.drama = base.trim_end_matches('/').to_string();
        self
    }

    fn url(&self, path: &str) -> String {
        // Drama Studio and Retouch Studio are the same service
        let base = if path.starts_with("/drama/") || path.starts_with("/retouch/") { &self.drama } else { &self.base };
        format!("{base}{path}")
    }

    /// One request; the answer's status and body, an error for transport failures. A read whose
    /// connection dropped (a kept-alive connection the server or a proxy had closed) is tried once more.
    fn send(&self, method: &str, path: &str, body: &Body, auth: bool) -> Result<ureq::http::Response<ureq::Body>> {
        match self.send_once(method, path, body, auth) {
            Err(ZorgError::Network(_)) if method == "GET" => self.send_once(method, path, body, auth),
            r => r,
        }
    }

    fn send_once(&self, method: &str, path: &str, body: &Body, auth: bool) -> Result<ureq::http::Response<ureq::Body>> {
        let url = self.url(path);
        let net = |e: ureq::Error| ZorgError::Network(e.to_string());
        let token = auth.then(|| format!("Bearer {}", self.account.token));
        macro_rules! with_auth {
            ($r:expr) => {{
                let r = $r.header("Accept", "application/json, text/event-stream");
                match &token {
                    Some(t) => r.header("Authorization", t),
                    None => r,
                }
            }};
        }
        match (method, body) {
            ("GET", _) => with_auth!(self.agent.get(&url)).call().map_err(net),
            ("POST", Body::Json(v)) => with_auth!(self.agent.post(&url)).header("Content-Type", "application/json").send(v.to_string()).map_err(net),
            ("POST", Body::None) => with_auth!(self.agent.post(&url)).send_empty().map_err(net),
            ("POST", Body::Bytes(ct, data)) => with_auth!(self.agent.post(&url)).header("Content-Type", *ct).send(*data).map_err(net),
            ("PATCH", Body::Json(v)) => with_auth!(self.agent.patch(&url)).header("Content-Type", "application/json").send(v.to_string()).map_err(net),
            ("DELETE", _) => with_auth!(self.agent.delete(&url)).call().map_err(net),
            _ => Err(ZorgError::Protocol(format!("unsupported method {method}"))),
        }
    }

    /// An authenticated request, renewing the session once on 401.
    fn authed(&mut self, method: &str, path: &str, body: &Body) -> Result<ureq::http::Response<ureq::Body>> {
        if !self.account.signed_in() {
            return Err(ZorgError::SignedOut);
        }
        let r = self.send(method, path, body, true)?;
        if r.status().as_u16() != 401 {
            return Ok(r);
        }
        self.refresh()?;
        let r = self.send(method, path, body, true)?;
        if r.status().as_u16() == 401 {
            self.account.sign_out();
            return Err(ZorgError::SignedOut);
        }
        Ok(r)
    }

    fn json(&mut self, method: &str, path: &str, body: &Body) -> Result<Value> {
        let r = self.authed(method, path, body)?;
        read_json(r)
    }

    /// Renew the access token with the refresh token.
    fn refresh(&mut self) -> Result<()> {
        if self.account.refresh_token.is_empty() {
            self.account.sign_out();
            return Err(ZorgError::SignedOut);
        }
        let body = json!({"refresh_token": self.account.refresh_token});
        let r = self.send("POST", "/users/refresh", &Body::Json(&body), false)?;
        if !r.status().is_success() {
            self.account.sign_out();
            return Err(ZorgError::SignedOut);
        }
        let v = read_json(r)?;
        let token = v["access_token"]
            .as_str()
            .or(v["token"].as_str())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| ZorgError::Protocol("no token in the refresh answer".into()))?;
        self.account.token = token.to_string();
        if let Some(rt) = v["refresh_token"].as_str().filter(|t| !t.is_empty()) {
            self.account.refresh_token = rt.to_string();
        }
        Ok(())
    }

    /// Sign in with email and password (`POST /users/login`).
    pub fn sign_in(&mut self, email: &str, password: &str) -> Result<()> {
        let email = email.trim().to_lowercase();
        let body = json!({"email": email, "password": password});
        let r = self.send("POST", "/users/login", &Body::Json(&body), false)?;
        let v = read_json(r).map_err(|e| match e {
            ZorgError::Http { status: 400 | 401 | 403, .. } => ZorgError::Http { status: 401, message: "wrong email or password".into() },
            e => e,
        })?;
        let token = v["token"].as_str().or(v["access_token"].as_str()).filter(|t| !t.is_empty()).ok_or_else(|| {
            ZorgError::Protocol("no session token in the answer (an account with two-step sign-in or Google sign-in can paste an access token instead)".into())
        })?;
        self.account.email = email;
        self.account.token = token.to_string();
        self.account.refresh_token = v["refresh_token"].as_str().unwrap_or_default().to_string();
        Ok(())
    }

    pub fn models(&mut self, kind: MediaKind) -> Result<Vec<Model>> {
        let v = self.json("GET", &kind.models_path(), &Body::None)?;
        Ok(crate::parse_models(kind, &v))
    }

    /// Start a generation; its job id.
    pub fn generate(&mut self, kind: MediaKind, req: &GenerateRequest) -> Result<String> {
        req.validate().map_err(ZorgError::Protocol)?;
        let body = req.body(kind);
        let v = self.json("POST", &kind.generate_path(), &Body::Json(&body))?;
        v["job_id"].as_str().filter(|j| !j.is_empty()).map(str::to_string).ok_or_else(|| ZorgError::Protocol("no job id in the answer".into()))
    }

    pub fn status(&mut self, kind: MediaKind, job: &str) -> Result<JobState> {
        let path = kind.status_path(job).ok_or_else(|| ZorgError::Protocol(format!("bad job id `{job}`")))?;
        let v = self.json("GET", &path, &Body::None)?;
        Ok(crate::parse_status(&v))
    }

    /// Poll `job` every `every` until it ends or `cancel` is set; `on_status` hears each status word.
    pub fn wait(&mut self, kind: MediaKind, job: &str, every: Duration, cancel: &AtomicBool, on_status: &mut dyn FnMut(&str)) -> Result<JobState> {
        // a slow video can take many minutes; give up after two hours
        let deadline = std::time::Instant::now() + Duration::from_secs(2 * 3600);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ZorgError::Cancelled);
            }
            match self.status(kind, job)? {
                JobState::Running(s) => on_status(&s),
                end => return Ok(end),
            }
            if std::time::Instant::now() > deadline {
                return Err(ZorgError::Protocol("the generation did not finish in two hours".into()));
            }
            // sleep in short steps so Cancel is quick
            let t0 = std::time::Instant::now();
            while t0.elapsed() < every {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ZorgError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// Rephrase `req.prompt` for `kind` with Zorg's skill-aware prompt enhancer, streaming
    /// pieces to `on_token`. Returns the whole enhanced prompt with its reference tags restored.
    pub fn enhance(
        &mut self,
        kind: MediaKind,
        req: &GenerateRequest,
        session_id: &str,
        cancel: &AtomicBool,
        on_event: &mut dyn FnMut(&sse::Event),
    ) -> Result<String> {
        if req.prompt.trim().is_empty() {
            return Err(ZorgError::Protocol("write a prompt first".into()));
        }
        let mut body = json!({
            "prompt": req.prompt,
            "session_id": session_id,
            "media_type": kind.id(),
            "parameters": req.enhance_parameters(kind),
        });
        // the enhancer looks at reference images (and keeps their tags)
        let images: Vec<&str> = req.references.iter().filter(|r| r.kind == MediaKind::Image).map(|r| r.url.as_str()).collect();
        if !images.is_empty() {
            body["reference_images"] = json!(images);
        }
        if let Ok(m) = std::env::var("ZORG_ENHANCE_MODEL")
            && !m.trim().is_empty()
        {
            body["model"] = json!(m.trim());
        }
        let r = self.authed("POST", "/skills-agent/enhance-prompt", &Body::Json(&body))?;
        if !r.status().is_success() {
            return Err(http_error(r));
        }
        let mut reader = r.into_body().into_reader();
        let mut parser = sse::Parser::default();
        let mut text = String::new();
        let mut buf = [0u8; 4096];
        let mut pending: Vec<u8> = Vec::new();
        let mut handle = |events: Vec<sse::Event>, text: &mut String| -> Result<bool> {
            for e in events {
                on_event(&e);
                match e {
                    sse::Event::Token(t) => text.push_str(&t),
                    sse::Event::Done { .. } => return Ok(true),
                    sse::Event::Error(m) => return Err(ZorgError::Protocol(m)),
                    sse::Event::Status(_) => {}
                }
            }
            Ok(false)
        };
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ZorgError::Cancelled);
            }
            let n = reader.read(&mut buf).map_err(|e| ZorgError::Network(e.to_string()))?;
            if n == 0 {
                handle(parser.finish(), &mut text)?;
                break;
            }
            // keep a UTF-8 sequence split across reads together
            pending.extend_from_slice(&buf[..n]);
            let valid = match std::str::from_utf8(&pending) {
                Ok(_) => pending.len(),
                Err(e) => e.valid_up_to(),
            };
            let chunk = String::from_utf8_lossy(&pending[..valid]).into_owned();
            pending.drain(..valid);
            if handle(parser.push(&chunk), &mut text)? {
                break;
            }
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(ZorgError::Protocol("the enhancer returned nothing".into()));
        }
        Ok(crate::restore_reference_tags(&req.prompt, &text))
    }

    /// Upload a local file to Zorg's storage (`POST /upload/<kind>`) so a generation can use it as
    /// a reference; returns its address. Images, videos and audio of the types
    /// [`crate::upload_type`] knows, up to [`MAX_UPLOAD`].
    pub fn upload(&mut self, path: &Path) -> Result<String> {
        // a file sent again unchanged (a drama started again after a failed try, a clip the agent
        // asks for twice) reuses its address instead of leaving a duplicate in the user's library
        let key = upload_key(&self.account, path);
        if let Some(url) = key.as_ref().and_then(|k| uploaded().get(k).cloned()) {
            return Ok(url);
        }
        let url = self.upload_now(path)?;
        if let Some(k) = key {
            uploaded().insert(k, url.clone());
        }
        Ok(url)
    }

    fn upload_now(&mut self, path: &Path) -> Result<String> {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("reference");
        let (mime, kind) = crate::upload_type(name)
            .ok_or_else(|| ZorgError::Protocol(format!("{name}: Zorg takes JPEG, PNG, GIF, WebP, MP4, MOV, AVI, MP3, WAV, OGG, M4A or AAC references")))?;
        let size = std::fs::metadata(path)?.len();
        if size > MAX_UPLOAD {
            return Err(ZorgError::Protocol(format!("{name} is larger than {} MB", MAX_UPLOAD >> 20)));
        }
        let data = std::fs::read(path)?;
        let boundary =
            format!("zorg-drama-studio-{:016x}", data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)));
        let safe: String = name.chars().map(|c| if c == '"' || c == '\\' || c.is_control() { '_' } else { c }).collect();
        let mut body = Vec::with_capacity(data.len() + 512);
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{safe}\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(&data);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let ct = format!("multipart/form-data; boundary={boundary}");
        let v = self.json("POST", &format!("/upload/{}", kind.id()), &Body::Bytes(&ct, &body))?;
        v["gcs_url"]
            .as_str()
            .or(v["url"].as_str())
            .filter(|u| crate::is_http_url(u))
            .map(str::to_string)
            .ok_or_else(|| ZorgError::Protocol("the upload answer has no address".into()))
    }

    /// Sessions, most recently changed first (`skip` of them left out).
    pub fn sessions(&mut self, skip: u64, limit: u64) -> Result<crate::sessions::SessionPage> {
        let v = self.json(
            "GET",
            &format!("/scene-composer/sessions?limit={}&skip={skip}&status=active&sort=updated_at&order=desc", limit.clamp(1, 100)),
            &Body::None,
        )?;
        Ok(crate::sessions::parse_session_list(&v))
    }

    fn session_path(id: &str) -> Result<String> {
        if crate::sessions::valid_id(id) {
            Ok(format!("/scene-composer/sessions/{id}"))
        } else {
            Err(ZorgError::Protocol(format!("`{id}` is not a session id")))
        }
    }

    /// A session's title and messages.
    pub fn session(&mut self, id: &str) -> Result<(String, Vec<crate::sessions::Message>)> {
        let v = self.json("GET", &Self::session_path(id)?, &Body::None)?;
        let s = &v["session"];
        let messages = serde_json::from_value(s["messages"].clone()).map_err(|e| ZorgError::Protocol(format!("session messages: {e}")))?;
        Ok((s["title"].as_str().unwrap_or("Untitled").to_string(), messages))
    }

    /// Store `messages` as session `id` (a new session when None); its id and title.
    pub fn save_session(&mut self, id: Option<&str>, messages: &[crate::sessions::Message]) -> Result<(String, String)> {
        if let Some(i) = id {
            Self::session_path(i)?;
        }
        let body = json!({"session_id": id, "title": null, "messages": messages});
        let v = self.json("POST", "/scene-composer/sessions", &Body::Json(&body))?;
        let sid = v["session_id"].as_str().filter(|i| crate::sessions::valid_id(i)).ok_or_else(|| ZorgError::Protocol("no session id in the answer".into()))?;
        Ok((sid.to_string(), v["title"].as_str().unwrap_or("Untitled").to_string()))
    }

    pub fn rename_session(&mut self, id: &str, title: &str) -> Result<()> {
        let body = json!({"title": title});
        self.json("PATCH", &Self::session_path(id)?, &Body::Json(&body)).map(|_| ())
    }

    pub fn delete_session(&mut self, id: &str) -> Result<()> {
        self.json("DELETE", &Self::session_path(id)?, &Body::None).map(|_| ())
    }

    // ── Drama Studio ─────────────────────────────────────────────────────

    /// The account's dramas, newest first.
    pub fn dramas(&mut self, skip: u64, limit: u64) -> Result<Vec<drama::Summary>> {
        let v = self.json("GET", &format!("/drama/projects?skip={skip}&limit={limit}"), &Body::None)?;
        serde_json::from_value(v["projects"].clone()).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    pub fn drama(&mut self, id: &str) -> Result<drama::Drama> {
        let v = self.json("GET", &format!("/drama/projects/{}", drama_id(id)?), &Body::None)?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Start a drama; the service begins planning at once.
    pub fn create_drama(&mut self, d: &drama::NewDrama) -> Result<drama::Drama> {
        let body = serde_json::to_value(d).map_err(|e| ZorgError::Protocol(e.to_string()))?;
        let v = self.json("POST", "/drama/projects", &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// `approve`, `resume`, `pause` or `cancel` a drama; its record afterwards.
    pub fn drama_action(&mut self, id: &str, action: &str) -> Result<drama::Drama> {
        if !matches!(action, "approve" | "resume" | "pause" | "cancel") {
            return Err(ZorgError::Protocol(format!("unknown drama action {action}")));
        }
        let body = json!({});
        let v = self.json("POST", &format!("/drama/projects/{}/{action}", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Rewrite a plan that waits for approval, with `text` (and the notes so far); its record afterwards.
    pub fn replan_drama(&mut self, id: &str, text: &str) -> Result<drama::Drama> {
        let body = json!({"text": text});
        let v = self.json("POST", &format!("/drama/projects/{}/replan", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Go-ahead for one proposed generation; `edits` may carry `prompt`, `references`, `seconds`.
    pub fn approve_proposal(&mut self, id: &str, key: &str, edits: &Value) -> Result<drama::Drama> {
        let v = self.json("POST", &format!("/drama/projects/{}/proposals/{}/approve", drama_id(id)?, proposal_key(key)?), &Body::Json(edits))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Ask for a change to a proposed generation in words; the agent proposes it again.
    pub fn revise_proposal(&mut self, id: &str, key: &str, text: &str, attachments: &[drama::Attachment]) -> Result<drama::Drama> {
        let body = json!({"text": text, "attachments": attachments});
        let v = self.json("POST", &format!("/drama/projects/{}/proposals/{}/revise", drama_id(id)?, proposal_key(key)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Go-ahead for every proposed generation.
    pub fn approve_all_proposals(&mut self, id: &str) -> Result<drama::Drama> {
        let body = json!({});
        let v = self.json("POST", &format!("/drama/projects/{}/proposals/approve-all", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Switch autopilot; on lets everything that waits go ahead.
    pub fn set_drama_autopilot(&mut self, id: &str, on: bool) -> Result<drama::Drama> {
        let body = json!({"on": on});
        let v = self.json("PATCH", &format!("/drama/projects/{}/autopilot", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// The most takes each shot of a drama gets from now on (1-3).
    pub fn set_drama_max_takes(&mut self, id: &str, takes: u32) -> Result<drama::Drama> {
        let body = json!({"takes": takes});
        let v = self.json("PATCH", &format!("/drama/projects/{}/max-takes", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// The models a retouch session can run on, and the default.
    pub fn retouch_models(&mut self) -> Result<(Vec<crate::retouch::ModelInfo>, String)> {
        let v = self.json("GET", "/retouch/models", &Body::None)?;
        let items = serde_json::from_value(v["items"].clone()).map_err(|e| ZorgError::Protocol(e.to_string()))?;
        Ok((items, v["default"].as_str().unwrap_or_default().to_string()))
    }

    pub fn retouch_start(&mut self, model: &str) -> Result<crate::retouch::RetouchSession> {
        let body = json!({"model": model});
        let v = self.json("POST", "/retouch/sessions", &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    pub fn retouch_set_model(&mut self, id: &str, model: &str) -> Result<crate::retouch::RetouchSession> {
        let body = json!({"model": model});
        let v = self.json("PATCH", &format!("/retouch/sessions/{}/model", retouch_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Ask for an edit, with what the editor shows (`context`).
    pub fn retouch_send(&mut self, id: &str, text: &str, context: &serde_json::Value) -> Result<()> {
        let body = json!({"text": text, "context": context});
        self.json("POST", &format!("/retouch/sessions/{}/messages", retouch_id(id)?), &Body::Json(&body)).map(|_| ())
    }

    /// The session's log after `after`, and whether the agent is still working.
    pub fn retouch_events(&mut self, id: &str, after: u64) -> Result<(Vec<crate::retouch::RetouchEvent>, bool)> {
        let v = self.json("GET", &format!("/retouch/sessions/{}/events?after={after}", retouch_id(id)?), &Body::None)?;
        let events = serde_json::from_value(v["events"].clone()).map_err(|e| ZorgError::Protocol(e.to_string()))?;
        Ok((events, v["running"].as_bool().unwrap_or(false)))
    }

    /// The editor's answer to an action the agent asked for.
    pub fn retouch_answer(&mut self, id: &str, action: &str, answer: &serde_json::Value) -> Result<()> {
        self.json("POST", &format!("/retouch/sessions/{}/actions/{}", retouch_id(id)?, retouch_id(action)?), &Body::Json(answer)).map(|_| ())
    }

    /// The user's conversations, most recent first.
    pub fn retouch_sessions(&mut self) -> Result<Vec<crate::retouch::RetouchSession>> {
        let v = self.json("GET", "/retouch/sessions?limit=50", &Body::None)?;
        serde_json::from_value(v["sessions"].clone()).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    pub fn retouch_session(&mut self, id: &str) -> Result<crate::retouch::RetouchSession> {
        let v = self.json("GET", &format!("/retouch/sessions/{}", retouch_id(id)?), &Body::None)?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    pub fn retouch_rename(&mut self, id: &str, title: &str) -> Result<crate::retouch::RetouchSession> {
        let body = json!({"title": title});
        let v = self.json("PATCH", &format!("/retouch/sessions/{}", retouch_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    pub fn retouch_delete(&mut self, id: &str) -> Result<()> {
        let r = self.authed("DELETE", &format!("/retouch/sessions/{}", retouch_id(id)?), &Body::None)?;
        if r.status().is_success() { Ok(()) } else { Err(http_error(r)) }
    }

    pub fn retouch_stop(&mut self, id: &str) -> Result<()> {
        self.json("POST", &format!("/retouch/sessions/{}/stop", retouch_id(id)?), &Body::Json(&json!({}))).map(|_| ())
    }

    /// The studio skills a drama can follow.
    pub fn drama_skills(&mut self) -> Result<Vec<drama::SkillInfo>> {
        let v = self.json("GET", "/drama/skills", &Body::None)?;
        serde_json::from_value(v["items"].clone()).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Activate studio skills for a drama (empty: the agent chooses); its record afterwards.
    pub fn set_drama_skills(&mut self, id: &str, skills: &[String]) -> Result<drama::Drama> {
        let body = json!({"skills": skills});
        let v = self.json("PATCH", &format!("/drama/projects/{}/skills", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Continue a paused drama in a new direction: finished scenes stay, the rest is rewritten.
    pub fn redirect_drama(&mut self, id: &str, text: &str, attachments: &[drama::Attachment]) -> Result<drama::Drama> {
        let body = json!({"text": text, "attachments": attachments});
        let v = self.json("POST", &format!("/drama/projects/{}/redirect", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    /// Direction for the drama (applied to the shots not planned yet), with any files attached;
    /// the producer answers in the log.
    pub fn drama_note(&mut self, id: &str, text: &str, attachments: &[drama::Attachment]) -> Result<()> {
        let body = json!({"text": text, "attachments": attachments});
        self.json("POST", &format!("/drama/projects/{}/notes", drama_id(id)?), &Body::Json(&body)).map(|_| ())
    }

    /// The user's finished generations (newest first), optionally of one kind and matching `search`.
    pub fn drama_library(&mut self, kind: Option<&str>, search: &str, skip: u64) -> Result<(Vec<drama::LibraryItem>, bool)> {
        let mut path = format!("/drama/library?skip={skip}&limit=40");
        if let Some(k) = kind.filter(|k| matches!(*k, "image" | "video" | "audio")) {
            path.push_str(&format!("&kind={k}"));
        }
        let s = search.trim();
        if !s.is_empty() {
            path.push_str(&format!("&search={}", percent_encode(s)));
        }
        let v = self.json("GET", &path, &Body::None)?;
        let items = serde_json::from_value(v["items"].clone()).map_err(|e| ZorgError::Protocol(e.to_string()))?;
        Ok((items, v["has_more"].as_bool().unwrap_or(false)))
    }

    pub fn drama_budget(&mut self, id: &str, max_credits: i64) -> Result<drama::Drama> {
        let body = json!({"max_credits": max_credits});
        let v = self.json("PATCH", &format!("/drama/projects/{}/budget", drama_id(id)?), &Body::Json(&body))?;
        serde_json::from_value(v).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    pub fn delete_drama(&mut self, id: &str) -> Result<()> {
        let r = self.authed("DELETE", &format!("/drama/projects/{}", drama_id(id)?), &Body::None)?;
        if r.status().is_success() { Ok(()) } else { Err(http_error(r)) }
    }

    /// What Drama Studio remembers about the user's taste.
    /// What one drama remembers (each drama keeps its own).
    pub fn drama_memory(&mut self, id: &str) -> Result<Vec<drama::Memory>> {
        let v = self.json("GET", &format!("/drama/projects/{}/memory", drama_id(id)?), &Body::None)?;
        serde_json::from_value(v["memory"].clone()).map_err(|e| ZorgError::Protocol(e.to_string()))
    }

    pub fn drama_remember(&mut self, id: &str, text: &str) -> Result<()> {
        let body = json!({"text": text});
        self.json("POST", &format!("/drama/projects/{}/memory", drama_id(id)?), &Body::Json(&body)).map(|_| ())
    }

    pub fn drama_forget(&mut self, id: &str, memory_id: &str) -> Result<()> {
        let r = self.authed("DELETE", &format!("/drama/projects/{}/memory/{}", drama_id(id)?, drama_id(memory_id)?), &Body::None)?;
        if r.status().is_success() { Ok(()) } else { Err(http_error(r)) }
    }

    /// Follow a drama's production log from after `after`, calling `on_item` for each item, until
    /// the service ends the stream, the connection drops (an error: reconnect with the last seq) or
    /// `cancel` is set.
    pub fn follow_drama(&mut self, id: &str, after: u64, cancel: &AtomicBool, on_item: &mut dyn FnMut(drama::StreamItem)) -> Result<()> {
        let r = self.authed("GET", &format!("/drama/projects/{}/events?after={after}", drama_id(id)?), &Body::None)?;
        if !r.status().is_success() {
            return Err(http_error(r));
        }
        let mut reader = r.into_body().into_reader();
        let mut parser = drama::StreamParser::default();
        let mut buf = [0u8; 8192];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ZorgError::Cancelled);
            }
            let n = reader.read(&mut buf).map_err(|e| ZorgError::Network(e.to_string()))?;
            if n == 0 {
                parser.finish().into_iter().for_each(&mut *on_item);
                return Ok(());
            }
            pending.extend_from_slice(&buf[..n]);
            let valid = match std::str::from_utf8(&pending) {
                Ok(_) => pending.len(),
                Err(e) => e.valid_up_to(),
            };
            let chunk = String::from_utf8_lossy(&pending[..valid]).into_owned();
            pending.drain(..valid);
            for item in parser.push(&chunk) {
                let end = matches!(item, drama::StreamItem::End { .. });
                on_item(item);
                if end {
                    return Ok(());
                }
            }
        }
    }

    /// One page (from 1) of the asset library, optionally of one kind and matching `search`.
    pub fn assets(&mut self, kind: Option<MediaKind>, search: &str, page: u32) -> Result<AssetPage> {
        let page = page.max(1);
        let mut path = format!("/assets?page={page}&page_size=50");
        if let Some(k) = kind {
            path.push_str(&format!("&type={}", k.id()));
        }
        let s = search.trim();
        if !s.is_empty() {
            path.push_str(&format!("&search={}", percent_encode(s)));
        }
        let v = self.json("GET", &path, &Body::None)?;
        Ok(crate::parse_assets(&v, page))
    }

    /// One page of the user's library: their generations and uploaded assets, newest first
    /// (`merge_library`). Each page takes the next page of both.
    pub fn library(&mut self, kind: Option<MediaKind>, search: &str, page: u32) -> Result<AssetPage> {
        let page = page.max(1);
        let assets = self.assets(kind, search, page)?;
        let jobs = self.media_jobs(kind, search, (page - 1) * 40)?;
        Ok(crate::merge_library(assets, jobs))
    }

    /// A public GitHub API answer (the app's own releases): no credentials are sent; GitHub asks
    /// for a User-Agent. Only `https://api.github.com/` addresses.
    pub fn github_json(&self, url: &str) -> Result<Value> {
        if !url.starts_with("https://api.github.com/") {
            return Err(ZorgError::Protocol(format!("not a GitHub API address: {url}")));
        }
        let r = self
            .agent
            .get(url)
            .header("User-Agent", "ZorgDramaStudio-updater")
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(|e| ZorgError::Network(e.to_string()))?;
        if !r.status().is_success() {
            return Err(http_error(r));
        }
        read_json(r)
    }

    /// The tag of `repo`'s latest release, read from where `github.com/{repo}/releases/latest`
    /// redirects. Web pages are not under the API's 60-an-hour limit for anonymous callers, which
    /// an office sharing one address soon reaches.
    pub fn github_latest_tag(&self, repo: &str) -> Result<String> {
        let page = format!("https://github.com/{repo}/releases/latest");
        let r = self
            .agent
            .get(&page)
            .header("User-Agent", "ZorgDramaStudio-updater")
            .config()
            .max_redirects(0)
            .build()
            .call()
            .map_err(|e| ZorgError::Network(e.to_string()))?;
        let location = r.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or_default().to_string();
        crate::latest_tag_from_location(&location, repo)
            .ok_or_else(|| ZorgError::Protocol(format!("GitHub answered {} without a release to go to", r.status().as_u16())))
    }

    /// The user's ZorgSocial generations (finished files, newest first), optionally of one kind and
    /// matching `search`, from `skip` jobs in; and whether more follow.
    pub fn media_jobs(&mut self, kind: Option<MediaKind>, search: &str, skip: u32) -> Result<(Vec<crate::MediaJob>, bool)> {
        let mut path = format!("/comfyui/jobs?limit=40&skip={skip}");
        if let Some(k) = kind {
            path.push_str(&format!("&media_type={}", k.id()));
        }
        let s = search.trim();
        if !s.is_empty() {
            path.push_str(&format!("&search={}", percent_encode(s)));
        }
        let v = self.json("GET", &path, &Body::None)?;
        Ok(crate::parse_media_jobs(&v, kind))
    }

    /// Download `url` into `dest` (written as `dest.part`, renamed when complete). No credentials
    /// are sent: generated files and assets are served from signed storage URLs. `progress`
    /// hears (bytes so far, total when known) and returns false to cancel.
    pub fn download(&self, url: &str, dest: &Path, progress: &mut dyn FnMut(u64, Option<u64>) -> bool) -> Result<u64> {
        if !crate::is_http_url(url) {
            return Err(ZorgError::Protocol(format!("not a downloadable address: {url}")));
        }
        let r = self.agent.get(url).call().map_err(|e| ZorgError::Network(e.to_string()))?;
        if !r.status().is_success() {
            return Err(http_error(r));
        }
        let total = r.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
        if total.is_some_and(|t| t > MAX_DOWNLOAD) {
            return Err(ZorgError::Protocol("the file is too large".into()));
        }
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let part = dest.with_extension(format!("{}.part", dest.extension().and_then(|e| e.to_str()).unwrap_or("download")));
        let mut reader = r.into_body().into_with_config().limit(MAX_DOWNLOAD).reader();
        let result = (|| -> Result<u64> {
            let mut out = std::io::BufWriter::new(std::fs::File::create(&part)?);
            let mut buf = vec![0u8; 1 << 16];
            let mut got = 0u64;
            loop {
                let n = reader.read(&mut buf).map_err(|e| ZorgError::Network(e.to_string()))?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                got += n as u64;
                if !progress(got, total) {
                    return Err(ZorgError::Cancelled);
                }
            }
            out.flush()?;
            if got == 0 {
                return Err(ZorgError::Protocol("the download was empty".into()));
            }
            Ok(got)
        })();
        match result {
            Ok(n) => {
                std::fs::rename(&part, dest)?;
                Ok(n)
            }
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                Err(e)
            }
        }
    }
}

/// The body of a successful answer as JSON, or the server's error message.
fn read_json(r: ureq::http::Response<ureq::Body>) -> Result<Value> {
    if !r.status().is_success() {
        return Err(http_error(r));
    }
    let text = r.into_body().read_to_string().map_err(|e| ZorgError::Network(e.to_string()))?;
    serde_json::from_str(&text).map_err(|e| ZorgError::Protocol(e.to_string()))
}

/// The message of an error answer: FastAPI's `detail` (a string or a list), or the status text.
fn http_error(r: ureq::http::Response<ureq::Body>) -> ZorgError {
    let status = r.status().as_u16();
    let text = r.into_body().with_config().limit(64 * 1024).read_to_string().unwrap_or_default();
    ZorgError::Http { status, message: error_message(status, &text) }
}

fn error_message(status: u16, body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let detail = &v["detail"];
    let msg = match detail {
        Value::String(s) => s.clone(),
        Value::Object(o) => o.get("message").and_then(Value::as_str).unwrap_or_default().to_string(),
        Value::Array(a) => a.iter().filter_map(|d| d["msg"].as_str()).collect::<Vec<_>>().join("; "),
        // Zorg's own errors: {"error": {"code": "TOKEN_INVALID", "message": "Invalid token", …}}
        _ => v["error"]["message"].as_str().or(v["message"].as_str()).or(v["error"].as_str()).unwrap_or_default().to_string(),
    };
    if !msg.is_empty() {
        return msg;
    }
    match status {
        402 => "not enough credits".into(),
        403 => "your plan does not include this".into(),
        404 => "not found".into(),
        429 => "too many requests; try again in a minute".into(),
        500..=599 => "the Zorg server had a problem".into(),
        _ => format!("HTTP {status}"),
    }
}

/// Percent-encode a query value (RFC 3986 unreserved characters pass through).
fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_errors_become_readable_messages() {
        assert_eq!(error_message(400, r#"{"detail":"Insufficient credits"}"#), "Insufficient credits");
        assert_eq!(error_message(422, r#"{"detail":[{"msg":"field required"},{"msg":"bad"}]}"#), "field required; bad");
        assert_eq!(error_message(402, ""), "not enough credits");
        assert_eq!(error_message(401, r#"{"error":{"code":"TOKEN_INVALID","message":"Invalid token","status_code":401}}"#), "Invalid token");
        assert!(error_message(503, "<html>").contains("server"));
    }

    #[test]
    fn search_text_cannot_add_query_parameters() {
        assert_eq!(percent_encode("cat&type=x y"), "cat%26type%3Dx%20y");
    }

    #[test]
    fn requests_need_a_session() {
        let mut c = Client::new(Account::default());
        assert!(matches!(c.models(MediaKind::Image), Err(ZorgError::SignedOut)));
    }

    /// A one-request HTTP server on localhost answering `response`; returns its base URL.
    fn serve_once(response: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            // the head, then as much body as it announces
            let mut req = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text[..end]
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                        .unwrap_or(0);
                    if n == 0 || req.len() >= end + 4 + len {
                        break;
                    }
                } else if n == 0 {
                    break;
                }
            }
            s.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&req).into_owned()
        });
        (url, h)
    }

    #[test]
    fn the_enhancer_stream_is_assembled_and_sent_with_the_session() {
        let (url, h) = serve_once(concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"type\":\"tool_start\",\"tool\":\"read_skill\"}\n\n",
            "data: {\"type\":\"token\",\"content\":\"Golden hour, \"}\n\n",
            "data: {\"type\":\"token\",\"content\":\"[@image1] runs\"}\n\n",
            "data: {\"type\":\"done\",\"credits_used\":1}\n\n",
        ));
        let mut c = Client::at(&url, Account { token: "tok".into(), ..Default::default() });
        let req = GenerateRequest { model: "m".into(), prompt: "@image1 runs".into(), ..Default::default() };
        let mut seen = 0;
        let out = c.enhance(MediaKind::Video, &req, "s1", &AtomicBool::new(false), &mut |_| seen += 1).unwrap();
        assert_eq!(out, "Golden hour, @image1 runs");
        assert_eq!(seen, 4);
        let sent = h.join().unwrap();
        assert!(sent.starts_with("POST /skills-agent/enhance-prompt") && sent.contains("Bearer tok"));
    }

    #[test]
    fn a_reference_upload_is_one_multipart_file_and_yields_its_address() {
        let (url, h) = serve_once(concat!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
            "{\"success\":true,\"gcs_url\":\"https://storage.example/u/face.png\"}",
        ));
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("face.png");
        std::fs::write(&f, b"PNGDATA").unwrap();
        let mut c = Client::at(&url, Account { token: "tok".into(), ..Default::default() });
        assert_eq!(c.upload(&f).unwrap(), "https://storage.example/u/face.png");
        let sent = h.join().unwrap();
        assert!(sent.starts_with("POST /upload/image") && sent.contains("multipart/form-data; boundary="));
        assert!(sent.contains("name=\"file\"; filename=\"face.png\"") && sent.contains("Content-Type: image/png") && sent.contains("PNGDATA"));
        let other = dir.path().join("clip.mxf");
        std::fs::write(&other, b"x").unwrap();
        assert!(c.upload(&other).is_err(), "a type the service refuses is not sent");
    }

    #[test]
    fn a_file_sent_again_unchanged_is_not_uploaded_twice() {
        let (url, h) = serve_once(concat!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
            "{\"success\":true,\"gcs_url\":\"https://storage.example/u/sheet.png\"}",
        ));
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("sheet.png");
        std::fs::write(&f, b"PNGDATA").unwrap();
        let mut c = Client::at(&url, Account { token: "tok".into(), email: "again@example.test".into(), ..Default::default() });
        let first = c.upload(&f).unwrap();
        h.join().unwrap();
        // the server answers one request only: the second send must not reach it
        assert_eq!(c.upload(&f).unwrap(), first);
        std::fs::write(&f, b"PNGDATA, edited").unwrap();
        assert!(c.upload(&f).is_err(), "a changed file is sent again");
    }

    #[test]
    fn sessions_are_saved_in_the_web_format_and_ids_cannot_escape_the_route() {
        let (url, h) = serve_once(concat!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
            "{\"success\":true,\"session_id\":\"507f1f77bcf86cd799439011\",\"title\":\"a cat\"}",
        ));
        let mut c = Client::at(&url, Account { token: "tok".into(), ..Default::default() });
        let t = crate::sessions::Turn { id: "t".into(), kind: Some(MediaKind::Image), prompt: "a cat".into(), ..Default::default() };
        let (id, title) = c.save_session(None, &crate::sessions::turns_to_messages(&[t])).unwrap();
        assert_eq!((id.as_str(), title.as_str()), ("507f1f77bcf86cd799439011", "a cat"));
        let sent = h.join().unwrap();
        assert!(sent.starts_with("POST /scene-composer/sessions") && sent.contains("\"type\":\"user\"") && sent.contains("\"session_id\":null"));
        assert!(c.session("../users/me").is_err() && c.delete_session("x/y").is_err());
    }

    #[test]
    fn a_download_lands_whole_or_not_at_all() {
        let (url, h) = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello");
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.mp4");
        let c = Client::new(Account::default());
        assert_eq!(c.download(&format!("{url}/a.mp4"), &dest, &mut |_, _| true).unwrap(), 5);
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
        let sent = h.join().unwrap();
        assert!(!sent.contains("Authorization"), "storage downloads carry no credentials");

        let (url, _h) = serve_once("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello");
        let dest = dir.path().join("b.mp4");
        assert!(matches!(c.download(&format!("{url}/b.mp4"), &dest, &mut |_, _| false), Err(ZorgError::Cancelled)));
        assert!(!dest.exists() && std::fs::read_dir(dir.path()).unwrap().count() == 1, "a cancelled download leaves nothing behind");
    }
}
