//! The Worker's events (docs/aktar-edge.md, E1) and where the app is in
//! them: the last event id seen per destination, kept on this PC only
//! (edge-events.json, never synced).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::core::SharedCore;

pub const FIRST_VIEW: &str = "first_view";
pub const LIMIT_REACHED: &str = "limit_reached";
pub const COMMENT: &str = "comment";

/// One destination's place in its Worker's events.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cursor {
    /// The newest event id seen.
    pub last: i64,
    /// Records a first view was already shown for, newest last, so a page
    /// view and its file's download are one notification.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub first_viewed: Vec<String>,
}

/// edge-events.json: destination id to its cursor.
pub struct EventState {
    path: PathBuf,
    cursors: Mutex<HashMap<String, Cursor>>,
}

impl EventState {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("edge-events.json");
        let cursors = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { path, cursors: Mutex::new(cursors) }
    }

    /// None until the first pull (or the setup) stored where to start.
    pub fn cursor(&self, destination_id: &str) -> Option<Cursor> {
        self.cursors.lock().unwrap().get(destination_id).cloned()
    }

    pub fn set(&self, destination_id: &str, cursor: Cursor) {
        let mut cursors = self.cursors.lock().unwrap();
        cursors.insert(destination_id.to_string(), cursor);
        crate::util::write_json_atomically(&self.path, &*cursors);
    }

    pub fn remove(&self, destination_id: &str) {
        let mut cursors = self.cursors.lock().unwrap();
        if cursors.remove(destination_id).is_some() {
            crate::util::write_json_atomically(&self.path, &*cursors);
        }
    }
}

/// The setup just finished: events from before it aren't news.
pub fn setup_finished(core: &SharedCore, destination_id: &str, last_event: i64) {
    let mut cursor = core.edge_events.cursor(destination_id).unwrap_or_default();
    cursor.last = cursor.last.max(last_event);
    core.edge_events.set(destination_id, cursor);
}

/// Edge was removed or forgotten here.
pub fn forget(core: &SharedCore, destination_id: &str) {
    core.edge_events.remove(destination_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_cursors_per_destination() {
        let directory = std::env::temp_dir().join(format!("aktar-edge-events-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        let state = EventState::load(&directory);
        assert_eq!(state.cursor("A"), None);
        let cursor = Cursor { last: 7, first_viewed: vec!["R1".into()] };
        state.set("A", cursor.clone());
        let again = EventState::load(&directory);
        assert_eq!(again.cursor("A"), Some(cursor));
        again.remove("A");
        assert_eq!(EventState::load(&directory).cursor("A"), None);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
