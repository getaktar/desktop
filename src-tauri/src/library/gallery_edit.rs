//! Edit Gallery... (docs/share-pages.md, part 7, "Edit a gallery"): a
//! gallery's files in a new order, some taken off, other uploads of its
//! destination added, written again at the same key (same link) with the
//! same `created` and `expires`. A gallery left with no files is closed.
//!
//! Two kinds of gallery: one made with Share as Gallery (kept in the
//! library, `store::Gallery`, whose records don't know it) and one made at
//! upload (the records that share one `.gallery.html` page key).

use serde::{Deserialize, Serialize};

use super::bulk::{self, Action, Facts};
use super::events;
use crate::core::SharedCore;
use crate::history::UploadRecord;
use crate::share_page::{Kind, Page};
use crate::t;

/// Which gallery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum GalleryTarget {
    /// Library > Galleries (Share as Gallery).
    Library { id: String },
    /// Made at upload: the records whose page is `page_key`.
    Upload { destination_id: String, page_key: String },
}

/// What the dialog starts from.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GalleryEdit {
    pub destination_id: String,
    /// In page order.
    pub member_ids: Vec<String>,
    /// Other uploads of the destination that Add Uploads... offers, newest
    /// first.
    pub candidate_ids: Vec<String>,
}

/// What a gallery is now.
struct Current {
    destination_id: String,
    page_key: String,
    closed: bool,
    member_ids: Vec<String>,
}

fn current(core: &SharedCore, target: &GalleryTarget) -> Result<Current, String> {
    match target {
        GalleryTarget::Library { id } => {
            let gallery = core.history.library().gallery(id).ok_or_else(|| t!("It doesn’t exist any more."))?;
            Ok(Current { destination_id: gallery.destination_id, page_key: gallery.page_key, closed: gallery.closed, member_ids: gallery.member_ids })
        }
        GalleryTarget::Upload { destination_id, page_key } => {
            let records = core.history.with_page(destination_id, page_key);
            if records.is_empty() || !page_key.ends_with(".gallery.html") {
                return Err(t!("It doesn’t exist any more."));
            }
            Ok(Current {
                destination_id: destination_id.clone(),
                page_key: page_key.clone(),
                closed: records.iter().any(|record| record.share_page_closed),
                member_ids: records.into_iter().map(|record| record.id).collect(),
            })
        }
    }
}

/// The page's data (`{{DATA}}`) from its HTML.
pub fn page_data(html: &str) -> Option<serde_json::Value> {
    let start = html.find("<script id=\"aktar-data\"")?;
    let open = start + html[start..].find('>')? + 1;
    let end = open + html[open..].find("</script>")?;
    serde_json::from_str(&html[open..end]).ok()
}

/// The order of a gallery made at upload, as its page lists the files:
/// each `files[].url` (public or presigned, query left out) ends with its
/// record's key. Records the page doesn't list follow, oldest first.
pub fn page_order(urls: &[String], records: &[UploadRecord]) -> Vec<String> {
    let mut left: Vec<&UploadRecord> = records.iter().collect();
    let mut order = Vec::new();
    for url in urls {
        let path = url.split(['?', '#']).next().unwrap_or_default();
        if let Some(index) = left.iter().position(|record| path.ends_with(&format!("/{}", crate::output::encode_key_path(&record.object_key)))) {
            order.push(left.remove(index).id.clone());
        }
    }
    order.extend(left.into_iter().map(|record| record.id.clone()));
    order
}

/// The ids kept for the new page, in order: known, not repeated, at most
/// `MAX_GALLERY_FILES`.
pub fn cleaned_ids(ids: &[String], known: impl Fn(&str) -> bool) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    ids.iter().filter(|id| known(id) && seen.insert(id.to_string())).take(bulk::MAX_GALLERY_FILES).cloned().collect()
}

