//! What Settings > Sync and the Library ask of history sync.

use serde::Serialize;
use tauri::State;

use super::{SyncGrant, SyncStatus};
use crate::core::SharedCore;

type Core<'a> = State<'a, SharedCore>;

#[tauri::command]
pub fn sync_status(core: Core) -> SyncStatus {
    super::status(&core)
}

/// A destination as the picker lists it: whether it can hold sync, and
/// why not.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncDestination {
    id: String,
    name: String,
    eligible: bool,
    reason: Option<String>,
}

#[tauri::command]
pub fn sync_destinations(core: Core) -> Vec<SyncDestination> {
    core.destinations
        .all()
        .into_iter()
        .map(|destination| {
            let reason = super::remote::eligible(&destination).err().map(super::reason_text);
            SyncDestination { id: destination.id, name: destination.name, eligible: reason.is_none(), reason }
        })
        .collect()
}

#[tauri::command]
pub fn sync_suggest_passphrase() -> String {
    super::crypto::suggest_passphrase()
}

/// Characters after normalizing, for the 12-character minimum.
#[tauri::command]
pub fn sync_passphrase_length(passphrase: String) -> usize {
    super::crypto::passphrase_length(&passphrase)
}

#[tauri::command]
pub async fn sync_inspect(core: Core<'_>, destination_id: String) -> Result<super::Inspection, String> {
    super::inspect(&core, &destination_id).await
}

#[tauri::command]
pub async fn sync_start(core: Core<'_>, destination_id: String, passphrase: String) -> Result<(), String> {
    super::start(&core, &destination_id, passphrase).await
}

#[tauri::command]
pub async fn sync_join(core: Core<'_>, destination_id: String, passphrase: String) -> Result<(), String> {
    super::join(&core, &destination_id, passphrase).await
}

#[tauri::command]
pub async fn sync_join_with_grant(core: Core<'_>, destination_id: String, grant: SyncGrant) -> Result<(), String> {
    super::join_with_grant(&core, &destination_id, grant).await
}

#[tauri::command]
pub async fn sync_enter_passphrase(core: Core<'_>, passphrase: String) -> Result<(), String> {
    super::enter_passphrase(&core, passphrase).await
}

#[tauri::command]
pub async fn sync_now(core: Core<'_>) -> Result<(), String> {
    super::sync_now(&core).await
}

#[tauri::command]
pub async fn sync_change_passphrase(core: Core<'_>, current: String, new: String) -> Result<(), String> {
    super::change_passphrase(&core, current, new).await
}

#[tauri::command]
pub async fn sync_remove_device(core: Core<'_>, device_id: String) -> Result<(), String> {
    super::remove_device(&core, &device_id).await
}

#[tauri::command]
pub async fn sync_turn_off(core: Core<'_>) -> Result<(), String> {
    super::turn_off(&core).await
}

#[tauri::command]
pub async fn sync_reset(core: Core<'_>) -> Result<(), String> {
    super::reset(&core).await
}

/// A device in Settings > Sync > Devices: this one first.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRow {
    id: String,
    name: String,
    platform: String,
    app: String,
    last_seen: Option<i64>,
    this_device: bool,
    left: bool,
}

#[tauri::command]
pub fn sync_devices(core: Core) -> Vec<DeviceRow> {
    let store = core.history.sync_store();
    let me = store.state().device_id.unwrap_or_default();
    let removed = store.removed_devices();
    let mut rows: Vec<DeviceRow> = store
        .devices()
        .into_iter()
        .filter(|device| !device.removed && !removed.contains_key(&device.id))
        .map(|device| DeviceRow {
            this_device: device.id == me,
            name: if device.name.is_empty() { crate::t!("Another device") } else { device.name },
            id: device.id,
            platform: device.platform,
            app: device.app,
            last_seen: device.last_seen,
            left: device.left,
        })
        .collect();
    rows.sort_by_key(|row| !row.this_device);
    rows
}

/// Whether deleting this destination turns sync off (Settings >
/// Destinations warns first).
#[tauri::command]
pub fn sync_holds(core: Core, destination_id: String) -> bool {
    super::is_sync_destination(&core, &destination_id)
}
