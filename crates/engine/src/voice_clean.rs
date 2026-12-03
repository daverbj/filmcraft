//! Clean Voice: on-device speech noise reduction (DeepFilterNet 3, feature `voice-clean`).
//!
//! `audio.cleanVoice` takes audio clips (or video clips, through their linked audio), finds the
//! part of each recording they use, and in the background: downloads the model the first time,
//! decodes that part at 48 kHz mono, cleans it, and writes a WAV that lines up with the recording
//! (silence before the part). [`apply_ready`] (called each frame by the editor, and at once with
//! `wait`) imports the cleaned files into the "Cleaned Voice" bin and puts them in place of the
//! clips' sound, keeping each clip's place in the media: one undo step. Free and offline after the
//! one download; noise of any kind goes, other people's voices stay (they are speech).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, bad, has_seq};
use crate::{Result, Session};

const CMD: &str = "audio.cleanVoice";
const BIN: &str = "Cleaned Voice";

/// A recording cleaned in the background, waiting to be put in place.
#[derive(Clone, Debug)]
pub struct Cleaned {
    pub path: PathBuf,
    /// The audio clips that use it.
    pub clips: Vec<u64>,
}

/// What waits for the main thread: cleaned recordings to put in place, and a request to ask the user
/// for the one-time model download.
#[derive(Debug, Default)]
pub struct State {
    pub ready: Vec<Cleaned>,
    /// The `audio.cleanVoice` parameters waiting for the user to allow the model download.
    pub ask: Option<Value>,
}

pub type Queue = Arc<Mutex<State>>;

/// What the download dialog says (size, source, licence).
pub const MODEL_SIZE_MB: u64 = 8;
pub const MODEL_NAME: &str = "DeepFilterNet 3";
pub const MODEL_SOURCE: &str = "https://github.com/Rikorose/DeepFilterNet";
pub const MODEL_LICENSE: &str = "MIT OR Apache-2.0";

/// The cleaning waiting for the user's answer about the download, if any.
pub fn pending_ask(s: &Session) -> Option<Value> {
    s.voice_clean.lock().unwrap_or_else(PoisonError::into_inner).ask.clone()
}

/// The cleaning itself (built with the model runner, feature `voice-clean`).
#[cfg(feature = "voice-clean")]
mod imp {
    use std::path::PathBuf;
    use std::sync::PoisonError;

    use filmcraft_project::{ClipId, ItemId};
    use serde_json::{Value, json};

    use super::{CMD, Cleaned, Queue, apply_ready};
    use crate::commands::bad;
    use crate::{EngineError, Result, Session};

    const RATE: u32 = 48_000;

    /// One recording to clean: its media, the part of it in seconds, and the clips using it.
    struct Part {
        item: ItemId,
        name: String,
        from: f64,
        to: f64,
        clips: Vec<u64>,
        source: filmcraft_media::SharedSource,
    }

