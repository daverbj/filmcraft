//! The signed-in Zorg account: email and session tokens, and the API they were issued by, saved as
//! JSON in a file only the user can read. The tokens never appear in `Debug` output or in
//! [`Account::public`].

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Account {
    /// The API that issued the tokens ([`crate::BASE_URL`] of the build that signed in). A session
    /// from another server (a development build's, read by a release build) is not used.
    pub base_url: String,
    pub email: String,
    pub token: String,
    pub refresh_token: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account").field("base_url", &self.base_url).field("email", &self.email).field("signed_in", &self.signed_in()).finish()
    }
}

impl Account {
    pub fn signed_in(&self) -> bool {
        !self.token.is_empty()
    }

    /// What may be shown or sent to automation clients: no tokens.
    pub fn public(&self) -> Value {
        json!({"signedIn": self.signed_in(), "email": self.email, "environment": crate::Environment::current().label(), "baseUrl": crate::BASE_URL})
    }

    /// Read `path`; a missing or unreadable file is a signed-out account, and so is a session
    /// another server issued (the email is kept for the next sign-in).
    pub fn load(path: &Path) -> Account {
        let mut a: Account = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        if a.base_url.trim_end_matches('/') != crate::BASE_URL {
            a.sign_out();
            a.base_url = crate::BASE_URL.to_string();
        }
        a
    }

    /// Write `path` atomically, readable by the owner only (Unix).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        let body = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        write_private(&tmp, &body)?;
        std::fs::rename(&tmp, path)
    }

    /// Forget the session, keeping the address and email for the next sign-in.
    pub fn sign_out(&mut self) {
        self.token.clear();
        self.refresh_token.clear();
    }
}

#[cfg(unix)]
fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    f.write_all(body)?;
    f.sync_all()
}

#[cfg(not(unix))]
fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_stay_out_of_debug_and_public_views() {
        let a = Account { email: "a@b.c".into(), token: "secret-token".into(), refresh_token: "secret-refresh".into(), ..Default::default() };
        assert!(!format!("{a:?}").contains("secret"));
        assert!(!a.public().to_string().contains("secret"));
        assert_eq!(a.public()["signedIn"], true);
    }

    #[test]
    fn an_account_round_trips_and_signing_out_keeps_the_email() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("zorg").join("account.json");
        let mut a = Account { base_url: crate::BASE_URL.into(), email: "a@b.c".into(), token: "t".into(), refresh_token: "r".into() };
        a.save(&p).unwrap();
        assert_eq!(Account::load(&p), a);
        a.sign_out();
        assert!(!a.signed_in() && a.email == "a@b.c");
        assert!(!Account::load(&dir.path().join("missing.json")).signed_in());
    }

    #[test]
    fn a_session_from_another_server_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("account.json");
        let other = if crate::BASE_URL == crate::LOCAL_BASE_URL { crate::PRODUCTION_BASE_URL } else { crate::LOCAL_BASE_URL };
        Account { base_url: other.into(), email: "a@b.c".into(), token: "t".into(), refresh_token: "r".into() }.save(&p).unwrap();
        let a = Account::load(&p);
        assert!(!a.signed_in() && a.email == "a@b.c");
    }

    #[cfg(unix)]
    #[test]
    fn the_account_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("account.json");
        Account { token: "t".into(), ..Default::default() }.save(&p).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o077, 0);
    }
}
