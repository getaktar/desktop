//! What the windows call for Aktar Edge: the destination form's Aktar Edge
//! section, its setup, update and remove dialog, and Set Up Cloudflare R2's
//! "Also set up Aktar Edge". The pasted Cloudflare token only passes
//! through these commands; the edge key never goes to a window.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

use super::installer::{self, Installer, Plan, Stage, StageState};
use super::moving::{self, MovePhase, MoveState};
use super::{admin, EdgeMode, EdgeNotify, VersionState};
use crate::core::{events, SharedCore};
use crate::credentials;
use crate::destinations::DestinationConfig;
use crate::t;

type Core<'a> = State<'a, SharedCore>;

/// Emitted while a setup, update or removal runs: `{stage, state}`.
pub const PROGRESS_EVENT: &str = "edge-progress";

#[derive(Clone, Serialize)]
struct ProgressPayload {
    stage: Stage,
    state: StageState,
}

fn destination(core: &SharedCore, id: &str) -> Result<DestinationConfig, String> {
    core.destinations.find(Some(id)).filter(|destination| destination.id == id).ok_or_else(|| t!("This upload’s destination was removed."))
}

fn progress(core: &SharedCore) -> impl Fn(Stage, StageState) + Send + Sync {
    let core = core.clone();
    move |stage, state| core.emit(PROGRESS_EVENT, ProgressPayload { stage, state })
}

/// "Open Cloudflare": the token page with Edge's permissions filled in.
#[tauri::command]
pub fn edge_open_token_page(app: tauri::AppHandle) -> Result<(), String> {
    app.opener().open_url(installer::token_url(), None::<&str>).map_err(|error| error.to_string())
}

/// "Turn on workers.dev": the dashboard's Workers & Pages.
#[tauri::command]
pub fn edge_open_workers_dashboard(app: tauri::AppHandle) -> Result<(), String> {
    app.opener().open_url(installer::WORKERS_DASHBOARD, None::<&str>).map_err(|error| error.to_string())
}

/// The token checked, and what the setup would do with it: the account
/// and the mode, with why.
#[tauri::command]
pub async fn edge_plan(core: Core<'_>, destination_id: String, token: String, account_id: Option<String>) -> Result<Plan, String> {
    let destination = destination(&core, &destination_id)?;
    check_setup(&core, &destination)?;
    installer::plan(&installer::Cloudflare::new(&token)?, &destination, account_id.as_deref()).await
}

/// The setup is offered for this destination, and no other destination's
/// Edge uses the Worker it would make. Checked before any request.
fn check_setup(core: &SharedCore, destination: &DestinationConfig) -> Result<(), String> {
    if !super::can_set_up(destination) {
        return Err(super::cannot_set_up_message(destination));
    }
    match moving::worker_conflict(destination, &core.destinations.all()) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// What a finished setup shows.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupResult {
    url: String,
    version: Option<String>,
    mode: EdgeMode,
    turnstile: bool,
}

/// Set Up Aktar Edge: steps 1 to 7 with the pasted token, progress as
/// `edge-progress` events.
#[tauri::command]
pub async fn edge_install(core: Core<'_>, destination_id: String, token: String, account_id: Option<String>) -> Result<SetupResult, String> {
    let core = core.inner().clone();
    let destination = destination(&core, &destination_id)?;
    check_setup(&core, &destination)?;
    let installer = Installer::new(&token)?;
    let plan = installer::plan(&installer.cloudflare, &destination, account_id.as_deref()).await?;
    // A non-R2 destination is the Worker's only origin, read with its
    // own keys (O4).
    let self_origin = if plan.sealed_keys {
        let keys = credentials::load(&destination.id).map_err(|error| error.to_string())?;
        Some(moving::origin_for(&destination, &keys)?)
    } else {
        None
    };
    let report = progress(&core);
    // Step 2's key is in the secure store before the upload.
    let key = installer::setup_key(credentials::load_edge_key(&destination.id), |key| credentials::save_edge_key(&destination.id, key).map_err(|error| error.to_string()))?;
    let result = async {
        let installed = installer.install(&destination, &plan, Some(key), self_origin, &report).await?;
        report(Stage::Save, StageState::Running);
        let saved = save(&core, &destination.id, &installed);
        report(Stage::Save, if saved.is_ok() { StageState::Done } else { StageState::Failed });
        saved.map(|()| installed)
    }
    .await;
    match result {
        Ok(installed) => Ok(SetupResult { url: installed.edge.url.clone(), version: installed.edge.version.clone(), mode: installed.edge.mode, turnstile: installed.turnstile }),
        Err(error) => {
            // Kept for the next run, unless the destination is gone.
            if !core.destinations.all().iter().any(|saved| saved.id == destination.id) {
                let _ = credentials::delete_edge_key(&destination.id);
            }
            Err(error)
        }
    }
}

