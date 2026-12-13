//! What the windows call for Aktar Edge: the destination form's Aktar Edge
//! section, its setup, update and remove dialog, and Set Up Cloudflare R2's
//! "Also set up Aktar Edge". The pasted Cloudflare token only passes
//! through these commands; the edge key never goes to a window.

use serde::Serialize;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

use super::installer::{self, Installer, Plan, Stage, StageState};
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
    if !super::can_set_up(&destination) {
        return Err(t!("Aktar Edge needs a Cloudflare R2 destination."));
    }
    installer::plan(&installer::Cloudflare::new(&token)?, &destination, account_id.as_deref()).await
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
    if !super::can_set_up(&destination) {
        return Err(t!("Aktar Edge needs a Cloudflare R2 destination."));
    }
    let installer = Installer::new(&token)?;
    let plan = installer::plan(&installer.cloudflare, &destination, account_id.as_deref()).await?;
    let report = progress(&core);
    let key = credentials::load_edge_key(&destination.id);
    let installed = installer.install(&destination, &plan, key, &report).await?;
    report(Stage::Save, StageState::Running);
    let saved = save(&core, &destination.id, &installed);
    report(Stage::Save, if saved.is_ok() { StageState::Done } else { StageState::Failed });
    saved?;
    Ok(SetupResult { url: installed.edge.url.clone(), version: installed.edge.version.clone(), mode: installed.edge.mode, turnstile: installed.turnstile })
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
    let version = installer.update(&destination, &edge, &key, &progress(&core)).await?;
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
        Self { url: config.notify_url.clone(), format: config.notify_format.clone().filter(|format| format == "json").unwrap_or_else(|| "ntfy".into()) }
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
