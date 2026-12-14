//! The windows' side of Import from Another Service (the Mac repo's
//! docs/aktar-edge.md, N4): the service's API with the pasted token (used
//! for the import only, never saved, and sent only to the service's own
//! address), or XBackBone's export folder; each file downloaded to the
//! temp folder and uploaded through the target's normal upload; the state
//! in `import-<service>-<hash>.json` (one per address and target) next
//! to the app's data; the redirects
//! and views sent to the target's Aktar Edge; and Export Redirect Map….
//! The steps themselves are in `service_import`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

use super::service_import::{self as import, Download, ServiceApi as _, ImportFailure, ImportItem, ImportProgress, ImportService, RedirectEntry, RedirectMapFormat, ShortLink, Uploaded};
use super::EdgeMode;
use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::t;

type Core<'a> = State<'a, SharedCore>;

/// Emitted while an import runs (`Phase`).
pub const PROGRESS_EVENT: &str = "service-import-progress";

static CANCEL: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The last import's redirect map, for Export Redirect Map….
static LAST_ENTRIES: Mutex<Vec<RedirectEntry>> = Mutex::new(Vec::new());

/// Failures listed in the result.
const FAILURES_SHOWN: usize = 20;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Phase {
    /// "Listing files… 120 so far"
    Listing { so_far: usize },
    /// "Imported 12 of 40 files"
    Importing {
        #[serde(flatten)]
        progress: ImportProgress,
    },
    /// "Sending the old links to Aktar Edge…"
    Edge,
}

/// What the sheet starts an import with.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRequest {
    service: ImportService,
    /// The service's address, as typed (XBackBone: where its links were).
    address: String,
    /// Zipline and chibisafe.
    token: Option<String>,
    /// XBackBone's export folder.
    folder: Option<String>,
    target_id: String,
}

/// Whether the target's Aktar Edge has the old links.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum EdgeOutcome {
    /// The target has no Aktar Edge.
    None,
    Sent { route: bool },
    Failed { message: String, route: bool },
}

/// How an import ended.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOutcome {
    #[serde(flatten)]
    progress: ImportProgress,
    /// Files an earlier import of this address brought in whose records
    /// are still in history, skipped this time.
    already_imported: usize,
    cancelled: bool,
    failures: Vec<ImportFailure>,
    /// Short links made redirects, and the ones skipped (not https).
    short_links: usize,
    skipped_short_links: usize,
    /// Lines in the redirect map.
    redirects: usize,
    /// The old hosts, for Add <old host> to Edge… and the note.
    hosts: Vec<String>,
    edge: EdgeOutcome,
}

/// The import's target, as it is now; one that encrypts uploads can't be
/// one (`service_import::can_import_to`).
fn destination(core: &SharedCore, id: &str) -> Result<DestinationConfig, String> {
    core.destinations.find(Some(id)).filter(|destination| destination.id == id && import::can_import_to(destination)).ok_or_else(|| t!("Pick the destination the files go to."))
}

fn data_directory(core: &SharedCore) -> Result<PathBuf, String> {
    use tauri::Manager;
    core.app.path().app_local_data_dir().map_err(|error| error.to_string())
}

/// Clears RUNNING however the import ends.
struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Import from Another Service: the listing (and Zipline's short links),
/// every file not done yet, then, unless cancelled, the redirects and
/// views to the target's Edge. Progress as `service-import-progress`.
#[tauri::command]
pub async fn service_import_start(core: Core<'_>, request: ImportRequest) -> Result<ImportOutcome, String> {
    let core = core.inner().clone();
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err(t!("An import is already running."));
    }
    let _running = Running;
    CANCEL.store(false, Ordering::SeqCst);
    run(&core, request).await
}

/// Cancel on the sheet: the file going up stops, and nothing after it.
#[tauri::command]
pub fn service_import_cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Whether an earlier import of this address into this destination
/// stopped with files to go (a finished one's state is kept too).
#[tauri::command]
pub fn service_import_unfinished(core: Core, service: ImportService, address: String, target_id: String) -> bool {
    let (Some(base), Ok(directory)) = (import::normalize_base(&address), data_directory(&core)) else { return false };
    import::StateFile::new(&directory, service, &base, &target_id).load().is_some_and(|state| state.target_id == target_id && !state.done.is_empty() && !state.finished)
}

