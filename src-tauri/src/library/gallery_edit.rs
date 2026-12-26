//! Edit Gallery... (docs/share-pages.md, part 7, "Edit a gallery"): a
//! gallery's files in a new order, some taken off, other uploads of its
//! destination added, written again at the same key (same link) with the
//! same `created` and `expires` and whatever else only the page knows. When
//! it can't be read, nothing changes. A gallery left with no files is
//! closed.
//!
//! Two kinds of gallery: one made with Share as Gallery (kept in the
//! library, `store::Gallery`, whose records don't know it) and one made at
//! upload (the records that share one `.gallery.html` page key).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::bulk::{self, Action, Facts};
use super::{events, gallery_keeper};
use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::history::{GalleryId, UploadRecord};
use crate::share_page::gallery::{Found, GalleryPage};
use crate::share_page::{closed_key, Kind, Page};
use crate::storage::{Backend, StorageError};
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
            if records.is_empty() || !crate::share_page::is_gallery_key(page_key) {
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
    serde_json::from_str(crate::share_page::data_text(html)?).ok()
}

/// The uploads a page lists, in its order, each file found by its address.
/// A group's page can also list uploads it reused, whose link opens a page
/// of their own or the file, so every upload of the destination counts; of
/// several with the same file, the first given.
fn listed_on(page: &GalleryPage, records: &[UploadRecord], destination: &DestinationConfig) -> Vec<String> {
    let mut at: HashMap<String, Vec<&str>> = HashMap::new();
    for record in records {
        for address in gallery_keeper::addresses_on(destination, record) {
            at.entry(address).or_default().push(&record.id);
        }
    }
    let mut listed: Vec<String> = Vec::new();
    for entry in &page.entries {
        let found = entry.address().and_then(|address| at.get(&address)?.iter().find(|id| !listed.iter().any(|other| other == *id)).copied());
        listed.extend(found.map(str::to_string));
    }
    listed
}

