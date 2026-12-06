//! History sync (the Mac repo's docs/history-sync.md): upload history and
//! the Library data that hangs off it follow the user across their
//! devices through storage they already own, encrypted with a key made
//! from a passphrase only they know. Nothing goes to an Aktar server.
//!
//! - `crypto`: passphrase, keys, the AKS1 envelope;
//! - `format`: `sync.json`, file names, segments, snapshots, `device.aks`;
//! - `merge`: parts, stamps, last writer wins, the first sync's dedupe;
//! - `store`: the sync tables and the bridge to the history;
//! - `remote`: the storage as sync needs it;
//! - `engine`: one sync, setup and management;
//! - this module: the service the app runs (key in the credential store,
//!   schedule, status) and `commands` for the windows.

pub mod commands;
pub mod crypto;
pub mod engine;
pub mod fingerprint;
pub mod format;
pub mod merge;
pub mod remote;
pub mod store;
#[cfg(test)]
mod tests;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::core::{events, Core, SharedCore};
use crate::t;
use engine::{Engine, Me, Report, SyncError};
use remote::BackendRemote;
use store::{LocalDestination, Pause, Resolver};

/// The vectors shared with the Mac and mobile apps
/// (docs/sync-vectors.json, a copy of the Mac repo's docs/sync/vectors.json).
#[cfg(test)]
pub const VECTORS_JSON: &str = include_str!("../../../docs/sync-vectors.json");

/// Events the windows listen to.
pub mod sync_events {
    /// The status line changed (`SyncStatus`).
    pub const SYNC_CHANGED: &str = "sync-changed";
}

/// When syncs run (docs/history-sync.md, "When it runs").
const FIRST_DELAY: Duration = Duration::from_secs(10);
const INTERVAL: Duration = Duration::from_secs(15 * 60);
const AFTER_CHANGE: Duration = Duration::from_secs(30);
const AFTER_FIRST_CHANGE: Duration = Duration::from_secs(120);
/// Retries after a failure: 1, 5, 15, 15... minutes.
const BACKOFF_MINUTES: [u64; 3] = [1, 5, 15];

/// What the key entry in the credential store holds: the derived data
/// key, never the passphrase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncGrant {
    pub id: String,
    pub epoch: u32,
    /// base64url of the 32-byte data key.
    pub key: String,
}

impl SyncGrant {
    pub fn key(&self) -> Option<crypto::Key> {
        crypto::key_from_base64url(&self.key)
    }
}

/// What the status line shows, beyond the stored state.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notices {
    /// Another device writes files of a newer version.
    pub newer: bool,
    /// Devices whose sync data couldn't be read (names).
    pub damaged: Vec<String>,
    /// A device whose clock is ahead, and by about how many hours.
    pub clock_device: Option<String>,
    pub clock_hours: Option<i64>,
    /// This device now syncs as a new device (its data was copied).
    pub cloned: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub enabled: bool,
    pub destination_id: Option<String>,
    pub destination_name: Option<String>,
    /// "off", "ok", "running", "offline", "error", "paused".
    pub state: &'static str,
    pub last_sync_at: Option<i64>,
    pub error: Option<String>,
    /// When a failed sync is tried again (Unix milliseconds).
    pub retry_at: Option<i64>,
    pub pause: Option<Pause>,
    /// "Merging N uploads from M devices...", during a first sync.
    pub merging: Option<(usize, usize)>,
    pub notices: Notices,
    pub device_id: Option<String>,
}

#[derive(Default)]
struct Runtime {
    running: bool,
    error: Option<String>,
    offline: bool,
    failures: usize,
    retry_at: Option<i64>,
    notices: Notices,
    merging: Option<(usize, usize)>,
}

pub struct SyncService {
    /// One sync at a time.
    lock: tokio::sync::Mutex<()>,
    runtime: Mutex<Runtime>,
    poke: tokio::sync::Notify,
    wake: tokio::sync::Notify,
    /// The key as last read from or written to the credential store.
    key: Mutex<Option<Option<SyncGrant>>>,
}