/// Export Redirect Map…: the last import's map in `format`, where the
/// user picks in a save dialog this opens itself. False when cancelled.
#[tauri::command]
pub async fn service_import_export_map(window: tauri::WebviewWindow, format: RedirectMapFormat) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let entries = LAST_ENTRIES.lock().unwrap().clone();
    if entries.is_empty() {
        return Err(t!("There are no old links to export."));
    }
    let text = import::redirect_map(&entries, format);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let mut dialog = window.dialog().file().set_parent(&window).set_file_name(format.file_name());
    if let Some((name, extensions)) = format.filter() {
        dialog = dialog.add_filter(name, extensions);
    }
    dialog.save_file(move |path| {
        let _ = sender.send(path);
    });
    let Some(path) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
    let path = path.into_path().map_err(|error| error.to_string())?;
    tokio::fs::write(path, text).await.map_err(|error| error.to_string())?;
    Ok(true)
}

async fn run(core: &SharedCore, request: ImportRequest) -> Result<ImportOutcome, String> {
    let service = request.service;
    let base = import::normalize_base(&request.address).ok_or_else(|| t!("Enter the service’s address, like https://files.example.com."))?;
    let target = destination(core, &request.target_id)?;
    let file = import::StateFile::new(&data_directory(core)?, service, &base, &target.id);
    let mut state = import::resume_state(file.load(), service, &base, &target.id);
    LAST_ENTRIES.lock().unwrap().clear();

    let emit = |phase: Phase| core.emit(PROGRESS_EVENT, phase);
    emit(Phase::Listing { so_far: 0 });
    let mut http = None;
    let mut folder = None;
    let (items, short_links): (Vec<ImportItem>, Vec<ShortLink>) = match service {
        ImportService::Xbackbone => {
            let picked = PathBuf::from(request.folder.filter(|folder| !folder.trim().is_empty()).ok_or_else(|| t!("Pick XBackBone’s folder: the one with storage and resources/database/xbackbone.db in it."))?);
            let reading = picked.clone();
            let rows = tauri::async_runtime::spawn_blocking(move || import::read_xbackbone(&reading)).await.map_err(|error| error.to_string())??;
            let items = import::xbackbone_items(&rows, &base);
            emit(Phase::Listing { so_far: items.len() });
            folder = Some(picked);
            (items, Vec::new())
        }
        _ => {
            let token = request.token.as_deref().map(str::trim).filter(|token| !token.is_empty()).ok_or_else(|| t!("Paste the service’s API token."))?;
            let api = HttpService::new(service, &base, token)?;
            let items = import::list_items(service, &base, &api, &|so_far| emit(Phase::Listing { so_far })).await?;
            let links = if service == ImportService::Zipline { import::zipline_urls(&api.get_json(import::ZIPLINE_URLS_PATH).await?) } else { Vec::new() };
            http = Some(api);
            (items, links)
        }
    };

    // Files imported before are skipped while their records are still in
    // history on the target; deleted ones are imported again.
    let already_imported = import::forget_deleted(&items, &mut state, &|key| core.history.has_object(&target.id, key));
    state.finished = false;
    file.save(&state);

    let temp = std::env::temp_dir().join("Aktar").join(format!("service-import-{}", crate::util::new_id()));
    let transfer = AppTransfer { core, service, http: http.as_ref(), folder: folder.as_deref(), target_id: &target.id, temp: &temp };
    let result = import::run_import(&items, &mut state, &transfer, &|state| file.save(state), &|progress| emit(Phase::Importing { progress }), &CANCEL).await;
    let _ = std::fs::remove_dir_all(&temp);

    // Short links to an old file URL get its new link before the https check.
    let (entries, skipped) = import::redirect_entries_counting(&base, &items, &state.done, &short_links);
    *LAST_ENTRIES.lock().unwrap() = entries.clone();
    let mut outcome = ImportOutcome {
        progress: result.progress,
        already_imported,
        cancelled: result.cancelled,
        failures: result.failures.into_iter().take(FAILURES_SHOWN).collect(),
        short_links: short_links.len() - skipped,
        skipped_short_links: skipped,
        redirects: entries.len(),
        hosts: import::old_hosts(&entries),
        edge: EdgeOutcome::None,
    };
    if outcome.cancelled {
        return Ok(outcome);
    }

    let edge = destination(core, &target.id).ok().and_then(|destination| destination.edge);
    if edge.is_some() {
        emit(Phase::Edge);
    }
    let sink = || {
        let edge = edge.as_ref().ok_or_else(|| t!("This destination has no Aktar Edge."))?;
        let key = crate::credentials::load_edge_key(&target.id).ok_or_else(|| t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."))?;
        super::admin::Admin::new(&edge.url, &key)
    };
    outcome.edge = edge_step(edge.as_ref().map(|edge| edge.mode), sink, &entries, &items, &mut state, &|state| file.save(state)).await;
    if matches!(outcome.edge, EdgeOutcome::Failed { .. }) {
        // The state stays, so a second run sends them.
        return Ok(outcome);
    }
    // The state stays after a clean run too, so importing the same address
    // again skips the files still in history.
    if outcome.progress.failed == 0 {
        state.finished = true;
        file.save(&state);
    }
    Ok(outcome)
}

/// With Edge on the target, the redirects and the views not sent yet go
/// to it; without, nothing does and the summary offers the map alone.
async fn edge_step<S: import::EdgeImportSink>(
    mode: Option<EdgeMode>,
    sink: impl FnOnce() -> Result<S, String>,
    entries: &[RedirectEntry],
    items: &[ImportItem],
    state: &mut import::ImportState,
    save: &(dyn Fn(&import::ImportState) + Sync),
) -> EdgeOutcome {
    let Some(mode) = mode else { return EdgeOutcome::None };
    let route = mode == EdgeMode::Route;
    let sent = match sink() {
        Ok(sink) => import::send_to_edge(entries, items, state, &sink, save).await.map(drop),
        Err(message) => Err(message),
    };
    match sent {
        Ok(()) => EdgeOutcome::Sent { route },
        Err(message) => EdgeOutcome::Failed { message, route },
    }
}

// MARK: - The service's API

/// GETs to Zipline or chibisafe with the token, following redirects by
/// hand so the token never goes to another host.
struct HttpService {
    service: ImportService,
    base: String,
    token: String,
    client: reqwest::Client,
}

impl HttpService {
    fn new(service: ImportService, base: &str, token: &str) -> Result<Self, String> {
        let client = crate::http::client_builder()
            .user_agent(format!("Aktar/{} (+https://getaktar.com)", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self { service, base: base.to_string(), token: token.to_string(), client })
    }

    /// A GET that succeeded, with the token only for the service's own
    /// address, the service's refusals worded for the app.
    async fn get(&self, url: &str, json: bool) -> Result<reqwest::Response, String> {
        let name = self.service.name();
        self.get_unless_missing(url, json, false).await?.ok_or_else(|| t!("{0} answered with HTTP {1}.", name, 404))
    }

    /// `get`, with None for a 404 when `missing_ok` (chibisafe v6 has no
    /// v7 listing).
    async fn get_unless_missing(&self, url: &str, json: bool, missing_ok: bool) -> Result<Option<reqwest::Response>, String> {
        let name = self.service.name();
        let mut current = url::Url::parse(url).map_err(|_| t!("This address doesn’t answer like {0}.", name))?;
        for _ in 0..=MAX_REDIRECTS {
            let mut request = self.client.get(current.clone());
            if json {
                request = request.header("Accept", "application/json");
            }
            if import::sends_token_to(&self.base, current.as_str()) {
                request = request.header(import::auth_header(self.service), &self.token);
            }
            let response = request.send().await.map_err(|error| t!("{0} couldn’t be reached. {1}", name, error.without_url()).trim().to_string())?;
            let status = response.status();
            if status.is_redirection() {
                let location = response.headers().get(reqwest::header::LOCATION).and_then(|value| value.to_str().ok()).ok_or_else(|| t!("{0} answered with HTTP {1}.", name, status.as_u16()))?;
                current = current.join(location).map_err(|_| t!("{0} answered with HTTP {1}.", name, status.as_u16()))?;
                if !matches!(current.scheme(), "http" | "https") {
                    return Err(t!("{0} answered with HTTP {1}.", name, status.as_u16()));
                }
                continue;
            }
            if status.as_u16() == 401 || status.as_u16() == 403 {
                return Err(t!("{0} refused the API token.", name));
            }
            if missing_ok && status.as_u16() == 404 {
                return Ok(None);
            }
            if !status.is_success() {
                return Err(t!("{0} answered with HTTP {1}.", name, status.as_u16()));
            }
            return Ok(Some(response));
        }
        Err(t!("{0} couldn’t be reached. {1}", name, "").trim().to_string())
    }

    /// Streams a file to `path`.
    async fn download(&self, url: &str, path: &Path) -> Result<(), String> {
        use tokio::io::AsyncWriteExt;
        let mut response = self.get(url, false).await?;
        let name = self.service.name();
        let mut file = tokio::fs::File::create(path).await.map_err(|error| error.to_string())?;
        while let Some(chunk) = response.chunk().await.map_err(|error| t!("{0} couldn’t be reached. {1}", name, error.without_url()).trim().to_string())? {
            // Cancel stops a big file mid-download too.
            if CANCEL.load(Ordering::SeqCst) {
                return Err(t!("Cancelled"));
            }
            file.write_all(&chunk).await.map_err(|error| error.to_string())?;
        }
        file.flush().await.map_err(|error| error.to_string())
    }
}

impl HttpService {
    async fn json_of(&self, response: reqwest::Response) -> Result<Value, String> {
        let bytes = response.bytes().await.map_err(|error| t!("{0} couldn’t be reached. {1}", self.service.name(), error.without_url()).trim().to_string())?;
        serde_json::from_slice(&bytes).map_err(|_| t!("This address doesn’t answer like {0}.", self.service.name()))
    }
}

impl import::ServiceApi for HttpService {
    async fn get_json(&self, path: &str) -> Result<Value, String> {
        let response = self.get(&format!("{}{path}", self.base), true).await?;
        self.json_of(response).await
    }

    async fn get_json_unless_missing(&self, path: &str) -> Result<Option<Value>, String> {
        match self.get_unless_missing(&format!("{}{path}", self.base), true, true).await? {
            Some(response) => self.json_of(response).await.map(Some),
            None => Ok(None),
        }
    }
}

// MARK: - Each file

/// A file from the service into the target: downloaded (or found in
/// XBackBone's storage folder) and uploaded through the normal upload.
struct AppTransfer<'a> {
    core: &'a SharedCore,
    service: ImportService,
    http: Option<&'a HttpService>,
    folder: Option<&'a Path>,
    target_id: &'a str,
    temp: &'a Path,
}

impl import::ImportTransfer for AppTransfer<'_> {
    async fn transfer(&self, item: &ImportItem) -> Result<Uploaded, String> {
        let (path, temporary_folder) = fetch(self.http, self.folder, self.temp, item).await?;
        upload(self.core, self.service, self.target_id, item, path, temporary_folder).await
    }
}

