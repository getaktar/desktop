//! Keeps gallery pages in step with their files (docs/share-pages.md in the
//! Mac repo, "When a file of a gallery is deleted"): a file that's deleted
//! or moved to the trash leaves every gallery that lists it, and a restored
//! one goes back to its place. A page that can't be read or written stays
//! as it was; that's only logged, as the delete or restore itself is done
//! by then.
//!
//! The two kinds of gallery are `gallery_edit`'s: made at upload, or with
//! Share as Gallery.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::store::Gallery;
use crate::core::SharedCore;
use crate::destinations::{DestinationConfig, StorageKind};
use crate::history::{GalleryId, GalleryPlace, History, UploadRecord};
use crate::share_page::gallery::{address, Away, Fields, GalleryFiles, GalleryPage, Json};
use crate::share_page::{self, Caption, Kind, Page, PageFile};
use crate::storage::{Backend, StorageError};

/// Far more than a gallery of `MAX_GALLERY_FILES` takes.
const MAX_PAGE_BYTES: u64 = 4 * 1024 * 1024;

/// What it needs of the app around it.
pub trait Surroundings: Sync {
    fn history(&self) -> &History;
    /// None when the destination is gone.
    fn destination(&self, id: &str) -> Option<DestinationConfig>;
    /// Its storage; none when its keys are gone.
    fn storage(&self, destination: &DestinationConfig) -> Option<Backend>;
    /// The page a gallery's link opens was written again.
    fn page_written(&self, destination: &DestinationConfig, page_key: &str);
    /// A gallery changed in the library.
    fn library_changed(&self);
}

impl Surroundings for SharedCore {
    fn history(&self) -> &History {
        &self.history
    }

    fn destination(&self, id: &str) -> Option<DestinationConfig> {
        self.destinations.all().into_iter().find(|destination| destination.id == id)
    }

    fn storage(&self, destination: &DestinationConfig) -> Option<Backend> {
        crate::storage::backend(destination, &crate::credentials::load(&destination.id).ok()?).ok()
    }

    fn page_written(&self, destination: &DestinationConfig, page_key: &str) {
        crate::cloudflare::purge_in_background(self, destination, &crate::output::resolve_public_url(&destination.public_base_url, page_key));
    }

    fn library_changed(&self) {
        self.notify(super::events::LIBRARY_CHANGED);
    }
}

/// A file that's gone from its key, noted while its history entries are
/// still there.
#[derive(Debug, Clone)]
pub struct LostFile {
    destination_id: String,
    /// What a page may link it by (`gallery::address`).
    addresses: HashSet<String>,
    /// Its history entries; none for an object Aktar has none of.
    record_ids: Vec<String>,
    /// The galleries its entries' links open, and the ones of those whose
    /// link is closed.
    own: HashSet<GalleryId>,
    closed: HashSet<GalleryId>,
    /// Other galleries that list it.
    others: HashSet<GalleryId>,
    /// Before its history entries were read.
    noted_at: Instant,
    /// When it went to the trash; none when it's gone for good.
    pub trashed_at: Option<i64>,
    /// Whether a gallery goes along with its last file: not when only this
    /// object was deleted (the bucket browser).
    pub takes_page: bool,
}

impl LostFile {
    /// The file of a history entry, with the other entries of its key.
    pub fn of(history: &History, record: &UploadRecord, destination: &DestinationConfig) -> Self {
        let noted_at = Instant::now();
        // As it is now: it may have got its page since the caller read it.
        let mut records = vec![history.get(&record.id).unwrap_or_else(|| record.clone())];
        if destination.capabilities().keys {
            records.extend(history.with_object(&destination.id, &record.object_key).into_iter().filter(|other| other.id != record.id));
        }
        Self::new(noted_at, history, records, &record.object_key, destination)
    }

    /// The object at `key`, with history entries or without.
    pub fn at(history: &History, key: &str, destination: &DestinationConfig) -> Self {
        let noted_at = Instant::now();
        Self::new(noted_at, history, history.with_object(&destination.id, key), key, destination)
    }

    fn new(noted_at: Instant, history: &History, records: Vec<UploadRecord>, key: &str, destination: &DestinationConfig) -> Self {
        let mut addresses = addresses_of_key(key, destination);
        addresses.extend(records.iter().filter_map(|record| address(&record.public_url)));
        Self {
            destination_id: destination.id.clone(),
            addresses,
            own: records.iter().filter_map(UploadRecord::own_gallery).collect(),
            closed: records.iter().filter(|record| record.share_page_closed).filter_map(UploadRecord::own_gallery).collect(),
            others: records.iter().flat_map(|record| history.gallery_places(&record.id)).map(|place| place.gallery).collect(),
            record_ids: records.into_iter().map(|record| record.id).collect(),
            noted_at,
            trashed_at: None,
            takes_page: true,
        }
    }
}

/// A file that's back from the trash, by its history entry.
#[derive(Debug, Clone)]
pub struct RestoredFile {
    pub record_id: String,
    /// Where it was in the trash: its gallery may be next to it.
    pub trash_key: String,
}

#[derive(Debug, Clone)]
enum Change {
    Lost(Box<LostFile>),
    Restored(RestoredFile),
}

/// What changed in one gallery.
#[derive(Default)]
struct Work {
    lost: Vec<LostFile>,
    restored: Vec<RestoredFile>,
}

#[derive(Default)]
struct Waiting {
    /// How many `together` are going.
    holds: usize,
    changes: Vec<Change>,
}

#[derive(Default)]
pub struct GalleryKeeper {
    waiting: Mutex<Waiting>,
    /// One lock per page, there while someone has it or waits for it.
    pages: Mutex<HashMap<GalleryId, Arc<tokio::sync::Mutex<()>>>>,
    made: Mutex<Vec<Arc<Made>>>,
}

/// A page and the uploads put on it: a delete that began before it was there
/// doesn't know of it.
struct Made {
    page: GalleryId,
    uploads: HashSet<String>,
    /// None while it's being written.
    finished_at: OnceLock<Instant>,
}

/// A page being written (`GalleryKeeper::making`), until it's dropped.
pub struct Making {
    made: Arc<Made>,
    /// None while it waits for the page.
    alone: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl Making {
    pub fn page_key(&self) -> &str {
        &self.made.page.page_key
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        // Before the page is let go: whatever changes it next is later.
        let _ = self.made.finished_at.set(Instant::now());
        drop(self.alone.take());
    }
}

/// Counts as a hold until it's dropped, the work done or given up.
struct Hold<'a>(&'a Mutex<Waiting>);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().holds -= 1;
    }
}

impl GalleryKeeper {
    /// Once the file is gone and its history entries are deleted (or say
    /// it's in the trash).
    pub async fn lost(&self, around: &impl Surroundings, mut file: LostFile) {
        let noted_at = file.noted_at;
        for made in self.made.lock().unwrap().iter().filter(|made| made.finished_at.get().is_none_or(|at| *at >= noted_at)) {
            if file.record_ids.iter().any(|id| made.uploads.contains(id)) {
                file.own.insert(made.page.clone());
            } else if file.record_ids.is_empty() && made.page.destination_id == file.destination_id {
                // Only the page tells whether it lists an object without a
                // history entry.
                file.others.insert(made.page.clone());
            }
        }
        self.update(around, vec![Change::Lost(Box::new(file))]).await;
    }

    /// Once files are back from the trash and their history entries say so.
    pub async fn restored(&self, around: &impl Surroundings, files: Vec<RestoredFile>) {
        self.update(around, files.into_iter().map(Change::Restored).collect()).await;
    }

    /// Several deletes or restores: each gallery is written once, when
    /// `work` is done.
    pub async fn together<T>(&self, around: &impl Surroundings, work: impl Future<Output = T>) -> T {
        self.waiting.lock().unwrap().holds += 1;
        let hold = Hold(&self.waiting);
        let result = Box::pin(work).await;
        drop(hold);
        self.update(around, Vec::new()).await;
        result
    }

    /// Whatever reads a gallery's page and writes it back, or takes it
    /// away, does it alone, for as long as it keeps this: two at once would
    /// undo each other. Asked for again by the one that has it, it never
    /// comes.
    pub async fn alone(&self, destination_id: &str, page_key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gallery = GalleryId { destination_id: destination_id.to_string(), page_key: page_key.to_string() };
        let page = {
            let mut pages = self.pages.lock().unwrap();
            pages.retain(|_, page| Arc::strong_count(page) > 1);
            pages.entry(gallery).or_default().clone()
        };
        page.lock_owned().await
    }