/// Whether `record` can join the gallery: what Share as Gallery takes, on
/// the gallery's destination; for a gallery made at upload also not an
/// upload with its own page.
fn can_join(core: &SharedCore, target: &GalleryTarget, destination_id: &str, record: &UploadRecord) -> bool {
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id);
    record.destination_id == destination_id
        && bulk::eligibility(Action::Gallery, record, destination.as_ref(), &Facts::default()).is_ok()
        && (matches!(target, GalleryTarget::Library { .. }) || record.share_page_key.is_none())
}

/// The gallery's files and what can be added.
pub async fn load(core: &SharedCore, target: &GalleryTarget) -> Result<GalleryEdit, String> {
    let gallery = current(core, target)?;
    let mut member_ids = gallery.member_ids.clone();
    if let GalleryTarget::Upload { destination_id, page_key } = target {
        // In the page's order, read from the page itself.
        let records = core.history.with_page(destination_id, page_key);
        let urls = match bulk::storage_for(core, destination_id) {
            Ok((_, storage)) => {
                let key = if gallery.closed { crate::share_page::closed_key(page_key) } else { page_key.clone() };
                page_urls(&storage, &key).await
            }
            Err(_) => Vec::new(),
        };
        member_ids = page_order(&urls, &records);
    }
    let candidate_ids = core
        .history
        .all()
        .into_iter()
        .filter(|record| !member_ids.contains(&record.id) && can_join(core, target, &gallery.destination_id, record))
        .map(|record| record.id)
        .collect();
    Ok(GalleryEdit { destination_id: gallery.destination_id, member_ids, candidate_ids })
}

async fn read_page(storage: &crate::storage::Backend, key: &str) -> Option<serde_json::Value> {
    let (bytes, _) = storage.get_small(key, 4 * 1024 * 1024).await.ok()??;
    page_data(&String::from_utf8(bytes).ok()?)
}

async fn page_urls(storage: &crate::storage::Backend, key: &str) -> Vec<String> {
    read_page(storage, key)
        .await
        .and_then(|data| data["files"].as_array().map(|files| files.iter().filter_map(|file| file["url"].as_str().map(str::to_string)).collect()))
        .unwrap_or_default()
}