impl Default for SyncService {
    fn default() -> Self {
        Self {
            lock: tokio::sync::Mutex::new(()),
            runtime: Mutex::new(Runtime::default()),
            poke: tokio::sync::Notify::new(),
            wake: tokio::sync::Notify::new(),
            key: Mutex::new(None),
        }
    }
}

impl SyncService {
    /// A local change to the history or the Library: a sync 30 seconds
    /// after the last one, at most 2 minutes after the first.
    pub fn changed(&self) {
        self.poke.notify_one();
    }
}

/// Whether sync is on here: the Library keeps its tombstones for good.
pub fn is_enabled(core: &Core) -> bool {
    core.history.sync_store().state().enabled
}

/// This computer's name, for the devices list.
pub fn device_name() -> String {
    let name = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|name| name.trim().to_string()))
        .filter(|name| !name.trim().is_empty());
    name.unwrap_or_else(|| if cfg!(target_os = "linux") { "Linux".into() } else { "Windows PC".into() })
}

fn me(core: &Core) -> Me {
    Me { name: device_name(), app: core.app.package_info().version.to_string() }
}

pub fn resolver(core: &Core) -> Resolver {
    Resolver {
        locals: core.destinations.all().iter().map(LocalDestination::of).collect(),
        directory: core.history.sync_store().directory(),
    }
}

fn remote_for(core: &Core, destination_id: &str) -> Result<BackendRemote, String> {
    let destination = core
        .destinations
        .all()
        .into_iter()
        .find(|destination| destination.id.eq_ignore_ascii_case(destination_id))
        .ok_or_else(|| t!("The sync destination was removed from this device. Turn sync on again to pick another."))?;
    if let Err(reason) = remote::eligible(&destination) {
        return Err(reason_text(reason));
    }
    let credentials = match crate::credentials::load(&destination.id) {
        Ok(credentials) => credentials,
        Err(_) if destination.kind().credentials() == crate::destinations::CredentialStyle::None => Default::default(),
        Err(error) => return Err(error.to_string()),
    };
    let backend = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    Ok(BackendRemote::new(backend))
}

fn reason_text(reason: &str) -> String {
    match reason {
        "list" => t!("Can’t list files"),
        _ => t!("Can’t read files back"),
    }
}

fn destination_name(core: &Core, id: &str) -> String {
    core.destinations.all().into_iter().find(|destination| destination.id.eq_ignore_ascii_case(id)).map(|destination| destination.name).unwrap_or_default()
}

pub fn error_text(core: &Core, destination_id: &str, error: &SyncError) -> String {
    let name = destination_name(core, destination_id);
    match error {
        SyncError::Remote(error) => t!("Can’t reach {0}: {1}.", name, error.message.trim_end_matches('.')),
        SyncError::Database(message) => message.clone(),
        SyncError::Paused(pause) => pause_text(pause),
        SyncError::WrongPassphrase => t!("That passphrase doesn’t match the one set on your other devices."),
        SyncError::Exists => t!("Another device started History Sync in {0} a moment ago. Join it instead.", name),
        SyncError::Missing => t!("Sync was reset on another device."),
        SyncError::CantWrite(message) => t!("Aktar can’t write to {0}: {1}.", name, message.trim_end_matches('.')),
        SyncError::Newer => t!("This sync was set up by a newer version of Aktar. Update Aktar to use it."),
        SyncError::Damaged => t!("The sync data in {0} is damaged.", name),
    }
}

