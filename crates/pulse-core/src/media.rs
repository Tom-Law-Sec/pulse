//! Exercise media pack (D24): free-exercise-db start/end photos, downloaded only when the user
//! asks for it in Settings. Never fetched silently.
//!
//! - One host and path prefix: `raw.githubusercontent.com/yuhonas/free-exercise-db/main/exercises/`.
//!   Paths come from the bundled snapshot and must match a strict character whitelist.
//! - No redirects, 30 s timeout, 2 MB cap per file, JPEG magic checked, written via a temp file
//!   so a cancelled download never leaves a half image.

use crate::{Db, Error};
use std::path::Path;
use std::time::Duration;

pub const MEDIA_BASE: &str =
    "https://raw.githubusercontent.com/yuhonas/free-exercise-db/main/exercises/";
const MAX_IMAGE: usize = 2 * 1024 * 1024;
/// Measured average of the 1,746 images (about 100 MB in total, D24).
pub const AVG_IMAGE_BYTES: u64 = 58_000;

/// `Name_With-Dashes/0.jpg`: letters, digits, `_ - .`, exactly one folder, no `..`.
pub fn safe_path(p: &str) -> bool {
    let parts: Vec<&str> = p.split('/').collect();
    parts.len() == 2
        && parts.iter().all(|s| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        })
        && p.ends_with(".jpg")
}

impl Db {
    /// Every image path in the library that can be downloaded.
    pub fn media_paths(&self) -> Result<Vec<String>, Error> {
        let mut st = self
            .conn
            .prepare("SELECT media_json FROM exercises WHERE deleted_at IS NULL AND source LIKE 'free-exercise-db%'")?;
        let mut out: Vec<String> = Vec::new();
        for j in st.query_map([], |r| r.get::<_, String>(0))? {
            let v: Vec<String> = serde_json::from_str(&j?).unwrap_or_default();
            out.extend(v.into_iter().filter(|p| safe_path(p)));
        }
        out.sort();
        out.dedup();
        Ok(out)
    }
}

pub struct MediaClient {
    http: reqwest::Client,
}

impl MediaClient {
    pub fn new() -> Result<Self, Error> {
        let http = reqwest::Client::builder()
            .user_agent(format!(
                "Pulse/{} (personal test build)",
                env!("CARGO_PKG_VERSION")
            ))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Invalid("Couldn't start the download.".into()))?;
        Ok(Self { http })
    }

    /// Downloads one image into `dir/<path>`. Returns the bytes written.
    pub async fn fetch(&self, path: &str, dir: &Path) -> Result<usize, Error> {
        let net = || Error::Invalid("Download failed. Check the connection and try again.".into());
        if !safe_path(path) {
            return Err(Error::Invalid("Bad media path.".into()));
        }
        let mut resp = self
            .http
            .get(format!("{MEDIA_BASE}{path}"))
            .send()
            .await
            .map_err(|_| net())?;
        if resp.status().as_u16() != 200 {
            return Err(net());
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| net())? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_IMAGE {
                return Err(net());
            }
        }
        if !body.starts_with(&[0xFF, 0xD8]) {
            return Err(net());
        }
        let dest = dir.join(path);
        let parent = dest.parent().ok_or_else(net)?;
        std::fs::create_dir_all(parent).map_err(|_| net())?;
        let tmp = dest.with_extension("part");
        std::fs::write(&tmp, &body).map_err(|_| net())?;
        std::fs::rename(&tmp, &dest).map_err(|_| net())?;
        Ok(body.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_snapshot_shaped_paths() {
        assert!(safe_path("3_4_Sit-Up/0.jpg"));
        for bad in [
            "../x/0.jpg",
            "a/../0.jpg",
            "/a/0.jpg",
            "a/0.png",
            "a/b/0.jpg",
            "a/0.jpg?x",
            "a%2F/0.jpg",
            "a/.jpg",
            "a\\b/0.jpg",
            "https:/0.jpg",
        ] {
            assert!(!safe_path(bad), "{bad}");
        }
    }

    #[test]
    fn library_paths_are_all_safe() {
        let db = Db::open_in_memory().unwrap();
        let p = db.media_paths().unwrap();
        assert_eq!(p.len(), 1746);
        assert!(p.iter().all(|x| safe_path(x)));
    }
}