/// The uploads whose link opens the page at `page_key`, then the
/// destination's others, newest first.
fn uploads_for(core: &SharedCore, destination_id: &str, page_key: &str) -> Vec<UploadRecord> {
    let mut records = core.history.with_page(destination_id, page_key);
    let others = core.history.all().into_iter().filter(|record| record.destination_id == destination_id && record.share_page_key.as_deref() != Some(page_key));
    records.extend(others);
    records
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
    // Only what Save keeps: not an object of the bucket browser that has no
    // history entry.
    let mut member_ids: Vec<String> = gallery.member_ids.iter().filter(|id| core.history.get_listed(id).is_some()).cloned().collect();
    if let GalleryTarget::Upload { destination_id, page_key } = target {
        // As the page itself has them; the ones it doesn't list follow. When
        // it can't be read, nor could Save: without it, the files only the
        // page knows of would be missing here, and gone after Save.
        let (host, storage) = bulk::storage_for(core, destination_id)?;
        let (page, _) = current_page(&storage, page_key, gallery.closed).await?;
        let mut listed = page.map(|page| listed_on(&page, &uploads_for(core, destination_id, page_key), &host)).unwrap_or_default();
        member_ids.retain(|id| !listed.contains(id));
        listed.append(&mut member_ids);
        member_ids = listed;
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

/// A gallery's page, None when there's none, and whether its link is
/// closed, which keeps the page aside. `closed` is what this device knows:
/// another one may have closed or reopened the link since.
async fn current_page(storage: &Backend, page_key: &str, closed: bool) -> Result<(Option<GalleryPage>, bool), String> {
    let aside = closed_key(page_key);
    if closed {
        if let Found::Gallery(page) = find(storage, &aside).await? {
            return Ok((Some(page), true));
        }
    }
    match find(storage, page_key).await? {
        Found::Gallery(page) => Ok((Some(page), false)),
        Found::Nothing => Ok((None, closed)),
        Found::Closed if closed => Ok((None, true)),
        Found::Closed => match find(storage, &aside).await? {
            Found::Gallery(page) => Ok((Some(page), true)),
            _ => Ok((None, true)),
        },
    }
}

/// Written over, a page loses what only it knows, so an answer that doesn't
/// tell whether there is one is an error. A key that may only upload can't
/// read it: its link shows it then, as to a visitor.
async fn find(storage: &Backend, key: &str) -> Result<Found, String> {
    match storage.get_small(key, 4 * 1024 * 1024).await {
        Ok(Some((html, _))) => {
            return Found::read(&String::from_utf8_lossy(&html)).ok_or_else(|| t!("This was shared from a newer version of Aktar. Update Aktar and try again."));
        }
        // FTP answers for a file it may not read as for one that isn't there.
        Ok(None) if !storage.object_exists(key).await.unwrap_or(false) => return Ok(Found::Nothing),
        Ok(None) | Err(StorageError::AccessDenied | StorageError::Refused) => {}
        Err(error) => return Err(error.to_string()),
    }
    let name = key.rsplit('/').next().unwrap_or(key);
    visit(&storage.public_url(key)).await.ok_or_else(|| t!("Couldn’t check: the key can’t read {0}.", name))
}

/// What a link opens now. None when that's no answer: a sign-in page, say.
async fn visit(link: &str) -> Option<Found> {
    let client = crate::http::client_builder().timeout(std::time::Duration::from_secs(30)).build().ok()?;
    let response = client.get(link).header(reqwest::header::CACHE_CONTROL, "no-cache").send().await.ok()?;
    if matches!(response.status().as_u16(), 404 | 410) {
        return Some(Found::Nothing);
    }
    Found::read(&response.text().await.ok()?)
}

/// Save: the page written again at its key from `ids` (in order). Files
/// taken off a gallery made at upload lose its page; added ones get it.
pub async fn save(core: &SharedCore, target: &GalleryTarget, ids: Vec<String>) -> Result<(), String> {
    let page = current(core, target)?;
    let page = GalleryId { destination_id: page.destination_id, page_key: page.page_key };
    let _making = core.galleries.making(page, ids.iter().cloned()).await;
    let mut gallery = current(core, target)?;
    let (host, storage) = bulk::storage_for(core, &gallery.destination_id)?;
    let now = crate::util::now_millis();
    let lang = crate::i18n::current();
    // Nothing to keep when no file is left, or when none was before.
    let mut old = None;
    if ids.iter().any(|id| core.history.get_listed(id).is_some()) && !gallery.member_ids.is_empty() {
        let (page, closed) = current_page(&storage, &gallery.page_key, gallery.closed).await?;
        if closed != gallery.closed {
            match target {
                GalleryTarget::Library { id } => core.history.library().set_gallery_closed(id, closed, now).map_err(|error| error.to_string())?,
                GalleryTarget::Upload { destination_id, page_key } => core.history.set_page_closed(destination_id, page_key, closed),
            }
        }
        (old, gallery.closed) = (page, closed);
    }
    // Uploads the page lists without being where their link goes: a group's
    // reused ones.
    let mut listed = match (target, &old) {
        (GalleryTarget::Upload { destination_id, page_key }, Some(page)) => listed_on(page, &uploads_for(core, destination_id, page_key), &host),
        _ => Vec::new(),
    };
    listed.retain(|id| !gallery.member_ids.contains(id));
    // A limited file never goes on the page, a member from before included,
    // nor one deleted while the dialog was open.
    let records: Vec<UploadRecord> = cleaned_ids(&ids, |id| {
        core.history.get_listed(id).is_some_and(|record| {
            let was_there = gallery.member_ids.iter().chain(&listed).any(|member| member == id);
            !crate::edge::links::is_limited_key(&record.object_key) && (was_there || can_join(core, target, &gallery.destination_id, &record))
        })
    })
    .iter()
    .filter_map(|id| core.history.get(id))
    .collect();
    let aside = closed_key(&gallery.page_key);
    let old_names = old.as_ref().map(|page| page.texts("name")).unwrap_or_default();
    if records.is_empty() {
        // Nothing left to show: the link says it's closed.
        let page = Page::new(Kind::Closed, &lang, now).with_look(host.page_theme.as_ref());
        storage.put_page(&gallery.page_key, crate::share_page::build_page(&page)).await.map_err(|error| error.to_string())?;
        if gallery.closed {
            let _ = storage.delete(&aside).await;
        }
    } else {
        let mut files = Vec::new();
        for record in &records {
            files.push(bulk::gallery_file(core, record, now).await?);
        }
        // The same `created` and `expires` as the page had.
        let created = old.as_ref().and_then(GalleryPage::created).unwrap_or(now);
        let mut page = bulk::gallery_page(&files, created, None).with_look(host.page_theme.as_ref());
        page.expires = old.as_ref().and_then(GalleryPage::expires).map(str::to_string);
        let html = match (old, GalleryPage::new(page.clone())) {
            (Some(old), Some(mut again)) => {
                let addresses: Vec<_> = records.iter().map(|record| gallery_keeper::addresses_of(core, record)).collect();
                again.keep_rest(old, &addresses);
                again.html()
            }
            _ => crate::share_page::build_page(&page),
        };
        let key = if gallery.closed { &aside } else { &gallery.page_key };
        storage.put_page(key, html).await.map_err(|error| error.to_string())?;
    }
    let new_ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();
    match target {
        GalleryTarget::Library { id } => {
            let library = core.history.library();
            let names: Vec<String> = records.iter().map(|record| record.local_filename.clone()).collect();
            let title = library.gallery(id).map(|gallery| gallery_keeper::title_after(&gallery.title, &old_names, &names)).unwrap_or_default();
            library.set_gallery_members(id, &new_ids, &title, now).map_err(|error| error.to_string())?;
            if new_ids.is_empty() && !gallery.closed {
                library.set_gallery_closed(id, true, now).map_err(|error| error.to_string())?;
            }
        }
        GalleryTarget::Upload { destination_id, page_key } => {
            let removed: Vec<String> = gallery.member_ids.iter().filter(|id| !new_ids.contains(id)).cloned().collect();
            // A reused one keeps its own link.
            let added: Vec<String> = new_ids.iter().filter(|id| !gallery.member_ids.contains(id) && !listed.contains(id)).cloned().collect();
            core.history.clear_share_page(&removed);
            core.history.set_share_page(&added, page_key);
            if gallery.closed && !added.is_empty() {
                core.history.set_page_closed(destination_id, page_key, true);
            }
            let page = GalleryId { destination_id: destination_id.clone(), page_key: page_key.clone() };
            for id in removed.iter().chain(listed.iter().filter(|id| !new_ids.contains(id))) {
                core.history.set_gallery_place(id, &page, None);
            }
            for record in new_ids.iter().filter_map(|id| core.history.get(id)) {
                core.history.mark_shown(&record, &page, false);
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

    fn destination(endpoint: &str, public_base_url: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": "D", "name": "Files", "preset": "amazonS3", "endpoint": endpoint, "region": "us-east-1", "bucket": "b",
            "publicBaseURL": public_base_url, "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": true
        }))
        .unwrap()
    }

    fn record(id: &str, key: &str, created_at: i64) -> UploadRecord {
        let mut record = UploadRecord::from_object(&destination("https://s3.example.com", "https://cdn.example.com"), key, 1);
        record.id = id.into();
        record.created_at = created_at;
        record
    }

    const PAGE: &str = "/b/sub/a.png.gallery.html";
    const ASIDE: &str = "/b/sub/a.png.gallery.html.closed";
    const LINK: &str = "/cdn/sub/a.png.gallery.html";

    fn gallery(name: &str) -> (u16, String) {
        let mut page = Page::new(Kind::Gallery, "en", 0);
        page.files = Some(vec![crate::share_page::PageFile { name: name.into(), ..Default::default() }]);
        (200, crate::share_page::build_page(&page))
    }

    /// What Save finds when the bucket (`/b/<key>`) and the links
    /// (`/cdn/<key>`) have these answers, and none for anything else.
    async fn found(closed: bool, answers: &[(&str, (u16, String))]) -> Result<(Vec<String>, bool), String> {
        use crate::storage::test_server::{serve, Reply};
        let answers: Vec<(String, (u16, String))> = answers.iter().map(|(path, answer)| (path.to_string(), answer.clone())).collect();
        let (server, _) = serve(move |request| {
            let answer = answers.iter().find(|(path, _)| path == request.path().trim_end_matches('/')).map(|(_, answer)| answer.clone());
            let missing = || (404, "<Error><Code>NoSuchKey</Code></Error>".to_string());
            let (status, body) = answer.unwrap_or_else(missing);
            Reply::text(status, body)
        })
        .await;
        let destination = destination(&server, &format!("{server}/cdn"));
        let keys = crate::credentials::StorageCredentials { access_key_id: "AKID".into(), secret_access_key: "secret".into(), ..Default::default() };
        let storage = crate::storage::backend(&destination, &keys).unwrap();
        let (page, closed) = current_page(&storage, "sub/a.png.gallery.html", closed).await?;
        Ok((page.map(|page| page.texts("name")).unwrap_or_default(), closed))
    }

    #[tokio::test]
    async fn finds_a_page_wherever_it_is_now() {
        let closed = || (200, crate::share_page::build_page(&Page::new(Kind::Closed, "en", 0)));
        let a = || (vec!["a.png".to_string()], true);
        let none = Vec::new();
        for noted in [false, true] {
            assert_eq!(found(noted, &[]).await, Ok((none.clone(), noted)));
            assert_eq!(found(noted, &[(PAGE, gallery("a.png"))]).await, Ok((a().0, false)), "open again, or still");
            assert_eq!(found(noted, &[(PAGE, closed()), (ASIDE, gallery("a.png"))]).await, Ok(a()), "closed on another device, or here");
            assert_eq!(found(noted, &[(PAGE, closed())]).await, Ok((none.clone(), true)));
            for other in [r#"<script id="aktar-data" type="application/json">{"v":2,"kind":"gallery","files":[]}</script>"#, "<html></html>"] {
                let error = found(noted, &[(PAGE, (200, other.into()))]).await.unwrap_err();
                assert_eq!(error, "This was shared from a newer version of Aktar. Update Aktar and try again.");
            }
        }
    }

    #[tokio::test]
    async fn a_page_its_key_cannot_read_is_read_by_its_link() {
        let refused = (403, "<Error><Code>AccessDenied</Code></Error>".to_string());
        // As FTP answers: no such file, but the listing has it.
        let listing = "<ListBucketResult><Contents><Key>sub/a.png.gallery.html</Key><Size>1</Size></Contents></ListBucketResult>";
        for bucket in [(PAGE, refused.clone()), ("/b", (200, listing.to_string()))] {
            assert_eq!(found(false, &[bucket.clone(), (LINK, gallery("a.png"))]).await, Ok((vec!["a.png".into()], false)));
            for gone in [404, 410] {
                assert_eq!(found(false, &[bucket.clone(), (LINK, (gone, "Not found".into()))]).await, Ok((Vec::new(), false)));
            }
            for (status, body) in [(200, "Sign in"), (403, "Forbidden")] {
                let error = found(false, &[bucket.clone(), (LINK, (status, body.into()))]).await.unwrap_err();
                assert_eq!(error, "Couldn’t check: the key can’t read a.png.gallery.html.");
            }
        }
        // An error of another kind says nothing about the page.
        let failed = (400, "<Error><Code>InvalidRequest</Code><Message>No</Message></Error>".to_string());
        assert!(found(false, &[(PAGE, failed), (LINK, gallery("a.png"))]).await.is_err());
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
    fn finds_the_uploads_a_page_lists() {
        let destination = destination("https://s3.example.com", "https://cdn.example.com");
        let mut reused = record("R", "old/b.png", 0);
        reused.share_page_key = Some("old/b.png.html".into());
        let records = vec![record("A", "2026/12/a b.png", 1), record("B", "b.png", 2), record("C", "2026/12/c.png", 3), reused, record("C2", "2026/12/c.png", 4)];
        let page = |urls: &[&str]| {
            let mut page = Page::new(Kind::Gallery, "en", 0);
            page.files = Some(urls.iter().map(|url| crate::share_page::PageFile { url: url.to_string(), ..Default::default() }).collect());
            GalleryPage::new(page).unwrap()
        };
        let urls = [
            // Presigned path-style, then public with a space encoded.
            "https://s3.example.com/b/2026/12/c.png?X-Amz-Signature=1",
            "https://cdn.example.com/2026/12/a%20b.png",
            "https://cdn.example.com/2026/12/gone.png",
            // One the group reused, and not `b.png`.
            "https://cdn.example.com/old/b.png",
        ];
        assert_eq!(listed_on(&page(&urls), &records, &destination), ["C", "A", "R"]);
        assert!(listed_on(&page(&[]), &records, &destination).is_empty());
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
