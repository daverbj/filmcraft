//! Tests of [`crate::zorg_studio`] that need no network: the account never leaks its tokens,
//! network commands refuse without a session, and finished downloads land in the `Direct Studio`
//! bin as one undo step.

use super::*;
use filmcraft_project::BinEntry;
use serde_json::json;

fn session(dir: &std::path::Path) -> Session {
    let s = Session::default();
    // never the user's own account file
    zorg_studio::use_account_file(&s, dir.join("account.json"));
    s
}

#[test]
fn network_commands_refuse_until_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    for (cmd, p) in [
        ("zorg.models", json!({"kind": "video"})),
        ("zorg.generate", json!({"kind": "image", "model": "m", "prompt": "a cat"})),
        ("zorg.enhance", json!({"kind": "image", "prompt": "a cat"})),
        ("zorg.assets", json!({})),
    ] {
        let e = s.execute(cmd, p).unwrap_err().to_string();
        assert!(e.contains("sign in") || e.contains("cannot connect"), "{cmd}: {e}");
    }
    assert!(s.jobs.is_empty(), "no job starts without a session");
}

#[test]
fn a_generation_needs_a_kind_a_model_and_a_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    assert!(s.execute("zorg.generate", json!({"kind": "sculpture", "model": "m", "prompt": "p"})).is_err());
    assert!(s.execute("zorg.generate", json!({"kind": "video", "prompt": "p"})).unwrap_err().to_string().contains("model"));
    assert!(s.execute("zorg.generate", json!({"kind": "video", "model": "m", "prompt": " "})).unwrap_err().to_string().contains("prompt"));
}

#[cfg(feature = "zorg")]
#[test]
fn a_token_sign_in_is_saved_but_never_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    let r = s.execute("zorg.signIn", json!({"token": "secret-access", "refreshToken": "secret-refresh", "email": "Me@Example.com"})).unwrap();
    assert_eq!(r["account"]["signedIn"], true);
    assert_eq!(r["account"]["baseUrl"], filmcraft_zorg::BASE_URL, "the build picks the API");
    for cmd in ["zorg.account", "zorg.state"] {
        assert!(!s.execute(cmd, json!({})).unwrap().to_string().contains("secret"), "{cmd} leaks a token");
    }
    let saved = filmcraft_zorg::Account::load(&dir.path().join("account.json"));
    assert!(saved.signed_in() && saved.email == "me@example.com");
    s.execute("zorg.signOut", json!({})).unwrap();
    assert!(!filmcraft_zorg::Account::load(&dir.path().join("account.json")).signed_in());
}

#[test]
fn references_are_checked_before_anything_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    let png = dir.path().join("face.png");
    std::fs::write(&png, b"x").unwrap();
    let mxf = dir.path().join("clip.mxf");
    std::fs::write(&mxf, b"x").unwrap();
    let png = png.to_string_lossy().into_owned();
    let req = |refs: serde_json::Value| json!({"kind": "video", "model": "seed", "prompt": "@image1 waves", "references": refs});
    for (refs, why) in [
        (json!([{"path": dir.path().join("missing.png").to_string_lossy()}]), "is not a file"),
        (json!([{"path": mxf.to_string_lossy()}]), "Zorg takes"),
        (json!([{"path": png, "role": "middleFrame"}]), "unknown role"),
        (json!([{"url": "file:///etc/passwd"}]), "http(s)"),
        (json!([{"item": 999_999}]), "no item"),
    ] {
        let e = s.execute("zorg.generate", req(refs)).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
    }
    // with the model's catalogue loaded, its rules apply before sign-in or upload
    let m = filmcraft_zorg::parse_models(
        filmcraft_zorg::MediaKind::Video,
        &json!({"models": [{"id": "seed", "name": "Seed", "supported_frame_images": ["first_frame"], "supported_reference_modalities": ["image_url"]}]}),
    );
    zorg_studio::state(&s).models.insert(filmcraft_zorg::MediaKind::Video, m);
    let mixed = json!([{"path": png, "role": "firstFrame"}, {"path": png}]);
    assert!(s.execute("zorg.generate", req(mixed)).unwrap_err().to_string().contains("not both"));
    let last = json!([{"path": png, "role": "lastFrame"}]);
    assert!(s.execute("zorg.generate", req(last)).unwrap_err().to_string().contains("last frame"));
    assert!(s.execute("zorg.generate", json!({"kind": "audio", "model": "t", "prompt": "hi", "references": [{"path": png}]})).is_err());
    assert!(s.jobs.is_empty(), "nothing was started");
}

