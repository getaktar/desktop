//! Views, downloads and the first view of uploads (docs/aktar-edge.md, E1),
//! from the Worker's `POST stats`: for the Library's details and Table
//! view, and the local API's `GET /v1/uploads/{id}/views`. Answers are kept
//! in memory for a minute, so moving through the Library doesn't ask again.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::admin::{Admin, KeyStats};
use super::EdgeSettings;
use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::history::UploadRecord;
use crate::t;

/// How long an answer is kept.
const KEPT: Duration = Duration::from_secs(60);

/// One upload's counts, as the windows get them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordViews {
    /// The share page's views when it has one, else the file's.
    pub views: u64,
    /// The file's downloads.
    pub downloads: u64,
    /// Unix milliseconds, none until the first counted request.
    pub first_viewed_at: Option<i64>,
    /// False in workers.dev mode for a link that goes straight to the
    /// bucket: nothing is counted for it.
    pub counted: bool,
    /// Why the counts couldn't be read (Edge can't be reached, the key
    /// was refused, the key isn't on this PC).
    pub error: Option<String>,
}

/// The keys a record is counted under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordKeys {
    pub file: String,
    pub page: Option<String>,
}

impl RecordKeys {
    pub fn of(record: &UploadRecord) -> Self {
        Self { file: record.object_key.clone(), page: record.share_page_key.clone().filter(|key| !key.is_empty()) }
    }

    fn all(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.file).chain(self.page.as_ref())
    }
}

/// Whether the record's link goes through the Worker: always in route
/// mode while the link is on Edge's host, in workers.dev mode only for
/// links made on Edge's address (share pages and Edge links).
pub fn counted(record: &UploadRecord, edge: &EdgeSettings) -> bool {
    let base = format!("{}/", edge.url);
    record.public_url.starts_with(&base) || record.share_url.as_deref().is_some_and(|url| url.starts_with(&base))
}

/// The counts for a record from its keys' stats (missing keys: none yet).
pub fn record_views(keys: &RecordKeys, stats: &HashMap<String, KeyStats>) -> RecordViews {
    let file = stats.get(&keys.file).copied().unwrap_or_default();
    let page = keys.page.as_ref().map(|key| stats.get(key).copied().unwrap_or_default());
    let first_viewed_at = keys.all().filter_map(|key| stats.get(key)).filter_map(|stats| stats.first_at).min().map(|seconds| seconds.saturating_mul(1000));
    RecordViews { views: page.unwrap_or(file).views, downloads: file.downloads, first_viewed_at, counted: true, error: None }
}

/// (destination id, key) to when it was read and its stats (none: no
/// counts yet).
type Cache = HashMap<(String, String), (Instant, Option<KeyStats>)>;

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// The stats of `keys` on the destination's Worker, from the cache when
/// they're fresh.
async fn stats_for(destination_id: &str, edge: &EdgeSettings, edge_key: &str, keys: &[String]) -> Result<HashMap<String, KeyStats>, String> {
    let now = Instant::now();
    let mut found = HashMap::new();
    let mut missing = Vec::new();
    {
        let mut cache = CACHE.lock().unwrap();
        let cache = cache.get_or_insert_with(HashMap::new);
        cache.retain(|_, (read, _)| now.duration_since(*read) < KEPT);
        for key in keys {
            match cache.get(&(destination_id.to_string(), key.clone())) {
                Some((_, Some(stats))) => {
                    found.insert(key.clone(), *stats);
                }
                Some((_, None)) => {}
                None => missing.push(key.clone()),
            }
        }
    }
    missing.sort();
    missing.dedup();
    if missing.is_empty() {
        return Ok(found);
    }
    let answered = Admin::new(&edge.url, edge_key)?.stats(&missing).await?;
    let mut cache = CACHE.lock().unwrap();
    let cache = cache.get_or_insert_with(HashMap::new);
    for key in missing {
        let stats = answered.get(&key).copied();
        if let Some(stats) = stats {
            found.insert(key.clone(), stats);
        }
        cache.insert((destination_id.to_string(), key), (Instant::now(), stats));
    }
    Ok(found)
}

