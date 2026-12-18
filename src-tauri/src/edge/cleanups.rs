//! Pending Edge clean-ups (the Mac repo's docs/aktar-edge.md, "Pending
//! clean-ups"). What deleting or trashing a record asks of the Worker (and
//! of the bucket, for limited copies) is written to edge-cleanups.json
//! before the first request and removed once nothing is left undone. One
//! the app couldn't finish (it quit, or the Worker couldn't be reached) runs
//! again at the next launch, until it has been tried `MAX_TRIES` times or
//! is `MAX_AGE_SECONDS` old, so the list never grows for good.

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::admin::Admin;
use super::links::{forgotten_keys, is_limited_key, EdgeContext, EdgeLink, LinkKind};
use crate::core::SharedCore;

/// Runs that ended with a step undone, after which a clean-up is dropped.
pub const MAX_TRIES: u32 = 20;
/// The age (7 days) after which a clean-up is dropped.
pub const MAX_AGE_SECONDS: i64 = 7 * 24 * 60 * 60;

fn now_seconds() -> i64 {
    crate::util::now_millis() / 1000
}

/// One entry of edge-cleanups.json: `{id, destinationId, recordId,
/// objectKey, sharePageKey, copies, forgetOwn, createdAt, tries}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cleanup {
    pub id: String,
    pub destination_id: String,
    pub record_id: String,
    pub object_key: String,
    /// The share page the Worker forgets; none when there's none or
    /// another record still has it.
    #[serde(default)]
    pub share_page_key: Option<String>,
    /// The record's limited copies (edge-links.json entries).
    #[serde(default)]
    pub copies: Vec<EdgeLink>,
    /// A deletion: the record's own key (its limit too) and page are
    /// forgotten. A move to the Trash: only the copies are.
    #[serde(default)]
    pub forget_own: bool,
    /// Unix seconds; a list saved without it reads as created now.
    #[serde(default = "now_seconds")]
    pub created_at: i64,
    /// Runs that ended with a step undone.
    #[serde(default)]
    pub tries: u32,
}

impl Cleanup {
    pub fn new(destination_id: &str, record_id: &str, object_key: &str, share_page_key: Option<String>, copies: Vec<EdgeLink>, forget_own: bool) -> Self {
        Self {
            id: crate::util::new_id(),
            destination_id: destination_id.to_string(),
            record_id: record_id.to_string(),
            object_key: object_key.to_string(),
            share_page_key: share_page_key.filter(|key| !key.is_empty()),
            copies: copies.into_iter().filter(|link| link.kind == LinkKind::Limit).collect(),
            forget_own,
            created_at: now_seconds(),
            tries: 0,
        }
    }

    /// Whether there's anything to ask: a move to the Trash without
    /// limited copies has nothing.
    fn has_work(&self) -> bool {
        self.forget_own || !self.copies.is_empty()
    }

    fn expired(&self, now: i64) -> bool {
        self.tries >= MAX_TRIES || now - self.created_at >= MAX_AGE_SECONDS
    }
}

/// The steps, in order: the record's own limit (a deletion of a limited
/// upload), each copy's limit and the copy in the bucket, then `forget`.
/// Every step is safe to repeat, so a retry runs them all again; one that
/// fails doesn't stop the rest. Answers whether every step is done.
pub async fn run_steps<D, F>(admin: &Admin, cleanup: &Cleanup, delete: D) -> bool
where
    D: Fn(String) -> F,
    F: Future<Output = Result<(), String>>,
{
    let mut done = true;
    if cleanup.forget_own && is_limited_key(&cleanup.object_key) {
        done &= admin.delete_limit_step(&cleanup.object_key).await;
    }
    let copies: Vec<&EdgeLink> = cleanup.copies.iter().filter(|link| link.kind == LinkKind::Limit).collect();
    for copy in &copies {
        done &= admin.delete_limit_step(&copy.key).await;
        if let Err(error) = delete(copy.key.clone()).await {
            log::info!("Could not delete the limited file {}: {error}", copy.key);
            done = false;
        }
    }
    let keys: Vec<String> = if cleanup.forget_own {
        forgotten_keys(&cleanup.object_key, cleanup.share_page_key.as_deref(), &cleanup.copies)
    } else {
        copies.iter().map(|copy| copy.key.clone()).collect()
    };
    if !keys.is_empty() {
        done &= admin.forget_step(&keys).await;
    }
    done
}

/// edge-cleanups.json in the app's data folder on this PC.
pub struct CleanupStore {
    path: PathBuf,
    list: Mutex<Vec<Cleanup>>,
    /// This session's runs, which the launch's resume leaves alone.
    running: Mutex<HashSet<String>>,
}