fn pause_text(pause: &Pause) -> String {
    match pause {
        Pause::PassphraseChanged { by: Some(device) } => t!("The sync passphrase was changed on {0}. Enter the new passphrase.", device),
        Pause::PassphraseChanged { by: None } => t!("The sync passphrase was changed on another device. Enter the new passphrase."),
        Pause::Reset => t!("Sync was reset on another device."),
        Pause::Removed { by: Some(device) } => t!("This device was removed from History Sync on {0}.", device),
        Pause::Removed { by: None } => t!("This device was removed from History Sync on another device."),
        Pause::Newer => t!("This sync was set up by a newer version of Aktar. Update Aktar to use it."),
        Pause::Damaged => t!("The sync data is damaged. Delete the sync data and turn sync on again."),
        Pause::DestinationGone => t!("The sync destination was removed from this device. Turn sync on again to pick another."),
        Pause::KeyMissing => t!("Enter the sync passphrase again: the key isn’t in this computer’s credential store any more."),
    }
}

pub fn status(core: &Core) -> SyncStatus {
    let state = core.history.sync_store().state();
    let runtime = core.sync.runtime.lock().unwrap();
    let mut pause = state.pause.clone();
    if state.enabled && pause.is_none() && load_key(core).is_none() {
        pause = Some(Pause::KeyMissing);
    }
    let names: std::collections::HashMap<String, String> = core.history.sync_store().devices().into_iter().map(|device| (device.id, device.name)).collect();
    let mut notices = runtime.notices.clone();
    notices.damaged = state.damaged.keys().map(|device| names.get(device).cloned().filter(|name| !name.is_empty()).unwrap_or_else(|| t!("Another device"))).collect();
    let label = if !state.enabled {
        "off"
    } else if pause.is_some() {
        "paused"
    } else if runtime.running {
        "running"
    } else if runtime.offline {
        "offline"
    } else if runtime.error.is_some() {
        "error"
    } else {
        "ok"
    };
    SyncStatus {
        enabled: state.enabled,
        destination_name: state.destination_id.as_deref().map(|id| destination_name(core, id)),
        destination_id: state.destination_id.clone(),
        state: label,
        last_sync_at: state.last_sync_at,
        error: runtime.error.clone(),
        retry_at: runtime.retry_at,
        pause,
        merging: runtime.merging,
        notices,
        device_id: state.device_id.clone(),
    }
}

fn announce(core: &Core) {
    core.emit(sync_events::SYNC_CHANGED, status(core));
}

/// Runs a sync now (Sync Now, the schedule), one at a time.
pub async fn sync_now(core: &Core) -> Result<(), String> {
    let _guard = core.sync.lock.lock().await;
    run_locked(core).await
}

async fn run_locked(core: &Core) -> Result<(), String> {
    let store = core.history.sync_store();
    let state = store.state();
    if !state.enabled || state.pause.is_some() {
        return Ok(());
    }
    let destination_id = state.destination_id.clone().unwrap_or_default();
    if !core.destinations.all().iter().any(|destination| destination.id.eq_ignore_ascii_case(&destination_id)) {
        store.update_state(|state| state.pause = Some(Pause::DestinationGone));
        announce(core);
        return Err(pause_text(&Pause::DestinationGone));
    }
    let Some(key) = load_key(core).and_then(|grant| grant.key()) else {
        announce(core);
        return Err(pause_text(&Pause::KeyMissing));
    };
    if !crate::win32::is_online() {
        core.sync.runtime.lock().unwrap().offline = true;
        announce(core);
        return Err(t!("Waiting for the network"));
    }
    let remote = remote_for(core, &destination_id)?;
    {
        let mut runtime = core.sync.runtime.lock().unwrap();
        runtime.running = true;
        runtime.offline = false;
        runtime.merging = (!state.first_sync_done).then(|| (store.record_count().max(core.history.count()), store.devices().len().max(1)));
    }
    announce(core);
    let mut engine = Engine { store: &store, remote: &remote, key, resolver: resolver(core), me: me(core), now: crate::util::now_millis() };
    let result = engine.run().await;
    let message = {
        let mut runtime = core.sync.runtime.lock().unwrap();
        runtime.running = false;
        runtime.merging = None;
        match &result {
            Ok(report) => {
                runtime.error = None;
                runtime.failures = 0;
                runtime.retry_at = None;
                runtime.notices.newer = report.newer;
                runtime.notices.cloned |= report.cloned;
                match &report.clock_ahead {
                    Some((device, millis)) => {
                        runtime.notices.clock_device = Some(device.clone());
                        runtime.notices.clock_hours = Some((millis + 1_800_000) / 3_600_000);
                    }
                    None => {
                        runtime.notices.clock_device = None;
                        runtime.notices.clock_hours = None;
                    }
                }
                None
            }
            Err(SyncError::Paused(_)) => None,
            Err(error) => {
                let text = error_text(core, &destination_id, error);
                runtime.error = Some(text.clone());
                runtime.failures += 1;
                let minutes = BACKOFF_MINUTES[(runtime.failures - 1).min(BACKOFF_MINUTES.len() - 1)];
                runtime.retry_at = Some(crate::util::now_millis() + minutes as i64 * 60_000);
                Some(text)
            }
        }
    };
    if let Some(device) = core.sync.runtime.lock().unwrap().notices.clock_device.clone() {
        let name = store.devices().into_iter().find(|known| known.id == device).map(|known| known.name).unwrap_or(device);
        core.sync.runtime.lock().unwrap().notices.clock_device = Some(name);
    }
    if let Ok(report) = &result {
        apply_report(core, report);
    }
    store.update_state(|state| state.last_error = message.clone());
    announce(core);
    match result {
        Ok(_) => Ok(()),
        Err(error) => Err(error_text(core, &destination_id, &error)),
    }
}

