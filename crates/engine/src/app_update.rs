//! Zorg Drama Studio updates on macOS: new versions come from this fork's GitHub releases.
//!
//! `update.check` reads the releases (no account needed) and keeps the newest one later than this
//! build; `update.install` downloads its DMG and replaces the running app with the one inside, but
//! only once the download matches its published SHA-256 and the new app carries our Developer ID
//! team's signature, passes Gatekeeper (notarized), and has this app's bundle id and the release's
//! version. The app then restarts into it (the panel does that). `update.skip {version}` stops
//! offering one version; `update.state` reports where things are.
//!
//! The suite's own updater (craft_update) only accepts its own signing team, so it stays off in
//! this fork.

use serde::Serialize;
use serde_json::{Value, json};

use filmcraft_zorg::{self as zorg};

use crate::commands::{CommandSpec, bad, str_p};
use crate::narration::{finish, new_job, spawn};
use crate::zorg_studio::{lock, spec};
use crate::{Result, Session};

/// Where releases are published.
pub const REPO: &str = "daverbj/filmcraft";
/// Release tags: `zorg-drama-studio-v0.21.0`.
pub const TAG_PREFIX: &str = "zorg-drama-studio-v";
/// The macOS installer of a release: `zorg-drama-studio-0.21.0-macos-universal.dmg`.
#[cfg(feature = "zorg")]
const ASSET_PREFIX: &str = "zorg-drama-studio-";
#[cfg(feature = "zorg")]
const ASSET_SUFFIX: &str = "-macos-universal.dmg";
/// The Apple Developer team that signs Zorg Drama Studio: an update signed by anyone else is refused.
pub const TEAM_ID: &str = "78CZHRZA9L";
pub const BUNDLE_ID: &str = "com.zorgsocial.zorgdramastudio";
/// The app inside the DMG.
#[cfg(all(feature = "zorg", target_os = "macos"))]
const APP_BUNDLE: &str = "Zorg Drama Studio.app";
/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Where an update stands (shown by the update prompt).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub current: String,
    pub checking: bool,
    /// A check has finished (whatever it found).
    pub checked: bool,
    /// The newest release later than this build.
    pub latest: Option<zorg::AppRelease>,
    /// The user chose not to be offered that version.
    pub skipped: bool,
    /// "", "downloading", "verifying", "installing", "ready" or "failed".
    pub phase: String,
    /// 0..1 while downloading.
    pub progress: f32,
    pub error: Option<String>,
    /// The installed app, once ready: what to restart into.
    pub installed: Option<String>,
}

fn skip_file() -> Option<std::path::PathBuf> {
    crate::autosave::default_data_dir().map(|d| d.join("update-skip.txt"))
}