impl CleanupStore {
    /// Entries this version can't read are left out.
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("edge-cleanups.json");
        let values: Vec<serde_json::Value> = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let list = values.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect();
        Self { path, list: Mutex::new(list), running: Mutex::default() }
    }

    fn save(&self, list: &[Cleanup]) {
        if list.is_empty() {
            let _ = std::fs::remove_file(&self.path);
        } else {
            crate::util::write_json_atomically(&self.path, &list);
        }
    }

    fn add(&self, cleanup: Cleanup) {
        let mut list = self.list.lock().unwrap();
        list.push(cleanup);
        self.save(&list);
    }

    /// Marks a run as going; false when it already is.
    fn begin(&self, id: &str) -> bool {
        self.running.lock().unwrap().insert(id.to_string())
    }

    /// After a run: removed when nothing is left undone, else kept with
    /// one more try.
    fn finish(&self, id: &str, done: bool) {
        self.running.lock().unwrap().remove(id);
        let mut list = self.list.lock().unwrap();
        if done {
            list.retain(|cleanup| cleanup.id != id);
        } else if let Some(cleanup) = list.iter_mut().find(|cleanup| cleanup.id == id) {
            cleanup.tries = cleanup.tries.saturating_add(1);
        }
        self.save(&list);
    }

    /// At launch: drops the ones tried `MAX_TRIES` times or `MAX_AGE_SECONDS`
    /// old, and answers the rest that aren't running.
    fn to_resume(&self, now: i64) -> Vec<Cleanup> {
        let mut list = self.list.lock().unwrap();
        let before = list.len();
        list.retain(|cleanup| !cleanup.expired(now));
        if list.len() != before {
            self.save(&list);
        }
        let running = self.running.lock().unwrap();
        list.iter().filter(|cleanup| !running.contains(&cleanup.id)).cloned().collect()
    }

    #[cfg(test)]
    fn all(&self) -> Vec<Cleanup> {
        self.list.lock().unwrap().clone()
    }
}

/// Saves the clean-up, then runs it in the background. Nothing is shown.
pub fn start(core: &SharedCore, cleanup: Cleanup) {
    if !cleanup.has_work() {
        return;
    }
    core.edge_cleanups.add(cleanup.clone());
    let core = core.clone();
    tauri::async_runtime::spawn(async move { run_saved(&core, &cleanup).await });
}

/// At launch: the saved clean-ups, one after another, in the background.
pub fn resume(core: &SharedCore) {
    let pending = core.edge_cleanups.to_resume(now_seconds());
    if pending.is_empty() {
        return;
    }
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        for cleanup in pending {
            run_saved(&core, &cleanup).await;
        }
    });
}

