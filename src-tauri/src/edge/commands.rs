//! What the windows call for Aktar Edge: the destination form's Aktar Edge
//! section, its setup, update and remove dialog, and Set Up Cloudflare R2's
//! "Also set up Aktar Edge". The pasted Cloudflare token only passes
//! through these commands; the edge key never goes to a window.

use serde::Serialize;
use tauri::State;
use tauri_plugin_opener::OpenerExt;

use super::installer::{self, Installer, Plan, Stage, StageState};
use super::{admin, EdgeMode, VersionState};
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
}

/// `GET /_aktar/v1/info` for the section, keeping the version it says.
#[tauri::command]
pub async fn edge_health(core: Core<'_>, destination_id: String) -> Result<Health, String> {
    let core = core.inner().clone();
    let destination = destination(&core, &destination_id)?;
    let Some(edge) = destination.edge.clone() else { return Err(t!("This destination has no Aktar Edge.")) };
    let has_key = credentials::load_edge_key(&destination.id).is_some();
    match admin::info(&edge.url).await {
        Ok(info) => {
            remember_version(&core, &destination.id, &info.version);
            Ok(Health { state: super::version_state(Some(&info.version)), version: Some(info.version), bundled_version: super::WORKER_VERSION, error: None, features: info.features, has_key })
        }
        Err(error) => Ok(Health { version: edge.version.clone(), bundled_version: super::WORKER_VERSION, state: VersionState::Unknown, error: Some(error), features: Vec::new(), has_key }),
    }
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