/// Save: the page written again at its key from `ids` (in order). Files
/// taken off a gallery made at upload lose its page; added ones get it.
pub async fn save(core: &SharedCore, target: &GalleryTarget, ids: Vec<String>) -> Result<(), String> {
    let gallery = current(core, target)?;
    let (host, storage) = bulk::storage_for(core, &gallery.destination_id)?;
    // A limited file never goes on the page, a member from before included.
    let records: Vec<UploadRecord> = cleaned_ids(&ids, |id| {
        core.history.get(id).is_some_and(|record| {
            !crate::edge::links::is_limited_key(&record.object_key) && (gallery.member_ids.iter().any(|member| member == id) || can_join(core, target, &gallery.destination_id, &record))
        })
    })
    .iter()
    .filter_map(|id| core.history.get(id))
    .collect();
    let now = crate::util::now_millis();
    let lang = crate::i18n::current();
    let aside = crate::share_page::closed_key(&gallery.page_key);
    let write_key = if gallery.closed { aside.clone() } else { gallery.page_key.clone() };
    if records.is_empty() {
        // Nothing left to show: the link says it's closed.
        let page = Page::new(Kind::Closed, &lang, now).with_look(host.page_theme.as_ref());
        storage.put_page(&gallery.page_key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
        if gallery.closed {
            let _ = storage.delete(&aside).await;
        }
    } else {
        // The same `created` and `expires` as the page had.
        let old = read_page(&storage, &write_key).await;
        let mut files = Vec::new();
        for record in &records {
            files.push(bulk::gallery_file(core, record, now).await?);
        }
        let created = old.as_ref().and_then(|data| data["created"].as_str()).and_then(crate::util::parse_iso8601).unwrap_or(now);
        let mut page = bulk::gallery_page(&files, created, None).with_look(host.page_theme.as_ref());
        if let Some(old) = &old {
            page.expires = old["expires"].as_str().map(str::to_string);
            // A guide's title, numbers and captions, and a video's captions.
            page.carry_over(old);
        }
        storage.put_page(&write_key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
    }
    let new_ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();
    match target {
        GalleryTarget::Library { id } => {
            let library = core.history.library();
            let names: Vec<String> = records.iter().map(|record| record.local_filename.clone()).collect();
            library.set_gallery_members(id, &new_ids, &bulk::gallery_title(&names), now).map_err(|error| error.to_string())?;
            if new_ids.is_empty() && !gallery.closed {
                library.set_gallery_closed(id, true, now).map_err(|error| error.to_string())?;
            }
        }
        GalleryTarget::Upload { destination_id, page_key } => {
            let removed: Vec<String> = gallery.member_ids.iter().filter(|id| !new_ids.contains(id)).cloned().collect();
            let added: Vec<String> = new_ids.iter().filter(|id| !gallery.member_ids.contains(id)).cloned().collect();
            core.history.clear_share_page(&removed);
            core.history.set_share_page(&added, page_key);
            if gallery.closed && !added.is_empty() {
                core.history.set_page_closed(destination_id, page_key, true);
            }
        }
    }
    crate::cloudflare::purge_in_background(core, &host, &crate::output::resolve_public_url(&host.public_base_url, &gallery.page_key));
    core.notify(crate::core::events::HISTORY_CHANGED);
    core.notify(events::LIBRARY_CHANGED);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, key: &str, created_at: i64) -> UploadRecord {
        let destination: crate::destinations::DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "D", "name": "Files", "preset": "amazonS3", "endpoint": "https://s3.example.com", "region": "us-east-1", "bucket": "b",
            "publicBaseURL": "https://cdn.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false
        }))
        .unwrap();
        let mut record = UploadRecord::from_object(&destination, key, 1);
        record.id = id.into();
        record.created_at = created_at;
        record
    }

    #[test]
    fn reads_a_pages_data() {
        let mut page = Page::new(Kind::Gallery, "en", 1_000);
        page.expires = Some("2026-12-31T00:00:00Z".into());
        let data = page_data(&crate::share_page::build_page(&page)).unwrap();
        assert_eq!(data["created"], "1970-01-01T00:00:01Z");
        assert_eq!(data["expires"], "2026-12-31T00:00:00Z");
        assert_eq!(page_data("<html>no data</html>"), None);
    }

    #[test]
    fn orders_members_as_the_page_lists_them() {
        let records = vec![record("A", "2026/12/a b.png", 1), record("B", "2026/12/b.png", 2), record("C", "2026/12/c.png", 3)];
        let urls = vec![
            // Presigned path-style, then public with a space encoded.
            "https://s3.example.com/b/2026/12/c.png?X-Amz-Signature=1".to_string(),
            "https://cdn.example.com/2026/12/a%20b.png".to_string(),
            "https://cdn.example.com/2026/12/gone.png".to_string(),
        ];
        assert_eq!(page_order(&urls, &records), ["C", "A", "B"]);
        assert_eq!(page_order(&[], &records), ["A", "B", "C"]);
    }

    #[test]
    fn keeps_known_ids_once_and_in_order() {
        let ids: Vec<String> = ["B", "A", "B", "X", "C"].iter().map(|id| id.to_string()).collect();
        assert_eq!(cleaned_ids(&ids, |id| id != "X"), ["B", "A", "C"]);
        let many: Vec<String> = (0..300).map(|index| index.to_string()).collect();
        assert_eq!(cleaned_ids(&many, |_| true).len(), bulk::MAX_GALLERY_FILES);
    }

    #[test]
    fn targets_read_as_the_window_sends_them() {
        let library: GalleryTarget = serde_json::from_str(r#"{"kind":"library","id":"G1"}"#).unwrap();
        assert_eq!(library, GalleryTarget::Library { id: "G1".into() });
        let upload: GalleryTarget = serde_json::from_str(r#"{"kind":"upload","destinationId":"D","pageKey":"a.png.gallery.html"}"#).unwrap();
        assert_eq!(upload, GalleryTarget::Upload { destination_id: "D".into(), page_key: "a.png.gallery.html".into() });
    }
}
