//! Upload while recording (the Mac repo's docs/screen-recording.md, part
//! 2): a multipart upload is opened when the recording starts, and 8 MiB
//! parts of the file go up as the recorder writes them. At Stop it becomes
//! the upload job's own multipart session (`UploadInput::live_session`):
//! the pipeline lists what the provider has, sends the rest, completes it,
//! and the link is copied as an instant link.
//!
//! Only bytes that are final are sent: each recorder says how many it has
//! written that will never change again (`recording::Progress`). A part
//! the writer changed afterwards (Windows fills in the movie header at
//! Stop) is sent again before the job takes over.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::captures::AfterCapture;
use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::multipart::{self, Session, SourceFile};
use crate::storage::{Backend, UploadedPart};

/// Every part but the last is exactly this big (S3's minimum is 5 MiB), so
/// the parts sent while recording are the ones the pipeline expects.
pub const PART_SIZE: u64 = 8 * 1024 * 1024;
/// After a part failed for want of a network, the next try waits this long.
const RETRY_DELAY: Duration = Duration::from_secs(10);
/// How often the file is looked at for a new whole part.
const POLL: Duration = Duration::from_millis(500);

/// What a recording's upload goes to, decided when it starts.
#[derive(Debug, Clone)]
pub struct Plan {
    pub destination: DestinationConfig,
    pub object_key: String,
    /// What the pipeline compares to recognize the session as its own.
    pub key_basis: String,
    pub content_type: String,
}

/// The settings part 2 needs ("When"): upload while recording on, the
/// link copied right away, After a capture is Upload right away.
pub fn wanted(upload_while_recording: bool, copy_link_right_away: bool, after_capture: AfterCapture) -> bool {
    upload_while_recording && copy_link_right_away && after_capture == AfterCapture::Upload
}

/// Whether nothing has to change or read the whole file before it goes up
/// here: S3 multipart, links made from the key, no encryption, no Before
/// Upload script, no hash in the key, no conversion that would re-encode
/// (a recording is already H.264 and AAC in an MP4, unless it's a WebM).
pub fn is_eligible(destination: &DestinationConfig, extension: &str) -> bool {
    let capabilities = destination.capabilities();
    let template = &destination.object_path_template;
    capabilities.multipart
        && capabilities.keys
        && capabilities.key_links
        && destination.encryption.is_none()
        && destination.before_upload_script.as_deref().is_none_or(|script| script.trim().is_empty())
        && !template.contains("{md5}")
        && !template.contains("{sha256}")
        && (extension == "mp4" || destination.video_processing.is_none())
}

/// Whether the job may continue `session`, a recording's: it was opened
/// for this destination and bucket, nothing changes the file first, and a
/// link copied already points at its key.
pub fn continues(session: &Session, destination: &DestinationConfig, early_key: Option<&str>) -> bool {
    session.destination_id == destination.id
        && session.bucket == destination.bucket
        && session.part_size == PART_SIZE
        && session.file_size > 0
        && destination.encryption.is_none()
        && destination.before_upload_script.as_deref().is_none_or(|script| script.trim().is_empty())
        && early_key.is_none_or(|key| key == session.object_key)
}

/// The plan for a recording named `filename`, or none when it can't go up
/// while recording.
pub fn plan(core: &SharedCore, filename: &str, extension: &str) -> Option<Plan> {
    let settings = core.settings.get();
    if !wanted(settings.recording.upload_while_recording, settings.copy_link_right_away, settings.after_capture) {
        return None;
    }
    let probe = crate::uploads::UploadInput { original_filename: filename.to_string(), ..crate::uploads::UploadInput::from_path(PathBuf::from(filename)) };
    let destination = crate::uploads::routed_destination(core, &probe)?;
    if !is_eligible(&destination, extension) {
        return None;
    }
    let (object_key, key_basis, _) = crate::uploads::planned_key(core, &destination, &probe);
    let content_type = if extension == "webm" { "video/webm" } else { "video/mp4" }.to_string();
    Some(Plan { destination, object_key, key_basis, content_type })
}