/// The file to upload: downloaded from the item's `download` URL (for a
/// chibisafe v6 file on an internal address, already the service's own
/// address, `service_import::chibisafe_url`) into a new folder under
/// `temp`, given back to be removed after the upload; or XBackBone's file
/// in its storage folder.
async fn fetch(http: Option<&HttpService>, folder: Option<&Path>, temp: &Path, item: &ImportItem) -> Result<(PathBuf, Option<PathBuf>), String> {
    match &item.download {
        Download::Url(url) => {
            let http = http.ok_or_else(|| t!("Paste the service’s API token."))?;
            let folder = temp.join(crate::util::new_id());
            std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
            let path = folder.join(import::download_file_name(&item.file_name));
            if let Err(error) = http.download(url, &path).await {
                let _ = std::fs::remove_dir_all(&folder);
                return Err(error);
            }
            Ok((path, Some(folder)))
        }
        Download::Storage(storage_path) => {
            let path = folder
                .and_then(|folder| import::storage_file(folder, storage_path))
                .filter(|path| path.is_file())
                .ok_or_else(|| t!("This file isn’t in XBackBone’s storage folder."))?;
            Ok((path, None))
        }
    }
}

/// What the history record keeps of the service: its date (Unix
/// milliseconds, from the service's `createdAt` in seconds) and name.
fn imported_source(service: ImportService, item: &ImportItem) -> crate::uploads::ImportedSource {
    crate::uploads::ImportedSource { created_at: item.created_at.map(|seconds| seconds.saturating_mul(1000)), source: service.id().to_string(), name: service.name().to_string() }
}

