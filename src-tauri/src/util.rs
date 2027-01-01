use std::path::Path;

use serde::Serialize;

/// Writes to a sibling temp file and renames it over the target, so a crash
/// mid-write never leaves a truncated settings or destinations file.
pub fn write_json_atomically(path: &Path, value: &impl Serialize) {
    let data = match serde_json::to_vec_pretty(value) {
        Ok(data) => data,
        Err(error) => return log::error!("Could not encode {}: {error}", path.display()),
    };
    let temp = path.with_extension("json.tmp");
    if let Err(error) = std::fs::write(&temp, data) {
        return log::error!("Could not write {}: {error}", temp.display());
    }
    // Antivirus scanners and sync clients (OneDrive) briefly open a file
    // they see change, and renaming over a file that's open fails with
    // "access denied" on Windows, so give them a moment.
    const ATTEMPTS: u64 = 8;
    for attempt in 1..=ATTEMPTS {
        match std::fs::rename(&temp, path) {
            Ok(()) => return,
            Err(error) if attempt == ATTEMPTS => log::error!("Could not save {}: {error}", path.display()),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(25 * attempt)),
        }
    }
}

/// SHA-256 of a file, and MD5 when `md5` (for `{md5}` in a path template;
/// empty otherwise): MD5 takes three times as long, and a link that's
/// copied right away waits for this. Read a piece at a time, so a big file
/// is never in memory whole.
pub fn content_hashes(path: &Path, md5: bool) -> std::io::Result<crate::output::ContentHashes> {
    content_hashes_until(path, md5, &std::sync::atomic::AtomicBool::new(false))
}

/// `content_hashes`, given up with an error once `stop` is set.
pub fn content_hashes_until(path: &Path, md5: bool, stop: &std::sync::atomic::AtomicBool) -> std::io::Result<crate::output::ContentHashes> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut sha256 = <sha2::Sha256 as sha2::Digest>::new();
    let mut other = md5.then(<md5::Md5 as md5::Digest>::new);
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        sha2::Digest::update(&mut sha256, &buffer[..read]);
        if let Some(md5) = &mut other {
            md5::Digest::update(md5, &buffer[..read]);
        }
    }
    Ok(crate::output::ContentHashes {
        md5: other.map(|md5| hex(&md5::Digest::finalize(md5))).unwrap_or_default(),
        sha256: hex(&sha2::Digest::finalize(sha256)),
    })
}

/// SHA-256 of a file alone (a watched folder telling a change from a
/// touch).
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    content_hashes(path, false).map(|hashes| hashes.sha256)
}

/// Runs `work` for each item, up to `limit` at a time: for requests that
/// don't depend on each other, where one after another would wait a round
/// trip for each. What each one gave, in the items' order.
pub async fn run_ordered<T, R, F>(limit: usize, items: impl IntoIterator<Item = T>, work: impl Fn(T) -> F) -> Vec<R>
where
    R: Send + 'static,
    F: std::future::Future<Output = R> + Send + 'static,
{
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(limit));
    let mut tasks = tokio::task::JoinSet::new();
    for (position, item) in items.into_iter().enumerate() {
        let (limit, job) = (limit.clone(), work(item));
        tasks.spawn(async move {
            let _permit = limit.acquire_owned().await;
            (position, job.await)
        });
    }
    let mut results = tasks.join_all().await;
    results.sort_by_key(|(position, _)| *position);
    results.into_iter().map(|(_, result)| result).collect()
}

/// Runs something a few times a second at most: the first time right away,
/// and when more follow within `EVERY`, once more after that, so the last
/// change is never missed.
#[derive(Clone, Default)]
pub struct Throttle(std::sync::Arc<std::sync::Mutex<ThrottleState>>);

#[derive(Default)]
struct ThrottleState {
    last: Option<std::time::Instant>,
    waiting: bool,
}

impl Throttle {
    const EVERY: std::time::Duration = std::time::Duration::from_millis(250);