/// Step 7: the key, then the `edge` object.
fn save(core: &SharedCore, id: &str, installed: &installer::Installed) -> Result<(), String> {
    credentials::save_edge_key(id, &installed.key).map_err(|error| error.to_string())?;
    let edge = installed.edge.clone();
    core.destinations.modify(id, move |destination| destination.edge = Some(edge)).ok_or_else(|| t!("This upload’s destination was removed."))?;
    super::events::setup_finished(core, id, installed.last_event);
    core.notify(events::DESTINATIONS_CHANGED);
    Ok(())
}

/// Update Edge: the bundled Worker, same bindings and key.
#[tauri::command]
pub async fn edge_update(core: Core<'_>, destination_id: String, token: String) -> Result<SetupResult, String> {
    let core = core.inner().clone();
    let destination = destination(&core, &destination_id)?;
    let Some((edge, key)) = super::edge_with_key(&destination) else {
        return Err(t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."));
    };
    let installer = Installer::new(&token)?;
    installer.cloudflare.verify().await?;
    let destinations = core.destinations.all();
    let state = move_state(&core, &destinations);
    let r2_bucket = moving::r2_binding_bucket(&destination, state.as_ref(), &destinations);
    let version = installer.update(&edge, &key, r2_bucket.as_deref(), &progress(&core)).await?;
    let updated = core.destinations.modify(&destination.id, |destination| {
        if let Some(edge) = &mut destination.edge {
            edge.version = Some(version.clone());
        }
    });
    core.notify(events::DESTINATIONS_CHANGED);
    let edge = updated.and_then(|destination| destination.edge).unwrap_or(edge);
    Ok(SetupResult { url: edge.url, version: Some(version), mode: edge.mode, turnstile: edge.turnstile_site_key.is_some() })
}

/// Remove Edge: what the setup made in the account (the database only
/// with `delete_data`), then the settings and key here.
#[tauri::command]
pub async fn edge_remove(core: Core<'_>, destination_id: String, token: String, delete_data: bool) -> Result<(), String> {
    let core = core.inner().clone();
    let destination = destination(&core, &destination_id)?;
    let Some(edge) = destination.edge.clone() else { return Ok(()) };
    let installer = Installer::new(&token)?;
    installer.cloudflare.verify().await?;
    installer.remove(&edge, delete_data, &progress(&core)).await?;
    forget(&core, &destination.id)
}

/// Add <old host> to Edge… (N4, route mode): a route for another
/// service's old host to the destination's Worker, kept in `edge.hosts`
/// so Remove Edge deletes it too. Progress as the `reach` stage.
#[tauri::command]
pub async fn edge_add_host(core: Core<'_>, destination_id: String, token: String, host: String) -> Result<(), String> {
    let core = core.inner().clone();
    let destination = destination(&core, &destination_id)?;
    let Some(edge) = destination.edge.clone() else { return Err(t!("This destination has no Aktar Edge.")) };
    let installer = Installer::new(&token)?;
    installer.cloudflare.verify().await?;
    let added = installer.add_host(&edge, &host, &progress(&core)).await?;
    core.destinations.modify(&destination.id, move |destination| {
        if let Some(edge) = &mut destination.edge {
            edge.hosts = super::with_edge_host(edge.hosts.take(), added);
        }
    });
    core.notify(events::DESTINATIONS_CHANGED);
    Ok(())
}

/// Forget Edge: this PC only; the Worker keeps running in the account.
#[tauri::command]
pub fn edge_forget(core: Core, destination_id: String) -> Result<(), String> {
    forget(&core, &destination_id)
}

fn forget(core: &SharedCore, id: &str) -> Result<(), String> {
    credentials::delete_edge_key(id).map_err(|error| error.to_string())?;
    core.destinations.modify(id, |destination| {
        // Long links go with it; the 7-day temporary link they fell back
        // to stays (docs/aktar-edge.md, "Remove").
        destination.edge = None;
    });
    super::events::forget(core, id);
    core.notify(events::DESTINATIONS_CHANGED);
    Ok(())
}

/// The Aktar Edge section's state line.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// The deployed version, when `info` answered.
    version: Option<String>,
    /// The one this app would update to.
    bundled_version: &'static str,
    state: VersionState,
    /// Why `info` didn't answer: "Edge doesn't answer".
    error: Option<String>,
    features: Vec<String>,
    /// The edge key is on this PC (a transfer without it, say).
    has_key: bool,
    /// "Also send to", from the Worker's config (none when it couldn't be
    /// read).
    send_to: Option<SendTo>,
}