    /// Puts uploads on a gallery's page, a new one or not: the caller alone
    /// (`alone`) writes it and notes it, on the uploads or in the library
    /// (Share as Gallery), for as long as it keeps this. One deleted
    /// meanwhile comes off the page after that, as from any other.
    pub async fn making(&self, page: GalleryId, uploads: impl IntoIterator<Item = String>) -> Making {
        let made = Arc::new(Made { page, uploads: uploads.into_iter().collect(), finished_at: OnceLock::new() });
        {
            let mut all = self.made.lock().unwrap();
            // No delete takes an hour.
            all.retain(|made| made.finished_at.get().is_none_or(|at| at.elapsed() < Duration::from_secs(3600)));
            all.push(made.clone());
        }
        let mut making = Making { made, alone: None };
        making.alone = Some(self.alone(&making.made.page.destination_id, &making.made.page.page_key).await);
        making
    }

    /// Uploads in the trash are about to be deleted for good: the keys of
    /// the gallery pages there that go with them. A page goes with the last
    /// upload whose link opens it. Until then it stays, next to the one of
    /// those that was deleted last, where a restore looks for it, and
    /// without these.
    pub async fn pages_leaving(&self, around: &impl Surroundings, records: &[UploadRecord], storage: &Backend) -> Result<Vec<String>, StorageError> {
        let history = around.history();
        let is_leaving = |record: &UploadRecord| records.iter().any(|other| other.id == record.id);
        let galleries: HashSet<GalleryId> = records.iter().filter_map(UploadRecord::own_gallery).collect();
        let mut gone = Vec::new();
        for id in galleries {
            let _alone = self.alone(&id.destination_id, &id.page_key).await;
            let in_trash: Vec<UploadRecord> = history.trashed_of_gallery(&id).into_iter().filter(|record| record.own_gallery().as_ref() == Some(&id)).collect();
            let folder = |record: &UploadRecord| crate::trash::entry(record.trash_key.as_deref()?).map(|entry| entry.deleted_on);
            let staying: HashSet<_> = in_trash.iter().filter(|record| !is_leaving(record)).filter_map(folder).collect();
            let is_opened = !staying.is_empty() || !history.with_page(&id.destination_id, &id.page_key).is_empty();
            let days: HashSet<_> = in_trash.iter().filter_map(folder).collect();
            for day in days {
                for key in [id.page_key.clone(), share_page::closed_key(&id.page_key)] {
                    let trashed = crate::trash::key_on(&key, day);
                    if !storage.object_exists(&trashed).await? {
                        continue;
                    }
                    if !is_opened {
                        gone.push(trashed);
                        continue;
                    }
                    let Some(next) = staying.get(&day).or_else(|| staying.iter().max()) else { continue };
                    let target = crate::trash::key_on(&key, *next);
                    let is_written = write_without(around, &id, records, (&trashed, &target), storage).await?;
                    if target == trashed {
                        continue;
                    }
                    if is_written {
                        storage.delete(&trashed).await?;
                    } else {
                        crate::trash::move_key(storage, &trashed, &target).await?;
                    }
                }
            }
        }
        Ok(gone)
    }

    async fn update(&self, around: &impl Surroundings, changes: Vec<Change>) {
        let changes = {
            let mut waiting = self.waiting.lock().unwrap();
            waiting.changes.extend(changes);
            if waiting.holds > 0 {
                return;
            }
            std::mem::take(&mut waiting.changes)
        };
        if changes.is_empty() {
            return;
        }
        let works = Mutex::new(work_for(around.history(), changes).into_iter());
        let write_each = || async {
            loop {
                let next = works.lock().unwrap().next();
                let Some((gallery, work)) = next else { break };
                let _alone = self.alone(&gallery.destination_id, &gallery.page_key).await;
                // On the heap, as it's large with every storage's requests in
                // it, and each delete would have it four times.
                if let Err(error) = Box::pin(write(around, &gallery, &work)).await {
                    log::warn!("Could not update the gallery {}: {error}", gallery.page_key);
                }
            }
        };
        // Four galleries at a time.
        tokio::join!(write_each(), write_each(), write_each(), write_each());
    }
}

/// The galleries `changes` are about.
fn work_for(history: &History, changes: Vec<Change>) -> HashMap<GalleryId, Work> {
    let shared: Vec<(GalleryId, HashSet<String>)> =
        history.library().galleries().into_iter().map(|gallery| (page_of(&gallery), gallery.member_ids.into_iter().collect())).collect();
    // One made in the bucket browser can list objects without a history
    // entry; only its page tells which.
    let mut has_unknown: HashMap<&GalleryId, bool> = HashMap::new();
    let mut works: HashMap<GalleryId, Work> = HashMap::new();
    for change in changes {
        match change {
            Change::Lost(file) => {
                let mut galleries = &file.own | &file.others;
                for (gallery, members) in &shared {
                    let lists_it = if file.record_ids.is_empty() {
                        gallery.destination_id == file.destination_id && *has_unknown.entry(gallery).or_insert_with(|| members.iter().any(|id| !history.has(id)))
                    } else {
                        file.record_ids.iter().any(|id| members.contains(id))
                    };
                    if lists_it {
                        galleries.insert(gallery.clone());
                    }
                }
                for gallery in galleries {
                    works.entry(gallery).or_default().lost.push(LostFile::clone(&file));
                }
            }
            Change::Restored(file) => {
                // Not one that's in the trash again.
                let Some(record) = history.get_listed(&file.record_id) else { continue };
                let mut galleries: HashSet<GalleryId> = history.gallery_places(&record.id).into_iter().map(|place| place.gallery).chain(record.own_gallery()).collect();
                // Deleted within the same `together`: the pages still show
                // it, and its places aren't kept yet.
                galleries.extend(works.iter().filter(|(_, work)| work.lost.iter().any(|lost| lost.record_ids.contains(&record.id))).map(|(gallery, _)| gallery.clone()));
                for gallery in galleries {
                    works.entry(gallery).or_default().restored.push(file.clone());
                }
            }
        }
    }
    works
}

fn page_of(gallery: &Gallery) -> GalleryId {
    GalleryId { destination_id: gallery.destination_id.clone(), page_key: gallery.page_key.clone() }
}

/// Whether an upload was deleted before its group's gallery was written:
/// it's in the trash, or gone with its file. One that's only gone from
/// history still has its file, and one that can't be checked counts as
/// there.
pub async fn is_deleted(around: &impl Surroundings, destination: &DestinationConfig, record_id: &str, object_key: &str) -> bool {
    match around.history().get(record_id) {
        Some(record) => record.trashed_at.is_some(),
        None => match around.storage(destination) {
            Some(storage) => matches!(storage.object_exists(object_key).await, Ok(false)),
            None => false,
        },
    }
}

// MARK: - Writing a page

/// A destination and its storage.
struct Host {
    config: DestinationConfig,
    storage: Backend,
}

fn host(around: &impl Surroundings, destination_id: &str) -> Option<Host> {
    let config = around.destination(destination_id)?;
    let storage = around.storage(&config)?;
    Some(Host { config, storage })
}