/// The parts already sent that hold bytes before `rewritten_below`.
pub fn parts_to_resend(parts: &[UploadedPart], rewritten_below: u64) -> Vec<i32> {
    let mut numbers: Vec<i32> =
        parts.iter().filter(|part| (part.number as u64 - 1) * PART_SIZE < rewritten_below).map(|part| part.number).collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers
}

/// The bytes to send next: whole parts of what's final, numbered from 1.
/// Returns (part number, offset) or none when a whole part isn't there yet.
pub fn next_part(sent: u64, final_bytes: u64) -> Option<(i32, u64)> {
    (final_bytes >= sent + PART_SIZE).then(|| ((sent / PART_SIZE) as i32 + 1, sent))
}

struct State {
    session: Option<Session>,
    /// Bytes covered by parts already sent.
    sent: u64,
}

/// One recording's upload while it runs.
pub struct LiveUpload {
    core: SharedCore,
    plan: Plan,
    path: PathBuf,
    progress: Arc<super::Progress>,
    state: Mutex<State>,
    stopped: AtomicBool,
    /// The provider refused (not a network problem): the file goes up
    /// after Stop the normal way.
    gave_up: AtomicBool,
    task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

impl LiveUpload {
    /// Opens the multipart upload and starts sending parts as they're
    /// written, in the background.
    pub fn start(core: &SharedCore, plan: Plan, path: PathBuf, progress: Arc<super::Progress>) -> Arc<Self> {
        let live = Arc::new(Self {
            core: core.clone(),
            plan,
            path,
            progress,
            state: Mutex::new(State { session: None, sent: 0 }),
            stopped: AtomicBool::new(false),
            gave_up: AtomicBool::new(false),
            task: Mutex::new(None),
        });
        let running = live.clone();
        *live.task.lock().unwrap() = Some(tauri::async_runtime::spawn(async move { running.run().await }));
        live
    }

    fn backend(&self) -> Option<Backend> {
        let credentials = crate::credentials::load(&self.plan.destination.id).ok()?;
        crate::storage::backend(&self.plan.destination, &credentials).ok()
    }