fn skipped_version() -> String {
    skip_file().and_then(|f| std::fs::read_to_string(f).ok()).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Look for a newer release (in the background).
fn check(s: &mut Session, _: &Value) -> Result<Value> {
    {
        let mut st = lock(&s.zorg);
        if st.update.checking {
            return Ok(json!({"job": null, "busy": true}));
        }
        st.update.current = CURRENT.to_string();
        st.update.checking = true;
        st.update.error = None;
    }
    let job = new_job(s, "Checking for updates".into());
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let id = spawn(s, job, false, "update-check", move || {
        let t0 = web_time::Instant::now();
        let found = newest();
        let said = {
            let mut st = lock(&shared);
            let u = &mut st.update;
            u.checking = false;
            u.checked = true;
            match found {
                Ok(latest) => {
                    u.skipped = latest.as_ref().is_some_and(|r| r.version == skipped_version());
                    let said = latest.as_ref().map_or_else(|| format!("{CURRENT} is the latest version"), |r| format!("{} is available", r.version));
                    u.latest = latest;
                    Ok(said)
                }
                Err(e) => {
                    u.error = Some(e.clone());
                    Err(e)
                }
            }
        };
        finish(&prog, &res, said, t0);
    })?;
    Ok(json!({"job": id}))
}

#[cfg(feature = "zorg")]
fn newest() -> std::result::Result<Option<zorg::AppRelease>, String> {
    let client = zorg::client::Client::new(zorg::Account::default());
    match client.github_json(&format!("https://api.github.com/repos/{REPO}/releases?per_page=30")) {
        Ok(list) => Ok(zorg::newest_app_release(&list, REPO, TAG_PREFIX, ASSET_PREFIX, ASSET_SUFFIX, CURRENT)),
        // the API refuses anonymous callers after 60 an hour per address: the latest-release page
        // still says which version is newest (without its notes)
        Err(api) => {
            let tag = client.github_latest_tag(REPO).map_err(|e| format!("could not reach GitHub: {e} (and {api})"))?;
            Ok(zorg::app_release_from_tag(REPO, &tag, TAG_PREFIX, ASSET_PREFIX, ASSET_SUFFIX, CURRENT))
        }
    }
}

#[cfg(not(feature = "zorg"))]
fn newest() -> std::result::Result<Option<zorg::AppRelease>, String> {
    Err("updates are not in this build".into())
}

/// Download, check and install the newer release found by `update.check` (in the background).
fn install(s: &mut Session, _: &Value) -> Result<Value> {
    let cmd = "update.install";
    let release = {
        let mut st = lock(&s.zorg);
        let u = &mut st.update;
        if matches!(u.phase.as_str(), "downloading" | "verifying" | "installing") {
            return Err(bad(cmd, "an update is already being installed"));
        }
        let r = u.latest.clone().ok_or_else(|| bad(cmd, "no newer version was found: check for updates first"))?;
        u.phase = "downloading".into();
        u.progress = 0.0;
        u.error = None;
        r
    };
    let job = new_job(s, format!("Updating to Zorg Drama Studio {}", release.version));
    let (prog, res, shared) = (job.progress.clone(), job.result.clone(), s.zorg.clone());
    let id = spawn(s, job, false, "update-install", move || {
        let t0 = web_time::Instant::now();
        let out = macos::install(&shared, &release, &prog);
        {
            let mut st = lock(&shared);
            let u = &mut st.update;
            match &out {
                Ok(app) => {
                    u.phase = "ready".into();
                    u.installed = Some(app.clone());
                }
                Err(e) => {
                    u.phase = "failed".into();
                    u.error = Some(e.clone());
                }
            }
        }
        finish(&prog, &res, out.map(|_| format!("Zorg Drama Studio {} is installed", release.version)), t0);
    })?;
    Ok(json!({"job": id}))
}

/// Stop offering a version.
fn skip(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "update.skip";
    let version =
        str_p(p, "version").filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.')).ok_or_else(|| bad(cmd, "need the `version`"))?;
    let file = skip_file().ok_or_else(|| bad(cmd, "no folder to remember it in"))?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| bad(cmd, e.to_string()))?;
    }
    std::fs::write(&file, version).map_err(|e| bad(cmd, e.to_string()))?;
    let mut st = lock(&s.zorg);
    st.update.skipped = st.update.latest.as_ref().is_some_and(|r| r.version == version);
    Ok(json!({"skipped": version}))
}