/// What merging changed here reaches the windows.
fn apply_report(core: &Core, report: &Report) {
    for id in &report.removed_records {
        core.history.thumbnails.remove(id);
    }
    if report.changed {
        // Not `notify`: that would be taken for a local change.
        core.emit(events::HISTORY_CHANGED, ());
        core.emit(crate::library::events::LIBRARY_CHANGED, ());
    }
}

/// At launch: the first sync 10 seconds in, then every 15 minutes, 30
/// seconds after local changes (at most 2 minutes after the first), and
/// after failures with backoff.
pub fn schedule(core: &SharedCore) {
    let network_core = core.clone();
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_DELAY).await;
        loop {
            let _ = sync_now(&core).await;
            let wait = {
                let runtime = core.sync.runtime.lock().unwrap();
                match runtime.retry_at {
                    Some(at) => Duration::from_millis((at - crate::util::now_millis()).max(1_000) as u64),
                    None => INTERVAL,
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = core.sync.wake.notified() => {}
                _ = core.sync.poke.notified() => {
                    let first = Instant::now();
                    loop {
                        let left = AFTER_FIRST_CHANGE.saturating_sub(first.elapsed());
                        if left.is_zero() {
                            break;
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(AFTER_CHANGE.min(left)) => break,
                            _ = core.sync.poke.notified() => continue,
                        }
                    }
                }
            }
        }
    });
    crate::win32::watch_network(move || {
        if crate::win32::is_online() {
            network_core.sync.runtime.lock().unwrap().offline = false;
            network_core.sync.wake.notify_one();
        }
    });
}

/// The destinations changed: records whose destination came or went
/// here resolve again, and a sync destination that's gone pauses sync.
pub fn destinations_changed(core: &Core) {
    let store = core.history.sync_store();
    let state = store.state();
    if !state.enabled {
        return;
    }
    if let Some(id) = &state.destination_id {
        if !core.destinations.all().iter().any(|destination| destination.id.eq_ignore_ascii_case(id)) {
            store.update_state(|state| state.pause = Some(Pause::DestinationGone));
            announce(core);
        }
    }
    match store.reresolve(&resolver(core)) {
        Ok(0) => {}
        Ok(_) => core.emit(events::HISTORY_CHANGED, ()),
        Err(error) => log::error!("Could not resolve synced destinations: {error}"),
    }
}

// MARK: - Setting up and managing

