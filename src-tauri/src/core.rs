//! App-wide state shared by the commands, the tray, the local API, and the
//! upload pipeline. Rust owns every piece of state; windows read it through
//! commands and refresh when one of the events below fires.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::destinations::DestinationStore;
use crate::history::History;
use crate::local_api::LocalApiService;
use crate::multipart::SessionStore;
use crate::outbox::Outbox;
use crate::settings::SettingsStore;
use crate::thumbnails::LocalStore;
use crate::updater::UpdateService;
use crate::uploads::UploadManager;
use crate::watched::WatchService;

pub mod events {
    pub const DESTINATIONS_CHANGED: &str = "destinations-changed";
    pub const JOBS_CHANGED: &str = "jobs-changed";
    pub const HISTORY_CHANGED: &str = "history-changed";
    pub const SETTINGS_CHANGED: &str = "settings-changed";
    pub const LANGUAGE_CHANGED: &str = "language-changed";
    pub const LOCAL_API_CHANGED: &str = "local-api-changed";
    pub const UPDATE_CHANGED: &str = "update-changed";
    /// Payload: `UploadSucceeded`. The bucket browser reloads the folder an
    /// upload landed in.
    pub const UPLOAD_SUCCEEDED: &str = "upload-succeeded";
    pub const PANEL_SHOWN: &str = "panel-shown";
    /// Files are waiting in (or were taken out of) "Name This Upload".
    pub const NAMES_CHANGED: &str = "names-changed";
    pub const PASSWORDS_CHANGED: &str = "passwords-changed";
    /// File requests were made, closed, or received files.
    pub const REQUESTS_CHANGED: &str = "requests-changed";
    /// Watched folders, their status, or the pause changed.
    pub const WATCHED_CHANGED: &str = "watched-changed";
    /// Settings > General > Clear removed the thumbnails on this PC.
    pub const THUMBNAILS_CLEARED: &str = "thumbnails-cleared";
    /// Settings should switch tabs or add a watched folder (see
    /// `watched::take_request`).
    pub const SETTINGS_REQUEST: &str = "settings-request";
    /// Undo is offered for other uploads now, or no longer (see
    /// `quick_share::undoable_records`).
    pub const UNDO_CHANGED: &str = "undo-changed";
    /// The tray asked for Share Text Once (see `share_once::take_request`).
    pub const SHARE_ONCE_REQUESTED: &str = "share-once-requested";
    /// The Library should select an upload (`deeplink::take_library_reveal`).
    pub const LIBRARY_REVEAL: &str = "library-reveal";
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadSucceeded {
    pub destination_id: String,
    pub object_key: String,
    pub byte_size: i64,
}

pub struct Core {
    pub app: AppHandle,
    pub settings: SettingsStore,
    pub destinations: DestinationStore,
    pub history: History,
    pub uploads: UploadManager,
    /// Multipart uploads left unfinished, to continue.
    pub upload_sessions: SessionStore,
    /// Uploads whose link was copied, kept until their bytes are there.
    pub outbox: Outbox,
    /// File requests made on this PC (see `file_requests`).
    pub requests: crate::file_requests::RequestStore,
    pub local_api: LocalApiService,
    pub updater: UpdateService,
    pub watched: WatchService,
    /// Thumbnails of files in buckets, made for the bucket view (see
    /// `thumbnails::remote`). Those of uploads live with the history.
    pub bucket_thumbnails: PathBuf,
    /// The Library's text index worker (`library::text_index`).
    pub text_indexer: crate::library::text_index::Indexer,
    /// Bulk actions running now, for Cancel (`library::bulk`).
    pub bulk_operations: crate::library::bulk::Operations,
    /// Gallery pages, kept in step with their files.
    pub galleries: crate::library::gallery_keeper::GalleryKeeper,
    /// When the app started, to tell a deep link that launched Aktar from
    /// one sent to an already running copy.
    pub launched_at: std::time::Instant,
    /// History sync (docs/history-sync.md in the Mac repo).
    pub sync: crate::sync::SyncService,
    /// Aktar's own captures (docs/capture-editor.md in the Mac repo).
    pub captures: crate::captures::CaptureStore,
    /// Local transcripts (`transcripts`): the model, the queue.
    pub transcripts: crate::transcripts::Transcripts,
    /// Link health (`link_health`): the shared links' last known states.
    pub link_health: crate::link_health::LinkHealth,
    /// Aktar Edge: where each destination is in its Worker's events.
    pub edge_events: crate::edge::events::EventState,
    /// Aktar Edge: the limited and long links made on this PC.
    pub edge_links: crate::edge::links::LinkStore,
    /// Aktar Edge: clean-ups of deleted or trashed records not finished yet.
    pub edge_cleanups: crate::edge::cleanups::CleanupStore,
    history_told: crate::util::Throttle,
    library_told: crate::util::Throttle,
    jobs_told: crate::util::Throttle,
    progress_told: crate::util::Throttle,
}

pub type SharedCore = Arc<Core>;

impl Core {
    pub fn new(app: &AppHandle) -> Result<SharedCore, Box<dyn std::error::Error>> {
        let data_dir = app.path().app_data_dir()?;
        let local_data_dir = app.path().app_local_data_dir()?;
        let cache_dir = app.path().app_cache_dir()?;
        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&local_data_dir)?;
        // Settings and destinations roam with the user; the history database
        // stays on this PC. SQLite locks and WAL files don't survive a
        // roaming or redirected (network) AppData, common in companies.
        let history_dir = move_history(&data_dir, &local_data_dir);
        // Next to the history, which on Windows is the same folder as the
        // cache, where versions before 0.6 put them; elsewhere they move.
        let thumbnails = LocalStore::open(history_dir.join("thumbnails"), Some(&cache_dir.join("thumbnails")));
        let history = History::open(&history_dir, thumbnails)?;
        let link_health = crate::link_health::LinkHealth::load(&history_dir);
        let bucket_thumbnails = cache_dir.join("bucket-thumbnails");
        let pruned = bucket_thumbnails.clone();
        std::thread::spawn(move || crate::thumbnails::remote::prune(&pruned));
        let watched = WatchService::new(app, &data_dir, history.ledger()?);