    /// The audio clips to clean: the clips named, else the selection; a video clip brings its linked
    /// audio clips.
    fn audio_clips(s: &Session, p: &Value) -> Vec<ClipId> {
        let named: Vec<ClipId> = p.get("clips").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(ClipId).collect()).unwrap_or_default();
        let wanted: Vec<ClipId> = if named.is_empty() { s.state.selection.to_vec() } else { named };
        let Some(seq) = s.active_sequence() else { return Vec::new() };
        let links: Vec<u64> = seq.all_tracks().flat_map(|t| t.items.iter()).filter(|i| wanted.contains(&i.id)).filter_map(|i| i.link).collect();
        seq.audio_tracks
            .iter()
            .flat_map(|t| t.items.iter())
            .filter(|i| wanted.contains(&i.id) || i.link.is_some_and(|l| links.contains(&l)))
            .map(|i| i.id)
            .collect()
    }

    /// The recordings the clips use, each with the part of it they cover.
    fn parts(s: &Session, clips: &[ClipId]) -> Vec<Part> {
        let Some(seq) = s.active_sequence() else { return Vec::new() };
        let mut out: Vec<Part> = Vec::new();
        for it in seq.audio_tracks.iter().flat_map(|t| t.items.iter()).filter(|i| clips.contains(&i.id)) {
            let tps = filmcraft_time::TICKS_PER_SECOND as f64;
            let from = it.source_in.0 as f64 / tps;
            let to = from + it.duration.0 as f64 * it.speed.abs().max(0.01) / tps;
            if let Some(p) = out.iter_mut().find(|p| p.item == it.item) {
                p.from = p.from.min(from);
                p.to = p.to.max(to);
                p.clips.push(it.id.0);
                continue;
            }
            let Some(source) = s.source(it.item) else { continue };
            if !source.info().has_audio() {
                continue;
            }
            let name = s.project.item(it.item).map_or_else(|| "audio".to_string(), |m| m.name.clone());
            out.push(Part { item: it.item, name, from, to, clips: vec![it.id.0], source });
        }
        out
    }

    fn out_dir() -> Option<PathBuf> {
        crate::autosave::default_data_dir().map(|d| d.join("cleaned-voice"))
    }

    /// The voice as one channel: the average of the channels that carry sound. A silent channel (a
    /// mic recorded on the left only) is left out, so it does not halve the voice's level.
    pub(super) fn mono_of(channels: &[Vec<f32>]) -> Vec<f32> {
        let energy: Vec<f64> = channels.iter().map(|c| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>()).collect();
        let loudest = energy.iter().copied().fold(0.0, f64::max);
        // within 40 dB of the loudest channel
        let used: Vec<&Vec<f32>> = channels.iter().zip(&energy).filter(|(_, e)| **e > 0.0 && **e >= loudest * 1e-4).map(|(c, _)| c).collect();
        if used.is_empty() {
            return channels.first().cloned().unwrap_or_default();
        }
        let n = used.iter().map(|c| c.len()).min().unwrap_or(0);
        (0..n).map(|i| used.iter().map(|c| c[i]).sum::<f32>() / used.len() as f32).collect()
    }

    /// File-name-safe stem of a media name.
    fn stem(name: &str) -> String {
        let base = name.rsplit_once('.').map_or(name, |(b, _)| b);
        let s: String = base.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        s.chars().take(60).collect()
    }

    pub(super) fn clean_voice(s: &mut Session, p: &Value) -> Result<Value> {
        let clips = audio_clips(s, p);
        if clips.is_empty() {
            return Err(bad(CMD, "select audio clips (or video clips with linked audio), or pass `clips`"));
        }
        let parts = parts(s, &clips);
        if parts.is_empty() {
            return Err(bad(CMD, "the clips have no audio to clean"));
        }
        // 0-100: how far the noise is lowered (100: as far as it goes; 40-70 leaves some air)
        let amount = p.get("amount").and_then(Value::as_f64).unwrap_or(100.0).clamp(0.0, 100.0);
        let reduction_db = if amount >= 99.5 { 100.0 } else { 6.0 + amount as f32 * 0.34 };
        let models = crate::transcript::models_dir().ok_or_else(|| bad(CMD, "no data directory for the model"))?;
        // the model is downloaded only once the user has allowed it (a dialog shows the size, source
        // and licence); an agent's request waits for the same answer
        let allowed = p.get("download").and_then(Value::as_bool).unwrap_or(false);
        if !filmcraft_speech::denoise::Model::installed(&models) && !allowed {
            let mut ask = p.clone();
            ask["clips"] = json!(clips.iter().map(|c| c.0).collect::<Vec<_>>());
            if let Some(o) = ask.as_object_mut() {
                o.remove("wait");
            }
            s.voice_clean.lock().unwrap_or_else(PoisonError::into_inner).ask = Some(ask);
            return Err(EngineError::Other(format!(
                "{CMD}: the voice model ({}, {} MB, {}) is downloaded once, after the user allows it; the editor is asking them now and starts cleaning when they do",
                super::MODEL_NAME,
                super::MODEL_SIZE_MB,
                super::MODEL_LICENSE
            )));
        }
        let dir = out_dir().ok_or_else(|| bad(CMD, "no data directory for the cleaned audio"))?;
        let wait = p.get("wait").and_then(Value::as_bool).unwrap_or(false);
        let label =
            if parts.len() == 1 { format!("Cleaning the voice in {}", parts[0].name) } else { format!("Cleaning the voice in {} recordings", parts.len()) };
        let job = crate::narration::new_job(s, label);
        let (prog, res, queue) = (job.progress.clone(), job.result.clone(), s.voice_clean.clone());
        let count = parts.len();
        let id = crate::narration::spawn(s, job, wait, "filmcraft-voice-clean", move || {
            let t0 = web_time::Instant::now();
            let status = |msg: String| *prog.status.lock().unwrap_or_else(PoisonError::into_inner) = msg;
            let r = run(&models, &dir, parts, reduction_db, &queue, &status);
            crate::narration::finish(&prog, &res, r.map(|n| format!("Cleaned {n} recording{}", if n == 1 { "" } else { "s" })), t0);
        })?;
        if wait {
            let failed = s.jobs.iter().find(|j| j.id == id).and_then(|j| j.progress.error.lock().unwrap_or_else(PoisonError::into_inner).clone());
            if let Some(e) = failed {
                return Err(EngineError::Other(format!("{CMD}: {e}")));
            }
            let applied = apply_ready(s);
            return Ok(json!({"job": id, "recordings": count, "clips": applied}));
        }
        Ok(
            json!({"job": id, "recordings": count, "clips": clips.iter().map(|c| c.0).collect::<Vec<_>>(), "note": "cleaning in the background; the cleaned sound replaces the clips' sound when done (one undo step)"}),
        )
    }

    fn run(
        models: &std::path::Path,
        dir: &std::path::Path,
        parts: Vec<Part>,
        reduction_db: f32,
        queue: &Queue,
        status: &dyn Fn(String),
    ) -> std::result::Result<usize, String> {
        use filmcraft_speech::denoise;
        let model_dir = models.join(denoise::MODEL_DIR);
        if !denoise::Model::installed(models) {
            status("Downloading the voice model (8 MB, once)…".into());
            filmcraft_speech::models::download_files(&model_dir, &[denoise::MODEL], &mut |done, total, _| {
                status(format!("Downloading the voice model… {}%", (done * 100).checked_div(total).unwrap_or(0)));
                true
            })
            .map_err(|e| e.to_string())?;
        }
        let model = denoise::Model::load(models).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let n = parts.len();
        for (k, part) in parts.into_iter().enumerate() {
            let start = (part.from * f64::from(RATE)).floor().max(0.0) as i64;
            let len = ((part.to - part.from) * f64::from(RATE)).ceil().max(0.0) as usize;
            let buf = part.source.audio(start, len, RATE).map_err(|e| format!("{}: {e}", part.name))?;
            let mono = mono_of(&buf.channels);
            let what = if n > 1 { format!(" ({}/{n})", k + 1) } else { String::new() };
            let cleaned = denoise::denoise(&model, &mono, reduction_db, &mut |done, total| {
                status(format!("Cleaning the voice{what}… {}%", (done * 100).checked_div(total).unwrap_or(0)));
                true
            })
            .map_err(|e| e.to_string())?;
            // silence before the part, so the file lines up with the recording
            let mut aligned = vec![0.0f32; start.max(0) as usize];
            aligned.extend_from_slice(&cleaned);
            let path = dir.join(format!("{}-clean-{}.wav", stem(&part.name), uuid_ish()));
            std::fs::write(&path, crate::voiceover::write_wav_f32(&aligned, RATE)).map_err(|e| e.to_string())?;
            queue.lock().unwrap_or_else(PoisonError::into_inner).ready.push(Cleaned { path, clips: part.clips });
        }
        Ok(n)
    }

    /// A short unique suffix for a file name.
    fn uuid_ish() -> String {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        format!("{:x}", t & 0xffff_ffff_ffff)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_silent_channel_does_not_halve_the_voice() {
            let voice = vec![0.5f32, -0.5, 0.25];
            assert_eq!(mono_of(&[voice.clone(), vec![0.0; 3]]), voice, "left-only recording");
            assert_eq!(mono_of(&[voice.clone(), voice.clone()]), voice, "the same on both sides");
            assert_eq!(mono_of(&[vec![0.0; 3], vec![0.0; 3]]), vec![0.0; 3]);
        }

        #[test]
        fn a_media_name_becomes_a_safe_file_stem() {
            assert_eq!(stem("2026-09-25 23-19-42.mp4"), "2026-09-25_23-19-42");
            assert!(!stem("../../etc/passwd").contains('/'));
        }
    }
}