/// The KDF, off the async threads: 600 000 iterations take a moment.
async fn derive(passphrase: String, salt: Vec<u8>, iterations: u32, sync_id: String) -> Result<crypto::Key, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let master = crypto::master_key(&passphrase, &salt, iterations);
        crypto::data_key(&master, &sync_id)
    })
    .await
    .map_err(|error| error.to_string())
}

fn check_passphrase(passphrase: &str) -> Result<(), String> {
    if crypto::passphrase_length(passphrase) < crypto::MIN_PASSPHRASE {
        return Err(t!("Use at least {0} characters.", crypto::MIN_PASSPHRASE));
    }
    Ok(())
}

/// The key from the credential store, read once and then kept in memory
/// (on Linux each read is a D-Bus round trip that may ask to unlock).
fn load_key(core: &Core) -> Option<SyncGrant> {
    let mut cached = core.sync.key.lock().unwrap();
    if cached.is_none() {
        *cached = Some(crate::credentials::load_sync_key());
    }
    cached.clone().flatten()
}

fn save_key(core: &Core, sync_id: &str, epoch: u32, key: &crypto::Key) -> Result<(), String> {
    let grant = SyncGrant { id: sync_id.to_string(), epoch, key: crypto::base64url(key) };
    crate::credentials::save_sync_key(&grant).map_err(|error| error.to_string())?;
    *core.sync.key.lock().unwrap() = Some(Some(grant));
    Ok(())
}

fn forget_key(core: &Core) {
    if let Err(error) = crate::credentials::delete_sync_key() {
        log::warn!("Could not delete the sync key: {error}");
    }
    *core.sync.key.lock().unwrap() = Some(None);
}

/// Whether there's a group in the destination's storage, after the probe.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    pub exists: bool,
}

pub async fn inspect(core: &Core, destination_id: &str) -> Result<Inspection, String> {
    let remote = remote_for(core, destination_id)?;
    let store = core.history.sync_store();
    let engine = Engine { store: &store, remote: &remote, key: [0; 32], resolver: Resolver::default(), me: me(core), now: crate::util::now_millis() };
    let error = |error: SyncError| error_text(core, destination_id, &error);
    engine.probe().await.map_err(error)?;
    let header = engine.read_header().await.map_err(error)?;
    Ok(Inspection { exists: header.is_some() })
}

/// Start History Sync in the destination: a new group.
pub async fn start(core: &Core, destination_id: &str, passphrase: String) -> Result<(), String> {
    check_passphrase(&passphrase)?;
    let _guard = core.sync.lock.lock().await;
    let remote = remote_for(core, destination_id)?;
    let sync_id = format::new_sync_id();
    let salt = crypto::random_bytes::<{ crypto::SALT_LENGTH }>().to_vec();
    let key = derive(passphrase, salt.clone(), crypto::ITERATIONS, sync_id.clone()).await?;
    let store = core.history.sync_store();
    let mut engine = Engine { store: &store, remote: &remote, key, resolver: resolver(core), me: me(core), now: crate::util::now_millis() };
    engine.probe().await.map_err(|error| error_text(core, destination_id, &error))?;
    engine.create(destination_id, &sync_id, &salt, crypto::ITERATIONS, &crate::util::new_id()).await.map_err(|error| error_text(core, destination_id, &error))?;
    save_key(core, &sync_id, 1, &key)?;
    turned_on(core);
    run_locked(core).await
}

/// Join the History Sync in the destination with the passphrase.
pub async fn join(core: &Core, destination_id: &str, passphrase: String) -> Result<(), String> {
    let _guard = core.sync.lock.lock().await;
    let remote = remote_for(core, destination_id)?;
    let store = core.history.sync_store();
    let mut engine = Engine { store: &store, remote: &remote, key: [0; 32], resolver: resolver(core), me: me(core), now: crate::util::now_millis() };
    let header = engine.read_header().await.map_err(|error| error_text(core, destination_id, &error))?.ok_or_else(|| error_text(core, destination_id, &SyncError::Missing))?;
    engine.key = derive(passphrase, header.salt.clone(), header.iterations, header.id.clone()).await?;
    engine.join(destination_id, &header, &crate::util::new_id()).map_err(|error| error_text(core, destination_id, &error))?;
    save_key(core, &header.id, header.epoch, &engine.key)?;
    turned_on(core);
    run_locked(core).await
}