/// One run of a saved clean-up. One whose destination is gone, has no
/// Edge any more or whose edge key can't be read is dropped: there's
/// nothing left to ask.
async fn run_saved(core: &SharedCore, cleanup: &Cleanup) {
    let store = &core.edge_cleanups;
    if !store.begin(&cleanup.id) {
        return;
    }
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == cleanup.destination_id && destination.edge.is_some());
    let done = match destination.map(EdgeContext::for_destination) {
        Some(Ok(context)) => {
            run_steps(&context.admin, cleanup, |key| {
                let context = &context;
                async move { context.storage.delete(&key).await.map_err(|error| error.to_string()) }
            })
            .await
        }
        Some(Err(error)) => {
            log::info!("Dropped an Edge clean-up: {error}");
            true
        }
        None => true,
    };
    store.finish(&cleanup.id, done);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_server::{requests, serve, Reply, Request};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn link(kind: LinkKind, key: &str) -> EdgeLink {
        EdgeLink {
            record_id: "R".into(),
            kind,
            key: key.into(),
            token: (kind == LinkKind::Signed).then(|| "p.s".to_string()),
            url: format!("https://files.example.com/{key}"),
            max: (kind == LinkKind::Limit).then_some(3),
            expires: None,
            created_at: 1_700_000_000,
            destination_id: Some("D".into()),
        }
    }

    fn worker(status: u16, body: &'static str) -> impl Fn(&Request) -> Reply + Send + Sync + 'static {
        move |_| if body.starts_with('{') { Reply::json(status, body) } else { Reply::text(status, body) }
    }

    fn directory(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("aktar-edge-cleanups-{name}-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[tokio::test]
    async fn a_deletion_closes_the_own_limit_and_copies_then_forgets_them() {
        let (base, log) = serve(worker(200, r#"{"ok":true}"#)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        let cleanup = Cleanup::new("D", "R", "aktar-limited/own/x.png", Some("p/abc.html".into()), vec![link(LinkKind::Limit, "aktar-limited/a/x.png"), link(LinkKind::Signed, "aktar-limited/own/x.png")], true);
        assert_eq!(cleanup.copies.len(), 1, "only limited copies are kept");
        let deleted = Mutex::new(Vec::new());
        let done = run_steps(&admin, &cleanup, |key| {
            deleted.lock().unwrap().push(key);
            async { Ok(()) }
        })
        .await;
        assert!(done);
        assert_eq!(*deleted.lock().unwrap(), ["aktar-limited/a/x.png"]);
        let sent = requests(&log);
        assert_eq!(sent.len(), 3);
        assert!(sent[0].method == "DELETE" && sent[0].target.ends_with("limits?key=aktar-limited%2Fown%2Fx.png"), "{}", sent[0].target);
        assert!(sent[1].method == "DELETE" && sent[1].target.ends_with("limits?key=aktar-limited%2Fa%2Fx.png"), "{}", sent[1].target);
        assert_eq!(sent[2].path(), "/_aktar/v1/admin/forget");
        assert_eq!(sent[2].json(), serde_json::json!({ "keys": ["aktar-limited/own/x.png", "p/abc.html", "aktar-limited/a/x.png"] }));

        // A plain record without copies only sends forget.
        let (base, log) = serve(worker(200, r#"{"ok":true}"#)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        assert!(run_steps(&admin, &Cleanup::new("D", "R", "2026/y.png", None, Vec::new(), true), |_| async { Ok(()) }).await);
        let sent = requests(&log);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].json(), serde_json::json!({ "keys": ["2026/y.png"] }));

        // A key deleted for good from the bucket browser without a record
        // (`links::object_deleted`): its limit when limited, then forget.
        let (base, log) = serve(worker(200, r#"{"ok":true}"#)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        assert!(run_steps(&admin, &Cleanup::new("D", "", "aktar-limited/k/z.png", None, Vec::new(), true), |_| async { Ok(()) }).await);
        let sent = requests(&log);
        assert_eq!(sent.len(), 2);
        assert!(sent[0].method == "DELETE" && sent[0].target.ends_with("limits?key=aktar-limited%2Fk%2Fz.png"), "{}", sent[0].target);
        assert_eq!(sent[1].json(), serde_json::json!({ "keys": ["aktar-limited/k/z.png"] }));
    }

    #[tokio::test]
    async fn a_trashed_record_closes_only_its_copies() {
        let (base, log) = serve(worker(200, r#"{"ok":true}"#)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        // Its own limit and key stay: it can be restored.
        let cleanup = Cleanup::new("D", "R", "aktar-limited/own/x.png", None, vec![link(LinkKind::Limit, "aktar-limited/a/x.png"), link(LinkKind::Limit, "aktar-limited/b/x.png")], false);
        assert!(run_steps(&admin, &cleanup, |_| async { Ok(()) }).await);
        let sent = requests(&log);
        assert_eq!(sent.len(), 3);
        assert!(sent[0].target.ends_with("limits?key=aktar-limited%2Fa%2Fx.png"), "{}", sent[0].target);
        assert!(sent[1].target.ends_with("limits?key=aktar-limited%2Fb%2Fx.png"), "{}", sent[1].target);
        assert_eq!(sent[2].json(), serde_json::json!({ "keys": ["aktar-limited/a/x.png", "aktar-limited/b/x.png"] }));
        assert!(!Cleanup::new("D", "R", "x.png", None, vec![link(LinkKind::Signed, "x.png")], false).has_work());
    }

    /// No answer, an answer that isn't the Worker's or a 5xx leave the
    /// clean-up undone; the other steps still run. A 4xx is final.
    #[tokio::test]
    async fn only_an_unreachable_worker_or_a_failed_delete_leaves_it_undone() {
        let cleanup = Cleanup::new("D", "R", "aktar-limited/own/x.png", None, vec![link(LinkKind::Limit, "aktar-limited/a/x.png")], true);
        for (status, body, done) in [(500, r#"{"error":"D1 is down"}"#, false), (502, "<html>Bad gateway</html>", false), (200, "<html>captive portal</html>", false), (404, r#"{"error":"Not found."}"#, true), (401, r#"{"error":"Unauthorized"}"#, true)] {
            let (base, log) = serve(worker(status, body)).await;
            let admin = Admin::new(&base, "edge_test-key").unwrap();
            let deleted = AtomicBool::new(false);
            let answer = run_steps(&admin, &cleanup, |_| async {
                deleted.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await;
            assert_eq!(answer, done, "{status} {body}");
            assert!(deleted.load(Ordering::SeqCst), "the copy is deleted anyway");
            assert_eq!(requests(&log).len(), 3, "every step runs");
        }
        let admin = Admin::new("http://127.0.0.1:9", "edge_test-key").unwrap();
        assert!(!run_steps(&admin, &cleanup, |_| async { Ok(()) }).await);
        // A copy the bucket wouldn't delete is undone too.
        let (base, _) = serve(worker(200, r#"{"ok":true}"#)).await;
        let admin = Admin::new(&base, "edge_test-key").unwrap();
        assert!(!run_steps(&admin, &cleanup, |_| async { Err("refused".to_string()) }).await);
    }

    #[test]
    fn the_list_is_saved_before_and_settled_after_each_run() {
        let directory = directory("store");
        let store = CleanupStore::load(&directory);
        let a = Cleanup::new("D", "A", "a.png", None, Vec::new(), true);
        let b = Cleanup::new("D", "B", "b.png", Some("p.html".into()), vec![link(LinkKind::Limit, "aktar-limited/b/b.png")], true);
        store.add(a.clone());
        store.add(b.clone());
        let written: serde_json::Value = serde_json::from_slice(&std::fs::read(directory.join("edge-cleanups.json")).unwrap()).unwrap();
        assert_eq!(written[1]["destinationId"], "D");
        assert_eq!(written[1]["recordId"], "B");
        assert_eq!(written[1]["objectKey"], "b.png");
        assert_eq!(written[1]["sharePageKey"], "p.html");
        assert_eq!(written[0]["sharePageKey"], serde_json::Value::Null);
        assert_eq!(written[1]["copies"][0]["key"], "aktar-limited/b/b.png");
        assert_eq!(written[1]["forgetOwn"], true);
        assert_eq!(written[1]["tries"], 0);
        assert!(written[1]["createdAt"].as_i64().unwrap() > 1_700_000_000);

        // A running one isn't resumed twice.
        assert!(store.begin(&a.id));
        assert!(!store.begin(&a.id));
        assert_eq!(store.to_resume(now_seconds()).iter().map(|cleanup| cleanup.record_id.as_str()).collect::<Vec<_>>(), ["B"]);
        // Done: removed. Undone: kept with one more try.
        store.finish(&a.id, true);
        assert!(store.begin(&b.id));
        store.finish(&b.id, false);
        let reloaded = CleanupStore::load(&directory);
        assert_eq!(reloaded.all().len(), 1);
        assert_eq!(reloaded.all()[0].tries, 1);
        assert_eq!(reloaded.all()[0], Cleanup { tries: 1, ..b.clone() });
        // The last one done: no file left.
        store.finish(&b.id, true);
        assert!(!directory.join("edge-cleanups.json").exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn old_or_much_tried_clean_ups_are_dropped_at_launch() {
        let directory = directory("cap");
        let store = CleanupStore::load(&directory);
        let now = now_seconds();
        let fresh = Cleanup::new("D", "fresh", "a.png", None, Vec::new(), true);
        let nineteen = Cleanup { tries: MAX_TRIES - 1, ..Cleanup::new("D", "nineteen", "b.png", None, Vec::new(), true) };
        let twenty = Cleanup { tries: MAX_TRIES, ..Cleanup::new("D", "twenty", "c.png", None, Vec::new(), true) };
        let week = Cleanup { created_at: now - MAX_AGE_SECONDS, ..Cleanup::new("D", "week", "d.png", None, Vec::new(), true) };
        let six_days = Cleanup { created_at: now - MAX_AGE_SECONDS + 3600, ..Cleanup::new("D", "six", "e.png", None, Vec::new(), true) };
        for cleanup in [fresh, nineteen, twenty, week, six_days] {
            store.add(cleanup);
        }
        let resumed: Vec<String> = store.to_resume(now).into_iter().map(|cleanup| cleanup.record_id).collect();
        assert_eq!(resumed, ["fresh", "nineteen", "six"]);
        assert_eq!(CleanupStore::load(&directory).all().len(), 3);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn lists_read_leniently() {
        let directory = directory("lenient");
        std::fs::write(
            directory.join("edge-cleanups.json"),
            r#"[{"id":"a","destinationId":"D","recordId":"R","objectKey":"x.png","sharePageKey":null,"copies":[],"forgetOwn":true},{"id":"b"},"junk"]"#,
        )
        .unwrap();
        let all = CleanupStore::load(&directory).all();
        assert_eq!(all.len(), 1);
        // Saved by a build without createdAt or tries: created now, 0 tries.
        assert_eq!(all[0].tries, 0);
        assert!(now_seconds() - all[0].created_at < 60);
        assert!(CleanupStore::load(&directory.join("missing")).all().is_empty());
        let _ = std::fs::remove_dir_all(&directory);
    }
}
