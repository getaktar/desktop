//! Share Text Once (docs/share-pages.md, part 7, "Share Once"): a message
//! encrypted like an encrypted link, on a page that shows it once and then
//! deletes itself and the file through presigned DELETEs (`burn`).

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::core::{events, SharedCore};
use crate::destinations::{DestinationConfig, StorageKind};
use crate::file_requests::{BrowserMethod, CreateError};
use crate::share_page::crypto::{FileKey, Metadata};
use crate::share_page::{Burn, Encrypted, Kind, Page};
use crate::storage::StorageError;
use crate::t;

/// How long the link works: 1 hour, 1 day, 7 days (presigned URLs can't
/// live longer).
pub const DURATIONS: [u64; 3] = [3600, 86_400, 604_800];
/// History's `source` for these uploads.
pub const SOURCE: &str = "shareOnce";
/// The name and type the page shows the message as.
pub const FILE_NAME: &str = "message.txt";
pub const FILE_TYPE: &str = "text/plain; charset=utf-8";
/// The page decrypts the message in memory and shows it whole.
pub const MAX_TEXT_BYTES: usize = 256 * 1024;

/// Set when the tray asked for the dialog, until the panel takes it.
static REQUESTED: AtomicBool = AtomicBool::new(false);

/// What the dialog sends.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewShareOnce {
    pub text: String,
    pub seconds: u64,
    pub destination_id: Option<String>,
}

/// What Create Link made: the link (with the key in its fragment), copied.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareOnceMade {
    pub link: String,
    /// ISO 8601 UTC.
    pub expires_at: String,
}

/// Whether a destination can hold a Share Once message: S3 (which can
/// presign the DELETEs) with pages.
pub fn can_share_once(destination: &DestinationConfig) -> bool {
    let capabilities = destination.capabilities();
    destination.kind() == StorageKind::S3 && capabilities.temporary_links && capabilities.share_pages
}

/// The "Delete after" folder the message goes under: the time picked,
/// rounded up to whole days (the page's `expires` stays exact).
pub fn lifecycle_days(seconds: u64) -> u32 {
    seconds.div_ceil(86_400).max(1) as u32
}

/// The record 0 metadata of the message.
pub fn metadata(text: &str) -> Metadata {
    Metadata { name: FILE_NAME.into(), mime_type: FILE_TYPE.into(), size: text.len() as u64, syntax: None }
}

/// The message encrypted (AKE1, `crypto`).
pub fn seal(text: &str, key: &FileKey) -> std::io::Result<Vec<u8>> {
    let mut sealed = Vec::new();
    crate::share_page::crypto::encrypt(text.as_bytes(), text.len() as u64, &metadata(text), key, crate::share_page::crypto::new_nonce_prefix(), &mut sealed)?;
    Ok(sealed)
}

/// The page: an encrypted page that burns (`burn.delete`: the file's and
/// the page's DELETEs), in the destination's look.
pub fn burn_page(lang: &str, now: i64, expires: i64, file_url: &str, size: u64, deletes: Vec<String>, destination: &DestinationConfig) -> Page {
    let mut page = Page::new(Kind::Encrypted, lang, now).with_look(destination.page_theme.as_ref());
    page.expires = Some(crate::share_page::iso8601(expires));
    page.encrypted = Some(Encrypted { url: file_url.to_string(), size, password: false });
    page.burn = Some(Burn { delete: deletes });
    page
}

/// Share Text Once... from the tray: shows the panel, which opens the
/// dialog (`take_request`).
pub fn request_from_tray(app: &tauri::AppHandle) {
    REQUESTED.store(true, Ordering::SeqCst);
    crate::panel::show(app);
    crate::core::core(app).notify(events::SHARE_ONCE_REQUESTED);
}

/// Whether the tray asked for the dialog since the panel last looked.
pub fn take_request() -> bool {
    REQUESTED.swap(false, Ordering::SeqCst)
}