/// Join with the key a QR transfer brought. A key that doesn't match any
/// more (the passphrase changed since) asks for the passphrase.
pub async fn join_with_grant(core: &Core, destination_id: &str, grant: SyncGrant) -> Result<(), String> {
    let _guard = core.sync.lock.lock().await;
    let key = grant.key().ok_or_else(|| t!("That passphrase doesn’t match the one set on your other devices."))?;
    let remote = remote_for(core, destination_id)?;
    let store = core.history.sync_store();
    let mut engine = Engine { store: &store, remote: &remote, key, resolver: resolver(core), me: me(core), now: crate::util::now_millis() };
    let header = engine.read_header().await.map_err(|error| error_text(core, destination_id, &error))?.ok_or_else(|| error_text(core, destination_id, &SyncError::Missing))?;
    if header.id != grant.id || header.epoch != grant.epoch {
        return Err(t!("That passphrase doesn’t match the one set on your other devices."));
    }
    engine.join(destination_id, &header, &crate::util::new_id()).map_err(|error| error_text(core, destination_id, &error))?;
    save_key(core, &header.id, header.epoch, &key)?;
    turned_on(core);
    run_locked(core).await
}

fn turned_on(core: &Core) {
    let mut runtime = core.sync.runtime.lock().unwrap();
    *runtime = Runtime::default();
}

/// After the passphrase was changed on another device (or the key is
/// gone from the credential store): the new one.
pub async fn enter_passphrase(core: &Core, passphrase: String) -> Result<(), String> {
    let _guard = core.sync.lock.lock().await;
    let store = core.history.sync_store();
    let state = store.state();
    let destination_id = state.destination_id.clone().unwrap_or_default();
    let remote = remote_for(core, &destination_id)?;
    let mut engine = Engine { store: &store, remote: &remote, key: [0; 32], resolver: resolver(core), me: me(core), now: crate::util::now_millis() };
    let header = engine.read_header().await.map_err(|error| error_text(core, &destination_id, &error))?.ok_or_else(|| error_text(core, &destination_id, &SyncError::Missing))?;
    if Some(&header.id) != state.sync_id.as_ref() {
        store.update_state(|state| state.pause = Some(Pause::Reset));
        announce(core);
        return Err(pause_text(&Pause::Reset));
    }
    engine.key = derive(passphrase, header.salt.clone(), header.iterations, header.id.clone()).await?;
    if !crypto::key_matches(&engine.key, &header.id, header.epoch, &header.check) {
        return Err(error_text(core, &destination_id, &SyncError::WrongPassphrase));
    }
    if load_key(core).is_none() && header.epoch == state.epoch && state.pause.is_none() {
        // Restored without its key: joins as a new device.
        engine.join(&destination_id, &header, &crate::util::new_id()).map_err(|error| error_text(core, &destination_id, &error))?;
    } else {
        engine.rejoin(&header).map_err(|error| error_text(core, &destination_id, &error))?;
    }
    save_key(core, &header.id, header.epoch, &engine.key)?;
    run_locked(core).await
}