/// The counts of every record on a destination with Edge, one request
/// per destination. Records elsewhere are left out.
pub async fn views(core: &SharedCore, records: &[UploadRecord]) -> HashMap<String, RecordViews> {
    let destinations: HashMap<String, DestinationConfig> = core.destinations.all().into_iter().map(|destination| (destination.id.clone(), destination)).collect();
    let mut by_destination: HashMap<&str, Vec<&UploadRecord>> = HashMap::new();
    for record in records {
        if destinations.get(&record.destination_id).is_some_and(|destination| destination.edge.is_some()) {
            by_destination.entry(record.destination_id.as_str()).or_default().push(record);
        }
    }
    let mut answer = HashMap::new();
    for (destination_id, records) in by_destination {
        let destination = &destinations[destination_id];
        let Some(edge) = destination.edge.clone() else { continue };
        let not_counted = || RecordViews { counted: false, ..RecordViews::default() };
        let (counted_records, others): (Vec<&UploadRecord>, Vec<&UploadRecord>) = records.into_iter().partition(|record| counted(record, &edge));
        for record in others {
            answer.insert(record.id.clone(), not_counted());
        }
        if counted_records.is_empty() {
            continue;
        }
        let keys: Vec<String> = counted_records.iter().flat_map(|record| RecordKeys::of(record).all().cloned().collect::<Vec<_>>()).collect();
        let result = match crate::credentials::load_edge_key(destination_id) {
            Some(edge_key) => stats_for(destination_id, &edge, &edge_key, &keys).await,
            None => Err(t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one.")),
        };
        for record in counted_records {
            let views = match &result {
                Ok(stats) => record_views(&RecordKeys::of(record), stats),
                Err(error) => RecordViews { counted: true, error: Some(error.clone()), ..RecordViews::default() },
            };
            answer.insert(record.id.clone(), views);
        }
    }
    answer
}

/// `GET /v1/uploads/{id}/views`: the counts whatever the mode, or why
/// there are none.
pub enum ApiViews {
    Views(RecordViews),
    NoEdge,
    Failed(String),
}

pub async fn api_views(core: &SharedCore, record: &UploadRecord) -> ApiViews {
    let Some(destination) = core.destinations.find(Some(&record.destination_id)).filter(|destination| destination.id == record.destination_id) else {
        return ApiViews::NoEdge;
    };
    let Some(edge) = destination.edge.clone() else { return ApiViews::NoEdge };
    let Some(edge_key) = crate::credentials::load_edge_key(&destination.id) else {
        return ApiViews::Failed(t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."));
    };
    let keys = RecordKeys::of(record);
    let wanted: Vec<String> = keys.all().cloned().collect();
    match stats_for(&destination.id, &edge, &edge_key, &wanted).await {
        Ok(stats) => ApiViews::Views(RecordViews { counted: counted(record, &edge), ..record_views(&keys, &stats) }),
        Err(error) => ApiViews::Failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(public_url: &str, page: Option<&str>) -> UploadRecord {
        let destination = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://files.example.com", true);
        let mut record = UploadRecord::from_object(&destination, "2026/12/a.png", 10);
        record.public_url = public_url.into();
        record.share_page_key = page.map(str::to_string);
        record.share_url = page.map(|page| format!("https://pub-1.r2.dev/{page}"));
        record
    }

    fn stats(views: u64, downloads: u64, first_at: Option<i64>) -> KeyStats {
        KeyStats { views, downloads, bots: 0, first_at, last_at: first_at }
    }

    #[test]
    fn counts_a_record_from_its_keys() {
        let mut answer = HashMap::new();
        answer.insert("2026/12/a.png".to_string(), stats(3, 5, Some(1_700_000_100)));
        answer.insert("p/abc.html".to_string(), stats(9, 0, Some(1_700_000_000)));
        // A share page: its views, the file's downloads, the earliest first view.
        let views = record_views(&RecordKeys::of(&record("https://files.example.com/2026/12/a.png", Some("p/abc.html"))), &answer);
        assert_eq!(views, RecordViews { views: 9, downloads: 5, first_viewed_at: Some(1_700_000_000_000), counted: true, error: None });
        // Just the file.
        let views = record_views(&RecordKeys::of(&record("https://files.example.com/2026/12/a.png", None)), &answer);
        assert_eq!((views.views, views.downloads, views.first_viewed_at), (3, 5, Some(1_700_000_100_000)));
        // Nothing counted yet.
        let views = record_views(&RecordKeys::of(&record("https://files.example.com/2026/12/a.png", None)), &HashMap::new());
        assert_eq!((views.views, views.downloads, views.first_viewed_at), (0, 0, None));
    }

    #[test]
    fn only_links_through_edge_are_counted() {
        let route = crate::edge::tests::sample();
        assert!(counted(&record("https://files.example.com/2026/12/a.png", None), &route));
        // Another host, or one that only starts the same.
        assert!(!counted(&record("https://pub-1.r2.dev/2026/12/a.png", None), &route));
        assert!(!counted(&record("https://files.example.com.evil.net/a.png", None), &route));
        // workers.dev: a share page on Edge's address is.
        let workers_dev = EdgeSettings { url: "https://pub-1.r2.dev".into(), mode: crate::edge::EdgeMode::WorkersDev, ..route };
        assert!(counted(&record("https://elsewhere.example/a.png", Some("p/abc.html")), &workers_dev));
    }
}
