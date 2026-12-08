//! The local API's access log (the Mac repo's docs/api-tokens.md, "Access
//! log"): one JSON line per request that reached the router after the token
//! check, and per refused request (401, 403), in `access-log.jsonl` in the
//! app data folder, newest last. At most 2000 lines and 30 days, trimmed on
//! start and every 200 writes. Paths are written without their query
//! string, and tokens never appear in it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "access-log.jsonl";
const MAX_LINES: usize = 2000;
const MAX_AGE_MILLIS: i64 = 30 * 24 * 60 * 60 * 1000;
const TRIM_EVERY: u32 = 200;
/// What Settings shows.
pub const SHOWN: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub at: String,
    pub token_id: Option<String>,
    pub client: Option<String>,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub bytes: u64,
}

impl Entry {
    /// `path` loses anything from a `?` on, should a caller pass a whole
    /// target: queries can hold file names and search terms.
    pub fn new(at: i64, client: Option<&super::tokens::Client>, method: &str, path: &str, status: u16, bytes: u64) -> Self {
        let path = path.split('?').next().unwrap_or_default().to_string();
        Self {
            at: crate::util::iso8601(at),
            token_id: client.map(|client| client.id.clone()),
            client: client.map(|client| client.name.clone()),
            method: method.to_string(),
            path,
            status,
            bytes,
        }
    }
}

pub struct AccessLog {
    path: PathBuf,
    writes: Mutex<u32>,
}

impl AccessLog {
    pub fn new(directory: &Path) -> Self {
        Self { path: directory.join(FILE_NAME), writes: Mutex::new(0) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, entry: &Entry) {
        let mut writes = self.writes.lock().unwrap();
        let Ok(mut line) = serde_json::to_vec(entry) else { return };
        line.push(b'\n');
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut file| file.write_all(&line));
        if let Err(error) = written {
            log::debug!("Could not write the access log: {error}");
            return;
        }
        *writes += 1;
        if (*writes).is_multiple_of(TRIM_EVERY) {
            trim_file(&self.path, crate::util::now_millis());
        }
    }

    pub fn trim(&self) {
        let _writes = self.writes.lock().unwrap();
        trim_file(&self.path, crate::util::now_millis());
    }

    /// The newest `limit` entries, newest first.
    pub fn latest(&self, limit: usize) -> Vec<Entry> {
        let _writes = self.writes.lock().unwrap();
        let Ok(text) = std::fs::read_to_string(&self.path) else { return Vec::new() };
        text.lines().rev().filter_map(|line| serde_json::from_str(line).ok()).take(limit).collect()
    }

    pub fn clear(&self) {
        let _writes = self.writes.lock().unwrap();
        let _ = std::fs::remove_file(&self.path);
    }
}

fn trim_file(path: &Path, now: i64) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let kept = trimmed(&text, now);
    if kept.len() == text.len() {
        return;
    }
    let temporary = path.with_extension("jsonl.tmp");
    if std::fs::write(&temporary, kept).is_ok() {
        let _ = std::fs::rename(&temporary, path);
    }
}

/// The lines to keep: from the last 30 days, the newest 2000 at most.
/// Lines that don't read as an entry go too.
fn trimmed(text: &str, now: i64) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| {
            serde_json::from_str::<Entry>(line)
                .ok()
                .and_then(|entry| crate::util::parse_iso8601(&entry.at))
                .is_some_and(|at| now - at <= MAX_AGE_MILLIS)
        })
        .collect();
    let start = lines.len().saturating_sub(MAX_LINES);
    let mut kept = lines[start..].join("\n");
    if !kept.is_empty() {
        kept.push('\n');
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_api::tokens::{Access, Client};

    const DAY: i64 = 24 * 60 * 60 * 1000;

    fn directory() -> PathBuf {
        let directory = std::env::temp_dir().join(format!("aktar-access-log-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn never_writes_the_query_string() {
        let entry = Entry::new(0, None, "GET", "/v1/uploads?query=secret%20plans.pdf", 200, 0);
        assert_eq!(entry.path, "/v1/uploads");
        let json = serde_json::to_string(&entry).unwrap();
        assert!(!json.contains("secret"));
        assert_eq!(
            serde_json::to_value(&entry).unwrap(),
            serde_json::json!({ "at": "1970-01-01T00:00:00Z", "tokenId": null, "client": null, "method": "GET", "path": "/v1/uploads", "status": 200, "bytes": 0 })
        );
    }

    #[test]
    fn writes_and_reads_newest_first() {
        let directory = directory();
        let log = AccessLog::new(&directory);
        let client = Client { id: "0123456789abcdef".into(), name: "CLI".into(), access: Access::Read, is_default: false };
        let now = crate::util::now_millis();
        log.append(&Entry::new(now, Some(&client), "GET", "/v1/uploads", 200, 0));
        log.append(&Entry::new(now, Some(&client), "POST", "/v1/uploads", 403, 0));
        let latest = log.latest(SHOWN);
        assert_eq!(latest.len(), 2);
        assert_eq!(latest[0].status, 403);
        assert_eq!(latest[0].client.as_deref(), Some("CLI"));
        assert_eq!(latest[1].token_id.as_deref(), Some("0123456789abcdef"));
        log.clear();
        assert!(log.latest(SHOWN).is_empty());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn trims_by_count_and_age() {
        let now = 100 * DAY;
        let line = |at: i64, path: &str| format!("{}\n", serde_json::to_string(&Entry::new(at, None, "GET", path, 200, 0)).unwrap());
        // 31 days old goes, 29 stays.
        let text = format!("{}{}not json\n", line(now - 31 * DAY, "/old"), line(now - 29 * DAY, "/recent"));
        let kept = trimmed(&text, now);
        assert!(!kept.contains("/old") && kept.contains("/recent") && !kept.contains("not json"));
        // Only the newest 2000 lines.
        let text: String = (0..2100).map(|index| line(now, &format!("/n{index}"))).collect();
        let kept = trimmed(&text, now);
        assert_eq!(kept.lines().count(), 2000);
        assert!(kept.lines().next().unwrap().contains("\"/n100\""));
        assert!(kept.lines().last().unwrap().contains("\"/n2099\""));
        // On disk too.
        let directory = directory();
        let log = AccessLog::new(&directory);
        std::fs::write(log.path(), format!("{}{}", line(1, "/ancient"), line(crate::util::now_millis(), "/today"))).unwrap();
        log.trim();
        let latest = log.latest(SHOWN);
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].path, "/today");
        let _ = std::fs::remove_dir_all(directory);
    }
}