async fn write(around: &impl Surroundings, id: &GalleryId, work: &Work) -> Result<(), StorageError> {
    let history = around.history();
    let library = history.library();
    let Some(host) = host(around, &id.destination_id) else { return Ok(()) };
    // Made with Share as Gallery; none for an upload group's.
    let shared = library.galleries().into_iter().find(|gallery| page_of(gallery) == *id);
    let own: Vec<&LostFile> = work.lost.iter().filter(|file| file.own.contains(id)).collect();
    if shared.is_none() && !own.is_empty() && !history.others_with_page(&id.destination_id, &id.page_key, "") {
        remove_page(id, &own, &host.storage).await;
        return Ok(());
    }

    let is_closed = match &shared {
        Some(gallery) => gallery.closed,
        None => history.page_closed(&id.destination_id, &id.page_key),
    };
    let mut key = if is_closed { share_page::closed_key(&id.page_key) } else { id.page_key.clone() };
    let mut page = read(&key, &host.storage).await?;
    let mut came_back = false;
    // From the trash only with an upload whose link opens it: with another
    // one, nothing would ever delete it again.
    if page.is_none() && shared.is_none() && back_in(history, id, work).iter().any(|record| record.own_gallery().as_ref() == Some(id)) {
        let away = away_in(history, id, work);
        let trash_keys = work.restored.iter().map(|file| file.trash_key.as_str()).chain(away.iter().filter_map(|record| record.trash_key.as_deref()));
        came_back = bring_page_back(id, trash_keys, &host.storage).await?;
        page = read(&key, &host.storage).await?;
    }
    // After the waits: more may have changed in history meanwhile.
    let (back, away) = (back_in(history, id, work), away_in(history, id, work));
    let mut reopens = false;
    if let (None, Some(gallery), true) = (&page, &shared, is_closed) {
        let places: Vec<GalleryPlace> = back.iter().filter_map(|record| history.gallery_place(&record.id, id)).collect();
        if places.iter().any(|place| place.entry.is_some()) {
            // Its last file went and is back: the page is made again, its
            // link open unless it was closed before that.
            let mut new = Page::new(Kind::Gallery, &crate::i18n::current(), gallery.created_at).with_look(host.config.page_theme.as_ref());
            new.expires = gallery.expires_at.map(share_page::iso8601);
            page = GalleryPage::new(new);
            reopens = places.iter().any(|place| place.closed);
            if reopens {
                key = id.page_key.clone();
            }
        }
    }
    let Some(mut page) = page.filter(|page| !page.is_expired(crate::util::now_millis())) else { return Ok(()) };

    let old = page.entries.clone();
    let mut files = GalleryFiles::new(&old, places_of(history, away.iter().chain(&back), id));
    for file in &work.lost {
        let record = file.trashed_at.and_then(|_| holder(history, file, id, shared.as_ref()));
        files.take(&file.addresses, record);
    }
    // In the trash and still listed: the page went there with them. Unless
    // it did, another upload that has the key now is the one it lists.
    for record in &away {
        if came_back || history.with_object(&record.destination_id, &record.object_key).is_empty() {
            files.take(&addresses_of(around, record), Some(&record.id));
        }
    }
    for record in &back {
        if files.shows(&addresses_of(around, record)) {
            files.forget(&record.id);
        } else if let Some(entry) = files.away(&record.id).cloned() {
            files.put_back(&record.id, restored(around, entry, record).await);
        }
    }
    // Deleted on another device, which kept its place there: last. After
    // the ones above, as a file can have several entries.
    for record in back.iter().filter(|record| record.own_gallery().as_ref() == Some(id)) {
        if !files.shows(&addresses_of(around, record)) {
            if let Some(entry) = entry_for(around, record).await {
                files.append(&record.id, entry);
            }
        }
    }

    page.entries = files.shown();
    let is_changed = page.entries != old;
    let is_empty = page.entries.is_empty();
    if is_changed {
        match &shared {
            Some(gallery) if is_empty => close_empty(gallery, &host, history).await?,
            // An upload group's page goes with its uploads, not before.
            None if is_empty => return Ok(()),
            _ => host.storage.put_page(&key, page.html()).await?,
        }
        if let Some(gallery) = &shared {
            if reopens {
                save(library.set_gallery_closed(&gallery.id, false, crate::util::now_millis()));
            }
            update_members(history, gallery, &old, &files, &work.lost);
            around.library_changed();
        }
    }

    let closed = is_empty && !is_closed;
    for (index, item) in files.items().iter().enumerate().filter(|(_, item)| item.is_away) {
        if let Some(record) = &item.record {
            history.set_gallery_place(record, id, Some(GalleryPlace { gallery: id.clone(), index: Some(index), entry: Some(item.entry.json()), closed }));
        }
    }
    for record in back.iter().filter(|record| files.shows(&addresses_of(around, record))) {
        history.mark_shown(record, id, shared.is_some());
    }

    if is_changed && key == id.page_key {
        around.page_written(&host.config, &id.page_key);
    }
    Ok(())
}

/// The files of a gallery that belong on its page again: restored now, or
/// while the page couldn't be written or was still in the trash (they kept
/// their place).
fn back_in(history: &History, id: &GalleryId, work: &Work) -> Vec<UploadRecord> {
    let mut back: Vec<UploadRecord> = work.restored.iter().filter_map(|file| history.get_listed(&file.record_id)).collect();
    for record in history.waiting_for_gallery(id) {
        if !back.iter().any(|other| other.id == record.id) {
            back.push(record);
        }
    }
    back
}

/// Its files in the trash that were lost before. One just lost that was
/// still waiting to go back has its place already.
fn away_in(history: &History, id: &GalleryId, work: &Work) -> Vec<UploadRecord> {
    let just_lost: HashSet<&String> = work.lost.iter().flat_map(|file| &file.record_ids).collect();
    let mut away = history.trashed_of_gallery(id);
    away.retain(|record| !just_lost.contains(&record.id) || history.gallery_place(&record.id, id).is_some_and(|place| place.index.is_some()));
    away
}

/// None when there's no page at `key`.
async fn read(key: &str, storage: &Backend) -> Result<Option<GalleryPage>, StorageError> {
    let Some((bytes, _)) = storage.get_small(key, MAX_PAGE_BYTES).await? else { return Ok(None) };
    match GalleryPage::read(&String::from_utf8_lossy(&bytes)) {
        Some(page) => Ok(Some(page)),
        None => Err(StorageError::Unknown(format!("{key} isn't a gallery page this version can read."))),
    }
}

/// The places uploads keep in a gallery.
fn places_of<'a>(history: &History, records: impl Iterator<Item = &'a UploadRecord>, id: &GalleryId) -> Vec<Away> {
    records
        .filter_map(|record| {
            let place = history.gallery_place(&record.id, id)?;
            Some(Away { entry: Fields::read(place.entry.as_deref()?)?, record: record.id.clone(), place: place.index? })
        })
        .collect()
}

/// A gallery's page in the trash, written from one key to another without
/// the files that are there with it: they keep their places instead, as ones
/// deleted before the page went. False, with nothing written, when it lists
/// none of `leaving` or isn't a gallery (the one Close Link leaves at the
/// link).
async fn write_without(around: &impl Surroundings, id: &GalleryId, leaving: &[UploadRecord], (from, to): (&str, &str), storage: &Backend) -> Result<bool, StorageError> {
    let history = around.history();
    let Some((html, _)) = storage.get_small(from, MAX_PAGE_BYTES).await? else { return Ok(false) };
    let Some(mut page) = GalleryPage::read(&String::from_utf8_lossy(&html)) else { return Ok(false) };
    // The ones that stay first: a file can have several history entries.
    let (going, staying): (Vec<_>, Vec<_>) = history.trashed_of_gallery(id).into_iter().partition(|record| leaving.iter().any(|other| other.id == record.id));
    let mut files = GalleryFiles::new(&page.entries, places_of(history, staying.iter().chain(&going), id));
    if !going.iter().any(|record| files.shows(&addresses_of(around, record))) {
        return Ok(false);
    }
    for record in staying.iter().chain(&going) {
        files.take(&addresses_of(around, record), Some(&record.id));
    }
    page.entries = files.shown();
    storage.put_page(to, page.html()).await?;
    for (index, item) in files.items().iter().enumerate().filter(|(_, item)| item.is_away) {
        if let Some(record) = &item.record {
            history.set_gallery_place(record, id, Some(GalleryPlace { gallery: id.clone(), index: Some(index), entry: Some(item.entry.json()), closed: false }));
        }
    }
    Ok(true)
}

/// The gallery of an upload group goes with the last upload whose link
/// opens it, to the trash when that went there.
async fn remove_page(id: &GalleryId, files: &[&LostFile], storage: &Backend) {
    if !files.iter().any(|file| file.takes_page) {
        return;
    }
    let mut keys = vec![id.page_key.clone()];
    if files.iter().any(|file| file.closed.contains(id)) {
        keys.push(share_page::closed_key(&id.page_key));
    }
    let trashed_at = files.iter().filter_map(|file| file.trashed_at).max();
    for key in keys {
        // One that's gone already is fine.
        let result = match trashed_at {
            Some(trashed_at) => crate::trash::move_key(storage, &key, &crate::trash::key_for(&key, trashed_at)).await,
            None => storage.delete(&key).await,
        };
        if let Err(error) = result {
            log::debug!("Could not take the gallery {key} away: {error}");
        }
    }
}