/// Change Passphrase: the current one is asked for (not taken from the
/// stored key), then everything is read, and the new one set.
pub async fn change_passphrase(core: &Core, current: String, new: String) -> Result<(), String> {
    check_passphrase(&new)?;
    let _guard = core.sync.lock.lock().await;
    let store = core.history.sync_store();
    let destination_id = store.state().destination_id.unwrap_or_default();
    let remote = remote_for(core, &destination_id)?;
    let key = load_key(core).and_then(|grant| grant.key()).ok_or_else(|| pause_text(&Pause::KeyMissing))?;
    let mut engine = Engine { store: &store, remote: &remote, key, resolver: resolver(core), me: me(core), now: crate::util::now_millis() };
    let fail = |error: SyncError| error_text(core, &destination_id, &error);
    let header = engine.read_header().await.map_err(fail)?.ok_or_else(|| fail(SyncError::Missing))?;
    let current_key = derive(current, header.salt.clone(), header.iterations, header.id.clone()).await?;
    if !crypto::key_matches(&current_key, &header.id, header.epoch, &header.check) {
        return Err(fail(SyncError::WrongPassphrase));
    }
    let report = engine.run().await.map_err(fail)?;
    apply_report(core, &report);
    let salt = crypto::random_bytes::<{ crypto::SALT_LENGTH }>().to_vec();
    let new_key = derive(new, salt.clone(), crypto::ITERATIONS, header.id.clone()).await?;
    let epoch = engine.change_passphrase(new_key, &salt, crypto::ITERATIONS).await.map_err(fail)?;
    save_key(core, &header.id, epoch, &new_key)?;
    announce(core);
    Ok(())
}

pub async fn remove_device(core: &Core, device_id: &str) -> Result<(), String> {
    {
        let _guard = core.sync.lock.lock().await;
        let store = core.history.sync_store();
        if store.state().device_id.as_deref() == Some(device_id) {
            return Err(t!("It doesn’t exist any more."));
        }
        let remote = remote::MissingRemote;
        let engine = Engine { store: &store, remote: &remote, key: [0; 32], resolver: Resolver::default(), me: me(core), now: crate::util::now_millis() };
        engine.remove_device(device_id).map_err(|error| error_text(core, "", &error))?;
    }
    sync_now(core).await
}

/// Turn Off on this device. The history stays.
pub async fn turn_off(core: &Core) -> Result<(), String> {
    let _guard = core.sync.lock.lock().await;
    let store = core.history.sync_store();
    let state = store.state();
    let key = load_key(core).and_then(|grant| grant.key());
    match (remote_for(core, state.destination_id.as_deref().unwrap_or_default()), key) {
        (Ok(remote), Some(key)) if state.pause.is_none() => {
            let engine = Engine { store: &store, remote: &remote, key, resolver: Resolver::default(), me: me(core), now: crate::util::now_millis() };
            engine.leave().await;
        }
        _ => store.forget(),
    }
    forget_key(core);
    turned_on(core);
    announce(core);
    Ok(())
}

/// Delete Sync Data: everything under `.aktar/sync/` in the storage, then
/// off here.
pub async fn reset(core: &Core) -> Result<(), String> {
    let _guard = core.sync.lock.lock().await;
    let store = core.history.sync_store();
    let destination_id = store.state().destination_id.unwrap_or_default();
    let remote = remote_for(core, &destination_id)?;
    let engine = Engine { store: &store, remote: &remote, key: [0; 32], resolver: Resolver::default(), me: me(core), now: crate::util::now_millis() };
    engine.reset().await.map_err(|error| error_text(core, &destination_id, &error))?;
    forget_key(core);
    turned_on(core);
    announce(core);
    Ok(())
}

/// The key a QR transfer of `destination_id` may carry: only for the
/// sync destination, while sync runs.
pub fn grant_for(core: &Core, destination_id: &str) -> Option<SyncGrant> {
    let state = core.history.sync_store().state();
    if !state.enabled || state.pause.is_some() || !state.destination_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(destination_id)) {
        return None;
    }
    load_key(core).filter(|grant| Some(&grant.id) == state.sync_id.as_ref() && grant.epoch == state.epoch)
}

/// The destination Settings > Destinations is about to delete holds
/// History Sync.
pub fn is_sync_destination(core: &Core, destination_id: &str) -> bool {
    let state = core.history.sync_store().state();
    state.enabled && state.destination_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(destination_id))
}