/// Create Link: encrypts and uploads the message, writes its page next to
/// it, records it in history (source "Share Once") and copies the link.
pub async fn create(core: &SharedCore, new: NewShareOnce) -> Result<ShareOnceMade, CreateError> {
    if !DURATIONS.contains(&new.seconds) {
        return Err(t!("The link could not be made.").into());
    }
    let text = new.text;
    if text.trim().is_empty() {
        return Err(t!("Write the message to share.").into());
    }
    if text.len() > MAX_TEXT_BYTES {
        return Err(t!("The message is too long to share once (256 KB at most).").into());
    }
    let destination = core
        .destinations
        .find(new.destination_id.as_deref())
        .filter(|destination| new.destination_id.as_deref().is_none_or(|id| destination.id == id))
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    if !can_share_once(&destination) {
        return Err(StorageError::Unsupported.into());
    }
    let credentials = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials)?;
    let provider = storage.as_s3().ok_or(StorageError::Unsupported)?;

    // Under the "Delete after" folder of the time picked when the bucket
    // has that rule; Aktar deletes it at `expires` anyway (app mode).
    let days = lifecycle_days(new.seconds);
    let rules_cover = crate::expiry::durations(core, &destination.id).contains(&days);
    let key = crate::share_page::encrypted_key(rules_cover.then_some(days));
    let page_key = crate::share_page::page_key(&key);
    // The page's DELETEs go to the bucket from the browser.
    crate::file_requests::ensure_cors(core, provider, &destination, &key, BrowserMethod::Delete).await?;

    let file_key = FileKey::random();
    let sealed = seal(&text, &file_key).map_err(|error| error.to_string())?;
    let size = sealed.len() as u64;
    provider.put_bytes(&key, sealed, "application/octet-stream").await?;

    let now = crate::util::now_millis();
    let expires = now + new.seconds as i64 * 1000;
    let temporary = destination.temporary_link_seconds().is_some();
    let public_url = crate::output::resolve_public_url(&destination.public_base_url, &key);
    let written = async {
        let file_url = match temporary {
            true => provider.temporary_url(&key, new.seconds).await?,
            false => public_url.clone(),
        };
        let deletes = vec![provider.presigned_delete(&key, new.seconds).await?, provider.presigned_delete(&page_key, new.seconds).await?];
        let page = burn_page(&crate::i18n::current(), now, expires, &file_url, size, deletes, &destination);
        provider.put_page(&page_key, crate::share_page::build_page(&page)).await?;
        let page_link = match temporary {
            true => provider.temporary_url(&page_key, new.seconds).await?,
            false => crate::output::resolve_public_url(&destination.public_base_url, &page_key),
        };
        Ok::<_, StorageError>(page_link)
    }
    .await;
    let page_link = match written {
        Ok(link) => link,
        // The file can't be read without its page.
        Err(error) => {
            if let Err(delete_error) = provider.delete(&key).await {
                log::info!("Could not delete a Share Once file whose page failed: {delete_error}");
            }
            return Err(error.into());
        }
    };
    let encoded = file_key.encoded_key();
    let link = format!("{page_link}#k={encoded}");

    let source_name = t!("Share Once");
    let record = core.history.insert(crate::history::NewRecord {
        local_filename: FILE_NAME,
        object_key: &key,
        public_url: &public_url,
        destination: &destination,
        mime_type: "text/plain",
        byte_size: size as i64,
        expire_after_days: None,
        content_hash: None,
        watched_folder: None,
        source: Some((SOURCE, &source_name)),
        request_note: None,
        created_at: Some(now),
        share_page_key: Some(&page_key),
        encryption: Some((&encoded, None)),
    });
    // Deleted at `expires` exactly, by the bucket's rule or by Aktar.
    core.history.set_app_expiry(&record.id, Some(expires), !rules_cover);
    // One action, so Undo (the panel's, the shortcut) takes it back.
    let action_id = crate::quick_share::new_action(core, crate::quick_share::Origin::default());
    crate::quick_share::note_record(core, &action_id, &record.id);
    crate::quick_share::copy_link(core, Some(&action_id), &link);
    core.notify(events::HISTORY_CHANGED);
    Ok(ShareOnceMade { link, expires_at: crate::share_page::iso8601(expires) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(preset: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": "D", "name": "Files", "preset": preset, "endpoint": "https://s3.example.com", "region": "auto", "bucket": "b",
            "publicBaseURL": "https://cdn.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false,
            "pageTheme": { "preset": "night", "hideBrand": true }
        }))
        .unwrap()
    }

    #[test]
    fn rounds_the_lifecycle_up_to_days() {
        assert_eq!(DURATIONS.map(lifecycle_days), [1, 1, 7]);
        assert_eq!(lifecycle_days(1), 1);
        assert_eq!(lifecycle_days(86_401), 2);
    }

    #[test]
    fn only_s3_with_pages_can_share_once() {
        assert!(can_share_once(&destination("cloudflareR2")));
        assert!(can_share_once(&destination("minIO")));
        assert!(!can_share_once(&destination("webdav")));
    }

    #[test]
    fn seals_the_message_so_the_page_can_open_it() {
        let key = FileKey::random();
        let text = "Wi-Fi: hunter2 \u{1F510}";
        let sealed = seal(text, &key).unwrap();
        assert_eq!(sealed.len() as u64, crate::share_page::crypto::encrypted_size(text.len() as u64, metadata(text).json().len()));
        let mut plain = Vec::new();
        let metadata = crate::share_page::crypto::decrypt(sealed.as_slice(), |_| key.key, &mut plain).unwrap();
        assert_eq!(String::from_utf8(plain).unwrap(), text);
        assert_eq!(metadata, Metadata { name: "message.txt".into(), mime_type: "text/plain; charset=utf-8".into(), size: text.len() as u64, syntax: None });
    }

    #[test]
    fn writes_a_burning_encrypted_page() {
        let page = burn_page("en", 0, 3_600_000, "https://cdn.example.com/e/x", 120, vec!["https://s3/e/x?del".into(), "https://s3/e/x.html?del".into()], &destination("amazonS3"));
        let data: serde_json::Value = serde_json::from_str(&crate::share_page::data_json(&page)).unwrap();
        assert_eq!(data["kind"], "encrypted");
        assert_eq!(data["expires"], "1970-01-01T01:00:00Z");
        assert_eq!(data["encrypted"], serde_json::json!({ "url": "https://cdn.example.com/e/x", "size": 120, "password": false }));
        assert_eq!(data["burn"]["delete"], serde_json::json!(["https://s3/e/x?del", "https://s3/e/x.html?del"]));
        assert_eq!(data["theme"], serde_json::json!({ "preset": "night" }));
        assert_eq!(data["brand"], false);
    }
}