/// The page (and the one kept aside while its link is closed) from the
/// trash folder of one of its files; false when none has it.
async fn bring_page_back(id: &GalleryId, trash_keys: impl Iterator<Item = &str>, storage: &Backend) -> Result<bool, StorageError> {
    let mut tried = HashSet::new();
    for trash_key in trash_keys {
        let Some(trashed) = crate::trash::key_besides(&id.page_key, trash_key) else { continue };
        if !tried.insert(trashed.clone()) || !storage.object_exists(&trashed).await? {
            continue;
        }
        crate::trash::move_key(storage, &trashed, &id.page_key).await?;
        let closed_key = share_page::closed_key(&id.page_key);
        if let Some(trashed) = crate::trash::key_besides(&closed_key, trash_key) {
            if storage.object_exists(&trashed).await.unwrap_or(false) {
                if let Err(error) = crate::trash::move_key(storage, &trashed, &closed_key).await {
                    log::debug!("Could not restore the share page {closed_key}: {error}");
                }
            }
        }
        return Ok(true);
    }
    Ok(false)
}

/// A gallery made from existing uploads has no file left: its link says
/// so, as Close Link's does. One closed already loses the page kept aside.
async fn close_empty(gallery: &Gallery, host: &Host, history: &History) -> Result<(), StorageError> {
    if gallery.closed {
        return host.storage.delete(&share_page::closed_key(&gallery.page_key)).await;
    }
    let now = crate::util::now_millis();
    let page = Page::new(Kind::Closed, &crate::i18n::current(), now).with_look(host.config.page_theme.as_ref());
    host.storage.put_page(&gallery.page_key, share_page::build_page(&page)).await?;
    save(history.library().set_gallery_closed(&gallery.id, true, now));
    Ok(())
}

fn update_members(history: &History, gallery: &Gallery, old: &[Fields], files: &GalleryFiles, lost: &[LostFile]) {
    let mut members = gallery.member_ids.clone();
    // Objects without a history entry are known only by their place.
    if members.len() == old.len() {
        let unknown: HashSet<&String> = lost.iter().filter(|file| file.record_ids.is_empty()).flat_map(|file| &file.addresses).collect();
        let mut entries = old.iter();
        members.retain(|id| {
            let is_gone = entries.next().and_then(Fields::address).is_some_and(|address| unknown.contains(&address));
            !is_gone || history.has(id)
        });
    }
    let away = files.items().iter().filter(|item| item.is_away).filter_map(|item| item.record.as_ref());
    let left: HashSet<&String> = lost.iter().flat_map(|file| &file.record_ids).chain(away).collect();
    members.retain(|id| !left.contains(id));
    for (index, item) in files.items().iter().filter(|item| !item.is_away).enumerate() {
        if let Some(record) = item.record.as_ref().filter(|record| !members.contains(record)) {
            members.insert(index.min(members.len()), record.clone());
        }
    }
    let names = |entries: &[Fields]| entries.iter().map(|entry| entry.string("name").unwrap_or_default().to_string()).collect::<Vec<_>>();
    let title = title_after(&gallery.title, &names(old), &names(&files.shown()));
    save(history.library().set_gallery_members(&gallery.id, &members, &title, crate::util::now_millis()));
}

/// What the Library calls a shared gallery whose files' names go from `old`
/// to `new`. One named through the local API keeps its name, and an empty
/// one too, to be told apart in the list.
pub fn title_after(title: &str, old: &[String], new: &[String]) -> String {
    let is_named = !old.is_empty() && title != share_page::gallery_title(old);
    if new.is_empty() || is_named { title.to_string() } else { share_page::gallery_title(new) }
}

fn save(result: super::store::Result<()>) {
    if let Err(error) = result {
        log::error!("Could not update the library: {error}");
    }
}

/// Which of a file's history entries keeps its place while it's in the
/// trash: the one the gallery knows. Not one that's gone since (a watched
/// folder keeps only the newest).
fn holder<'a>(history: &History, file: &'a LostFile, id: &GalleryId, shared: Option<&Gallery>) -> Option<&'a str> {
    let ids: Vec<&'a String> = file.record_ids.iter().filter(|record| history.has(record)).collect();
    let member = shared.and_then(|gallery| ids.iter().find(|record| gallery.member_ids.contains(record)));
    let own = || ids.iter().find(|record| history.get(record).and_then(|record| record.own_gallery()).as_ref() == Some(id));
    member.or_else(own).or(ids.first()).map(|record| record.as_str())
}

// MARK: - Links and entries

/// What a page may link the file at `key` by: its public link, and where
/// it is at the S3 endpoint (temporary links), with the bucket in the path
/// or in the host's name. The SDK picks one of those by more than the
/// destination's own setting.
fn addresses_of_key(key: &str, destination: &DestinationConfig) -> HashSet<String> {
    let mut addresses = HashSet::new();
    if !destination.capabilities().keys {
        return addresses;
    }
    if !destination.public_base_url.trim().is_empty() {
        addresses.extend(address(&crate::output::resolve_public_url(&destination.public_base_url, key)));
    }
    if destination.kind() == StorageKind::S3 {
        if let Some(endpoint) = address(&crate::storage::normalized_endpoint(&destination.endpoint)) {
            let (endpoint, bucket) = (endpoint.trim_end_matches('/'), destination.bucket.trim());
            addresses.insert(format!("{endpoint}/{bucket}/{key}"));
            addresses.insert(format!("{}.{endpoint}/{key}", bucket.to_lowercase()));
        }
    }
    addresses
}

/// What a page may link an upload's file by.
pub(super) fn addresses_of(around: &impl Surroundings, record: &UploadRecord) -> HashSet<String> {
    match around.destination(&record.destination_id) {
        Some(destination) => addresses_on(&destination, record),
        None => address(&record.public_url).into_iter().collect(),
    }
}

pub(super) fn addresses_on(destination: &DestinationConfig, record: &UploadRecord) -> HashSet<String> {
    let mut addresses = addresses_of_key(&record.object_key, destination);
    addresses.extend(address(&record.public_url));
    addresses
}

/// A file's links now: its own, and its captions'.
async fn links(around: &impl Surroundings, record: &UploadRecord) -> Option<(String, Vec<Caption>)> {
    let Host { config, storage } = host(around, &record.destination_id)?;
    if !config.capabilities().keys || !config.capabilities().key_links {
        return (!record.public_url.is_empty()).then(|| (record.public_url.clone(), Vec::new()));
    }
    let mut captions = Vec::new();
    if let Some(key) = record.transcript_key.as_deref() {
        let lang = record.transcript_lang.clone();
        let label = lang.as_deref().map(crate::transcripts::languages::label);
        captions.push(Caption { url: crate::transcripts::link(&config, &storage, key).await, lang, label });
    }
    Some((crate::transcripts::link(&config, &storage, &record.object_key).await, captions))
}

/// The entry of a restored file: without its thumbnail, which was deleted
/// from the bucket, and with new links when it came back under another
/// name.
async fn restored(around: &impl Surroundings, mut entry: Fields, record: &UploadRecord) -> Fields {
    entry.set("thumb", Json::Null);
    let is_renamed = !entry.address().is_some_and(|address| addresses_of(around, record).contains(&address));
    let new_links = if is_renamed { links(around, record).await } else { None };
    if let Some((url, captions)) = new_links {
        entry.set("url", Json::String(url));
        if entry.get("captions").is_some() {
            let new = Fields::of_file(&PageFile { captions, ..PageFile::default() });
            match new.as_ref().and_then(|new| new.get("captions")) {
                Some(captions) => entry.set("captions", captions.clone()),
                None => entry.remove("captions"),
            }
        }
    } else if record.transcript_key.is_none() {
        entry.remove("captions");
    }
    entry
}

