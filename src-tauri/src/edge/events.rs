//! The Worker's events (docs/aktar-edge.md, E1) and where the app is in
//! them: the last event id seen per destination, kept on this PC only
//! (edge-events.json, never synced), and the notifications made from them.
//!
//! Each destination with Edge is asked when the app starts and every 15
//! minutes. The first pull after a setup (or after Edge came in a transfer)
//! only stores where the events are, so old ones don't flood in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::admin::{Admin, Event, EVENTS_BATCH};
use super::{EdgeNotify, EdgeSettings};
use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::history::UploadRecord;
use crate::t;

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

/// How many record ids `first_viewed` keeps.
const FIRST_VIEWED_KEPT: usize = 2000;

impl Cursor {
    pub fn first_viewed(&self, record_id: &str) -> bool {
        self.first_viewed.iter().any(|id| id == record_id)
    }

    pub fn mark_first_viewed(&mut self, record_id: &str) {
        if !self.first_viewed(record_id) {
            self.first_viewed.push(record_id.to_string());
        }
        let extra = self.first_viewed.len().saturating_sub(FIRST_VIEWED_KEPT);
        self.first_viewed.drain(..extra);
    }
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

    /// Move and Keep Links (O4): the same Worker's events now belong to
    /// `to`.
    pub fn rename(&self, from: &str, to: &str) {
        let mut cursors = self.cursors.lock().unwrap();
        if let Some(cursor) = cursors.remove(from) {
            cursors.insert(to.to_string(), cursor);
            crate::util::write_json_atomically(&self.path, &*cursors);
        }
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

// MARK: - Notifications

/// What one event is shown as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// The upload a click opens in the Library.
    pub record_id: String,
    pub title: String,
    pub body: String,
}

/// The longest comment shown in a notification, in characters.
const COMMENT_SHOWN: usize = 100;

/// The notification for `event`, if any: its key must be a record's
/// (file, page or limited key; `find`), its kind known and turned on in
/// `notify`. A first view is shown once per record, so a page view and
/// its file's download are one notification.
pub fn notice_for(event: &Event, notify: &EdgeNotify, cursor: &mut Cursor, find: impl Fn(&str) -> Option<UploadRecord>) -> Option<Notice> {
    let enabled = match event.kind.as_str() {
        FIRST_VIEW => notify.first_view(),
        LIMIT_REACHED => notify.limit(),
        COMMENT => notify.comments(),
        _ => return None,
    };
    if !enabled {
        return None;
    }
    let record = find(&event.key)?;
    let name = record.local_filename.as_str();
    let (title, body) = match event.kind.as_str() {
        FIRST_VIEW => {
            if cursor.first_viewed(&record.id) {
                return None;
            }
            cursor.mark_first_viewed(&record.id);
            (t!("First view"), t!("{0} was opened for the first time.", name))
        }
        LIMIT_REACHED if event.detail.as_deref() == Some("deleted") => {
            (t!("Download limit reached"), t!("{0}: the last allowed download is done. The file was deleted.", name))
        }
        LIMIT_REACHED => (t!("Download limit reached"), t!("{0}: the last allowed download is done.", name)),
        _ => match comment_preview(event.detail.as_deref().unwrap_or_default()) {
            Some(comment) => (t!("New comment"), t!("{0}: {1}", name, comment)),
            None => (t!("New comment"), name.to_string()),
        },
    };
    Some(Notice { record_id: record.id, title, body })
}

/// A comment as a notification shows it: on one line, its first 100
/// characters with an ellipsis when there's more; none when it's empty.
pub fn comment_preview(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    let mut shown: String = line.chars().take(COMMENT_SHOWN).collect();
    if shown.len() < line.len() {
        shown = format!("{}…", shown.trim_end());
    }
    Some(shown)
}

/// The record an event's key belongs to on the destination: the file (or
/// its limited key, which is the file's key), else the share page's
/// newest upload, else the upload a limited copy was made of (Limited
/// Link…).
fn find_record(core: &SharedCore, destination_id: &str, key: &str) -> Option<UploadRecord> {
    core.history
        .with_object(destination_id, key)
        .into_iter()
        .next()
        .or_else(|| core.history.with_page(destination_id, key).pop())
        .or_else(|| core.edge_links.record_for_key(destination_id, key).and_then(|id| core.history.get(&id)))
}

/// The most notifications one pull shows per destination; the rest are
/// counted as seen (a long sleep shouldn't bring a wall of them).
const SHOWN_PER_PULL: usize = 10;
/// The most pages of events one pull reads per destination.
const PAGES_PER_PULL: usize = 10;

/// Shows a notice; a click opens its upload in the Library (Windows), or
/// a plain notification where that can't be done.
fn show(core: &SharedCore, notice: &Notice) {
    let tag = format!("edge-{}", crate::util::new_id());
    let (click_core, record_id) = (core.clone(), notice.record_id.clone());
    let shown = crate::quick_share::toast_app_id(core).and_then(|app_id| {
        let on_click = Box::new(move |_: String| {
            let (core, id) = (click_core.clone(), record_id.clone());
            let app = core.app.clone();
            let _ = app.run_on_main_thread(move || crate::deeplink::reveal_record(&core, id));
        }) as Box<dyn Fn(String) + Send + Sync>;
        crate::win32::show_toast(&app_id, &tag, &notice.title, &[notice.body.as_str()], None, Some(on_click))
    });
    if shown.is_err() {
        crate::uploads::show_notification(core, &notice.title, &notice.body);
    }
}

// MARK: - Pulling

/// When the app starts (after a moment) and every 15 minutes.
pub fn schedule(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            pull(&core).await;
            tokio::time::sleep(Duration::from_secs(15 * 60)).await;
        }
    });
}