        Ok(Arc::new(Core {
            app: app.clone(),
            settings: SettingsStore::load(&data_dir),
            destinations: DestinationStore::load(&data_dir),
            history,
            uploads: UploadManager::default(),
            upload_sessions: SessionStore::load(&local_data_dir),
            outbox: Outbox::new(local_data_dir.join("outbox")),
            requests: crate::file_requests::RequestStore::load(&data_dir),
            local_api: LocalApiService::new(&data_dir),
            updater: UpdateService::default(),
            watched,
            bucket_thumbnails,
            text_indexer: crate::library::text_index::Indexer::new(local_data_dir.join("text-staging")),
            bulk_operations: Default::default(),
            galleries: Default::default(),
            launched_at: std::time::Instant::now(),
            sync: Default::default(),
            captures: crate::captures::CaptureStore::new(local_data_dir.join("Captures")),
            transcripts: crate::transcripts::Transcripts::new(local_data_dir.join("Transcripts")),
            link_health,
            edge_events: crate::edge::events::EventState::load(&local_data_dir),
            edge_links: crate::edge::links::LinkStore::load(&local_data_dir),
            edge_cleanups: crate::edge::cleanups::CleanupStore::load(&local_data_dir),
            history_told: Default::default(),
            library_told: Default::default(),
            jobs_told: Default::default(),
            progress_told: Default::default(),
        }))
    }

    pub fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        let _ = self.app.emit(event, payload);
    }

    /// Tells the windows about a change. They load the whole history (or
    /// every job) again on the events a batch of uploads would send by the
    /// hundred, so those go out a few times a second at most (`Throttle`).
    pub fn tell(&self, event: &str) {
        let throttle = match event {
            events::HISTORY_CHANGED => &self.history_told,
            crate::library::events::LIBRARY_CHANGED => &self.library_told,
            events::JOBS_CHANGED => &self.jobs_told,
            _ => return self.emit(event, ()),
        };
        self.tell_through(throttle, event);
    }

    /// An upload got a little further. Paced apart from the other changes
    /// to the jobs, so one that starts or finishes right after a step of
    /// progress shows at once.
    pub fn tell_progress(&self) {
        self.tell_through(&self.progress_told, events::JOBS_CHANGED);
    }

    fn tell_through(&self, throttle: &crate::util::Throttle, event: &str) {
        let (app, event) = (self.app.clone(), event.to_string());
        throttle.run(move || {
            let _ = app.emit(&event, ());
        });
    }

    pub fn notify(&self, event: &str) {
        self.tell(event);
        // A local change: history sync writes it soon after.
        if event == events::HISTORY_CHANGED || event == crate::library::events::LIBRARY_CHANGED {
            self.sync.changed();
        }
        if event == events::DESTINATIONS_CHANGED {
            crate::sync::destinations_changed(self);
            crate::tray::destinations_changed(self);
        }
        // What the widgets show (the Store package only).
        if [events::HISTORY_CHANGED, crate::library::events::LIBRARY_CHANGED, events::DESTINATIONS_CHANGED, events::SETTINGS_CHANGED, events::THUMBNAILS_CLEARED]
            .contains(&event)
        {
            crate::widgets::changed();
        }
    }
}

/// Brings the history of a version that kept it in Roaming AppData over,
/// unless there's one in the new place already. Returns the directory to
/// open it from: the old one if it couldn't be moved.
fn move_history(from: &Path, to: &Path) -> PathBuf {
    if from == to || to.join("history.sqlite").exists() || !from.join("history.sqlite").exists() {
        return to.to_path_buf();
    }
    // The database and its WAL go together or not at all: copied first, and
    // the originals removed only once every copy is in place.
    let names = ["history.sqlite", "history.sqlite-wal", "history.sqlite-shm"];
    let present: Vec<&str> = names.into_iter().filter(|name| from.join(name).exists()).collect();
    for name in &present {
        if let Err(error) = std::fs::copy(from.join(name), to.join(name)) {
            log::warn!("Could not move the upload history: {error}");
            for copied in &present {
                let _ = std::fs::remove_file(to.join(copied));
            }
            return from.to_path_buf();
        }
    }
    for name in &present {
        let _ = std::fs::remove_file(from.join(name));
    }
    to.to_path_buf()
}

pub fn core(app: &AppHandle) -> SharedCore {
    app.state::<SharedCore>().inner().clone()
}