#[test]
fn downloads_land_in_the_zorg_studio_bin_as_one_undo_step() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    let wavs: Vec<String> = (1..=2)
        .map(|i| {
            let p = dir.path().join(format!("speech {i}.wav"));
            std::fs::write(&p, crate::voiceover::write_wav_f32(&vec![0.0; 4800], 48_000)).unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect();
    {
        let mut st = zorg_studio::state(&s);
        for (i, w) in wavs.iter().enumerate() {
            st.downloads.push(zorg_studio::Downloaded { job: 7, path: w.clone(), kind: filmcraft_zorg::MediaKind::Audio, url: None, then: None });
            if i == 0 {
                st.generations.push(zorg_studio::Generation {
                    job: 7,
                    kind: filmcraft_zorg::MediaKind::Audio,
                    model: "m".into(),
                    prompt: "hello".into(),
                    status: String::new(),
                    done: true,
                    error: None,
                    credits: None,
                    paths: wavs.clone(),
                    items: Vec::new(),
                    references: 0,
                    turn: String::new(),
                });
            }
        }
    }
    let undo0 = s.history.undo.len();
    let r = s.execute("zorg.importDownloaded", json!({})).unwrap();
    assert_eq!(r["items"].as_array().map(Vec::len), Some(2));
    assert_eq!(s.history.undo.len(), undo0 + 1, "bin and import are one undo step");
    let bin = s.project.root.children.iter().find_map(|c| match c {
        BinEntry::Bin(b) if b.name == zorg_studio::BIN_NAME => Some(b.clone()),
        _ => None,
    });
    assert!(bin.is_some_and(|b| b.children.len() == 2), "both files are in the Direct Studio bin");
    assert_eq!(zorg_studio::state(&s).generations[0].items.len(), 2, "the generation knows its items");
    assert!(zorg_studio::state(&s).downloads.is_empty());

    // a second import reuses the bin
    zorg_studio::state(&s).downloads.push(zorg_studio::Downloaded {
        job: 8,
        path: wavs[0].clone(),
        kind: filmcraft_zorg::MediaKind::Audio,
        url: Some("https://s/speech.wav".into()),
        then: None,
    });
    s.execute("zorg.importDownloaded", json!({})).unwrap();
    let bins = s.project.root.children.iter().filter(|c| matches!(c, BinEntry::Bin(b) if b.name == zorg_studio::BIN_NAME)).count();
    assert_eq!(bins, 1);
    s.undo().unwrap();
    s.undo().unwrap();
    assert!(!s.project.root.children.iter().any(|c| matches!(c, BinEntry::Bin(b) if b.name == zorg_studio::BIN_NAME)), "undo removes the bin too");
}

#[test]
fn sessions_are_not_switched_while_one_of_their_generations_runs() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    zorg_studio::state(&s).chat.turns.push(filmcraft_zorg::sessions::Turn { id: "t".into(), job: Some(3), ..Default::default() });
    for (cmd, p) in [("zorg.newSession", json!({})), ("zorg.openSession", json!({"id": "507f1f77bcf86cd799439011"}))] {
        let e = s.execute(cmd, p).unwrap_err().to_string();
        assert!(e.contains("still running"), "{cmd}: {e}");
    }
    zorg_studio::state(&s).chat.turns[0].job = None;
    s.execute("zorg.newSession", json!({})).unwrap();
    assert!(zorg_studio::state(&s).chat.turns.is_empty(), "a new chat starts empty");
    assert!(s.execute("zorg.openSession", json!({"id": "../../users"})).unwrap_err().to_string().contains("not a session id"));
}

#[test]
fn an_imported_result_is_remembered_by_its_address() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path());
    let wav = dir.path().join("speech.wav");
    std::fs::write(&wav, crate::voiceover::write_wav_f32(&vec![0.0; 4800], 48_000)).unwrap();
    zorg_studio::state(&s).downloads.push(zorg_studio::Downloaded {
        job: 1,
        path: wav.to_string_lossy().into_owned(),
        kind: filmcraft_zorg::MediaKind::Audio,
        url: Some("https://s/speech.wav".into()),
        then: Some("play".into()),
    });
    let r = s.execute("zorg.importDownloaded", json!({})).unwrap();
    let item = r["items"][0].as_u64().unwrap();
    assert_eq!(zorg_studio::state(&s).imported.get("https://s/speech.wav"), Some(&item));
    assert!(r["errors"].as_array().is_none_or(Vec::is_empty), "{r}");
}