/// The Worker's own notifications (E1, "Also send to").
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendTo {
    url: Option<String>,
    /// `ntfy` or `json`.
    format: String,
}

impl SendTo {
    fn new(config: &admin::Config) -> Self {
        Self { url: config.notify_url.clone(), format: send_format(config.notify_format.as_deref()).into() }
    }
}

/// The Worker's format for "Also send to": `json` unless it says `ntfy`,
/// as the Worker itself defaults (src/config.ts).
fn send_format(format: Option<&str>) -> &'static str {
    if format == Some("ntfy") {
        "ntfy"
    } else {
        "json"
    }
}

/// `GET /_aktar/v1/info` for the section, keeping the version it says.
#[tauri::command]
pub async fn edge_health(core: Core<'_>, destination_id: String) -> Result<Health, String> {
    let core = core.inner().clone();
    let destination = destination(&core, &destination_id)?;
    let Some(edge) = destination.edge.clone() else { return Err(t!("This destination has no Aktar Edge.")) };
    let key = credentials::load_edge_key(&destination.id);
    let has_key = key.is_some();
    match admin::info(&edge.url).await {
        Ok(info) => {
            remember_version(&core, &destination.id, &info.version);
            let send_to = match key {
                Some(key) => admin::Admin::new(&edge.url, &key)?.status().await.ok().map(|status| SendTo::new(&status.config)),
                None => None,
            };
            Ok(Health { state: super::version_state(Some(&info.version)), version: Some(info.version), bundled_version: super::WORKER_VERSION, error: None, features: info.features, has_key, send_to })
        }
        Err(error) => Ok(Health { version: edge.version.clone(), bundled_version: super::WORKER_VERSION, state: VersionState::Unknown, error: Some(error), features: Vec::new(), has_key, send_to: None }),
    }
}

/// The notification toggles and "Also send to": the Worker's config first
/// (`notifyUrl`, `notifyFormat`, `notifyKinds` from the same toggles), then
/// the toggles here. Nothing is saved when Edge can't take it.
#[tauri::command]
pub async fn edge_save_notifications(core: Core<'_>, destination_id: String, notify: EdgeNotify, send_to_url: Option<String>, send_to_format: String) -> Result<(), String> {
    let core = core.inner().clone();
    let destination = destination(&core, &destination_id)?;
    let Some((edge, key)) = super::edge_with_key(&destination) else {
        return Err(if destination.edge.is_some() {
            t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one.")
        } else {
            t!("This destination has no Aktar Edge.")
        });
    };
    let fields = config_fields(&notify, send_to_url.as_deref(), &send_to_format)?;
    admin::Admin::new(&edge.url, &key)?.put_config(fields).await?;
    let notify = (notify != EdgeNotify::default()).then_some(notify);
    core.destinations.modify(&destination.id, move |destination| {
        if let Some(edge) = &mut destination.edge {
            edge.notify = notify;
        }
    });
    core.notify(events::DESTINATIONS_CHANGED);
    Ok(())
}

/// `PUT config`'s body: an https URL or null, `ntfy` or `json`, the kinds.
pub fn config_fields(notify: &EdgeNotify, url: Option<&str>, format: &str) -> Result<serde_json::Value, String> {
    let url = url.map(str::trim).filter(|url| !url.is_empty());
    if let Some(url) = url {
        let parsed = url::Url::parse(url).map_err(|_| t!("The notify URL must start with https://."))?;
        if parsed.scheme() != "https" || parsed.host_str().is_none_or(str::is_empty) {
            return Err(t!("The notify URL must start with https://."));
        }
    }
    let format = if format == "json" { "json" } else { "ntfy" };
    Ok(serde_json::json!({ "notifyUrl": url, "notifyFormat": format, "notifyKinds": notify.kinds() }))
}