fn clean_voice(s: &mut Session, p: &Value) -> Result<Value> {
    #[cfg(feature = "voice-clean")]
    {
        imp::clean_voice(s, p)
    }
    #[cfg(not(feature = "voice-clean"))]
    {
        let _ = (s, p);
        Err(crate::EngineError::Other("Clean Voice is not available in this build (feature `voice-clean`)".into()))
    }
}

/// Put the cleaned recordings in place of their clips' sound (each clip keeps its place in the
/// media). Returns the clips changed. Cheap when nothing is waiting.
pub fn apply_ready(s: &mut Session) -> Vec<u64> {
    let ready: Vec<Cleaned> = std::mem::take(&mut s.voice_clean.lock().unwrap_or_else(PoisonError::into_inner).ready);
    let mut changed = Vec::new();
    for c in ready {
        match place(s, &c) {
            Ok(mut clips) => changed.append(&mut clips),
            Err(e) => s.error_toast(CMD, format!("could not put the cleaned voice in place: {e}")),
        }
    }
    changed
}

fn place(s: &mut Session, c: &Cleaned) -> Result<Vec<u64>> {
    use filmcraft_project::BinEntry;
    let existing: Vec<u64> = s.active_sequence().map(|q| q.audio_tracks.iter().flat_map(|t| t.items.iter().map(|i| i.id.0)).collect()).unwrap_or_default();
    let clips: Vec<u64> = c.clips.iter().copied().filter(|id| existing.contains(id)).collect();
    s.edit_group("Clean Voice", |s| {
        let bin = s.project.root.children.iter().find_map(|e| match e {
            BinEntry::Bin(b) if b.name == BIN => Some(b.id.0),
            _ => None,
        });
        let bin = match bin {
            Some(b) => b,
            None => s.execute("file.newBin", json!({"name": BIN}))?["bin"].as_u64().ok_or_else(|| bad(CMD, "could not make the bin"))?,
        };
        let imported = s.execute("file.import", json!({"paths": [c.path.to_string_lossy()], "bin": bin}))?;
        let item = imported["items"].get(0).and_then(Value::as_u64).ok_or_else(|| bad(CMD, "the cleaned audio could not be imported"))?;
        if !clips.is_empty() {
            s.execute("clip.replaceFromBin", json!({"clips": clips, "item": item, "keepSourceIn": true}))?;
        }
        Ok(())
    })?;
    Ok(clips)
}

/// The user's answer to the download dialog: allow (download the model and clean) or not.
fn answer(s: &mut Session, p: &Value) -> Result<Value> {
    let ask = s.voice_clean.lock().unwrap_or_else(PoisonError::into_inner).ask.take();
    let Some(mut params) = ask else { return Ok(json!({"asked": false})) };
    if !p.get("allow").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(json!({"asked": true, "allowed": false}));
    }
    params["download"] = json!(true);
    s.execute(CMD, params)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "audio.cleanVoiceAnswer",
            label: "Allow the Clean Voice Model Download",
            menu: &[],
            shortcut: None,
            params: r#"{"allow":bool}"#,
            enabled: |_| Ok(()),
            run: answer,
            journal: false,
            named: NamedKeys::NONE,
        },
        CommandSpec {
            id: CMD,
            label: "Clean Voice (AI)",
            menu: &["Clip", "Audio Options"],
            shortcut: None,
            params: r#"{"clips":[id]?,"amount":0-100?,"download":bool?,"wait":bool?}"#,
            enabled: has_seq,
            run: clean_voice,
            journal: true,
            named: NamedKeys::NONE,
        },
    ]
}