    async fn run(self: Arc<Self>) {
        let Some(backend) = self.backend() else {
            self.gave_up.store(true, Ordering::SeqCst);
            return;
        };
        let Some(provider) = backend.s3_if(self.plan.destination.capabilities().multipart) else {
            self.gave_up.store(true, Ordering::SeqCst);
            return;
        };
        // Opened while the recording already runs; what's written before
        // it's open is sent once it is. Offline, it's tried again.
        let upload_id = loop {
            match provider.create_multipart(&self.plan.object_key, &self.plan.content_type).await {
                Ok(upload_id) => break upload_id,
                Err(error) if error.is_transient() && !self.stopped.load(Ordering::SeqCst) => tokio::time::sleep(RETRY_DELAY).await,
                Err(error) => {
                    log::info!("Upload while recording didn't start: {error}");
                    self.gave_up.store(true, Ordering::SeqCst);
                    return;
                }
            }
        };
        let session = Session {
            id: crate::util::new_id(),
            destination_id: self.plan.destination.id.clone(),
            bucket: self.plan.destination.bucket.clone(),
            object_key: self.plan.object_key.clone(),
            upload_id,
            part_size: PART_SIZE,
            // Until Stop.
            file_size: 0,
            source: None,
            sha256: None,
            key_basis: Some(self.plan.key_basis.clone()),
            parts: Vec::new(),
            created_at: crate::util::now_millis(),
        };
        self.core.upload_sessions.put(session.clone());
        self.state.lock().unwrap().session = Some(session.clone());
        let sender = provider.part_sender();
        loop {
            let sent = self.state.lock().unwrap().sent;
            let Some((number, offset)) = next_part(sent, self.progress.final_bytes()) else {
                if self.stopped.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(POLL).await;
                continue;
            };
            let result = sender
                .send(&session.object_key, &session.upload_id, number, &self.path, offset, PART_SIZE, Arc::new(crate::storage::Progress::default()))
                .await;
            match result {
                Ok(etag) => {
                    let part = UploadedPart { number, etag, size: PART_SIZE };
                    self.core.upload_sessions.add_part(&session.id, part.clone());
                    let mut state = self.state.lock().unwrap();
                    if let Some(session) = &mut state.session {
                        session.parts.push(part);
                    }
                    state.sent = offset + PART_SIZE;
                }
                // Offline: recording goes on, the part waits. After Stop
                // the job sends what's left.
                Err(error) if error.is_transient() => {
                    if self.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                Err(error) => {
                    log::info!("Upload while recording stopped: {error}");
                    self.give_up(provider).await;
                    return;
                }
            }
        }
    }

    async fn give_up(&self, provider: &crate::storage::S3Provider) {
        self.gave_up.store(true, Ordering::SeqCst);
        let session = self.state.lock().unwrap().session.take();
        if let Some(session) = session {
            multipart::abort(provider, &self.core.upload_sessions, &session).await;
        }
    }

    async fn wait_for_task(&self) {
        let task = self.task.lock().unwrap().take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }

    /// The recording's file is closed at `path` (it may have moved there).
    /// Waits for the part in flight, then returns the session for the
    /// upload job, with the final size; none when nothing went up.
    pub async fn finish(&self, path: &Path) -> Option<String> {
        self.stopped.store(true, Ordering::SeqCst);
        self.wait_for_task().await;
        if self.gave_up.load(Ordering::SeqCst) {
            return None;
        }
        let mut session = self.state.lock().unwrap().session.take()?;
        let Some(source) = SourceFile::of(path) else {
            multipart::abort_in_background(&self.core, session);
            return None;
        };
        session.file_size = source.size;
        session.source = Some(source);
        let resend = parts_to_resend(&session.parts, self.progress.rewritten_below.load(Ordering::SeqCst));
        if !resend.is_empty() && !self.resend(&mut session, path, &resend).await {
            multipart::abort_in_background(&self.core, session);
            return None;
        }
        self.core.upload_sessions.put(session.clone());
        Some(session.id)
    }

    /// Sends `numbers` again from the finished file at `path`; false when
    /// one didn't go (the file then goes up after Stop the normal way).
    async fn resend(&self, session: &mut Session, path: &Path, numbers: &[i32]) -> bool {
        let Some(backend) = self.backend() else { return false };
        let Some(provider) = backend.s3_if(self.plan.destination.capabilities().multipart) else { return false };
        let sender = provider.part_sender();
        for &number in numbers {
            let offset = (number as u64 - 1) * PART_SIZE;
            let result = sender
                .send(&session.object_key, &session.upload_id, number, path, offset, PART_SIZE, Arc::new(crate::storage::Progress::default()))
                .await;
            let Ok(etag) = result else {
                log::info!("Part {number} of the recording couldn't be sent again: it goes up after Stop");
                return false;
            };
            let part = UploadedPart { number, etag, size: PART_SIZE };
            session.parts.retain(|existing| existing.number != number);
            session.parts.push(part);
        }
        true
    }

    /// Cancel and Restart: nothing is kept.
    pub async fn abort(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
        let session = self.state.lock().unwrap().session.take();
        if let Some(session) = session {
            multipart::abort_in_background(&self.core, session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destinations::DestinationConfig;

    fn destination_of(preset: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": "D1", "name": "Bucket", "preset": preset, "endpoint": "https://s3.example.com", "region": "auto",
            "bucket": "b", "publicBaseURL": "https://cdn.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false
        }))
        .unwrap()
    }

    fn destination() -> DestinationConfig {
        destination_of("customS3")
    }

    #[test]
    fn parts_are_8_mib_and_whole() {
        assert_eq!(next_part(0, PART_SIZE - 1), None);
        assert_eq!(next_part(0, PART_SIZE), Some((1, 0)));
        assert_eq!(next_part(PART_SIZE, 3 * PART_SIZE), Some((2, PART_SIZE)));
        assert_eq!(next_part(2 * PART_SIZE, 3 * PART_SIZE - 1), None);
        // The last part, any size, is the job's at Stop: the session's
        // part ranges match what was sent.
        let session = Session {
            id: "S".into(),
            destination_id: "D".into(),
            bucket: "b".into(),
            object_key: "k".into(),
            upload_id: "U".into(),
            part_size: PART_SIZE,
            file_size: 2 * PART_SIZE + 5,
            source: None,
            sha256: None,
            key_basis: None,
            parts: Vec::new(),
            created_at: 0,
        };
        assert_eq!(multipart::part_ranges(&session), vec![(1, 0, PART_SIZE), (2, PART_SIZE, PART_SIZE), (3, 2 * PART_SIZE, 5)]);
    }

    #[test]
    fn parts_the_header_touched_are_sent_again() {
        let part = |number| UploadedPart { number, etag: format!("e{number}"), size: PART_SIZE };
        let parts = vec![part(1), part(2), part(3)];
        assert!(parts_to_resend(&parts, 0).is_empty(), "nothing rewritten (Linux)");
        assert_eq!(parts_to_resend(&parts, 211), vec![1], "the movie header's duration");
        assert_eq!(parts_to_resend(&parts, PART_SIZE + 1), vec![1, 2]);
        assert!(parts_to_resend(&[], 211).is_empty(), "nothing sent while recording");
    }

    #[test]
    fn when_rules() {
        assert!(wanted(true, true, AfterCapture::Upload));
        assert!(!wanted(false, true, AfterCapture::Upload));
        assert!(!wanted(true, false, AfterCapture::Upload));
        assert!(!wanted(true, true, AfterCapture::QuickAccess));
        assert!(!wanted(true, true, AfterCapture::Editor));

        let plain = destination();
        assert!(is_eligible(&plain, "mp4"));
        assert!(is_eligible(&plain, "webm"));
        let encrypted = DestinationConfig { encryption: Some(crate::destinations::EncryptionMode::Link), ..plain.clone() };
        assert!(!is_eligible(&encrypted, "mp4"));
        let scripted = DestinationConfig { before_upload_script: Some("C:\\x.ps1".into()), ..plain.clone() };
        assert!(!is_eligible(&scripted, "mp4"));
        let blank_script = DestinationConfig { before_upload_script: Some(" ".into()), ..plain.clone() };
        assert!(is_eligible(&blank_script, "mp4"));
        let hashed = DestinationConfig { object_path_template: "{sha256}.{ext}".into(), ..plain.clone() };
        assert!(!is_eligible(&hashed, "mp4"));
        let md5 = DestinationConfig { object_path_template: "{md5}/{filename}".into(), ..plain.clone() };
        assert!(!is_eligible(&md5, "mp4"));
        // A WebM going to MP4 is re-encoded first; an MP4 isn't.
        let converting = DestinationConfig { video_processing: Some(crate::media_processing::VideoProcessing { format: crate::media_processing::VideoFormat::Mp4 }), ..plain.clone() };
        assert!(is_eligible(&converting, "mp4"));
        assert!(!is_eligible(&converting, "webm"));
        let webdav = destination_of("webdav");
        assert!(!is_eligible(&webdav, "mp4"));
    }

    #[test]
    fn the_job_continues_only_its_own_session() {
        let destination = destination();
        let session = Session {
            id: "S".into(),
            destination_id: destination.id.clone(),
            bucket: destination.bucket.clone(),
            object_key: "Screen Recording.mp4".into(),
            upload_id: "U".into(),
            part_size: PART_SIZE,
            file_size: 20 * 1024 * 1024,
            source: None,
            sha256: None,
            key_basis: Some("x".into()),
            parts: Vec::new(),
            created_at: 0,
        };
        assert!(continues(&session, &destination, None));
        assert!(continues(&session, &destination, Some("Screen Recording.mp4")));
        assert!(!continues(&session, &destination, Some("other.mp4")));
        assert!(!continues(&Session { file_size: 0, ..session.clone() }, &destination, None), "not stopped yet");
        assert!(!continues(&Session { bucket: "other".into(), ..session.clone() }, &destination, None));
        assert!(!continues(&Session { destination_id: "other".into(), ..session.clone() }, &destination, None));
        let encrypted = DestinationConfig { encryption: Some(crate::destinations::EncryptionMode::Link), ..destination };
        assert!(!continues(&session, &encrypted, None));
    }
}