fn state(s: &mut Session, _: &Value) -> Result<Value> {
    let mut st = lock(&s.zorg);
    st.update.current = CURRENT.to_string();
    Ok(serde_json::to_value(&st.update).unwrap_or(Value::Null))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec("update.check", "Check for Updates", r#"{"wait":bool?}"#, check, false),
        spec("update.install", "Install the Update", r#"{"wait":bool?}"#, install, false),
        spec("update.skip", "Skip This Version", r#"{"version":str}"#, skip, false),
        spec("update.state", "Update State", "{}", state, false),
    ]
}

#[cfg(any(all(feature = "zorg", target_os = "macos"), test))]
/// Whether `codesign -dv` output names `team` as the signing team.
fn signed_by_team(codesign_dv: &str, team: &str) -> bool {
    codesign_dv.lines().any(|l| l.trim() == format!("TeamIdentifier={team}"))
}

#[cfg(any(all(feature = "zorg", target_os = "macos"), test))]
/// The SHA-256 at the start of a `shasum -a 256` (or `<file>.sha256`) line.
fn first_sha256(text: &str) -> Option<String> {
    let h = text.split_whitespace().next()?;
    (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_ascii_lowercase())
}

#[cfg(any(all(feature = "zorg", target_os = "macos"), test))]
/// The `.app` bundle the running executable is in (`…/X.app/Contents/MacOS/x`).
fn bundle_of(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let app = exe.parent()?.parent()?.parent()?;
    (app.extension().is_some_and(|e| e == "app") && exe.parent()?.ends_with("Contents/MacOS")).then(|| app.to_path_buf())
}

#[cfg(all(feature = "zorg", target_os = "macos"))]
mod macos {
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::Ordering;

    use filmcraft_zorg::{self as zorg};

    use super::{APP_BUNDLE, BUNDLE_ID, TEAM_ID, bundle_of, first_sha256, signed_by_team};
    use crate::zorg_studio::{Shared, lock};

    fn phase(shared: &Shared, phase: &str) {
        let mut st = lock(shared);
        st.update.phase = phase.into();
    }

    /// Run a system tool; its output (stdout then stderr), or why it failed.
    fn run(tool: &str, args: &[&std::ffi::OsStr]) -> std::result::Result<String, String> {
        let out = Command::new(tool).args(args).output().map_err(|e| format!("{tool}: {e}"))?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if out.status.success() { Ok(text) } else { Err(format!("{} failed: {}", tool.rsplit('/').next().unwrap_or(tool), text.trim())) }
    }

    fn plist(app: &Path, key: &str) -> String {
        let info = app.join("Contents/Info.plist");
        run("/usr/libexec/PlistBuddy", &["-c".as_ref(), format!("Print :{key}").as_ref(), info.as_os_str()]).map(|s| s.trim().to_string()).unwrap_or_default()
    }

    /// Download the release's DMG, check it and the app inside, and put that app in place of the
    /// running one. The running app keeps working; the next start is the new version.
    pub(super) fn install(shared: &Shared, r: &zorg::AppRelease, prog: &filmcraft_export::Progress) -> std::result::Result<String, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let bundle = bundle_of(&exe).ok_or("this copy of Zorg Drama Studio is not an installed app, so it cannot update itself")?;
        if bundle.starts_with("/Volumes") {
            return Err("Zorg Drama Studio is running from its disk image: drag it into Applications, open it from there, then update".into());
        }
        let parent = bundle.parent().ok_or("no folder around the app")?.to_path_buf();
        let probe = parent.join(".zorg-drama-studio-update-check");
        std::fs::write(&probe, b"").map_err(|_| format!("Zorg Drama Studio cannot replace itself in {} (no permission)", parent.display()))?;
        let _ = std::fs::remove_file(&probe);

        let dir = crate::autosave::default_data_dir().ok_or("no folder for the download")?.join("updates");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let dmg = dir.join(&r.file);
        let client = zorg::client::Client::new(zorg::Account::default());
        let total = r.size.max(1) as f32;
        client
            .download(&r.url, &dmg, &mut |done, size| {
                let mut st = lock(shared);
                st.update.progress = (done as f32 / size.map_or(total, |s| s.max(1) as f32)).min(1.0);
                !prog.cancel.load(Ordering::Relaxed)
            })
            .map_err(|e| format!("the download failed: {e}"))?;

        phase(shared, "verifying");
        let expected = match (&r.sha256, &r.sha256_url) {
            (Some(h), _) => h.clone(),
            (None, Some(url)) => {
                let sums = dir.join(format!("{}.sha256", r.file));
                client.download(url, &sums, &mut |_, _| true).map_err(|e| format!("the checksum could not be downloaded: {e}"))?;
                first_sha256(&std::fs::read_to_string(&sums).unwrap_or_default()).ok_or("the published checksum is unreadable")?
            }
            (None, None) => return Err("the release has no checksum, so the download cannot be checked".into()),
        };
        let actual = first_sha256(&run("/usr/bin/shasum", &["-a".as_ref(), "256".as_ref(), dmg.as_os_str()])?).ok_or("could not checksum the download")?;
        if actual != expected {
            let _ = std::fs::remove_file(&dmg);
            return Err("the download is damaged (its checksum does not match): try again".into());
        }

        // the app inside, copied next to the running one (same volume: the swap is a rename)
        let mount = dir.join(format!("mount-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&mount);
        run(
            "/usr/bin/hdiutil",
            &[
                "attach".as_ref(),
                "-nobrowse".as_ref(),
                "-readonly".as_ref(),
                "-noautoopen".as_ref(),
                "-mountpoint".as_ref(),
                mount.as_os_str(),
                dmg.as_os_str(),
            ],
        )?;
        let staged = parent.join(format!(".{APP_BUNDLE}.update"));
        let _ = std::fs::remove_dir_all(&staged);
        // no extended attributes: copied off the DMG's HFS volume, the files carry Finder metadata
        // that `codesign --strict` refuses as "detritus" (the signature is in the files themselves)
        let copied =
            run("/usr/bin/ditto", &["--norsrc".as_ref(), "--noextattr".as_ref(), "--noacl".as_ref(), mount.join(APP_BUNDLE).as_os_str(), staged.as_os_str()]);
        let _ = run("/usr/bin/hdiutil", &["detach".as_ref(), mount.as_os_str(), "-force".as_ref()]);
        let _ = std::fs::remove_dir(&mount);
        copied?;

        let checked = verify(&staged, &r.version);
        if let Err(e) = checked {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(e);
        }

        phase(shared, "installing");
        let old = parent.join(format!(".{APP_BUNDLE}.old"));
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(&bundle, &old).map_err(|e| format!("could not move the old version aside: {e}"))?;
        if let Err(e) = std::fs::rename(&staged, &bundle) {
            let _ = std::fs::rename(&old, &bundle);
            return Err(format!("could not put the new version in place: {e}"));
        }
        let _ = std::fs::remove_dir_all(&old);
        let _ = std::fs::remove_file(&dmg);
        Ok(bundle.to_string_lossy().into_owned())
    }

    /// The new app must be ours, untouched, notarized, and the version the release says.
    fn verify(app: &Path, version: &str) -> std::result::Result<(), String> {
        run("/usr/bin/codesign", &["--verify".as_ref(), "--deep".as_ref(), "--strict".as_ref(), app.as_os_str()])
            .map_err(|_| "the new version's signature is not valid".to_string())?;
        let who = run("/usr/bin/codesign", &["-dv".as_ref(), "--verbose=2".as_ref(), app.as_os_str()])?;
        if !signed_by_team(&who, TEAM_ID) {
            return Err("the new version is not signed by Zorg Drama Studio's developer".into());
        }
        run("/usr/sbin/spctl", &["--assess".as_ref(), "--type".as_ref(), "execute".as_ref(), app.as_os_str()])
            .map_err(|_| "macOS does not accept the new version (not notarized)".to_string())?;
        if plist(app, "CFBundleIdentifier") != BUNDLE_ID {
            return Err("the download is not Zorg Drama Studio".into());
        }
        if plist(app, "CFBundleShortVersionString") != version {
            return Err(format!("the download is not version {version}"));
        }
        Ok(())
    }
}

#[cfg(not(all(feature = "zorg", target_os = "macos")))]
mod macos {
    use filmcraft_zorg as zorg;

    use crate::zorg_studio::Shared;

    pub(super) fn install(_: &Shared, _: &zorg::AppRelease, _: &filmcraft_export::Progress) -> std::result::Result<String, String> {
        Err("this build cannot update itself: download the new version from its release page".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_team_and_a_real_checksum_pass() {
        let dv = "Executable=/x\nAuthority=Developer ID Application: QUANTIMEDX (78CZHRZA9L)\nTeamIdentifier=78CZHRZA9L\n";
        assert!(signed_by_team(dv, TEAM_ID));
        assert!(!signed_by_team("TeamIdentifier=DJ6XS33FX8\n", TEAM_ID), "another developer's app is refused");
        assert!(!signed_by_team("TeamIdentifier=78CZHRZA9L-evil\n", TEAM_ID));
        let h = "1f5f476b139bb5d58bfe028d6b05703c727ded1d096be39e3d974047f77a7de4";
        assert_eq!(first_sha256(&format!("{h}  zorg.dmg\n")).as_deref(), Some(h));
        assert!(first_sha256("not-a-sum  zorg.dmg").is_none());
    }

    #[test]
    fn the_app_to_replace_is_the_bundle_around_the_running_executable() {
        let exe = std::path::Path::new("/Applications/Zorg Drama Studio.app/Contents/MacOS/ZorgDramaStudio");
        assert_eq!(bundle_of(exe).as_deref(), Some(std::path::Path::new("/Applications/Zorg Drama Studio.app")));
        assert!(bundle_of(std::path::Path::new("/Users/me/target/release/filmcraft")).is_none(), "a bare build is not updated");
    }
}
