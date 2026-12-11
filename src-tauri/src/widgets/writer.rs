//! Keeps the widgets' snapshot current while Aktar runs from the Microsoft
//! Store package: written 2 s after the last change (and once an hour, for
//! a new month), only when something in it changed, then the Widgets Board
//! is asked to redraw.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use super::{Snapshot, StorageInputs, SNAPSHOT_FILE, SNAPSHOT_VERSION, THUMBNAIL_FOLDER};
use crate::core::SharedCore;
use crate::history::UploadRecord;
use crate::library::stats;

struct State {
    sender: Mutex<Sender<()>>,
    token: String,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Starts the writer; does nothing outside a package.
pub fn start(core: &SharedCore) {
    let Some(folder) = super::folder() else { return };
    // The token is kept across launches, so a widget's button still works
    // when it's what starts Aktar.
    let token = super::token_or_new(super::read(&folder).as_ref().map(|snapshot| snapshot.token.as_str()));
    let (sender, receiver) = channel::<()>();
    if STATE.set(State { sender: Mutex::new(sender), token: token.clone() }).is_err() {
        return;
    }
    let core = core.clone();
    let spawned = std::thread::Builder::new().name("widgets".into()).spawn(move || {
        let mut last: Option<String> = None;
        let mut pending = true;
        loop {
            let wait = if pending { Duration::from_secs(2) } else { Duration::from_secs(3600) };
            match receiver.recv_timeout(wait) {
                Ok(()) => pending = true,
                Err(RecvTimeoutError::Timeout) => {
                    pending = false;
                    if let Err(error) = write(&core, &folder, &token, &mut last) {
                        log::warn!("Could not write the widgets' snapshot: {error}");
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    if let Err(error) = spawned {
        log::warn!("Could not start the widgets' writer: {error}");
    }
}

/// Something the widgets show may have changed.
pub fn changed() {
    if let Some(state) = STATE.get() {
        let _ = state.sender.lock().unwrap().send(());
    }
}

/// The token the Quick Upload widget's links carry; none outside a package.
pub fn token() -> Option<String> {
    STATE.get().map(|state| state.token.clone())
}

fn write(core: &SharedCore, folder: &Path, token: &str, last: &mut Option<String>) -> std::io::Result<()> {
    let records = core.history.all();
    let thumbnails = folder.join(THUMBNAIL_FOLDER);
    std::fs::create_dir_all(&thumbnails)?;
    let by_id: HashMap<&str, &UploadRecord> = records.iter().map(|record| (record.id.as_str(), record)).collect();
    let mut with_thumbnail: HashSet<String> = HashSet::new();
    for upload in super::recent_uploads(&records, |_| false) {
        let Some(source) = by_id.get(upload.id.as_str()).and_then(|record| record.thumbnail_path.as_deref()) else { continue };
        let file = thumbnails.join(format!("{}.png", upload.id));
        let made = file.exists()
            || super::thumbnail_png(Path::new(source)).is_some_and(|png| {
                let partial = file.with_extension("png.part");
                std::fs::write(&partial, png).and_then(|()| std::fs::rename(&partial, &file)).is_ok()
            });
        if made {
            with_thumbnail.insert(upload.id);
        }
    }
    // Thumbnails of uploads no longer shown go.
    for entry in std::fs::read_dir(&thumbnails)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.strip_suffix(".png").is_some_and(|id| with_thumbnail.contains(id)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }

    let now = crate::util::now_millis();
    let settings = core.settings.get();
    let destinations = core.destinations.all();
    let prices = stats::PriceData::load();
    let storage = super::storage_rows(
        &records,
        &StorageInputs {
            destinations: &destinations,
            overrides: &settings.stats_price_overrides,
            counts: &settings.stats_bucket_counts,
            prices: &prices,
            now,
            month_of: &stats::local_month,
        },
    );
    let snapshot = Snapshot {
        version: SNAPSHOT_VERSION,
        updated_at: super::rfc3339(now),
        recent: super::recent_uploads(&records, |record| with_thumbnail.contains(&record.id)),
        storage,
        token: token.to_string(),
        strings: super::strings(),
    };
    let key = super::comparable(&snapshot);
    if last.as_deref() == Some(key.as_str()) {
        return Ok(());
    }
    let json = serde_json::to_vec(&snapshot).map_err(std::io::Error::other)?;
    let partial = folder.join(format!("{SNAPSHOT_FILE}.part"));
    std::fs::write(&partial, json)?;
    std::fs::rename(&partial, folder.join(SNAPSHOT_FILE))?;
    *last = Some(key);
    super::provider::refresh_all(folder, Some(&snapshot));
    Ok(())
}