/// Every destination with Edge and its key on this PC.
pub async fn pull(core: &SharedCore) {
    for destination in core.destinations.all() {
        let Some((edge, key)) = super::edge_with_key(&destination) else { continue };
        if let Err(error) = pull_destination(core, &destination, &edge, &key).await {
            log::info!("Aktar Edge events for {} weren't read: {error}", destination.name);
        }
    }
}

async fn pull_destination(core: &SharedCore, destination: &DestinationConfig, edge: &EdgeSettings, key: &str) -> Result<(), String> {
    let admin = Admin::new(&edge.url, key)?;
    let status = admin.status().await?;
    // The version is refreshed on each pull.
    super::commands::remember_version(core, &destination.id, &status.version);
    let Some(mut cursor) = core.edge_events.cursor(&destination.id) else {
        core.edge_events.set(&destination.id, Cursor { last: status.counts.last_event, ..Cursor::default() });
        return Ok(());
    };
    if status.counts.last_event <= cursor.last {
        return Ok(());
    }
    let notify = edge.notify();
    let mut notices = Vec::new();
    for _ in 0..PAGES_PER_PULL {
        let (events, last) = admin.events(cursor.last, EVENTS_BATCH).await?;
        for event in &events {
            notices.extend(notice_for(event, &notify, &mut cursor, |key| find_record(core, &destination.id, key)));
        }
        let moved = last > cursor.last;
        cursor.last = cursor.last.max(last);
        if events.len() < EVENTS_BATCH || !moved {
            break;
        }
    }
    core.edge_events.set(&destination.id, cursor);
    for notice in notices.iter().take(SHOWN_PER_PULL) {
        show(core, notice);
    }
    Ok(())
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
        let mut cursor = Cursor { last: 7, ..Cursor::default() };
        cursor.mark_first_viewed("R1");
        cursor.mark_first_viewed("R1");
        state.set("A", cursor.clone());
        let again = EventState::load(&directory);
        assert_eq!(again.cursor("A"), Some(cursor));
        assert!(again.cursor("A").unwrap().first_viewed("R1"));
        again.remove("A");
        assert_eq!(EventState::load(&directory).cursor("A"), None);
        let _ = std::fs::remove_dir_all(&directory);
    }

    fn event(id: i64, kind: &str, key: &str, detail: Option<&str>) -> Event {
        Event { id, kind: kind.into(), key: key.into(), at: 1, country: None, detail: detail.map(str::to_string) }
    }

    fn uploads() -> Vec<UploadRecord> {
        let destination = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://files.example.com", true);
        let mut file = UploadRecord::from_object(&destination, "a.png", 1);
        file.id = "R1".into();
        file.local_filename = "Report.png".into();
        file.share_page_key = Some("p/abc.html".into());
        vec![file]
    }

    fn find(key: &str) -> Option<UploadRecord> {
        uploads().into_iter().find(|record| record.object_key == key || record.share_page_key.as_deref() == Some(key))
    }

    #[test]
    fn makes_one_notification_per_record_and_skips_the_rest() {
        let mut cursor = Cursor::default();
        let all_on = EdgeNotify::default();
        let first = notice_for(&event(1, FIRST_VIEW, "p/abc.html", None), &all_on, &mut cursor, find).unwrap();
        assert_eq!(first, Notice { record_id: "R1".into(), title: t!("First view"), body: t!("{0} was opened for the first time.", "Report.png") });
        // The file's own first view is the same record: no second one.
        assert_eq!(notice_for(&event(2, FIRST_VIEW, "a.png", None), &all_on, &mut cursor, find), None);
        // Unknown keys and kinds are skipped.
        assert_eq!(notice_for(&event(3, FIRST_VIEW, "other.png", None), &all_on, &mut cursor, find), None);
        assert_eq!(notice_for(&event(4, "something_new", "a.png", None), &all_on, &mut cursor, find), None);
        let deleted = notice_for(&event(5, LIMIT_REACHED, "a.png", Some("deleted")), &all_on, &mut cursor, find).unwrap();
        assert_eq!(deleted.body, t!("{0}: the last allowed download is done. The file was deleted.", "Report.png"));
        let kept = notice_for(&event(6, LIMIT_REACHED, "a.png", None), &all_on, &mut cursor, find).unwrap();
        assert_eq!(kept.body, t!("{0}: the last allowed download is done.", "Report.png"));
        let long = "x".repeat(140);
        let comment = notice_for(&event(7, COMMENT, "p/abc.html", Some(&long)), &all_on, &mut cursor, find).unwrap();
        assert_eq!((comment.title, comment.body), (t!("New comment"), t!("{0}: {1}", "Report.png", format!("{}…", "x".repeat(100)))));
        // Turned off: none.
        let off = EdgeNotify { first_view: Some(false), limit: Some(false), comments: Some(false) };
        let mut fresh = Cursor::default();
        assert_eq!(notice_for(&event(8, FIRST_VIEW, "a.png", None), &off, &mut fresh, find), None);
        assert_eq!(notice_for(&event(9, COMMENT, "a.png", Some("hi")), &off, &mut fresh, find), None);
        assert!(fresh.first_viewed.is_empty());
    }

    #[test]
    fn comments_read_on_one_line() {
        assert_eq!(comment_preview("  Nice\n\nshot,   thanks! ").as_deref(), Some("Nice shot, thanks!"));
        assert_eq!(comment_preview(" \n "), None);
        let long = format!("{} end", "ğ".repeat(99));
        assert_eq!(comment_preview(&long).unwrap(), format!("{} …", "ğ".repeat(99)).replace(" …", "…"));
        assert_eq!(comment_preview(&"ü".repeat(100)).unwrap(), "ü".repeat(100));
        let mut cursor = Cursor::default();
        let empty = notice_for(&event(1, COMMENT, "p/abc.html", Some("  ")), &EdgeNotify::default(), &mut cursor, find).unwrap();
        assert_eq!(empty.body, "Report.png");
    }

    #[test]
    fn remembers_a_bounded_number_of_first_views() {
        let mut cursor = Cursor::default();
        for index in 0..FIRST_VIEWED_KEPT + 5 {
            cursor.mark_first_viewed(&format!("R{index}"));
        }
        assert_eq!(cursor.first_viewed.len(), FIRST_VIEWED_KEPT);
        assert!(!cursor.first_viewed("R0") && cursor.first_viewed(&format!("R{}", FIRST_VIEWED_KEPT + 4)));
    }
}