    pub fn run(&self, action: impl FnOnce() + Send + 'static) {
        let delay = {
            let mut state = self.0.lock().unwrap();
            if state.waiting {
                return;
            }
            match state.last.map(|last| last.elapsed()) {
                Some(since) if since < Self::EVERY => {
                    state.waiting = true;
                    Self::EVERY - since
                }
                _ => {
                    state.last = Some(std::time::Instant::now());
                    drop(state);
                    return action();
                }
            }
        };
        let state = self.0.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            *state.lock().unwrap() = ThrottleState { last: Some(std::time::Instant::now()), waiting: false };
            action();
        });
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// ISO 8601 in UTC with whole seconds, the format the Mac app's local API
/// uses (`JSONEncoder.DateEncodingStrategy.iso8601`).
/// Unix milliseconds from an ISO 8601 date, as `iso8601` writes them.
pub fn parse_iso8601(date: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(date).ok().map(|date| date.timestamp_millis())
}

pub fn iso8601(millis: i64) -> String {
    chrono::DateTime::from_timestamp_millis(millis)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Uppercase UUIDs, like `UUID().uuidString` on the Mac.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

/// Splits a file name the way `NSString.pathExtension` does: "a.tar.gz" is
/// ("a.tar", "gz"), and a leading-dot name like ".env" has no extension.
pub fn split_extension(filename: &str) -> (&str, &str) {
    match filename.rfind('.') {
        Some(index) if index > 0 && index + 1 < filename.len() => (&filename[..index], &filename[index + 1..]),
        _ => (filename, ""),
    }
}

/// The last path component, accepting both separators since keys use "/"
/// and Windows paths use "\".
pub fn last_component(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_extensions_like_foundation() {
        assert_eq!(split_extension("photo.png"), ("photo", "png"));
        assert_eq!(split_extension("archive.tar.gz"), ("archive.tar", "gz"));
        assert_eq!(split_extension(".env"), (".env", ""));
        assert_eq!(split_extension("README"), ("README", ""));
        assert_eq!(split_extension("trailing."), ("trailing.", ""));
    }

    #[test]
    fn tells_the_first_and_the_last_of_many() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let throttle = Throttle::default();
        let (told, last) = (std::sync::Arc::new(AtomicUsize::new(0)), std::sync::Arc::new(AtomicUsize::new(0)));
        for change in 1..=20 {
            // What a window reads when it's told is the newest change, not
            // the one that told it.
            last.store(change, Ordering::SeqCst);
            let (told, last) = (told.clone(), last.clone());
            throttle.run(move || {
                assert!([1, 20].contains(&last.load(Ordering::SeqCst)));
                told.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert_eq!(told.load(Ordering::SeqCst), 1);
        std::thread::sleep(Throttle::EVERY * 3);
        assert_eq!(told.load(Ordering::SeqCst), 2);
        // Quiet for a while: right away again.
        let again = told.clone();
        throttle.run(move || {
            again.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(told.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn runs_a_few_at_a_time_in_order() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (running, most) = (std::sync::Arc::new(AtomicUsize::new(0)), std::sync::Arc::new(AtomicUsize::new(0)));
        let results = run_ordered(3, 0..10u64, |number| {
            let (running, most) = (running.clone(), most.clone());
            async move {
                most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(20 - number)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                number * 2
            }
        })
        .await;
        assert_eq!(results, (0..10).map(|number| number * 2).collect::<Vec<_>>());
        assert_eq!(most.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn hashes_contents() {
        let path = std::env::temp_dir().join(format!("aktar-hash-{}", new_id()));
        std::fs::write(&path, b"hello").unwrap();
        let hashes = content_hashes(&path, true).unwrap();
        assert_eq!(hashes.md5, "5d41402abc4b2a76b9719d911017c592");
        assert_eq!(hashes.sha256, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
        let without = content_hashes(&path, false).unwrap();
        assert_eq!((without.md5.as_str(), &without.sha256), ("", &hashes.sha256));
        assert_eq!(sha256_file(&path).unwrap(), hashes.sha256);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn formats_dates_without_fractions() {
        assert_eq!(iso8601(1_790_000_000_123), "2026-09-21T14:13:20Z");
    }
}