/// Queues the file for the target and waits for it: no Delete After, no
/// short link, nothing copied or notified, the service's date and name on
/// the record. The link kept is the permanent public one, never a signed
/// link.
async fn upload(core: &SharedCore, service: ImportService, target_id: &str, item: &ImportItem, path: PathBuf, temporary_folder: Option<PathBuf>) -> Result<Uploaded, String> {
    use crate::uploads::{Expiry, JobState, UploadInput};
    let Ok(target) = destination(core, target_id) else {
        if let Some(folder) = &temporary_folder {
            let _ = std::fs::remove_dir_all(folder);
        }
        return Err(t!("Pick the destination the files go to."));
    };
    let input = UploadInput {
        original_filename: item.file_name.clone(),
        temporary_folder,
        expiry: Expiry::Never,
        short_link: Some(false),
        waited: true,
        imported: Some(imported_source(service, item)),
        ..UploadInput::from_path(path)
    };
    let Some(queued) = crate::uploads::enqueue(core, vec![input], Some(target)).into_iter().next() else {
        return Err(t!("Pick the destination the files go to."));
    };
    let mut receiver = queued.receiver;
    loop {
        let state = receiver.borrow_and_update().clone();
        match state {
            JobState::Succeeded { record_id, public_url, .. } => {
                return Ok(match core.history.get(&record_id) {
                    Some(record) => Uploaded { link: record.public_url, key: record.object_key },
                    None => Uploaded { link: public_url, key: String::new() },
                });
            }
            JobState::Failed { message } | JobState::Offline { message } => {
                crate::uploads::dismiss(core, &queued.job_id);
                return Err(message);
            }
            JobState::Cancelled => return Err(t!("Cancelled")),
            _ => {}
        }
        if CANCEL.load(Ordering::SeqCst) {
            crate::uploads::cancel(core, &queued.job_id);
            return Err(t!("Cancelled"));
        }
        if let Ok(Err(_)) = tokio::time::timeout(Duration::from_millis(300), receiver.changed()).await {
            return Err(t!("Cancelled"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_server::{requests, serve, Reply};

    struct Sink(std::sync::Arc<Mutex<Vec<String>>>, bool);

    impl import::EdgeImportSink for Sink {
        async fn put_redirects(&self, items: &[import::EdgeRedirect]) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("redirects {}", items.len()));
            if self.1 {
                Err("Aktar Edge can’t be reached right now.".into())
            } else {
                Ok(())
            }
        }
        async fn import_stats(&self, items: &[import::EdgeStat]) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("stats {}", items.len()));
            Ok(())
        }
    }

    #[tokio::test]
    async fn the_summary_follows_the_targets_edge() {
        let entries = vec![RedirectEntry { old: "https://zip.example.com/u/a.png".into(), new: "https://files.example.com/a.png".into() }];
        let items = vec![ImportItem {
            source_id: "a".into(),
            file_name: "a.png".into(),
            size: None,
            content_type: None,
            created_at: None,
            views: Some(4),
            download: Download::Url("https://zip.example.com/api/user/files/a/raw".into()),
            published: None,
            old_urls: vec!["https://zip.example.com/u/a.png".into()],
        }];
        let fresh = || {
            let mut state = import::ImportState::new(ImportService::Zipline, "https://zip.example.com", "DEST");
            state.done.insert("a".into(), "https://files.example.com/a.png".into());
            state.keys.insert("a".into(), "a.png".into());
            state
        };
        // No Edge: nothing is sent and the sink isn't even made.
        let mut state = fresh();
        let outcome = edge_step::<Sink>(None, || panic!("no Edge, no sink"), &entries, &items, &mut state, &|_| {}).await;
        assert!(matches!(outcome, EdgeOutcome::None));
        // Edge in route mode: redirects and views sent, Add <old host> offered.
        let log = std::sync::Arc::new(Mutex::new(Vec::new()));
        let outcome = edge_step(Some(EdgeMode::Route), || Ok(Sink(log.clone(), false)), &entries, &items, &mut state, &|_| {}).await;
        assert!(matches!(outcome, EdgeOutcome::Sent { route: true }));
        assert_eq!(*log.lock().unwrap(), ["redirects 1", "stats 1"]);
        assert_eq!(state.counted, ["a"]);
        // workers.dev: sent, but no route to add.
        let mut state = fresh();
        assert!(matches!(edge_step(Some(EdgeMode::WorkersDev), || Ok(Sink(log.clone(), false)), &entries, &items, &mut state, &|_| {}).await, EdgeOutcome::Sent { route: false }));
        // A missing key or an unreachable Worker: failed, with why.
        let mut state = fresh();
        let outcome = edge_step::<Sink>(Some(EdgeMode::Route), || Err("no key".into()), &entries, &items, &mut state, &|_| {}).await;
        assert!(matches!(outcome, EdgeOutcome::Failed { ref message, route: true } if message == "no key"));
        assert!(matches!(edge_step(Some(EdgeMode::Route), || Ok(Sink(log.clone(), true)), &entries, &items, &mut state, &|_| {}).await, EdgeOutcome::Failed { .. }));
        assert!(state.counted.is_empty());
    }

    /// The download half of `AppTransfer`, the upload replaced by keeping
    /// what was downloaded.
    struct DownloadOnly<'a> {
        http: &'a HttpService,
        temp: PathBuf,
        got: Mutex<Vec<(String, String)>>,
    }

    impl import::ImportTransfer for DownloadOnly<'_> {
        async fn transfer(&self, item: &ImportItem) -> Result<Uploaded, String> {
            let (path, folder) = fetch(Some(self.http), None, &self.temp, item).await?;
            let bytes = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
            let _ = std::fs::remove_dir_all(folder.unwrap());
            self.got.lock().unwrap().push((item.file_name.clone(), bytes));
            Ok(Uploaded { link: format!("https://files.example.com/{}", item.file_name), key: item.file_name.clone() })
        }
    }

    /// A chibisafe v6 server from the bundled setup, whose listing gives
    /// every file at `http://chibisafe_server:8000/...`: the whole import
    /// lists it, downloads each file from the service's own address (with
    /// the key) and redirects the old links there too.
    #[tokio::test]
    async fn a_chibisafe_v6_import_downloads_internal_urls_from_the_services_address() {
        let (base, log) = serve(|request| match request.path() {
            "/api/v1/files" => Reply::json(404, r#"{"message":"Not found"}"#),
            "/api/files" => Reply::json(
                200,
                r#"{"count":2,"files":[
                    {"uuid":"u1","name":"Ab12.jpg","original":"holiday.jpg","size":5,"type":"image/jpeg","createdAt":"2025-01-02T03:04:05.000Z","url":"http://chibisafe_server:8000/Ab12.jpg"},
                    {"uuid":"u2","name":"Cd34 x.txt","original":"notes.txt","size":4,"type":"text/plain","createdAt":"2025-01-02T03:04:06.000Z","url":"http://chibisafe_server:8000/Cd34 x.txt"}
                ]}"#,
            ),
            "/Ab12.jpg" => Reply::text(200, "photo"),
            "/Cd34%20x.txt" => Reply::text(200, "text"),
            _ => Reply::json(404, "{}"),
        })
        .await;
        let api = HttpService::new(ImportService::Chibisafe, &base, "v6-key").unwrap();
        let items = import::list_items(ImportService::Chibisafe, &base, &api, &|_| {}).await.unwrap();
        assert_eq!(items.iter().map(|item| item.download.clone()).collect::<Vec<_>>(), [Download::Url(format!("{base}/Ab12.jpg")), Download::Url(format!("{base}/Cd34%20x.txt"))]);

        let temp = std::env::temp_dir().join(format!("aktar-import-v6-{}", crate::util::new_id()));
        let transfer = DownloadOnly { http: &api, temp: temp.clone(), got: Mutex::new(Vec::new()) };
        let mut state = import::ImportState::new(ImportService::Chibisafe, &base, "DEST");
        let result = import::run_import(&items, &mut state, &transfer, &|_| {}, &|_| {}, &AtomicBool::new(false)).await;
        let _ = std::fs::remove_dir_all(&temp);
        assert_eq!(result.failures, []);
        assert_eq!(result.progress, ImportProgress { imported: 2, failed: 0, total: 2 });
        assert_eq!(*transfer.got.lock().unwrap(), [("holiday.jpg".to_string(), "photo".to_string()), ("notes.txt".to_string(), "text".to_string())]);

        // Every request went to the service's own address, with the key.
        let sent = requests(&log);
        assert_eq!(sent.iter().map(|request| request.path().to_string()).collect::<Vec<_>>()[..2], ["/api/v1/files", "/api/files"]);
        assert_eq!(sent.len(), 4);
        assert!(sent.iter().all(|request| request.header("x-api-key") == Some("v6-key")));

        // The old links are redirected from the service's address as well.
        let (entries, _) = import::redirect_entries_counting(&base, &items, &state.done, &[]);
        assert_eq!(entries.iter().map(|entry| entry.old.clone()).collect::<Vec<_>>(), [format!("{base}/Ab12.jpg"), format!("{base}/Cd34%20x.txt")]);
    }

    #[test]
    fn records_keep_the_services_date_and_name() {
        let page = serde_json::json!({ "page": [{ "id": "cm1a", "name": "Kq3x9.png", "createdAt": "2025-03-04T10:20:30.000Z" }, { "id": "cm1b", "name": "b.png" }], "pages": 1 });
        let (items, _) = import::zipline_page(&page, "https://zip.example.com");
        let source = imported_source(ImportService::Zipline, &items[0]);
        assert_eq!(source, crate::uploads::ImportedSource { created_at: Some(1_741_083_630_000), source: "zipline".into(), name: "Zipline".into() });
        // No date from the service: the upload's own.
        assert_eq!(imported_source(ImportService::Zipline, &items[1]).created_at, None);
        assert_eq!(import::source_name("xbackbone"), Some("XBackBone"));
        assert_eq!(import::source_name("sharex"), None);
    }

    #[tokio::test]
    async fn the_token_goes_only_to_the_service() {
        let (base, log) = serve(|request| match request.path() {
            "/api/files" => Reply::json(200, r#"{"files":[],"count":0}"#),
            "/file.bin" => Reply { status: 302, content_type: "text/plain", body: String::new(), headers: vec![("Location".into(), "http://localhost:1/never".into())] },
            "/raw.bin" => Reply::text(200, "hello"),
            "/locked" | "/api/v1/locked" => Reply::json(401, "{}"),
            "/html" => Reply::text(200, "<html>"),
            _ => Reply::json(404, "{}"),
        })
        .await;
        let api = HttpService::new(ImportService::Chibisafe, &base, "secret-token").unwrap();
        assert_eq!(api.get_json("/api/files?page=1&limit=50").await.unwrap()["count"], 0);
        assert_eq!(api.get_json("/locked").await.unwrap_err(), t!("{0} refused the API token.", "chibisafe"));
        assert_eq!(api.get_json("/html").await.unwrap_err(), t!("This address doesn’t answer like {0}.", "chibisafe"));
        assert_eq!(api.get_json("/missing").await.unwrap_err(), t!("{0} answered with HTTP {1}.", "chibisafe", 404));
        let folder = std::env::temp_dir().join(format!("aktar-import-download-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        api.download(&format!("{base}/raw.bin"), &folder.join("a.bin")).await.unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("a.bin")).unwrap(), "hello");
        // A redirect to another host is followed without the token.
        assert!(api.download(&format!("{base}/file.bin"), &folder.join("b.bin")).await.is_err());
        let _ = std::fs::remove_dir_all(&folder);
        let sent = requests(&log);
        assert!(sent.iter().all(|request| request.header("x-api-key") == Some("secret-token")));
        assert_eq!(sent[0].header("accept"), Some("application/json"));

        // chibisafe v7: the key in x-api-key only, never Authorization; a
        // refused key says so, and v6's 404 on the v7 listing is no error.
        let before = requests(&log).len();
        assert_eq!(api.get_json_unless_missing("/api/v1/locked").await.unwrap_err(), t!("{0} refused the API token.", "chibisafe"));
        assert_eq!(api.get_json_unless_missing("/api/v1/files?limit=50&offset=0").await.unwrap(), None);
        for request in &requests(&log)[before..] {
            assert_eq!((request.header("x-api-key"), request.header("authorization")), (Some("secret-token"), None));
        }

        // Zipline's header, and none for another host.
        let zipline = HttpService::new(ImportService::Zipline, &base, "zip-token").unwrap();
        let _ = zipline.get_json("/api/files").await;
        assert_eq!(requests(&log).last().unwrap().header("authorization"), Some("zip-token"));
        let other = HttpService::new(ImportService::Zipline, "https://zip.example.com", "zip-token").unwrap();
        let before = requests(&log).len();
        let elsewhere = std::env::temp_dir().join(format!("aktar-import-other-{}", crate::util::new_id()));
        other.download(&format!("{base}/raw.bin"), &elsewhere).await.unwrap();
        let _ = std::fs::remove_file(&elsewhere);
        let last = requests(&log);
        assert_eq!(last.len(), before + 1);
        assert_eq!(last.last().unwrap().header("authorization"), None);
    }
}