/// Views, downloads and the first view of uploads on destinations with
/// Edge (the Library's details and Table view), by record id. Records
/// elsewhere are left out.
#[tauri::command]
pub async fn edge_stats(core: Core<'_>, record_ids: Vec<String>) -> Result<std::collections::HashMap<String, super::stats::RecordViews>, String> {
    let core = core.inner().clone();
    let records: Vec<crate::history::UploadRecord> = record_ids.iter().take(2000).filter_map(|id| core.history.get(id)).collect();
    Ok(super::stats::views(&core, &records).await)
}

// MARK: - Download limits (E2)

/// Emitted when the tray asks the panel for Upload with a Download Limit…
pub const LIMITED_UPLOAD_REQUESTED: &str = "edge-limited-upload-requested";

/// Set when the tray asked, until the panel takes it.
static LIMITED_UPLOAD_REQUESTED_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The tray's Upload with a Download Limit…: the panel opens and asks.
pub fn request_limited_upload(app: &tauri::AppHandle) {
    LIMITED_UPLOAD_REQUESTED_FLAG.store(true, std::sync::atomic::Ordering::SeqCst);
    crate::panel::show(app);
    crate::core::core(app).notify(LIMITED_UPLOAD_REQUESTED);
}

/// Whether the tray asked since the panel last looked.
#[tauri::command]
pub fn edge_take_limited_upload_request() -> bool {
    LIMITED_UPLOAD_REQUESTED_FLAG.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// What Upload with a Download Limit… made: a link per file that went up,
/// and the files that didn't with why.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitedUploads {
    uploads: Vec<super::links::LimitedUpload>,
    failed: Vec<LimitedFailure>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitedFailure {
    filename: String,
    message: String,
}

/// Upload with a Download Limit…: each file straight to a new limited
/// key, its limit registered. The window copies the links.
#[tauri::command]
pub async fn edge_upload_limited(core: Core<'_>, destination_id: String, paths: Vec<String>, downloads: u32) -> Result<LimitedUploads, String> {
    let core = core.inner().clone();
    if !super::links::valid_downloads(downloads) {
        return Err(t!("Downloads must be 1 to 100."));
    }
    let context = super::links::EdgeContext::new(&core, &destination_id)?;
    let mut answer = LimitedUploads { uploads: Vec::new(), failed: Vec::new() };
    for path in paths.iter().map(std::path::PathBuf::from).filter(|path| path.is_file()) {
        let filename = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        match super::links::upload_limited(&core, &context, &path, &filename, downloads).await {
            Ok(upload) => answer.uploads.push(upload),
            Err(message) => answer.failed.push(LimitedFailure { filename, message }),
        }
    }
    Ok(answer)
}

/// Limited Link… in the Library: a limited copy of the upload; its link.
#[tauri::command]
pub async fn edge_limited_link(core: Core<'_>, record_id: String, downloads: u32) -> Result<String, String> {
    let core = core.inner().clone();
    let record = core.history.get(&record_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    super::links::limited_link(&core, &record, downloads).await
}

/// Edge links in the Library's details, with the remaining downloads.
#[tauri::command]
pub async fn edge_record_links(core: Core<'_>, record_id: String) -> Result<super::links::RecordLinks, String> {
    let core = core.inner().clone();
    let Some(record) = core.history.get(&record_id) else { return Ok(Default::default()) };
    Ok(super::links::record_links(&core, &record).await)
}

/// Close: the limit taken away and the copy deleted, or the long link
/// revoked.
#[tauri::command]
pub async fn edge_close_link(core: Core<'_>, record_id: String, link_id: String) -> Result<(), String> {
    let core = core.inner().clone();
    super::links::close(&core, &record_id, &link_id).await
}

// MARK: - Long private links (E3)

/// Copy Temporary Link › Valid for 30 Days, 1 Year or Until a Date…: a
/// long link ending at `expires` (Unix seconds), listed in Edge links.
#[tauri::command]
pub async fn edge_long_link(core: Core<'_>, record_id: String, expires: i64) -> Result<String, String> {
    let core = core.inner().clone();
    let record = core.history.get(&record_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    super::links::long_link(&core, &record, expires).await
}

/// The Link picker's 30 days or 1 year (`days`), or none: uploads copy a
/// long link, with the 7-day temporary link kept as the fallback for an
/// older app or an Edge that can't be reached.
#[tauri::command]
pub fn set_destination_edge_link(core: Core, id: String, days: Option<u32>) {
    let days = days.filter(|days| *days == 30 || *days == 365);
    core.destinations.modify(&id, |destination| {
        let Some(edge) = &mut destination.edge else { return };
        edge.link_days = days;
        if days.is_some() {
            destination.temporary_link = Some(super::PRESIGNED_MAX_SECONDS);
        }
    });
    core.notify(events::DESTINATIONS_CHANGED);
}

// MARK: - Comments and reactions (E4)

/// The Edge section's "Comments and reactions on new share pages".
#[tauri::command]
pub fn set_destination_edge_comments(core: Core, id: String, on: bool) {
    core.destinations.modify(&id, |destination| {
        if let Some(edge) = &mut destination.edge {
            edge.comments = on.then_some(true);
        }
    });
    core.notify(events::DESTINATIONS_CHANGED);
}

/// The Library details' Comments and Reactions for the record's page.
#[tauri::command]
pub async fn edge_page_feedback(core: Core<'_>, record_id: String) -> Result<super::feedback::PageFeedback, String> {
    let core = core.inner().clone();
    let record = core.history.get(&record_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    super::feedback::feedback(&core, &record).await
}

/// The Comments and Reactions toggle.
#[tauri::command]
pub async fn edge_set_page_feedback(core: Core<'_>, record_id: String, on: bool) -> Result<(), String> {
    let core = core.inner().clone();
    let record = core.history.get(&record_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    super::feedback::set(&core, &record, on).await
}

/// Delete on one of the page's comments.
#[tauri::command]
pub async fn edge_delete_comment(core: Core<'_>, record_id: String, comment_id: i64) -> Result<(), String> {
    let core = core.inner().clone();
    let record = core.history.get(&record_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    super::feedback::delete_comment(&core, &record, comment_id).await
}

// MARK: - Same links, different bucket (O4)

/// Emitted while Move and Keep Links copies: `moving::CopyProgress`.
pub const MOVE_PROGRESS_EVENT: &str = "edge-move-progress";
/// Emitted when edge-move.json changes or a move starts or stops.
pub const MOVE_CHANGED_EVENT: &str = "edge-move-changed";

/// One move at a time; Cancel stops the one running.
static MOVE_RUNNING: AtomicBool = AtomicBool::new(false);
static MOVE_CANCEL: AtomicBool = AtomicBool::new(false);

/// Clears `MOVE_RUNNING` however the move ends.
struct RunningMove;

impl Drop for RunningMove {
    fn drop(&mut self) {
        MOVE_RUNNING.store(false, Ordering::SeqCst);
    }
}

fn state_file(core: &SharedCore) -> Result<moving::StateFile, String> {
    use tauri::Manager;
    let directory = core.app.path().app_local_data_dir().map_err(|error| error.to_string())?;
    Ok(moving::StateFile::new(&directory))
}

/// The move this PC started, while both destinations are there.
fn move_state(core: &SharedCore, destinations: &[DestinationConfig]) -> Option<MoveState> {
    moving::live_state(state_file(core).ok()?.load(), destinations)
}

/// Whether the Aktar Edge section offers Set Up Aktar Edge on this
/// destination, or why not; none for kinds without the section.
#[tauri::command]
pub fn edge_setup_option(core: Core, destination_id: String) -> Option<moving::SetupOption> {
    let destinations = core.destinations.all();
    destinations.iter().find(|destination| destination.id == destination_id).and_then(|destination| moving::setup_option_among(destination, &destinations))
}

/// A destination the move's picker lists, disabled with why.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveTarget {
    id: String,
    name: String,
    problem: Option<String>,
}

/// Every other destination for Move and Keep Links' picker.
#[tauri::command]
pub fn edge_move_targets(core: Core, destination_id: String) -> Vec<MoveTarget> {
    core.destinations
        .all()
        .into_iter()
        .filter(|destination| destination.id != destination_id)
        .map(|destination| MoveTarget { problem: moving::target_problem(&destination, &destination_id).map(moving::TargetProblem::message), id: destination.id, name: destination.name })
        .collect()
}

/// The saved move as the Edge sections show it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveStateView {
    #[serde(flatten)]
    state: MoveState,
    /// Copying right now (else it waits for Continue Move…).
    running: bool,
}

#[tauri::command]
pub fn edge_move_state(core: Core) -> Option<MoveStateView> {
    let destinations = core.destinations.all();
    move_state(&core, &destinations).map(|state| MoveStateView { state, running: MOVE_RUNNING.load(Ordering::SeqCst) })
}

/// How a run of the move ended.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveOutcome {
    #[serde(flatten)]
    result: moving::CopyResult,
    /// The target took over (else: cancelled, or some files failed and
    /// Try Again copies the rest).
    finished: bool,
}

/// Move and Keep Links… and Continue Move…: the target in front of the
/// Worker's origins, every object copied, then (when nothing failed) the
/// target takes over. Progress comes as `edge-move-progress` events.
#[tauri::command]
pub async fn edge_move_start(core: Core<'_>, source_id: String, target_id: String) -> Result<MoveOutcome, String> {
    if MOVE_RUNNING.swap(true, Ordering::SeqCst) {
        return Err(t!("A move is already running."));
    }
    let _running = RunningMove;
    MOVE_CANCEL.store(false, Ordering::SeqCst);
    let core = core.inner().clone();
    core.notify(MOVE_CHANGED_EVENT);
    let outcome = run_move(&core, &source_id, &target_id).await;
    drop(_running);
    core.notify(MOVE_CHANGED_EVENT);
    outcome
}

async fn run_move(core: &SharedCore, source_id: &str, target_id: &str) -> Result<MoveOutcome, String> {
    let source = destination(core, source_id)?;
    let target = destination(core, target_id)?;
    if !moving::can_move(&source) {
        return Err(t!("This destination has no Aktar Edge."));
    }
    if let Some(problem) = moving::target_problem(&target, &source.id) {
        return Err(problem.message());
    }
    let Some((edge, key)) = super::edge_with_key(&source) else {
        return Err(t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."));
    };
    let source_keys = credentials::load(&source.id).map_err(|error| error.to_string())?;
    let target_keys = credentials::load(&target.id).map_err(|error| error.to_string())?;
    let origin = moving::origin_for(&target, &target_keys)?;

    // Step 2: the target first, what's read now as the fallback.
    let admin = admin::Admin::new(&edge.url, &key)?;
    let current = admin.origins().await?;
    admin.put_origins(&moving::move_origins(origin, &current.origins, current.r2)).await?;
    let file = state_file(core)?;
    let state = file
        .load()
        .filter(|state| state.source_id == source.id && state.target_id == target.id && state.phase == MovePhase::Copying)
        .unwrap_or_else(|| MoveState { source_id: source.id.clone(), target_id: target.id.clone(), phase: MovePhase::Copying, started_at: crate::util::now_millis() / 1000 });
    file.save(&state);
    core.notify(MOVE_CHANGED_EVENT);

    // Step 3.
    let temp = std::env::temp_dir().join("Aktar").join(format!("edge-move-{}", crate::util::new_id()));
    let store = moving::S3MoveStore { source: crate::storage::S3Provider::new(source.clone(), source_keys), target: crate::storage::S3Provider::new(target.clone(), target_keys), temp: temp.clone() };
    let reporter = core.clone();
    let report = move |progress: moving::CopyProgress| reporter.emit(MOVE_PROGRESS_EVENT, progress);
    let result = moving::copy_objects(&store, &report, &MOVE_CANCEL).await;
    let _ = std::fs::remove_dir_all(&temp);
    let result = result?;
    if result.cancelled || result.progress.failed > 0 {
        return Ok(MoveOutcome { result, finished: false });
    }

    // Step 4, with the destinations as they are now.
    let source = destination(core, source_id)?;
    let target = destination(core, target_id)?;
    moving::finish(&source, &target, &state, &CoreFinish { core, file: &file })?;
    core.notify(events::DESTINATIONS_CHANGED);
    core.notify(events::HISTORY_CHANGED);
    core.notify(crate::library::events::LIBRARY_CHANGED);
    Ok(MoveOutcome { result, finished: true })
}

/// Finishing a move on this PC.
struct CoreFinish<'a> {
    core: &'a SharedCore,
    file: &'a moving::StateFile,
}

impl moving::FinishDeps for CoreFinish<'_> {
    fn save_destination(&self, destination: DestinationConfig) {
        self.core.destinations.update(destination);
    }

    fn move_edge_key(&self, from: &str, to: &str) -> Result<(), String> {
        let key = credentials::load_edge_key(from).ok_or_else(|| t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."))?;
        credentials::save_edge_key(to, &key).map_err(|error| error.to_string())?;
        credentials::delete_edge_key(from).map_err(|error| error.to_string())
    }

    fn repoint_records(&self, from: &str, target: &DestinationConfig) {
        self.core.history.repoint_destination(from, target);
        self.core.edge_links.repoint_destination(from, &target.id);
        self.core.edge_events.rename(from, &target.id);
    }

    fn save_state(&self, state: &MoveState) {
        self.file.save(state);
    }

    fn default_id(&self) -> Option<String> {
        self.core.destinations.default_destination().map(|destination| destination.id)
    }

    fn set_default(&self, id: &str) {
        self.core.destinations.set_default(id);
    }
}

/// Cancel on the move's sheet: it stops after the files being copied.
#[tauri::command]
pub fn edge_move_cancel() {
    MOVE_CANCEL.store(true, Ordering::SeqCst);
}

/// Stop Reading the Old Bucket: the target alone in the Worker's origins,
/// and the move forgotten.
#[tauri::command]
pub async fn edge_move_stop_reading(core: Core<'_>) -> Result<(), String> {
    let core = core.inner().clone();
    let destinations = core.destinations.all();
    let file = state_file(&core)?;
    let Some(state) = move_state(&core, &destinations).filter(|state| state.phase == MovePhase::Finished) else {
        file.clear();
        core.notify(MOVE_CHANGED_EVENT);
        return Ok(());
    };
    let target = destination(&core, &state.target_id)?;
    let Some((edge, key)) = super::edge_with_key(&target) else {
        return Err(t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."));
    };
    let keys = credentials::load(&target.id).map_err(|error| error.to_string())?;
    let origin = moving::origin_for(&target, &keys)?;
    admin::Admin::new(&edge.url, &key)?.put_origins(&[origin]).await?;
    file.clear();
    core.notify(MOVE_CHANGED_EVENT);
    Ok(())
}

/// Keeps the version `info` said, when it changed.
pub fn remember_version(core: &SharedCore, id: &str, version: &str) {
    let current = core.destinations.find(Some(id)).and_then(|destination| destination.edge).and_then(|edge| edge.version);
    if current.as_deref() == Some(version) || super::parse_version(version).is_none() {
        return;
    }
    core.destinations.modify(id, |destination| {
        if let Some(edge) = &mut destination.edge {
            edge.version = Some(version.to_string());
        }
    });
    core.notify(events::DESTINATIONS_CHANGED);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn also_send_to_defaults_to_json_like_the_worker() {
        assert_eq!(send_format(None), "json");
        assert_eq!(send_format(Some("json")), "json");
        assert_eq!(send_format(Some("ntfy")), "ntfy");
        assert_eq!(send_format(Some("other")), "json");
    }

    #[test]
    fn config_fields_follow_the_toggles() {
        let notify = EdgeNotify { first_view: None, limit: Some(false), comments: None };
        let fields = config_fields(&notify, Some(" https://ntfy.sh/my-topic "), "ntfy").unwrap();
        assert_eq!(fields, serde_json::json!({ "notifyUrl": "https://ntfy.sh/my-topic", "notifyFormat": "ntfy", "notifyKinds": ["first_view", "comment"] }));
        // Empty clears it; anything but json is ntfy.
        let fields = config_fields(&EdgeNotify::default(), Some(""), "json").unwrap();
        assert_eq!((fields["notifyUrl"].clone(), fields["notifyFormat"].clone()), (serde_json::Value::Null, "json".into()));
        assert_eq!(config_fields(&EdgeNotify::default(), None, "xml").unwrap()["notifyFormat"], "ntfy");
        // Only https.
        assert_eq!(config_fields(&notify, Some("http://ntfy.sh/x"), "ntfy").unwrap_err(), t!("The notify URL must start with https://."));
        assert!(config_fields(&notify, Some("ntfy.sh/x"), "ntfy").is_err());
    }
}