async fn entry_for(around: &impl Surroundings, record: &UploadRecord) -> Option<Fields> {
    let (url, captions) = links(around, record).await?;
    Fields::of_file(&PageFile {
        name: record.local_filename.clone(),
        url,
        size: record.byte_size.max(0) as u64,
        mime_type: record.mime_type.clone(),
        captions,
        ..PageFile::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::NewRecord;
    use std::path::PathBuf;

    const PAGE: &str = "a.png.gallery.html";
    const SHARED_PAGE: &str = "galleries/code.gallery.html";
    const CREATED: i64 = 1_793_088_000_000; // 2026-10-27T08:00:00Z
    const DAY: i64 = 86_400_000;

    fn destination(id: &str, public_base_url: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "R2", "preset": "cloudflareR2", "endpoint": "https://acc.r2.cloudflarestorage.com", "region": "auto", "bucket": "b",
            "publicBaseURL": public_base_url, "objectPathTemplate": "{short}.{ext}", "forcePathStyle": true,
        }))
        .unwrap()
    }

    fn gallery_id() -> GalleryId {
        GalleryId { destination_id: "D".into(), page_key: PAGE.into() }
    }

    fn ids(records: &[UploadRecord]) -> Vec<String> {
        records.iter().map(|record| record.id.clone()).collect()
    }

    /// One made with Share as Gallery, still without members.
    fn shared_gallery(title: &str) -> Gallery {
        Gallery {
            id: "G".into(),
            destination_id: "D".into(),
            page_key: SHARED_PAGE.into(),
            member_ids: Vec::new(),
            title: title.into(),
            created_at: CREATED,
            updated_at: CREATED,
            expires_at: None,
            closed: false,
        }
    }

    /// A history, and a folder as the bucket.
    struct Around {
        folder: PathBuf,
        history: History,
        destination: DestinationConfig,
        keeper: GalleryKeeper,
        written: Mutex<Vec<String>>,
    }

    impl Surroundings for Around {
        fn history(&self) -> &History {
            &self.history
        }

        fn destination(&self, id: &str) -> Option<DestinationConfig> {
            (id == self.destination.id).then(|| self.destination.clone())
        }

        fn storage(&self, _: &DestinationConfig) -> Option<Backend> {
            let folder: DestinationConfig = serde_json::from_value(serde_json::json!({
                "id": "L", "name": "Folder", "preset": "localFolder", "endpoint": self.folder.to_string_lossy(), "region": "", "bucket": "",
                "publicBaseURL": "", "objectPathTemplate": "{filename}", "forcePathStyle": false,
            }))
            .unwrap();
            crate::storage::backend(&folder, &Default::default()).ok()
        }

        fn page_written(&self, _: &DestinationConfig, page_key: &str) {
            self.written.lock().unwrap().push(page_key.to_string());
        }

        fn library_changed(&self) {}
    }

    impl Drop for Around {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    impl Around {
        fn new() -> Self {
            Self::on(destination("D", "https://cdn.example.com"))
        }

        fn on(destination: DestinationConfig) -> Self {
            let connection = rusqlite::Connection::open_in_memory().unwrap();
            crate::history::prepare_for_tests(&connection);
            let folder = std::env::temp_dir().join(format!("aktar-galleries-test-{}", crate::util::new_id()));
            std::fs::create_dir_all(&folder).unwrap();
            Self { folder, history: History::for_tests(Arc::new(Mutex::new(connection))), destination, keeper: GalleryKeeper::default(), written: Mutex::default() }
        }

        fn bucket(&self) -> Backend {
            self.storage(&self.destination).unwrap()
        }

        fn put(&self, key: &str, text: &str) {
            let path = self.folder.join(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn text(&self, key: &str) -> Option<String> {
            std::fs::read_to_string(self.folder.join(key)).ok()
        }

        /// The names a page lists; none when there's no page.
        fn names(&self, key: &str) -> Option<String> {
            let page = GalleryPage::read(&self.text(key)?).expect("a gallery");
            Some(page.entries.iter().map(|entry| entry.string("name").unwrap()).collect::<Vec<_>>().join(" "))
        }

        /// The pages written since the last time.
        fn written(&self) -> Vec<String> {
            std::mem::take(&mut *self.written.lock().unwrap())
        }

        fn link(&self, key: &str) -> String {
            match self.destination.public_base_url.as_str() {
                "" => format!("https://acc.r2.cloudflarestorage.com/b/{key}?X-Amz-Signature=old"),
                base => crate::output::resolve_public_url(base, key),
            }
        }

        fn page(&self, keys: &[&str]) -> Page {
            let file = |key: &&str| {
                let url = self.link(key);
                PageFile {
                    name: key.rsplit('/').next().unwrap().to_string(),
                    thumb: Some(format!("{url}.thumb")),
                    og_image: Some(url.clone()),
                    url,
                    size: 100,
                    mime_type: "image/png".into(),
                    ..PageFile::default()
                }
            };
            Page { files: Some(keys.iter().map(file).collect()), ..Page::new(Kind::Gallery, "tr", CREATED) }
        }

        fn put_page(&self, page_key: &str, keys: &[&str]) {
            self.put(page_key, &share_page::build_page(&self.page(keys)));
        }

        fn record(&self, key: &str, page_key: Option<&str>) -> UploadRecord {
            self.put(key, "file");
            self.history.insert(NewRecord {
                local_filename: key.rsplit('/').next().unwrap(),
                object_key: key,
                public_url: &crate::output::resolve_public_url("https://cdn.example.com", key),
                destination: &self.destination,
                mime_type: "image/png",
                byte_size: 100,
                expire_after_days: None,
                content_hash: None,
                watched_folder: None,
                source: None,
                request_note: None,
                created_at: None,
                share_page_key: page_key,
                encryption: None,
            })
        }

        /// An upload group's gallery: its page, and its files with their
        /// history entries.
        fn gallery(&self, keys: &[&str]) -> Vec<UploadRecord> {
            self.put_page(PAGE, keys);
            keys.iter().map(|key| self.record(key, Some(PAGE))).collect()
        }

        fn share_as_gallery(&self, keys: &[&str], member_ids: Vec<String>) {
            self.put_page(SHARED_PAGE, keys);
            let title = share_page::gallery_title(&keys.iter().map(|key| key.to_string()).collect::<Vec<_>>());
            let gallery = Gallery { destination_id: self.destination.id.clone(), member_ids, ..shared_gallery(&title) };
            self.history.library().add_gallery(&gallery).unwrap();
        }

        fn shared(&self) -> Gallery {
            self.history.library().gallery("G").unwrap()
        }

        /// Close Link, by hand.
        fn close(&self, page_key: &str) {
            self.put(&share_page::closed_key(page_key), &self.text(page_key).unwrap());
            self.put(page_key, &share_page::build_page(&Page::new(Kind::Closed, "en", CREATED)));
        }

        /// The way `uploads::delete_record_only` does it.
        async fn delete(&self, record: &UploadRecord) {
            self.finish_delete(record, LostFile::of(&self.history, record, &self.destination)).await;
        }

        async fn finish_delete(&self, record: &UploadRecord, lost: LostFile) {
            self.bucket().delete(&record.object_key).await.unwrap();
            self.history.delete(&record.id);
            self.keeper.lost(self, lost).await;
        }

        /// The way `trash::move_to_trash` does it.
        async fn trash_at(&self, record: &UploadRecord, at: i64) {
            let lost = LostFile { trashed_at: Some(at), ..LostFile::of(&self.history, record, &self.destination) };
            let trash_key = crate::trash::key_for(&record.object_key, at);
            crate::trash::move_key(&self.bucket(), &record.object_key, &trash_key).await.unwrap();
            for entry in self.history.with_object(&self.destination.id, &record.object_key) {
                self.history.set_trashed(&entry.id, at, &trash_key);
            }
            self.keeper.lost(self, lost).await;
        }

        async fn trash(&self, record: &UploadRecord) {
            self.trash_at(record, CREATED).await;
        }

        /// The way `trash::restore` does it.
        async fn restore_to(&self, record: &UploadRecord, key: &str) {
            let trash_key = self.history.get(&record.id).unwrap().trash_key.unwrap();
            crate::trash::move_key(&self.bucket(), &trash_key, key).await.unwrap();
            let url = crate::output::resolve_public_url("https://cdn.example.com", key);
            let mut files = Vec::new();
            for entry in self.history.trashed(&self.destination.id).into_iter().filter(|entry| entry.trash_key.as_ref() == Some(&trash_key)) {
                self.history.restored(&entry.id, (key != entry.object_key).then_some((key, url.as_str())));
                files.push(RestoredFile { record_id: entry.id, trash_key: trash_key.clone() });
            }
            self.keeper.restored(self, files).await;
        }

        async fn restore(&self, record: &UploadRecord) {
            self.restore_to(record, &record.object_key).await;
        }

        /// The way `trash::delete_for_good` does it.
        async fn delete_for_good(&self, records: &[&UploadRecord]) {
            let records: Vec<UploadRecord> = records.iter().map(|record| self.history.get(&record.id).unwrap()).collect();
            let pages = self.keeper.pages_leaving(self, &records, &self.bucket()).await.unwrap();
            for key in records.iter().filter_map(|record| record.trash_key.clone()).chain(pages) {
                self.bucket().delete(&key).await.unwrap();
            }
            self.history.close_gallery_gaps(&records);
            for record in &records {
                self.history.delete(&record.id);
            }
        }

        /// A restore while the group's page can't be written.
        async fn restore_without_page(&self, record: &UploadRecord) {
            let part = self.folder.join(format!(".{PAGE}.aktar-part"));
            std::fs::create_dir(&part).unwrap();
            self.restore(record).await;
            std::fs::remove_dir(&part).unwrap();
        }
    }

    // MARK: - Deleting

    #[tokio::test]
    async fn a_deleted_file_leaves_its_gallery() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "sub/b.png", "b.png"]);
        around.delete(&records[1]).await;
        // Not the file of the same name in another folder, and nothing else
        // of the page changes.
        let page = around.text(PAGE).unwrap();
        assert_eq!(page, share_page::build_page(&around.page(&["a.png", "b.png"])));
        assert!(page.contains("<title>a.png +1</title>"));
        assert_eq!(around.written(), [PAGE]);
        around.delete(&records[2]).await;
        let page = around.text(PAGE).unwrap();
        assert!(page.contains("<title>a.png</title>") && page.contains("content=\"1 file \u{b7} 100 B\""));
        // The page goes with its last file.
        around.delete(&records[0]).await;
        assert_eq!(around.text(PAGE), None);
    }

    #[tokio::test]
    async fn a_temporary_link_is_the_same_file() {
        let around = Around::on(destination("D", ""));
        let records = around.gallery(&["a.png", "b.png", "c.png"]);
        around.delete(&records[1]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png c.png");
        // Written by a device that has the bucket in the host.
        let page = around.text(PAGE).unwrap();
        around.put(PAGE, &page.replace("acc.r2.cloudflarestorage.com/b/", "b.acc.r2.cloudflarestorage.com/"));
        around.delete(&records[2]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png");
    }

    #[tokio::test]
    async fn a_keys_addresses_have_its_temporary_links() {
        for (endpoint, bucket, is_path_style) in [
            ("https://acc.r2.cloudflarestorage.com", "files", true),
            ("https://s3.example.com", "files", false),
            ("https://s3.example.com", "my.files", false),
            ("s3.example.com", "files", false),
            ("http://localhost:9000", "files", true),
            ("https://storage.example.com/s3", "files", false),
        ] {
            let config = DestinationConfig { endpoint: endpoint.into(), bucket: bucket.into(), force_path_style: is_path_style, ..destination("D", "") };
            let credentials = crate::credentials::StorageCredentials { access_key_id: "k".into(), secret_access_key: "s".into(), ..Default::default() };
            let storage = crate::storage::backend(&config, &credentials).unwrap();
            for key in ["a.png", "2026/12/a b+c.png", "\u{e7}/100%25 ?#&=.png"] {
                let link = storage.as_s3().unwrap().temporary_url(key, 60).await.unwrap();
                assert!(addresses_of_key(key, &config).contains(&address(&link).unwrap()), "{link}");
            }
        }
    }

    #[tokio::test]
    async fn several_deletes_write_the_page_once() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png", "d.png"]);
        let deletes = async {
            for record in &records[..3] {
                around.delete(record).await;
            }
            assert_eq!(around.names(PAGE).unwrap(), "a.png b.png c.png d.png");
        };
        around.keeper.together(&around, deletes).await;
        assert_eq!(around.names(PAGE).unwrap(), "d.png");
        assert_eq!(around.written(), [PAGE]);

        // Undo takes the whole group back: nothing is rewritten on the way.
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png"]);
        let deletes = async {
            for record in &records {
                around.delete(record).await;
            }
        };
        around.keeper.together(&around, deletes).await;
        assert_eq!(around.text(PAGE), None);
        assert!(around.written().is_empty());
    }

    #[tokio::test]
    async fn deletes_at_the_same_time_all_count() {
        let around = Around::new();
        let records = around.gallery(&["1.png", "2.png", "3.png", "4.png", "5.png", "6.png"]);
        tokio::join!(around.delete(&records[0]), around.delete(&records[1]), around.delete(&records[2]), around.delete(&records[3]));
        assert_eq!(around.names(PAGE).unwrap(), "5.png 6.png");
        // Nothing is kept for a page no one has.
        drop(around.keeper.alone("D", SHARED_PAGE).await);
        assert_eq!(around.keeper.pages.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_file_deleted_while_its_page_is_made_comes_off_it() {
        let around = Around::new();
        let keys = ["a.png", "b.png", "c.png", "d.png"];
        let records = keys.map(|key| around.record(key, None));
        // They begin before the uploads say which gallery they're in.
        let [a, b, c, d] = records.each_ref().map(|record| LostFile::of(&around.history, record, &around.destination));
        let make = async {
            let making = around.keeper.making(gallery_id(), ids(&records)).await;
            // Until b.png is gone and its delete waits for the page.
            while around.history.has(&records[1].id) {
                tokio::task::yield_now().await;
            }
            around.put_page(PAGE, &keys);
            around.history.set_share_page(&ids(&records), PAGE);
            drop(making);
        };
        tokio::join!(make, around.finish_delete(&records[1], b));
        assert_eq!(around.names(PAGE).unwrap(), "a.png c.png d.png");

        // One over only after the page was written.
        around.finish_delete(&records[2], c).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png d.png");
        // And the page goes with the last one, as when Undo comes meanwhile.
        around.finish_delete(&records[0], a).await;
        around.finish_delete(&records[3], d).await;
        assert_eq!(around.text(PAGE), None);
    }

    #[tokio::test]
    async fn an_upload_taken_off_its_gallery_leaves_the_page_alone() {
        let around = Around::new();
        let records = ["a.png", "b.png"].map(|key| around.record(key, None));
        drop(around.keeper.making(gallery_id(), ids(&records)).await);
        // Emptied with Edit Gallery since: the closed page isn't theirs any
        // more.
        around.put(PAGE, &share_page::build_page(&Page::new(Kind::Closed, "en", CREATED)));
        around.delete(&records[0]).await;
        assert!(around.text(PAGE).is_some());
    }

    #[tokio::test]
    async fn a_closed_link_stays_closed() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png"]);
        let aside = share_page::closed_key(PAGE);
        around.close(PAGE);
        around.history.set_page_closed("D", PAGE, true);
        let live = around.text(PAGE);
        around.delete(&records[0]).await;
        assert_eq!(around.names(&aside).unwrap(), "b.png");
        assert_eq!(around.text(PAGE), live);
        assert!(around.written().is_empty(), "nothing a visitor sees changed");
        around.delete(&records[1]).await;
        assert_eq!((around.text(PAGE), around.text(&aside)), (None, None));
    }

    #[tokio::test]
    async fn a_page_thats_gone_expired_or_unknown_stays_as_it_is() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png", "d.png"]);
        std::fs::remove_file(around.folder.join(PAGE)).unwrap();
        around.delete(&records[0]).await;
        assert_eq!(around.text(PAGE), None, "never written anew");
        let expired = Page { expires: Some(share_page::iso8601(DAY)), ..around.page(&["b.png", "c.png"]) };
        around.put(PAGE, &share_page::build_page(&expired));
        around.delete(&records[1]).await;
        assert_eq!(around.names(PAGE).unwrap(), "b.png c.png");
        around.put(PAGE, "not a page");
        around.delete(&records[2]).await;
        assert_eq!(around.text(PAGE).unwrap(), "not a page");
        assert!(around.written().is_empty());
    }

    #[tokio::test]
    async fn only_the_object_goes_from_the_bucket_browser() {
        let around = Around::new();
        for record in around.gallery(&["a.png", "b.png"]) {
            let lost = LostFile { takes_page: false, ..LostFile::at(&around.history, &record.object_key, &around.destination) };
            around.bucket().delete(&record.object_key).await.unwrap();
            around.history.delete(&record.id);
            around.keeper.lost(&around, lost).await;
        }
        assert_eq!(around.names(PAGE).unwrap(), "b.png", "the page itself is another object there");
    }

    #[tokio::test]
    async fn knows_what_was_deleted_while_its_group_was_going() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png", "d.png"]);
        around.trash(&records[1]).await;
        // Only removed from history: the file is still there.
        around.history.delete(&records[2].id);
        around.delete(&records[3]).await;
        let mut gone = Vec::new();
        for record in &records {
            gone.push(is_deleted(&around, &around.destination, &record.id, &record.object_key).await);
        }
        assert_eq!(gone, [false, true, false, true]);
        // One that can't be checked counts as there.
        assert!(!is_deleted(&around, &around.destination, "another", "../d.png").await);
    }

    // MARK: - The trash

    #[tokio::test]
    async fn a_restored_file_is_back_in_its_place() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png", "d.png"]);
        let before = around.text(PAGE).unwrap();
        around.trash(&records[1]).await;
        around.trash(&records[2]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png d.png");
        around.restore(&records[2]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png c.png d.png");
        around.restore(&records[1]).await;
        // Their bucket thumbnails went with the delete, nothing else.
        let without_thumb = |page: String, key: &str| page.replace(&format!("\"thumb\":\"https://cdn.example.com/{key}.thumb\""), "\"thumb\":null");
        assert_eq!(around.text(PAGE).unwrap(), without_thumb(without_thumb(before, "b.png"), "c.png"));
        assert!(records.iter().all(|record| around.history.gallery_places(&record.id).is_empty()));
    }

    #[tokio::test]
    async fn one_deleted_for_good_from_the_trash_leaves_no_gap() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png", "d.png", "e.png"]);
        for record in &records[1..4] {
            around.trash(record).await;
        }
        for record in [&records[1], &records[3]] {
            around.history.close_gallery_gaps(std::slice::from_ref(record));
            around.history.delete(&record.id);
        }
        around.restore(&records[2]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png c.png e.png");
    }

    #[tokio::test]
    async fn the_page_goes_to_the_trash_with_its_last_file_and_comes_back() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png"]);
        let (monday, thursday) = (CREATED, CREATED + 3 * DAY);
        around.trash_at(&records[0], monday).await;
        // The other two together: the page goes as it is then.
        let others = async {
            around.trash_at(&records[1], thursday).await;
            around.trash_at(&records[2], thursday).await;
        };
        around.keeper.together(&around, others).await;
        assert_eq!(around.text(PAGE), None);
        assert_eq!(around.names(&crate::trash::key_for(PAGE, thursday)).unwrap(), "b.png c.png");
        // Restored from another day's folder, the page is found, without
        // the files still in the trash.
        around.restore(&records[0]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png");
        around.restore(&records[2]).await;
        around.restore(&records[1]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png b.png c.png");
    }

    #[tokio::test]
    async fn a_page_in_the_trash_stays_until_its_last_file_is_deleted_for_good() {
        let (monday, thursday) = (CREATED, CREATED + 3 * DAY);
        // The page is named after the first file, and goes to the trash with
        // the last one deleted: here both are the one that leaves first.
        for days in [[monday, monday, monday], [thursday, monday, monday]] {
            let around = Around::new();
            let records = around.gallery(&["a.png", "b.png", "c.png"]);
            for index in [1, 2, 0] {
                around.trash_at(&records[index], days[index]).await;
            }
            around.delete_for_good(&[&records[0]]).await;
            assert_eq!(around.names(&crate::trash::key_for(PAGE, monday)).unwrap(), "", "it went there with a.png alone");
            around.restore(&records[2]).await;
            assert_eq!(around.names(PAGE).unwrap(), "c.png");
            around.restore(&records[1]).await;
            assert_eq!(around.names(PAGE).unwrap(), "b.png c.png");

            for record in &records[1..] {
                around.trash_at(record, monday).await;
            }
            around.delete_for_good(&[&records[1], &records[2]]).await;
            for day in [monday, thursday] {
                assert_eq!(around.text(&crate::trash::key_for(PAGE, day)), None, "gone with the last of them");
            }
        }
    }

    #[tokio::test]
    async fn a_page_in_the_trash_comes_back_with_an_upload_whose_link_opens_it() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png"]);
        // Added in Edit Gallery: its link stays its own page.
        let added = around.record("c.png", Some("c.png.html"));
        around.history.mark_shown(&added, &gallery_id(), false);
        around.put_page(PAGE, &["a.png", "b.png", "c.png"]);
        for record in [&added, &records[0], &records[1]] {
            around.trash(record).await;
        }
        around.restore(&added).await;
        assert_eq!(around.text(PAGE), None, "nobody's link opens it yet");
        around.restore(&records[1]).await;
        assert_eq!(around.names(PAGE).unwrap(), "b.png c.png");
        around.restore(&records[0]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png b.png c.png");
        assert_eq!(around.history.gallery_places(&added.id), [GalleryPlace { gallery: gallery_id(), index: None, entry: None, closed: false }]);
    }

    #[tokio::test]
    async fn a_restore_that_couldnt_be_written_comes_with_the_next_change() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png"]);
        around.trash(&records[0]).await;
        around.restore_without_page(&records[0]).await;
        assert_eq!(around.names(PAGE).unwrap(), "b.png c.png");
        around.delete(&records[2]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png b.png");
        assert!(around.history.gallery_places(&records[0].id).is_empty());
    }

    #[tokio::test]
    async fn one_trashed_again_while_it_waits_to_go_back_keeps_the_order() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png", "d.png"]);
        for record in &records[1..] {
            around.trash(record).await;
        }
        around.restore_without_page(&records[1]).await;
        around.trash(&records[1]).await;
        for record in [&records[2], &records[1], &records[3]] {
            around.restore(record).await;
        }
        assert_eq!(around.names(PAGE).unwrap(), "a.png b.png c.png d.png");
    }

    #[tokio::test]
    async fn one_waiting_to_go_back_moves_up_too() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png", "d.png"]);
        around.trash(&records[1]).await;
        around.trash(&records[2]).await;
        around.restore_without_page(&records[2]).await;
        // The one before it is deleted for good.
        around.history.close_gallery_gaps(&records[1..2]);
        around.history.delete(&records[1].id);
        around.delete(&records[0]).await;
        assert_eq!(around.names(PAGE).unwrap(), "c.png d.png");
    }

    #[tokio::test]
    async fn a_restore_under_another_name_gets_its_new_link() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png"]);
        around.trash(&records[1]).await;
        around.put("b.png", "another file");
        around.restore_to(&records[1], "b-2.png").await;
        let page = GalleryPage::read(&around.text(PAGE).unwrap()).unwrap();
        let shown: Vec<_> = page.entries.iter().map(|entry| (entry.string("name").unwrap(), entry.string("url").unwrap())).collect();
        assert_eq!(shown, [("a.png", "https://cdn.example.com/a.png"), ("b.png", "https://cdn.example.com/b-2.png")]);
    }

    #[tokio::test]
    async fn a_file_trashed_on_another_device_comes_back_last() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png"]);
        around.trash(&records[0]).await;
        around.history.set_gallery_place(&records[0].id, &gallery_id(), None);
        around.restore(&records[0]).await;
        assert_eq!(around.names(PAGE).unwrap(), "b.png c.png a.png");
    }

    #[tokio::test]
    async fn a_file_with_two_history_entries_is_one_tile() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png"]);
        let newer = around.record("b.png", Some(PAGE));
        around.trash(&records[1]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png c.png");
        around.restore(&records[1]).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png b.png c.png");
        assert!([&records[1], &newer].iter().all(|record| around.history.gallery_places(&record.id).is_empty()));
    }

    #[tokio::test]
    async fn a_file_deleted_and_restored_while_others_go_stays() {
        let around = Around::new();
        let keys = ["a.png", "b.png", "c.png"];
        let records = around.gallery(&keys);
        around.share_as_gallery(&keys, ids(&records));
        let pages = || [PAGE, SHARED_PAGE].map(|page| around.names(page).unwrap());
        let changes = async {
            around.trash(&records[2]).await;
            around.trash(&records[0]).await;
            around.restore(&records[0]).await;
        };
        around.keeper.together(&around, changes).await;
        assert_eq!(pages(), ["a.png b.png"; 2]);
        assert_eq!(around.shared().member_ids, ids(&records[..2]));

        // And the other way round: still in the trash, with its place.
        let changes = async {
            around.restore(&records[2]).await;
            around.trash(&records[2]).await;
        };
        around.keeper.together(&around, changes).await;
        assert_eq!(pages(), ["a.png b.png"; 2]);
        around.restore(&records[2]).await;
        assert_eq!(pages(), ["a.png b.png c.png"; 2]);
        assert_eq!(around.shared().member_ids, ids(&records));
    }

    #[tokio::test]
    async fn a_new_upload_with_the_key_of_one_in_the_trash_stays() {
        let around = Around::new();
        let records = around.gallery(&["a.png", "b.png", "c.png"]);
        around.trash(&records[0]).await;
        // Uploaded again to the same key, and added in Edit Gallery.
        around.record("a.png", Some(PAGE));
        around.put_page(PAGE, &["b.png", "c.png", "a.png"]);
        around.delete(&records[2]).await;
        assert_eq!(around.names(PAGE).unwrap(), "b.png a.png");
    }

    // MARK: - Share as Gallery, and files with a page of their own

    #[tokio::test]
    async fn a_gallery_of_existing_uploads_loses_the_file_and_its_member() {
        let around = Around::new();
        let records = [around.record("x.png", None), around.record("y.png", Some("y.png.html")), around.record("z.png", None)];
        around.share_as_gallery(&["x.png", "y.png", "z.png"], ids(&records));
        around.delete(&records[0]).await;
        assert_eq!(around.names(SHARED_PAGE).unwrap(), "y.png z.png");
        assert_eq!((around.shared().member_ids, around.shared().title), (ids(&records[1..]), "y.png +1".into()));
        around.trash(&records[1]).await;
        assert_eq!((around.shared().member_ids, around.shared().title), (ids(&records[2..]), "z.png".into()));
        around.restore(&records[1]).await;
        assert_eq!((around.shared().member_ids, around.shared().title), (ids(&records[1..]), "y.png +1".into()));

        // One named through the local API keeps its name.
        around.history.library().set_gallery_members("G", &ids(&records[1..]), "Screens", CREATED).unwrap();
        around.delete(&records[2]).await;
        assert_eq!((around.shared().member_ids, around.shared().title), (ids(&records[1..2]), "Screens".into()));
    }

    #[tokio::test]
    async fn an_empty_gallery_closes_until_a_file_is_back() {
        let around = Around::new();
        let records = [around.record("x.png", None), around.record("y.png", None)];
        around.share_as_gallery(&["x.png", "y.png"], ids(&records));
        let trash_both = || async {
            around.trash(&records[0]).await;
            around.trash(&records[1]).await;
        };
        around.keeper.together(&around, trash_both()).await;
        assert!(around.text(SHARED_PAGE).unwrap().contains("\"kind\":\"closed\""));
        let shared = around.shared();
        // Still told apart in the list.
        assert_eq!((shared.closed, shared.member_ids.len(), shared.title.as_str()), (true, 0, "x.png +1"));

        around.restore(&records[1]).await;
        assert_eq!(around.names(SHARED_PAGE).unwrap(), "y.png");
        assert!(!around.shared().closed);
        around.restore(&records[0]).await;
        assert_eq!(around.names(SHARED_PAGE).unwrap(), "x.png y.png");
        assert_eq!(around.shared().member_ids, ids(&records));

        // Closed by hand first: it doesn't open by itself.
        around.close(SHARED_PAGE);
        around.history.library().set_gallery_closed("G", true, CREATED).unwrap();
        around.keeper.together(&around, trash_both()).await;
        around.restore(&records[0]).await;
        assert!(around.shared().closed);
        assert_eq!(around.names(&share_page::closed_key(SHARED_PAGE)).unwrap(), "x.png");
    }

    #[tokio::test]
    async fn galleries_follow_their_files_to_another_destination() {
        let mut around = Around::new();
        let keys = ["a.png", "b.png"];
        let records = around.gallery(&keys);
        around.share_as_gallery(&keys, ids(&records));
        around.trash(&records[1]).await;
        // Move and Keep Links: the same files under another destination.
        around.destination = destination("E", "https://cdn.example.com");
        around.history.repoint_destination("D", &around.destination);
        around.restore(&records[1]).await;
        for page in [PAGE, SHARED_PAGE] {
            assert_eq!(around.names(page).unwrap(), "a.png b.png");
        }
        assert_eq!(around.shared().member_ids, ids(&records));
    }

    #[tokio::test]
    async fn an_object_without_history_is_found_on_the_page() {
        let around = Around::new();
        let known = around.record("x.png", None);
        around.put("y.png", "file");
        around.share_as_gallery(&["x.png", "y.png", "z.png"], vec![known.id.clone(), "Y".into(), "Z".into()]);
        let lost = LostFile::at(&around.history, "y.png", &around.destination);
        around.bucket().delete("y.png").await.unwrap();
        around.keeper.lost(&around, lost).await;
        assert_eq!(around.names(SHARED_PAGE).unwrap(), "x.png z.png");
        assert_eq!(around.shared().member_ids, [known.id, "Z".into()]);
    }

    #[tokio::test]
    async fn a_file_deleted_while_shared_galleries_are_made_of_it_comes_off_them() {
        let around = Around::new();
        let records = ["x.png", "y.png"].map(|key| around.record(key, None));
        // In the bucket, but not in history.
        around.put("z.png", "file");
        let object_gone = std::cell::Cell::new(false);
        let delete_object = async {
            let lost = LostFile::at(&around.history, "z.png", &around.destination);
            around.bucket().delete("z.png").await.unwrap();
            object_gone.set(true);
            around.keeper.lost(&around, lost).await;
        };
        let pages = ["galleries/one.gallery.html", "galleries/two.gallery.html"];
        let make = async {
            let mut making = Vec::new();
            for page_key in pages {
                let page = GalleryId { destination_id: "D".into(), page_key: page_key.into() };
                making.push(around.keeper.making(page, ids(&records)).await);
            }
            // Until both are gone and their deletes wait for the pages.
            while around.history.has(&records[0].id) || !object_gone.get() {
                tokio::task::yield_now().await;
            }
            for (page_key, making) in pages.into_iter().zip(making) {
                around.put_page(page_key, &["x.png", "y.png", "z.png"]);
                let member_ids = ids(&records).into_iter().chain(["Z".into()]).collect();
                let gallery = Gallery { id: page_key.into(), page_key: page_key.into(), member_ids, ..shared_gallery("x.png +2") };
                around.history.library().add_gallery(&gallery).unwrap();
                drop(making);
            }
        };
        tokio::join!(make, around.delete(&records[0]), delete_object);
        for page_key in pages {
            assert_eq!(around.names(page_key).unwrap(), "y.png");
            let gallery = around.history.library().gallery(page_key).unwrap();
            assert_eq!((gallery.member_ids, gallery.title.as_str()), (vec![records[1].id.clone()], "y.png"));
        }
    }

    #[tokio::test]
    async fn an_entry_that_stays_in_history_keeps_the_place() {
        let around = Around::new();
        let records = [around.record("a.png", None), around.record("b.png", None), around.record("c.png", None)];
        around.share_as_gallery(&["a.png", "b.png", "c.png"], ids(&records));
        // A watched folder's file, uploaded again since: of its entries only
        // the newest goes to the trash.
        let newest = around.record("b.png", None);
        let delete = async {
            around.trash(&newest).await;
            around.history.delete(&records[1].id);
        };
        around.keeper.together(&around, delete).await;
        assert_eq!(around.names(SHARED_PAGE).unwrap(), "a.png c.png");
        around.restore(&newest).await;
        assert_eq!(around.names(SHARED_PAGE).unwrap(), "a.png b.png c.png");
        assert_eq!(around.shared().member_ids, [&records[0], &newest, &records[2]].map(|record| record.id.clone()));
    }

    #[tokio::test]
    async fn an_upload_thats_in_a_gallery_besides_its_own_page() {
        let around = Around::new();
        around.gallery(&["a.png", "b.png"]);
        // Its link stays its own page.
        let added = around.record("old.png", Some("old.png.html"));
        around.history.mark_shown(&added, &gallery_id(), false);
        around.put_page(PAGE, &["a.png", "old.png", "b.png"]);
        around.trash(&added).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png b.png");
        around.restore(&added).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png old.png b.png");
        // Still known to be there.
        around.delete(&added).await;
        assert_eq!(around.names(PAGE).unwrap(), "a.png b.png");
    }
}
