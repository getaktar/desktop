//! "Share to Another Device": one destination, keys included, moved to
//! another Aktar (Mac, Windows, iOS, Android) as a QR code or a copied
//! link, encrypted with a short transfer code that's typed on the other
//! device and is never part of the link. The format is shared with the
//! other apps:
//!
//! ```text
//! link = "aktar://import#" + base64url([0x01][salt 16][nonce 12][ciphertext + tag 16])
//! key  = PBKDF2-HMAC-SHA256(code, salt, 20000 iterations, 32 bytes)
//! AES-256-GCM, additional data "aktar-transfer-v1"
//! ```
//!
//! The sealed JSON carries `expiresAt` (Unix seconds, an hour after the
//! link was made); a link more than five minutes past it is refused, and
//! one without it (from older apps) is taken.
//!
//! The first byte, and `v` in the JSON, is the format version: 1 for an S3
//! destination, 2 for any other kind (docs/storage-backends.md in the Mac
//! repo), so an app that only knows S3 says it needs a newer version
//! instead of importing a destination it can't use. Version 2 is otherwise
//! the same, additional data included, and both are read here.
//!
//! Deriving the key takes a moment on purpose, so `seal` and `open` run
//! off the async runtime's threads. Nothing here is ever logged.

use aes_gcm::aead::{Aead, KeyInit, Payload as AeadPayload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::{alphabet, Engine};
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::credentials::StorageCredentials;
use crate::destinations::{DestinationConfig, ImageProcessing, ProviderPreset, StorageKind};
use crate::watermark::Watermark;
use crate::output::OutputMode;
use crate::watched::model::{Hook, HookKind};

pub const LINK_PREFIX: &str = "aktar://import#";
/// What S3 destinations are sent with, which every version reads.
const FORMAT_VERSION: u8 = 1;
/// What WebDAV and SFTP destinations are sent with.
const OTHER_KINDS_FORMAT_VERSION: u8 = 2;
/// What custom uploaders are sent with (the Mac repo's
/// docs/custom-uploaders.md, "QR transfer"): they carry `httpUploader` and
/// have no public base URL, so apps that know only 1 and 2 turn them down.
const CUSTOM_UPLOADER_FORMAT_VERSION: u8 = 3;
/// What FTP, FTPS, SCP, Nextcloud, GitHub, Immich and pCloud destinations
/// are sent with (the Mac repo's docs/more-destinations.md, "QR
/// transfer"). The newest read here. A folder destination is never sent.
const NEWEST_FORMAT_VERSION: u8 = 4;
/// Crockford base32, which leaves out I, L, O and U.
const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LENGTH: usize = 12;
const ITERATIONS: u32 = 20_000;
const SALT_LENGTH: usize = 16;
const NONCE_LENGTH: usize = 12;
const TAG_LENGTH: usize = 16;
const HEADER_LENGTH: usize = 1 + SALT_LENGTH + NONCE_LENGTH;
const ADDITIONAL_DATA: &[u8] = b"aktar-transfer-v1";
const DEFAULT_OBJECT_PATH: &str = "{year}/{month}/{uuid}.{ext}";
/// How long a link can be imported: an hour. It goes in the sealed JSON as
/// `expiresAt` (Unix seconds), which apps that don't know it ignore.
const LIFETIME_SECONDS: i64 = 3600;
/// How far the two devices' clocks may disagree.
const CLOCK_SKEW_SECONDS: i64 = 300;

/// base64url without padding, also read with it.
const BASE64URL: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_encode_padding(false).with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Why a transfer link couldn't be opened. The windows show their own text
/// for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferError {
    /// Not a link (or a broken one), or its contents aren't a destination.
    NotTransfer,
    /// Made by an app that writes a newer format.
    NewerVersion,
    /// The transfer code didn't decrypt it, or isn't a valid code at all.
    WrongCode,
    /// Made more than an hour ago (`expiresAt` has passed).
    Expired,
}

/// What a link carries. `custom_template` is the app-level template, sent
/// along when the destination copies with it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferPayload {
    pub destination: DestinationConfig,
    pub credentials: StorageCredentials,
    pub custom_template: Option<String>,
    /// History sync's group, epoch and data key, when the destination is
    /// the sync destination and the sender chose Include History Sync
    /// (the Mac repo's docs/history-sync.md, "With a QR transfer"). Never
    /// the passphrase. Older apps ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<crate::sync::SyncGrant>,
    /// The destination's Aktar Edge key (the Mac repo's docs/aktar-edge.md,
    /// "The edge key"), sent next to the keys as `credentials.edgeKey`
    /// when the destination has Edge, so the other device can show counts
    /// and make Edge links. Older apps ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_key: Option<String>,
}

// MARK: - Transfer code

/// A new random code, 12 characters (60 bits). 32 divides 256, so masking
/// a random byte picks every character equally often.
pub fn generate_code() -> String {
    let mut bytes = [0u8; CODE_LENGTH];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    bytes.iter().map(|byte| CODE_ALPHABET[(byte & 31) as usize] as char).collect()
}

/// "K7P2QX9M4TRW" as "K7P2-QX9M-4TRW".
pub fn display_code(code: &str) -> String {
    if code.len() != CODE_LENGTH {
        return code.to_string();
    }
    format!("{}-{}-{}", &code[..4], &code[4..8], &code[8..])
}

/// What was typed, as the 12 characters the key is derived from, or none
/// if it can't be a code. Case, spaces and hyphens don't matter, and the
/// letters people mistake for digits count as those digits.
pub fn normalize_code(input: &str) -> Option<String> {
    let code: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    (code.len() == CODE_LENGTH && code.bytes().all(|byte| CODE_ALPHABET.contains(&byte))).then_some(code)
}

// MARK: - Sealing and opening

/// The link for `payload`, encrypted with `code` (from `generate_code`). A
/// fresh salt and nonce every time.
pub fn seal(payload: &TransferPayload, code: &str) -> Result<String, String> {
    // Its path means nothing on another computer.
    if payload.destination.kind() == StorageKind::Local {
        return Err(crate::t!("A folder destination stays on this computer."));
    }
    let mut salt = [0u8; SALT_LENGTH];
    let mut nonce = [0u8; NONCE_LENGTH];
    UnwrapErr(SysRng).fill_bytes(&mut salt);
    UnwrapErr(SysRng).fill_bytes(&mut nonce);
    seal_with(&encode_payload(payload, now_seconds()), format_version(&payload.destination), code, &salt, &nonce)
}

/// 1 for S3, which older versions import, 2 for WebDAV and SFTP, 3 for a
/// custom uploader (Imgur too), 4 for the kinds after them.
fn format_version(destination: &DestinationConfig) -> u8 {
    match destination.preset {
        ProviderPreset::Webdav | ProviderPreset::Sftp => OTHER_KINDS_FORMAT_VERSION,
        ProviderPreset::CustomHttp => CUSTOM_UPLOADER_FORMAT_VERSION,
        ProviderPreset::Ftp
        | ProviderPreset::Ftps
        | ProviderPreset::Scp
        | ProviderPreset::Nextcloud
        | ProviderPreset::Github
        | ProviderPreset::Immich
        | ProviderPreset::Pcloud
        | ProviderPreset::LocalFolder => NEWEST_FORMAT_VERSION,
        _ => FORMAT_VERSION,
    }
}

fn now_seconds() -> i64 {
    chrono::Utc::now().timestamp()
}

fn seal_with(plaintext: &[u8], version: u8, code: &str, salt: &[u8; SALT_LENGTH], nonce: &[u8; NONCE_LENGTH]) -> Result<String, String> {
    let sealed = cipher(code, salt)
        .encrypt(&Nonce::from(*nonce), AeadPayload { msg: plaintext, aad: ADDITIONAL_DATA })
        .map_err(|error| error.to_string())?;
    let mut envelope = Vec::with_capacity(HEADER_LENGTH + sealed.len());
    envelope.push(version);
    envelope.extend_from_slice(salt);
    envelope.extend_from_slice(nonce);
    envelope.extend_from_slice(&sealed);
    Ok(format!("{LINK_PREFIX}{}", BASE64URL.encode(envelope)))
}

/// The destination in a scanned or pasted link (or just its base64url
/// part), decrypted with what the user typed as the code.
pub fn open(input: &str, code: &str) -> Result<TransferPayload, TransferError> {
    let envelope = envelope(input)?;
    let code = normalize_code(code).ok_or(TransferError::WrongCode)?;
    let salt = &envelope[1..1 + SALT_LENGTH];
    let nonce: [u8; NONCE_LENGTH] = envelope[1 + SALT_LENGTH..HEADER_LENGTH].try_into().map_err(|_| TransferError::NotTransfer)?;
    let plaintext = cipher(&code, salt)
        .decrypt(&Nonce::from(nonce), AeadPayload { msg: &envelope[HEADER_LENGTH..], aad: ADDITIONAL_DATA })
        .map_err(|_| TransferError::WrongCode)?;
    decode_payload(&plaintext, now_seconds())
}

/// The encrypted bytes of a link, checked before any code is asked for,
/// so a link that can't work is turned away right after it's pasted.
pub fn envelope(input: &str) -> Result<Vec<u8>, TransferError> {
    let trimmed = input.trim();
    let encoded = match trimmed.find('#') {
        Some(hash) if trimmed[..hash].eq_ignore_ascii_case("aktar://import") => &trimmed[hash + 1..],
        Some(_) => return Err(TransferError::NotTransfer),
        None if trimmed.contains(':') => return Err(TransferError::NotTransfer),
        None => trimmed,
    };
    let data = BASE64URL.decode(encoded).map_err(|_| TransferError::NotTransfer)?;
    if data.len() < HEADER_LENGTH + TAG_LENGTH {
        return Err(TransferError::NotTransfer);
    }
    match data[0] {
        FORMAT_VERSION..=NEWEST_FORMAT_VERSION => Ok(data),
        version if version > NEWEST_FORMAT_VERSION => Err(TransferError::NewerVersion),
        _ => Err(TransferError::NotTransfer),
    }
}

fn cipher(code: &str, salt: &[u8]) -> Aes256Gcm {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(code.as_bytes(), salt, ITERATIONS, &mut key);
    Aes256Gcm::new(&key.into())
}

// MARK: - Payload

/// The same field names destinations.json uses, without `isDefault` and
/// with unset fields left out, and when the link stops working (an hour
/// from `now`, Unix seconds).
fn encode_payload(payload: &TransferPayload, now: i64) -> Vec<u8> {
    let mut destination = serde_json::to_value(&payload.destination).unwrap_or(Value::Null);
    if let Value::Object(object) = &mut destination {
        object.remove("isDefault");
        // Remembered per device: the other one sets its own CORS rule up.
        object.remove("requestCorsOrigin");
        // Ids of this device's other destinations (docs/mirror-destinations.md).
        object.remove("mirrors");
        object.remove("fallback");
        // Kept as written: a custom body template's nulls are its own.
        let short_links = object.remove("shortLinks").filter(|value| !value.is_null());
        remove_nulls(object);
        // Sent only when off (docs/trash.md).
        if object.get("trash") != Some(&Value::Bool(false)) {
            object.remove("trash");
        }
        if let Some(short_links) = short_links {
            object.insert("shortLinks".into(), short_links);
        }
        if object.get("accountID").and_then(Value::as_str).is_some_and(str::is_empty) {
            object.remove("accountID");
        }
        // The watermark without its logo, whose file stays on this device
        // (docs/watermark.md): text only, or none.
        if let Some(Value::Object(processing)) = object.get_mut("imageProcessing") {
            let text = payload.destination.image_processing.as_ref().and_then(|processing| processing.watermark.as_ref()).and_then(Watermark::clean_text);
            match (text, processing.get_mut("watermark")) {
                (Some(text), Some(Value::Object(watermark))) => {
                    watermark.remove("logo");
                    watermark.insert("text".into(), text.into());
                }
                _ => {
                    processing.remove("watermark");
                }
            }
        }
    }
    let mut credentials = json!({
        "accessKeyId": payload.credentials.access_key_id,
        "secretAccessKey": payload.credentials.secret_access_key,
    });
    if let Some(token) = payload.credentials.session_token.as_deref().filter(|token| !token.is_empty()) {
        credentials["sessionToken"] = token.into();
    }
    if let Some(token) = payload.credentials.cloudflare_token.as_deref().filter(|token| !token.is_empty()) {
        credentials["cloudflareToken"] = token.into();
    }
    if let Some(passphrase) = payload.credentials.key_passphrase.as_deref().filter(|passphrase| !passphrase.is_empty()) {
        if matches!(payload.destination.kind(), StorageKind::Sftp | StorageKind::Scp) {
            credentials["keyPassphrase"] = passphrase.into();
        }
    }
    if let Some(token) = payload.credentials.short_link_token.as_deref().filter(|token| !token.is_empty()) {
        if payload.destination.short_links.is_some() {
            credentials["shortLinkToken"] = token.into();
        }
    }
    if payload.destination.edge.is_some() {
        if let Some(key) = payload.edge_key.as_deref().filter(|key| crate::edge::is_edge_key(key)) {
            credentials["edgeKey"] = key.into();
        }
    }
    let mut root = json!({
        "v": format_version(&payload.destination),
        "destination": destination,
        "credentials": credentials,
        "expiresAt": now + LIFETIME_SECONDS,
    });
    if payload.destination.output_mode == Some(OutputMode::Custom) {
        if let Some(template) = &payload.custom_template {
            root["customTemplate"] = template.as_str().into();
        }
    }
    if let Some(sync) = &payload.sync {
        root["sync"] = json!({ "id": sync.id, "epoch": sync.epoch, "key": sync.key });
    }
    serde_json::to_vec(&root).unwrap_or_default()
}

fn remove_nulls(object: &mut Map<String, Value>) {
    object.retain(|_, value| !value.is_null());
    for value in object.values_mut() {
        if let Value::Object(inner) = value {
            remove_nulls(inner);
        }
    }
}

/// Lenient: unknown fields are ignored, and an optional field with a value
/// this app doesn't know is left unset rather than failing the whole
/// import. Only what a destination can't work without is required (a
/// bucket only for S3). Text
/// fields are trimmed, as the destination form does, since the import
/// saves them as they come. A link past its `expiresAt` (by more than the
/// clock skew allowed) is refused; one without it, from an app before it,
/// is taken.
fn decode_payload(data: &[u8], now: i64) -> Result<TransferPayload, TransferError> {
    let root: Value = serde_json::from_slice(data).map_err(|_| TransferError::NotTransfer)?;
    if integer(root.get("v")).is_some_and(|version| version > NEWEST_FORMAT_VERSION as i64) {
        return Err(TransferError::NewerVersion);
    }
    if integer(root.get("expiresAt")).is_some_and(|expires_at| now > expires_at.saturating_add(CLOCK_SKEW_SECONDS)) {
        return Err(TransferError::Expired);
    }
    let object = root.get("destination").and_then(Value::as_object).ok_or(TransferError::NotTransfer)?;
    let keys = root.get("credentials").and_then(Value::as_object).ok_or(TransferError::NotTransfer)?;
    let required = |object: &Map<String, Value>, name: &str| trimmed(object.get(name)).ok_or(TransferError::NotTransfer);

    let id = uuid::Uuid::parse_str(&required(object, "id")?).map_err(|_| TransferError::NotTransfer)?;
    let preset: ProviderPreset = serde_json::from_value(Value::String(required(object, "preset")?)).map_err(|_| TransferError::NotTransfer)?;
    let kind = preset.kind();
    // A folder never travels: its path means nothing here.
    if kind == StorageKind::Local {
        return Err(TransferError::NotTransfer);
    }
    let s3 = kind == StorageKind::S3;
    let http = kind == StorageKind::Http;
    let token_only = matches!(kind.credentials(), crate::destinations::CredentialStyle::Token { .. });
    let endpoint = required(object, "endpoint")?;
    // A custom uploader can't work without a definition this app can run.
    let http_uploader = if http {
        let uploader: crate::custom_uploader::HttpUploader =
            object.get("httpUploader").and_then(|raw| serde_json::from_value(raw.clone()).ok()).ok_or(TransferError::NotTransfer)?;
        if uploader.problem().is_some() || uploader.endpoint_problem(&endpoint).is_some() {
            return Err(TransferError::NotTransfer);
        }
        Some(uploader)
    } else {
        None
    };
    // Nextcloud's endpoint is built from its settings, which it needs.
    let nextcloud: Option<crate::destinations::NextcloudSettings> = object.get("nextcloud").and_then(|raw| serde_json::from_value(raw.clone()).ok());
    if preset == ProviderPreset::Nextcloud && nextcloud.as_ref().is_none_or(|settings| settings.server.trim().is_empty()) {
        return Err(TransferError::NotTransfer);
    }
    // Links made from the key need the base they're made from.
    let needs_base = matches!(kind, StorageKind::S3 | StorageKind::Sftp | StorageKind::Ftp | StorageKind::Scp | StorageKind::Github)
        || preset == ProviderPreset::Webdav;
    let mut destination = DestinationConfig {
        id: id.hyphenated().to_string().to_uppercase(),
        name: required(object, "name")?,
        preset,
        account_id: trimmed(object.get("accountID")),
        endpoint,
        region: trimmed(object.get("region")).unwrap_or_else(|| default_region(preset).into()),
        // SFTP's folder may be empty: the login folder.
        bucket: match kind {
            StorageKind::S3 | StorageKind::Github => required(object, "bucket")?,
            StorageKind::Sftp | StorageKind::Scp | StorageKind::Ftp | StorageKind::Pcloud => trimmed(object.get("bucket")).unwrap_or_default(),
            StorageKind::Webdav | StorageKind::Http | StorageKind::Immich | StorageKind::Local => String::new(),
        },
        // A custom uploader has no public base URL; Nextcloud's share
        // links, Immich and pCloud may do without one.
        public_base_url: if http {
            String::new()
        } else if needs_base {
            required(object, "publicBaseURL")?
        } else {
            trimmed(object.get("publicBaseURL")).unwrap_or_default()
        },
        object_path_template: trimmed(object.get("objectPathTemplate")).unwrap_or_else(|| DEFAULT_OBJECT_PATH.into()),
        force_path_style: s3 && object.get("forcePathStyle").and_then(Value::as_bool).unwrap_or(preset == ProviderPreset::MinIO),
        is_default: false,
        output_mode: known(object.get("outputMode")),
        expiry_days: integer(object.get("expiryDays")).and_then(|days| u32::try_from(days).ok()),
        temporary_link: integer(object.get("temporaryLink")).and_then(|seconds| u64::try_from(seconds).ok()),
        image_metadata: known(object.get("imageMetadata")),
        folder_upload: known(object.get("folderUpload")),
        image_processing: image_processing(object.get("imageProcessing")),
        // An unknown format reads as off (the Mac repo's docs/screen-recording.md, part 3).
        video_processing: object.get("videoProcessing").cloned().and_then(|value| serde_json::from_value::<crate::media_processing::VideoProcessing>(value).ok()).filter(|video| !video.is_off()),
        audio_processing: object.get("audioProcessing").cloned().and_then(|value| serde_json::from_value::<crate::media_processing::AudioProcessing>(value).ok()).filter(|audio| !audio.is_off()),
        thumbnails: known(object.get("thumbnails")),
        // Normalized, and dropped when it can't be a folder, by `sanitize`.
        thumbnail_prefix: string(object.get("thumbnailPrefix")),
        use_for: object.get("useFor").and_then(crate::routing::FileRouting::from_value),
        short_cache: object.get("shortCache").and_then(Value::as_bool),
        // Dropped by `sanitize` when it isn't a zone ID.
        cloudflare_zone_id: trimmed(object.get("cloudflareZoneId")),
        hooks: hooks(object.get("hooks")),
        // Settings for a provider this app doesn't know (or a custom one it
        // can't read) leave short links off.
        short_links: object.get("shortLinks").and_then(crate::short_links::definition::from_value),
        share_page: object.get("sharePage").and_then(Value::as_bool),
        encryption: known(object.get("encryption")),
        // Not in the transfer format yet: an imported destination starts
        // with the default.
        copied_link: None,
        before_upload_script: None,
        s3_provider: None,
        // Set up again on this device's first request.
        request_cors_origin: None,
        ssh_host_key: trimmed(object.get("sshHostKey")),
        // On unless it's false (docs/trash.md).
        trash: (object.get("trash") == Some(&Value::Bool(false))).then_some(false),
        http_uploader,
        ftps_mode: known(object.get("ftpsMode")),
        tls_cert_fingerprint: trimmed(object.get("tlsCertFingerprint")),
        scp_commands: object.get("scpCommands").and_then(Value::as_bool),
        nextcloud,
        github_branch: trimmed(object.get("githubBranch")),
        immich_links: known(object.get("immichLinks")),
        upload_provider: trimmed(object.get("uploadProvider")),
        // Optional; an older app leaves it out (docs/share-pages.md, part 7).
        page_theme: object.get("pageTheme").and_then(crate::share_page::theme::PageTheme::from_value),
        // Local ids (docs/mirror-destinations.md): never in a transfer.
        mirrors: None,
        fallback: None,
        // Optional; an older app leaves it out (docs/aktar-edge.md).
        // Dropped by `sanitize` when it can't be right.
        edge: object.get("edge").cloned().and_then(|value| serde_json::from_value(value).ok()),
    };
    // Values this app doesn't offer (a "Delete after" or link duration)
    // are dropped, the same as in destinations.json.
    destination.sanitize();

    let credentials = StorageCredentials {
        // A custom uploader has only its token, which may be empty; GitHub,
        // Immich and pCloud only theirs.
        access_key_id: if token_only { String::new() } else { required(keys, "accessKeyId")? },
        secret_access_key: if http { string(keys.get("secretAccessKey")).unwrap_or_default() } else { required(keys, "secretAccessKey")? },
        session_token: string(keys.get("sessionToken")),
        cloudflare_token: trimmed(keys.get("cloudflareToken")),
        // Only along with the settings it's for.
        short_link_token: destination.short_links.as_ref().and_then(|_| trimmed(keys.get("shortLinkToken"))),
        // SFTP: an encrypted private key's passphrase, as it was typed.
        key_passphrase: string(keys.get("keyPassphrase")).filter(|_| matches!(destination.kind(), StorageKind::Sftp | StorageKind::Scp)),
    };
    // Only along with the Edge it's for.
    let edge_key = destination.edge.as_ref().and_then(|_| trimmed(keys.get("edgeKey"))).filter(|key| crate::edge::is_edge_key(key));
    Ok(TransferPayload { destination, credentials, custom_template: string(root.get("customTemplate")), sync: sync_grant(root.get("sync")), edge_key })
}

/// A destination's "After Upload" hooks: its webhooks. Scripts stay behind:
/// a program to run is only ever one picked on this PC (the Mac's are names
/// in its own scripts folder anyway), never one a link names. Anything
/// unreadable is left out.
/// The optional `sync` object: a group id, an epoch and a 32-byte key, or
/// nothing (lenient: anything else is left out).
fn sync_grant(value: Option<&Value>) -> Option<crate::sync::SyncGrant> {
    let object = value?.as_object()?;
    let id = trimmed(object.get("id")).filter(|id| !id.contains('/'))?;
    let epoch = u32::try_from(object.get("epoch")?.as_u64()?).ok().filter(|epoch| *epoch >= 1)?;
    let key = trimmed(object.get("key"))?;
    crate::sync::crypto::key_from_base64url(&key)?;
    Some(crate::sync::SyncGrant { id, epoch, key })
}

fn hooks(value: Option<&Value>) -> Option<Vec<Hook>> {
    let hooks: Vec<Hook> = value?
        .as_array()?
        .iter()
        .filter_map(|hook| {
            let kind: HookKind = known(hook.get("kind"))?;
            let target = trimmed(hook.get("target"))?;
            let usable = kind == HookKind::Webhook && crate::watched::check_webhook_url(&target).is_ok();
            usable.then(|| Hook {
                id: crate::util::new_id(),
                kind,
                target,
                enabled: hook.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            })
        })
        .collect();
    (!hooks.is_empty()).then_some(hooks)
}

/// The region a provider's form starts with, as in the Mac app; none for
/// a kind without regions.
fn default_region(preset: ProviderPreset) -> &'static str {
    match preset {
        ProviderPreset::AmazonS3 => "us-east-1",
        ProviderPreset::CloudflareR2 | ProviderPreset::MinIO | ProviderPreset::BackblazeB2 | ProviderPreset::DigitalOceanSpaces | ProviderPreset::CustomS3 => "auto",
        _ => "",
    }
}

/// An unknown format drops the whole setting; a quality or size the
/// pickers don't offer is turned off on its own (by `sanitize`).
fn image_processing(value: Option<&Value>) -> Option<ImageProcessing> {
    let object = value?.as_object()?;
    Some(ImageProcessing {
        format: known(object.get("format"))?,
        quality: integer(object.get("quality")).and_then(|quality| u8::try_from(quality).ok()),
        max_long_edge: integer(object.get("maxLongEdge")).and_then(|size| u32::try_from(size).ok()),
        watermark: watermark(object.get("watermark")),
    })
}

/// Text only: a logo never travels. None without text.
fn watermark(value: Option<&Value>) -> Option<Watermark> {
    let watermark: Watermark = serde_json::from_value(value?.clone()).ok()?;
    let text = watermark.clean_text()?;
    Some(Watermark { text: Some(text), logo: None, ..watermark })
}

/// A string enum's value, or none for one this app doesn't know.
fn known<T: serde::de::DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    value.filter(|value| value.is_string()).and_then(|value| serde_json::from_value(value.clone()).ok())
}

fn string(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string)
}

/// `string` without the spaces around it.
fn trimmed(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

/// A whole number, also when it's written as 30.0.
fn integer(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_number()?;
    number.as_i64().or_else(|| number.as_f64().filter(|float| float.fract() == 0.0 && float.abs() < 1e15).map(|float| float as i64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destinations::{FolderUploadMode, ImageFormat, ImageMetadataPolicy};

    // From the shared test vectors (vectors.json), made with Node's WebCrypto.
    const CODE: &str = "K7P2QX9M4TRW";
    const FULL: &str = "aktar://import#AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqtb3kuNh7HmTZAAsoxnF4uSJvWbwAcgdjc8HykCZWgeykwGbFBmIzNl1Q3viSEVqd1NN5aRoH7z0vbPMhXSMtczXgNXHOZ76srLl2yVJFMp5QJQGdIkCtC5G7UPaOVIAKIqQ5npKkPWys4iGdM3lyb5puIHiV-LTGQlCm02n9N14hgmLpJGW1m2lVFisMr3qI03gEcxYSQ4ESH5OuyV2nHLx-IyxauI9iUhCEHUMZSXsJwsf3cNt8WzDgjVuNJOUmdKqD5I9k2Tw5hpHzqzxwxGJARrI0R9T8ZqSRkWWVl7LOY0tVK17CRjT_uU_c4gYZ6UVxxmYMDdVQSv5d4dFz2Otic8pfGW0jNiGSwCMTR5h8rHCn07FCNKpK_mziP0-CfUSrsdobas_LGisvfm69M3loMmmX6USbCzjLm0S0ua9AmKSank57zEvmRk2p-3BWG3LT6W0gOCa6_1MqQfwBKYMhqK2E3r-3BSV5LwjcznsOPY42_8BkPDfsacI-06LYa7ecKWkPdlIEwx7WE-HnS2TA-tfNSvxevlf6vPOA_YRECyQ1A2OHoQHj7vTAhCtsBt9QhzKCytGb3qV7uZZH1OxSwXBEeu03_MlEjbexFL_2ebcnhlgT7fu_iIpjkWchk35aNl9VjtW8wd3b9i75x-SHhX7C-_lGqjuulZFMVfLXxcFyrL2hKvag5O8kvtJ1xANK22lAK1uoFYIswA5JxXXyIppkcQo5l2PdKJCrzYToVbBRXH6FHYzVWPc3txe3wv9-2fZxZ23LRtzoUTgwoM-sdCxR2xuO-qXyREli016h8jeZMg7dGGjIV3LhSA2q1a1042lrGK25LKBuypulofHAD_3M9pqeL3yBxd9-7HvoC4qeFMbnuX_kDEQ96vnfD7YfR8fakpFLrB_5rKwvUwqXDjk-4dGN_YnFtWVmmKnDpnYrmD3SMLEwCvjun68bE6xlWak2TOWYEoAKeKxBy2PJjUrbL8cqnYpw12";
    const MINIMAL: &str = "aktar://import#AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqtb3kuNh7HmTZAAsoxnF4uSJvWbwAcgdjc8HykCY2sexEkIGCNmWERsoA2f-1YQqaZAM-KR1X_z2vLMQxulRNBFXgNXHOZ76srLl3KfOH8DqV0aBtQyW5nvSf1IdulSa9cqDNfjMUPAycY-CKM_l2Kvs_FeyQXUAR9PGWEsgdNp4BwpIZVOUhr41EdisZOp9Jw5lwR1dHg4ADawbqib1DHbyu0n3uDcoHJrRkbBIZfGppFzOiRT7ZLEWUyI1OFgEzkNpnoNtESI2Z9nFS3jk1cMcEx0YUxqHJo1EwgAWVdoLeZi9gK76SsoT-CpvpZqR56eTh9pNp_dDlOg_4lYUSLVrikhpa6O3GJsGSoSdkg6g9f2Em00M2ADtYjB5y3stTrUTr4a1vbn__r09ean6d4l2d9olT2WQbjB0vS4TFKM_hO9Cuf3kb_GvGVk2tivHSupPTjVjFzcZaP2NaQOnwfbdxLPnkOq7XBsVpun04vHtvTX4h2nQ1a8KNyCI6tlJZO-a8vJkKJrdl0n-kkiCVrxD2SkP5zmzO38eOaCfgfJWgvsGGcyIntXUEy8A09FoOZ441goeDiIHrruFOXHOyNclHP2dLtVPlMGzKCIDra0JXr1";
    const NEWER_VERSION: &str = "aktar://import#AgABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqtb3kuNh7HmTZAAsoxnF4uSJvWbwAcgdjc8HykCZWgeykwGbFBmIzNl1Q3viSEVqd1NN5aRoH7z0vbPMhXSMtczXgNXHOZ76srLl2yVJFMp5QJQGdIkCtC5G7UPaOVIAKIqQ5npKkPWys4iGdM3lyb5puIHiV-LTGQlCm02n9N14hgmLpJGW1m2lVFisMr3qI03gEcxYSQ4ESH5OuyV2nHLx-IyxauI9iUhCEHUMZSXsJwsf3cNt8WzDgjVuNJOUmdKqD5I9k2Tw5hpHzqzxwxGJARrI0R9T8ZqSRkWWVl7LOY0tVK17CRjT_uU_c4gYZ6UVxxmYMDdVQSv5d4dFz2Otic8pfGW0jNiGSwCMTR5h8rHCn07FCNKpK_mziP0-CfUSrsdobas_LGisvfm69M3loMmmX6USbCzjLm0S0ua9AmKSank57zEvmRk2p-3BWG3LT6W0gOCa6_1MqQfwBKYMhqK2E3r-3BSV5LwjcznsOPY42_8BkPDfsacI-06LYa7ecKWkPdlIEwx7WE-HnS2TA-tfNSvxevlf6vPOA_YRECyQ1A2OHoQHj7vTAhCtsBt9QhzKCytGb3qV7uZZH1OxSwXBEeu03_MlEjbexFL_2ebcnhlgT7fu_iIpjkWchk35aNl9VjtW8wd3b9i75x-SHhX7C-_lGqjuulZFMVfLXxcFyrL2hKvag5O8kvtJ1xANK22lAK1uoFYIswA5JxXXyIppkcQo5l2PdKJCrzYToVbBRXH6FHYzVWPc3txe3wv9-2fZxZ23LRtzoUTgwoM-sdCxR2xuO-qXyREli016h8jeZMg7dGGjIV3LhSA2q1a1042lrGK25LKBuypulofHAD_3M9pqeL3yBxd9-7HvoC4qeFMbnuX_kDEQ96vnfD7YfR8fakpFLrB_5rKwvUwqXDjk-4dGN_YnFtWVmmKnDpnYrmD3SMLEwCvjun68bE6xlWak2TOWYEoAKeKxBy2PJjUrbL8cqnYpw12";
    const NEWER_PAYLOAD: &str = "aktar://import#AQABAgMEBQYHCAkKCwwNDg-goaKjpKWmp6ipqqtb3kuNh7LmTZAAsoxnF4uSJvWbwAcgdjc8HykCZWgeykwGbFBmIzNl1Q3viSEVqd1NN5aRoH7z0vbPMhXSMtczXgNXHOZ76srLl2yVJFMp5QJQGdIkCtC5G7UPaOVIAKIqQ5npKkPWys4iGdM3lyb5puIHiV-LTGQlCm02n9N14hgmLpJGW1m2lVFisMr3qI03gEcxYSQ4ESH5OuyV2nHLx-IyxauI9iUhCEHUMZSXsJwsf3cNt8WzDgjVuNJOUmdKqD5I9k2Tw5hpHzqzxwxGJARrI0R9T8ZqSRkWWVl7LOY0tVK17CRjT_uU_c4gYZ6UVxxmYMDdVQSv5d4dFz2Otic8pfGW0jNiGSwCMTR5h8rHCn07FCNKpK_mziP0-CfUSrsdobas_LGisvfm69M3loMmmX6USbCzjLm0S0ua9AmKSank57zEvmRk2p-3BWG3LT6W0gOCa6_1MqQfwBKYMhqK2E3r-3BSV5LwjcznsOPY42_8BkPDfsacI-06LYa7ecKWkPdlIEwx7WE-HnS2TA-tfNSvxevlf6vPOA_YRECyQ1A2OHoQHj7vTAhCtsBt9QhzKCytGb3qV7uZZH1OxSwXBEeu03_MlEjbexFL_2ebcnhlgT7fu_iIpjkWchk35aNl9VjtW8wd3b9i75x-SHhX7C-_lGqjuulZFMVfLXxcFyrL2hKvag5O8kvtJ1xANK22lAK1uoFYIswA5JxXXyIppkcQo5l2PdKJCrzYToVbBRXH6FHYzVWPc3txe3wv9-2fZxZ23LRtzoUTgwoM-sdCxR2xuO-qXyREli016h8jeZMg7dGGjIV3LhSA2q1a1042lrGK25LKBuypulofHAD_3M9pqeL3yBxd9-7HvoC4qeFMbnuX_kDEQ96vnfD7YfR8fakpFLrB_5rKwvUwqXDjk-4dGN_YnFtWVmmKnDpnYrmD3SMLEwCvjun68bE6xlWak2TOWYEoAKfyYzVVEwpjS1uRXX1MUQGF";

    #[test]
    fn opens_the_full_vector() {
        let payload = open(FULL, "K7P2-QX9M-4TRW").unwrap();
        let destination = payload.destination;
        assert_eq!(destination.id, "6F9619FF-8B86-D011-B42D-00C04FC964FF");
        assert_eq!(destination.name, "Screenshots");
        assert_eq!(destination.preset, ProviderPreset::CloudflareR2);
        assert_eq!(destination.account_id.as_deref(), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(destination.endpoint, "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com");
        assert_eq!(destination.region, "auto");
        assert_eq!(destination.bucket, "shots");
        assert_eq!(destination.public_base_url, "https://files.example.com");
        assert_eq!(destination.object_path_template, "{year}/{month}/{uuid}.{ext}");
        assert!(!destination.force_path_style);
        assert!(!destination.is_default);
        assert_eq!(destination.output_mode, Some(OutputMode::Markdown));
        assert_eq!(destination.expiry_days, Some(30));
        assert_eq!(destination.temporary_link, Some(3600));
        assert_eq!(destination.image_metadata, Some(ImageMetadataPolicy::RemoveAll));
        assert_eq!(destination.folder_upload, Some(FolderUploadMode::KeepStructure));
        assert_eq!(
            destination.image_processing,
            Some(ImageProcessing { format: ImageFormat::Webp, quality: Some(80), max_long_edge: Some(2560), watermark: None })
        );
        assert_eq!(payload.credentials.access_key_id, "EXAMPLEACCESSKEYID000");
        assert_eq!(payload.credentials.secret_access_key, "example-secret-not-real-0000000000000000");
        assert_eq!(payload.credentials.session_token, None);
        assert_eq!(payload.custom_template.as_deref(), Some("![{filename}]({url})"));
    }

    #[test]
    fn opens_the_minimal_vector_leniently() {
        let payload = open(MINIMAL, CODE).unwrap();
        let destination = payload.destination;
        assert_eq!(destination.id, "0E984725-C51C-4BF4-9960-E1C80E27ABA0");
        assert_eq!(destination.preset, ProviderPreset::MinIO);
        assert_eq!(destination.account_id, None);
        assert_eq!(destination.region, "us-east-1");
        assert_eq!(destination.object_path_template, "{uuid}.{ext}");
        assert!(destination.force_path_style);
        // "bogus" isn't an output mode, and "heic" isn't a format.
        assert_eq!(destination.output_mode, None);
        assert_eq!(destination.image_processing, None);
        assert_eq!(destination.expiry_days, None);
        assert_eq!(destination.temporary_link, None);
        assert_eq!(payload.credentials.access_key_id, "minioadmin");
        assert_eq!(payload.custom_template, None);
    }

    #[test]
    fn reports_why_a_link_fails() {
        assert_eq!(open(FULL, "K7P2QX9M4TRX").unwrap_err(), TransferError::WrongCode);
        assert_eq!(open(FULL, "K7P2-QX9M").unwrap_err(), TransferError::WrongCode);
        // The shared vector for a newer format has 2 as its first byte,
        // which is format 2 now (other kinds of storage): it opens. 3 is a
        // custom uploader now, 4 the kinds after it; 5 is still newer.
        assert!(open(NEWER_VERSION, CODE).is_ok());
        let mut five = envelope(NEWER_VERSION).unwrap();
        five[0] = 5;
        assert_eq!(envelope(&BASE64URL.encode(&five)).unwrap_err(), TransferError::NewerVersion);
        // Its payload with "v": 2 too; a "v" of 5 is turned down
        // (`reads_versions_two_and_three_and_turns_down_four`).
        assert!(open(NEWER_PAYLOAD, CODE).is_ok());
        for input in ["https://example.com", "aktar://import#", "aktar://import#AAAA", "hello", "", "aktar://other#AQAB"] {
            assert_eq!(envelope(input).unwrap_err(), TransferError::NotTransfer, "{input}");
        }
        // Version 0 is garbage, not an old format.
        let mut zero = envelope(FULL).unwrap();
        zero[0] = 0;
        assert_eq!(envelope(&BASE64URL.encode(zero)).unwrap_err(), TransferError::NotTransfer);
    }

    #[test]
    fn expires_after_an_hour() {
        let payload = open(FULL, CODE).unwrap();
        let created = 1_790_000_000;
        let sealed = seal_with(&encode_payload(&payload, created), 1, CODE, &[7; SALT_LENGTH], &[9; NONCE_LENGTH]).unwrap();
        let plaintext = |link: &str| {
            let envelope = envelope(link).unwrap();
            let nonce: [u8; NONCE_LENGTH] = envelope[1 + SALT_LENGTH..HEADER_LENGTH].try_into().unwrap();
            cipher(CODE, &envelope[1..1 + SALT_LENGTH])
                .decrypt(&Nonce::from(nonce), AeadPayload { msg: &envelope[HEADER_LENGTH..], aad: ADDITIONAL_DATA })
                .unwrap()
        };
        let data = plaintext(&sealed);
        // Within the hour, and the five minutes the clocks may be apart.
        assert!(decode_payload(&data, created).is_ok());
        assert!(decode_payload(&data, created + 3600 + 300).is_ok());
        assert_eq!(decode_payload(&data, created + 3600 + 301).unwrap_err(), TransferError::Expired);
        // Links from apps before `expiresAt` have none, and still open.
        assert!(decode_payload(&plaintext(FULL), i64::MAX).is_ok());
        // A fresh link opens right away.
        assert!(open(&seal(&payload, CODE).unwrap(), CODE).is_ok());
    }

    #[test]
    fn accepts_the_link_in_any_form() {
        let encoded = &FULL[LINK_PREFIX.len()..];
        assert!(envelope(encoded).is_ok());
        assert!(envelope(&format!("  AKTAR://Import#{encoded}\n")).is_ok());
    }

    #[test]
    fn normalizes_codes() {
        assert_eq!(normalize_code("k7p2 qx9m 4trw").as_deref(), Some("K7P2QX9M4TRW"));
        assert_eq!(normalize_code("K7P2-QX9M-4TRW").as_deref(), Some("K7P2QX9M4TRW"));
        assert_eq!(normalize_code("OIL0-0111-11AB").as_deref(), Some("0110011111AB"));
        assert_eq!(normalize_code("K7P2-QX9M"), None);
        assert_eq!(normalize_code("K7P2-QX9M-4TRWX"), None);
        assert_eq!(normalize_code("K7P2-QX9M-4TRU"), None);
        assert_eq!(display_code("K7P2QX9M4TRW"), "K7P2-QX9M-4TRW");
        let code = generate_code();
        assert_eq!(normalize_code(&code).as_deref(), Some(code.as_str()));
    }

    #[test]
    fn trims_what_it_saves() {
        let mut destination = open(FULL, CODE).unwrap().destination;
        destination.name = " Screenshots ".into();
        destination.endpoint = " https://s3.example.com/ ".into();
        destination.bucket = " shots\n".into();
        destination.public_base_url = "  https://files.example.com ".into();
        destination.region = " ".into();
        destination.object_path_template = " {uuid}.{ext} ".into();
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials {
                access_key_id: " AKID ".into(),
                secret_access_key: "secret ".into(),
                session_token: None,
                cloudflare_token: None,
                short_link_token: None,
                key_passphrase: None,
            },
            custom_template: None,
        };
        let opened = open(&seal(&payload, CODE).unwrap(), CODE).unwrap();
        assert_eq!(opened.destination.name, "Screenshots");
        assert_eq!(opened.destination.endpoint, "https://s3.example.com/");
        assert_eq!(opened.destination.bucket, "shots");
        assert_eq!(opened.destination.public_base_url, "https://files.example.com");
        assert_eq!(opened.destination.region, "auto");
        assert_eq!(opened.destination.object_path_template, "{uuid}.{ext}");
        assert_eq!(opened.credentials.access_key_id, "AKID");
        assert_eq!(opened.credentials.secret_access_key, "secret");
    }

    #[test]
    fn reads_thumbnail_settings_leniently() {
        let decoded = |thumbnails: Value, prefix: Value| {
            let data = serde_json::to_vec(&json!({
                "v": 1,
                "destination": {
                    "id": "0F0E8A57-4D8C-4C61-9B26-7C3F7E0E9A11", "name": "A", "preset": "customS3",
                    "endpoint": "https://s3.example.com", "bucket": "b", "publicBaseURL": "https://files.example.com",
                    "thumbnails": thumbnails, "thumbnailPrefix": prefix,
                },
                "credentials": { "accessKeyId": "id", "secretAccessKey": "secret" },
            }))
            .unwrap();
            decode_payload(&data, 0).unwrap().destination
        };
        let valid = decoded(json!("bucket"), json!("/thumbs"));
        assert_eq!(valid.thumbnails, Some(crate::thumbnails::ThumbnailMode::Bucket));
        assert_eq!(valid.thumbnail_prefix.as_deref(), Some("thumbs/"));
        // Unknown values are left unset, never fail the import.
        let unknown = decoded(json!("cloud"), json!("tmp/7d/thumbs/"));
        assert_eq!(unknown.thumbnails, None);
        assert_eq!(unknown.thumbnail_prefix, None);
        assert_eq!(decoded(json!(3), json!("a/../b")).thumbnail_prefix, None);
    }

    #[test]
    fn reads_automation_settings_leniently() {
        let decoded = |destination: Value| {
            let mut object = json!({
                "id": "0F0E8A57-4D8C-4C61-9B26-7C3F7E0E9A11", "name": "A", "preset": "customS3",
                "endpoint": "https://s3.example.com", "bucket": "b", "publicBaseURL": "https://files.example.com",
            });
            object.as_object_mut().unwrap().extend(destination.as_object().unwrap().clone());
            let data = serde_json::to_vec(&json!({
                "v": 1,
                "destination": object,
                "credentials": { "accessKeyId": "id", "secretAccessKey": "secret", "cloudflareToken": " t " },
            }))
            .unwrap();
            decode_payload(&data, 0).unwrap()
        };
        let payload = decoded(json!({
            "useFor": { "kinds": ["video", "hologram"], "extensions": ["DMG", "no.pe"] },
            "shortCache": true,
            "cloudflareZoneId": " 0123456789ABCDEF0123456789ABCDEF ",
            "hooks": [
                { "kind": "webhook", "target": "https://hooks.example.com/x" },
                { "kind": "webhook", "target": "http://hooks.example.com/plain" },
                { "kind": "script", "target": "notify.sh", "enabled": false },
                { "kind": "script", "target": "C:\\Scripts\\notify.ps1", "enabled": false },
                { "kind": "carrier-pigeon", "target": "x" },
            ],
        }));
        let destination = payload.destination;
        assert_eq!(
            destination.use_for,
            Some(crate::routing::FileRouting { kinds: vec![crate::routing::FileKind::Video], extensions: vec!["dmg".into()] })
        );
        assert_eq!(destination.short_cache, Some(true));
        assert_eq!(destination.cloudflare_zone_id.as_deref(), Some("0123456789abcdef0123456789abcdef"));
        // Webhooks that can be used come along; scripts never do.
        let hooks = destination.hooks.unwrap();
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].target, "https://hooks.example.com/x");
        assert!(hooks[0].enabled);
        assert_eq!(payload.credentials.cloudflare_token.as_deref(), Some("t"));

        // Wrong types and values leave each setting unset.
        let destination = decoded(json!({ "useFor": "image", "shortCache": "yes", "cloudflareZoneId": "zone", "hooks": {} })).destination;
        assert_eq!((destination.use_for, destination.short_cache, destination.cloudflare_zone_id, destination.hooks), (None, None, None, None));
    }

    #[test]
    fn short_links_travel() {
        use crate::short_links::definition::{custom_template, ShortLinkSettings};
        let mut destination = open(FULL, CODE).unwrap().destination;
        let mut custom = custom_template();
        custom.create.path = "https://api.example.com/shorten".into();
        custom.create.body = Some(json!({ "url": "{url}", "note": null }));
        destination.short_links = Some(ShortLinkSettings {
            custom: Some(custom),
            only_longer_than: 30,
            allow_insecure_http: true,
            ..ShortLinkSettings::new("custom")
        });
        let credentials = StorageCredentials {
            access_key_id: "id".into(),
            secret_access_key: "secret".into(),
            session_token: None,
            cloudflare_token: None,
            short_link_token: Some("short-secret".into()),
            key_passphrase: None,
        };
        let payload = TransferPayload { destination: destination.clone(), credentials, custom_template: None, sync: None, edge_key: None };
        let plaintext = encode_payload(&payload, 1_000);
        let root: Value = serde_json::from_slice(&plaintext).unwrap();
        assert_eq!(root["credentials"]["shortLinkToken"], "short-secret");
        let sent = &root["destination"]["shortLinks"];
        assert_eq!(sent["providerId"], "custom");
        assert_eq!(sent["onlyLongerThan"], 30);
        assert_eq!(sent["allowInsecureHTTP"], true);
        assert_eq!(sent["custom"]["kind"], "custom");
        assert_eq!(sent["custom"]["needsDomain"], false);
        assert_eq!(sent["custom"]["capabilities"]["expiration"], false);
        // A body template's own null stays; unset fields are left out.
        assert!(sent["custom"]["create"]["body"]["note"].is_null() && sent["custom"]["create"]["body"].get("note").is_some());
        assert!(sent.get("endpoint").is_none() && sent["custom"].get("baseUrl").is_none());
        // The token is never in the settings.
        assert!(!sent.to_string().contains("short-secret"));

        let decoded = decode_payload(&plaintext, 1_000).unwrap();
        assert_eq!(decoded.destination.short_links, destination.short_links);
        assert_eq!(decoded.credentials.short_link_token.as_deref(), Some("short-secret"));

        // The Mac app's JSON for a built-in provider.
        let mut mac = root.clone();
        mac["destination"]["shortLinks"] = json!({ "providerId": "shlink", "endpoint": "https://s.example.com", "onlyLongerThan": 0, "shortenTemporaryLinks": false, "allowInsecureHTTP": false });
        let from_mac = decode_payload(&serde_json::to_vec(&mac).unwrap(), 1_000).unwrap();
        assert_eq!(from_mac.destination.short_links.as_ref().map(|settings| settings.provider_id.as_str()), Some("shlink"));
        assert_eq!(from_mac.credentials.short_link_token.as_deref(), Some("short-secret"));

        // A provider this app doesn't know leaves short links off, and its
        // token isn't kept; the rest of the destination imports.
        let mut unknown = root.clone();
        unknown["destination"]["shortLinks"] = json!({ "providerId": "bitly-next", "onlyLongerThan": "x" });
        let lenient = decode_payload(&serde_json::to_vec(&unknown).unwrap(), 1_000).unwrap();
        assert_eq!(lenient.destination.short_links, None);
        assert_eq!(lenient.credentials.short_link_token, None);
        assert_eq!(lenient.destination.name, destination.name);
        // A custom provider without a definition too.
        unknown["destination"]["shortLinks"] = json!({ "providerId": "custom" });
        assert_eq!(decode_payload(&serde_json::to_vec(&unknown).unwrap(), 1_000).unwrap().destination.short_links, None);

        // No short links: neither field is sent.
        let mut without = payload.clone();
        without.destination.short_links = None;
        let json: Value = serde_json::from_slice(&encode_payload(&without, 1_000)).unwrap();
        assert!(json["destination"].get("shortLinks").is_none());
        assert!(json["credentials"].get("shortLinkToken").is_none());
    }

    #[test]
    fn mirrors_and_fallback_never_travel() {
        // docs/mirror-destinations.md: they're this device's ids.
        let mut destination = open(FULL, CODE).unwrap().destination;
        destination.mirrors = Some(vec!["B".into()]);
        destination.fallback = Some("C".into());
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials { access_key_id: "AKID".into(), secret_access_key: "secret".into(), session_token: None, cloudflare_token: None, short_link_token: None, key_passphrase: None },
            custom_template: None,
        };
        let data = encode_payload(&payload, 1_000);
        let json: Value = serde_json::from_slice(&data).unwrap();
        assert!(json["destination"].get("mirrors").is_none());
        assert!(json["destination"].get("fallback").is_none());
        // Nor are they taken from a payload that has them.
        let mut sent = json.clone();
        sent["destination"]["mirrors"] = serde_json::json!(["B"]);
        sent["destination"]["fallback"] = "C".into();
        let decoded = decode_payload(&serde_json::to_vec(&sent).unwrap(), 1_000).unwrap().destination;
        assert_eq!((decoded.mirrors, decoded.fallback), (None, None));
    }

    #[test]
    fn share_pages_and_encryption_travel() {
        let mut destination = open(FULL, CODE).unwrap().destination;
        assert_eq!((destination.share_page, destination.encryption), (None, None));
        destination.share_page = Some(true);
        destination.encryption = Some(crate::destinations::EncryptionMode::Password);
        destination.request_cors_origin = Some("https://cdn.example.com".into());
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials { access_key_id: "AKID".into(), secret_access_key: "secret".into(), session_token: None, cloudflare_token: None, short_link_token: None, key_passphrase: None },
            custom_template: None,
        };
        let data = encode_payload(&payload, 1_000);
        let json: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(json["destination"]["sharePage"], true);
        assert_eq!(json["destination"]["encryption"], "password");
        // Set up per device, never sent.
        assert!(json["destination"].get("requestCorsOrigin").is_none());
        let decoded = decode_payload(&data, 1_000).unwrap().destination;
        assert_eq!(decoded.share_page, Some(true));
        assert_eq!(decoded.encryption, Some(crate::destinations::EncryptionMode::Password));
        assert_eq!(decoded.request_cors_origin, None);
        // A value from a newer app is off, not a failed import.
        let mut newer = json.clone();
        newer["destination"]["encryption"] = "quantum".into();
        newer["destination"]["sharePage"] = false.into();
        let decoded = decode_payload(&serde_json::to_vec(&newer).unwrap(), 1_000).unwrap().destination;
        assert_eq!((decoded.share_page, decoded.encryption), (None, None));
    }

    #[test]
    fn the_page_look_travels() {
        use crate::share_page::theme::PageTheme;
        let mut destination = open(FULL, CODE).unwrap().destination;
        assert_eq!(destination.page_theme, None);
        destination.page_theme = Some(PageTheme { preset: Some("paper".into()), accent: Some("#b4532a".into()), hide_brand: Some(true), ..PageTheme::default() });
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials { access_key_id: "AKID".into(), secret_access_key: "secret".into(), session_token: None, cloudflare_token: None, short_link_token: None, key_passphrase: None },
            custom_template: None,
        };
        let data = encode_payload(&payload, 1_000);
        let json: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(json["destination"]["pageTheme"], serde_json::json!({ "preset": "paper", "accent": "#b4532a", "hideBrand": true }));
        let decoded = decode_payload(&data, 1_000).unwrap().destination;
        assert_eq!(decoded.page_theme, payload.destination.page_theme);
        // From a newer app: what this one can't use is left out, the rest kept.
        let mut newer = json.clone();
        newer["destination"]["pageTheme"] = serde_json::json!({ "preset": "aurora", "accent": 7, "name": " Mivo ", "logo": "file:///x.png" });
        let decoded = decode_payload(&serde_json::to_vec(&newer).unwrap(), 1_000).unwrap().destination;
        assert_eq!(decoded.page_theme, Some(PageTheme { name: Some("Mivo".into()), ..PageTheme::default() }));
        newer["destination"]["pageTheme"] = "dark".into();
        assert_eq!(decode_payload(&serde_json::to_vec(&newer).unwrap(), 1_000).unwrap().destination.page_theme, None);
    }

    #[test]
    fn trash_travels_only_when_off() {
        let mut destination = open(FULL, CODE).unwrap().destination;
        assert!(destination.uses_trash());
        destination.trash = Some(false);
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials { access_key_id: "AKID".into(), secret_access_key: "secret".into(), session_token: None, cloudflare_token: None, short_link_token: None, key_passphrase: None },
            custom_template: None,
        };
        let data = encode_payload(&payload, 1_000);
        let json: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(json["destination"]["trash"], false);
        let decoded = decode_payload(&data, 1_000).unwrap().destination;
        assert_eq!(decoded.trash, Some(false));
        assert!(!decoded.uses_trash());
        // Anything but false is on.
        for value in [json!(true), json!("no"), json!(0), Value::Null] {
            let mut other = json.clone();
            other["destination"]["trash"] = value;
            let decoded = decode_payload(&serde_json::to_vec(&other).unwrap(), 1_000).unwrap().destination;
            assert_eq!(decoded.trash, None);
        }
    }

    #[test]
    fn conversion_travels_and_reads_leniently() {
        use crate::media_processing::{AudioFormat, AudioProcessing, VideoFormat, VideoProcessing};
        let mut destination = open(FULL, CODE).unwrap().destination;
        destination.video_processing = Some(VideoProcessing { format: VideoFormat::Mp4 });
        destination.audio_processing = Some(AudioProcessing { format: AudioFormat::Wav });
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials { access_key_id: "AKID".into(), secret_access_key: "secret".into(), session_token: None, cloudflare_token: None, short_link_token: None, key_passphrase: None },
            custom_template: None,
        };
        let data = encode_payload(&payload, 1_000);
        let json: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(json["destination"]["videoProcessing"], json!({ "format": "mp4" }));
        assert_eq!(json["destination"]["audioProcessing"], json!({ "format": "wav" }));
        let decoded = decode_payload(&data, 1_000).unwrap().destination;
        assert_eq!(decoded.video_processing, Some(VideoProcessing { format: VideoFormat::Mp4 }));
        assert_eq!(decoded.audio_processing, Some(AudioProcessing { format: AudioFormat::Wav }));
        // An unknown format, "original" or a wrong type reads as off.
        for value in [json!({ "format": "hevc" }), json!({ "format": "original" }), json!("mp4"), json!(3)] {
            let mut other = json.clone();
            other["destination"]["videoProcessing"] = value.clone();
            other["destination"]["audioProcessing"] = value;
            let decoded = decode_payload(&serde_json::to_vec(&other).unwrap(), 1_000).unwrap().destination;
            assert_eq!(decoded.video_processing, None);
            assert_eq!(decoded.audio_processing, None);
        }
        // Off isn't sent.
        let mut off = payload.destination.clone();
        off.video_processing = None;
        off.audio_processing = None;
        let json: Value = serde_json::from_slice(&encode_payload(&TransferPayload { destination: off, ..payload }, 1_000)).unwrap();
        assert!(json["destination"].get("videoProcessing").is_none());
        assert!(json["destination"].get("audioProcessing").is_none());
    }

    #[test]
    fn round_trips() {
        let mut destination = open(FULL, CODE).unwrap().destination;
        destination.output_mode = Some(OutputMode::Custom);
        destination.is_default = true;
        destination.image_processing = Some(ImageProcessing { format: ImageFormat::Avif, quality: None, max_long_edge: Some(1920), watermark: None });
        destination.thumbnails = Some(crate::thumbnails::ThumbnailMode::Bucket);
        destination.thumbnail_prefix = Some("previews/".into());
        destination.use_for = crate::routing::FileRouting {
            kinds: vec![crate::routing::FileKind::Image],
            extensions: vec!["dmg".into()],
        }
        .sanitized();
        destination.short_cache = Some(true);
        destination.cloudflare_zone_id = Some("0123456789abcdef0123456789abcdef".into());
        destination.hooks = Some(vec![Hook {
            id: "H1".into(),
            kind: HookKind::Webhook,
            target: "https://hooks.example.com/x".into(),
            enabled: true,
        }]);
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination: destination.clone(),
            credentials: StorageCredentials {
                access_key_id: "AKID".into(),
                secret_access_key: "secret".into(),
                session_token: Some("token".into()),
                cloudflare_token: Some("cf-token".into()),
                short_link_token: None,
                key_passphrase: None,
            },
            custom_template: Some("<{url}>".into()),
        };
        let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        assert_eq!(json["v"], 1);
        assert_eq!(json["expiresAt"], 4_600);
        assert!(json["destination"].get("isDefault").is_none());
        assert!(json["destination"]["imageProcessing"].get("quality").is_none());
        assert_eq!(json["destination"]["thumbnails"], "bucket");
        assert_eq!(json["destination"]["thumbnailPrefix"], "previews/");
        assert_eq!(json["destination"]["useFor"], json!({ "kinds": ["image"], "extensions": ["dmg"] }));
        assert_eq!(json["destination"]["shortCache"], true);
        assert_eq!(json["destination"]["cloudflareZoneId"], "0123456789abcdef0123456789abcdef");
        assert_eq!(json["destination"]["hooks"][0]["kind"], "webhook");
        assert_eq!(json["credentials"]["cloudflareToken"], "cf-token");
        // Trash is on: nothing is sent for it.
        assert!(json["destination"].get("trash").is_none());

        let code = generate_code();
        let link = seal(&payload, &code).unwrap();
        assert!(link.starts_with(LINK_PREFIX));
        // A fresh salt and nonce every time.
        assert_ne!(link, seal(&payload, &code).unwrap());
        let opened = open(&link, &display_code(&code).to_lowercase()).unwrap();
        // Hooks get IDs of their own on the receiving device.
        let received_hooks = opened.destination.hooks.clone().unwrap();
        assert_eq!((received_hooks[0].kind, received_hooks[0].target.as_str()), (HookKind::Webhook, "https://hooks.example.com/x"));
        assert_eq!(
            DestinationConfig { hooks: None, ..opened.destination },
            DestinationConfig { is_default: false, hooks: None, ..destination }
        );
        assert_eq!(opened.credentials.cloudflare_token.as_deref(), Some("cf-token"));
        assert_eq!(opened.credentials.session_token.as_deref(), Some("token"));
        assert_eq!(opened.custom_template.as_deref(), Some("<{url}>"));

        // The template only goes along with the custom output mode.
        let mut plain = payload.clone();
        plain.destination.output_mode = None;
        let json: Value = serde_json::from_slice(&encode_payload(&plain, 1_000)).unwrap();
        assert!(json.get("customTemplate").is_none());
    }

    fn webdav_payload() -> TransferPayload {
        let mut destination = open(FULL, CODE).unwrap().destination;
        destination.preset = ProviderPreset::Webdav;
        destination.account_id = None;
        destination.endpoint = "https://cloud.example.com/remote.php/dav/files/me/aktar".into();
        destination.public_base_url = "https://files.example.com".into();
        destination.sanitize();
        TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials {
                access_key_id: "me".into(),
                secret_access_key: "app password".into(),
                session_token: None,
                cloudflare_token: None,
                short_link_token: None,
                key_passphrase: None,
            },
            custom_template: None,
        }
    }

    #[test]
    fn webdav_travels_as_version_two() {
        let payload = webdav_payload();
        assert_eq!((payload.destination.bucket.as_str(), payload.destination.region.as_str()), ("", ""));
        let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        assert_eq!(json["v"], 2);
        assert_eq!(json["destination"]["preset"], "webdav");
        assert_eq!(json["destination"]["bucket"], "");
        assert_eq!(json["destination"]["region"], "");
        assert_eq!(json["destination"]["forcePathStyle"], false);
        assert_eq!(json["credentials"]["accessKeyId"], "me");

        let link = seal(&payload, CODE).unwrap();
        let envelope = envelope(&link).unwrap();
        assert_eq!(envelope[0], 2);
        let opened = open(&link, CODE).unwrap();
        assert_eq!(opened.destination, DestinationConfig { is_default: false, ..payload.destination.clone() });
        assert_eq!(opened.destination.kind(), StorageKind::Webdav);
        assert_eq!(opened.credentials.access_key_id, "me");
        assert_eq!(opened.credentials.secret_access_key, "app password");

        // The S3-only settings it carried (a temporary link, Delete after)
        // come along but aren't used.
        assert_eq!(opened.destination.temporary_link_seconds(), None);
    }

    #[test]
    fn sftp_travels_as_version_two_with_its_key_and_folder() {
        let mut destination = open(FULL, CODE).unwrap().destination;
        destination.preset = ProviderPreset::Sftp;
        destination.account_id = None;
        destination.endpoint = "files.example.com:2222".into();
        destination.bucket = "/var/www/files".into();
        destination.public_base_url = "https://files.example.com".into();
        destination.ssh_host_key = Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ".into());
        destination.sanitize();
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----";
        let payload = TransferPayload {
            sync: None,
            edge_key: None,
            destination,
            credentials: StorageCredentials { access_key_id: "deploy".into(), secret_access_key: key.into(), key_passphrase: Some(" two words ".into()), ..Default::default() },
            custom_template: None,
        };
        let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        assert_eq!(json["v"], 2);
        assert_eq!(json["destination"]["preset"], "sftp");
        assert_eq!(json["destination"]["bucket"], "/var/www/files");
        assert_eq!(json["destination"]["region"], "");
        assert!(json["destination"]["sshHostKey"].as_str().unwrap().starts_with("ssh-ed25519 AAAA"));
        assert_eq!(json["credentials"]["keyPassphrase"], " two words ");

        let link = seal(&payload, CODE).unwrap();
        assert_eq!(envelope(&link).unwrap()[0], 2);
        let opened = open(&link, CODE).unwrap();
        assert_eq!(opened.destination, DestinationConfig { is_default: false, ..payload.destination.clone() });
        assert_eq!(opened.destination.kind(), StorageKind::Sftp);
        assert_eq!(opened.credentials.secret_access_key, key);
        // The passphrase as typed, spaces and all.
        assert_eq!(opened.credentials.key_passphrase.as_deref(), Some(" two words "));

        // An empty folder is the login folder; no host key is trusted on
        // first use.
        let data = serde_json::to_vec(&json!({
            "v": 2,
            "destination": { "id": "0F0E8A57-4D8C-4C61-9B26-7C3F7E0E9A11", "name": "Box", "preset": "sftp", "endpoint": "u1.your-storagebox.de:23", "publicBaseURL": "https://files.example.com" },
            "credentials": { "accessKeyId": "u1", "secretAccessKey": "pw" },
        }))
        .unwrap();
        let opened = decode_payload(&data, 0).unwrap();
        assert_eq!((opened.destination.bucket.as_str(), opened.destination.ssh_host_key.as_deref()), ("", None));
        assert_eq!(opened.credentials.key_passphrase, None);
        // A passphrase only goes along with an SFTP destination.
        let mut webdav = webdav_payload();
        webdav.credentials.key_passphrase = Some("x".into());
        let json: Value = serde_json::from_slice(&encode_payload(&webdav, 1_000)).unwrap();
        assert!(json["credentials"].get("keyPassphrase").is_none());
    }

    #[test]
    fn s3_stays_version_one() {
        let payload = open(FULL, CODE).unwrap();
        let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        assert_eq!(json["v"], 1);
        let link = seal(&payload, CODE).unwrap();
        assert_eq!(envelope(&link).unwrap()[0], 1);
        assert_eq!(open(&link, CODE).unwrap().destination.preset, ProviderPreset::CloudflareR2);
    }

    #[test]
    fn reads_versions_two_and_three_and_turns_down_four() {
        let decoded = |version: i64, destination: Value| {
            let data = serde_json::to_vec(&json!({
                "v": version,
                "destination": destination,
                "credentials": { "accessKeyId": "me", "secretAccessKey": "secret" },
            }))
            .unwrap();
            decode_payload(&data, 0)
        };
        let webdav = json!({
            "id": "0F0E8A57-4D8C-4C61-9B26-7C3F7E0E9A11", "name": "Cloud", "preset": "webdav",
            "endpoint": "https://cloud.example.com/dav", "bucket": "", "region": "", "publicBaseURL": "https://files.example.com",
        });
        let destination = decoded(2, webdav.clone()).unwrap().destination;
        assert_eq!(destination.preset, ProviderPreset::Webdav);
        assert_eq!((destination.bucket.as_str(), destination.region.as_str(), destination.force_path_style), ("", "", false));
        // Without the empty fields at all.
        let mut bare = webdav.clone();
        bare.as_object_mut().unwrap().remove("bucket");
        bare.as_object_mut().unwrap().remove("region");
        assert!(decoded(2, bare.clone()).is_ok());
        // An S3 destination in version 2 is fine too, but still needs its bucket.
        let s3 = json!({
            "id": "0F0E8A57-4D8C-4C61-9B26-7C3F7E0E9A11", "name": "A", "preset": "customS3",
            "endpoint": "https://s3.example.com", "bucket": "b", "publicBaseURL": "https://files.example.com",
        });
        assert_eq!(decoded(2, s3.clone()).unwrap().destination.bucket, "b");
        let mut no_bucket = s3;
        no_bucket["bucket"] = "".into();
        assert_eq!(decoded(2, no_bucket).unwrap_err(), TransferError::NotTransfer);
        assert!(decoded(3, webdav.clone()).is_ok());
        assert!(decoded(4, webdav.clone()).is_ok());
        assert_eq!(decoded(5, webdav).unwrap_err(), TransferError::NewerVersion);

        // The envelope: 2 to 4 open, 5 needs a newer version.
        let payload = webdav_payload();
        let sealed = seal_with(&encode_payload(&payload, now_seconds()), 2, CODE, &[1; SALT_LENGTH], &[2; NONCE_LENGTH]).unwrap();
        assert!(open(&sealed, CODE).is_ok());
        let mut four = envelope(&sealed).unwrap();
        four[0] = 4;
        assert!(envelope(&BASE64URL.encode(&four)).is_ok());
        four[0] = 5;
        assert_eq!(envelope(&BASE64URL.encode(four)).unwrap_err(), TransferError::NewerVersion);
    }

    /// The kinds of docs/more-destinations.md travel as format 4 with their
    /// own fields; a folder never travels.
    #[test]
    fn sends_the_newer_kinds_as_version_four() {
        let cases: [(ProviderPreset, Value); 7] = [
            (ProviderPreset::Ftps, json!({"endpoint": "ftp.example.com", "bucket": "/www", "ftpsMode": "implicit", "tlsCertFingerprint": "SHA256:abc"})),
            (ProviderPreset::Ftp, json!({"endpoint": "ftp.example.com", "bucket": ""})),
            (ProviderPreset::Scp, json!({"endpoint": "box.example.com", "bucket": "files", "scpCommands": true})),
            (ProviderPreset::Nextcloud, json!({"endpoint": "x", "nextcloud": {"server": "https://cloud.example.com", "userId": "me", "folder": "Aktar", "links": "download"}})),
            (ProviderPreset::Github, json!({"endpoint": "https://api.github.com", "bucket": "me/pics", "githubBranch": "main"})),
            (ProviderPreset::Immich, json!({"endpoint": "https://photos.example.com", "immichLinks": "original"})),
            (ProviderPreset::Pcloud, json!({"endpoint": "eapi.pcloud.com", "bucket": "/Aktar"})),
        ];
        for (preset, fields) in cases {
            let mut payload = webdav_payload();
            payload.destination.preset = preset;
            let mut value = serde_json::to_value(&payload.destination).unwrap();
            for (key, field) in fields.as_object().unwrap() {
                value[key] = field.clone();
            }
            payload.destination = serde_json::from_value(value).unwrap();
            payload.destination.sanitize();
            if preset.kind().credentials() != crate::destinations::CredentialStyle::UserAndSecret {
                payload.credentials.access_key_id = String::new();
            }
            assert_eq!(format_version(&payload.destination), 4, "{preset:?}");
            let sealed = seal(&payload, CODE).unwrap();
            assert_eq!(envelope(&sealed).unwrap()[0], 4);
            let opened = open(&sealed, CODE).unwrap();
            assert_eq!(opened.destination, payload.destination, "{preset:?}");
            assert_eq!(opened.credentials.secret_access_key, payload.credentials.secret_access_key);
        }
        // Imgur is a custom uploader: version 3.
        let mut imgur = webdav_payload();
        imgur.destination.preset = ProviderPreset::CustomHttp;
        imgur.destination.upload_provider = Some("imgur".into());
        assert_eq!(format_version(&imgur.destination), 3);
        // A folder stays here, and one in a link is refused.
        let mut local = webdav_payload();
        local.destination.preset = ProviderPreset::LocalFolder;
        local.destination.endpoint = "/srv/files".into();
        assert!(seal(&local, CODE).unwrap_err().contains("stays on this computer"));
        let mut root = serde_json::from_slice::<Value>(&encode_payload(&local, now_seconds())).unwrap();
        root["v"] = 4.into();
        assert_eq!(decode_payload(&serde_json::to_vec(&root).unwrap(), now_seconds()).unwrap_err(), TransferError::NotTransfer);
        // Nextcloud without its settings can't work.
        let mut nextcloud = webdav_payload();
        nextcloud.destination.preset = ProviderPreset::Nextcloud;
        let mut root = serde_json::from_slice::<Value>(&encode_payload(&nextcloud, now_seconds())).unwrap();
        root["v"] = 4.into();
        assert_eq!(decode_payload(&serde_json::to_vec(&root).unwrap(), now_seconds()).unwrap_err(), TransferError::NotTransfer);
    }

    #[test]
    fn sends_a_custom_uploader_as_version_three() {
        use crate::custom_uploader::{Field, HttpUploader};
        let mut payload = webdav_payload();
        payload.destination.preset = ProviderPreset::CustomHttp;
        payload.destination.endpoint = "https://up.example.com/api/upload".into();
        payload.destination.public_base_url = String::new();
        payload.destination.http_uploader = Some(HttpUploader {
            headers: vec![Field::new("Authorization", "Bearer {token}")],
            url: "{json:data.url}".into(),
            deletion_url: Some("{json:data.delete}".into()),
            ..Default::default()
        });
        payload.destination.sanitize();
        payload.credentials.access_key_id = String::new();
        payload.credentials.secret_access_key = "t0k".into();
        assert_eq!(format_version(&payload.destination), 3);
        let sealed = seal_with(&encode_payload(&payload, now_seconds()), 3, CODE, &[1; SALT_LENGTH], &[2; NONCE_LENGTH]).unwrap();
        assert_eq!(envelope(&sealed).unwrap()[0], 3);
        let opened = open(&sealed, CODE).unwrap();
        assert_eq!(opened.destination.preset, ProviderPreset::CustomHttp);
        assert_eq!(opened.destination.http_uploader, payload.destination.http_uploader);
        assert_eq!(opened.destination.public_base_url, "");
        assert_eq!(opened.credentials.secret_access_key, "t0k");
        assert_eq!(opened.credentials.access_key_id, "");

        // No token at all is fine; no definition, or one that can't run, isn't.
        let decoded = |destination: Value, credentials: Value| {
            let data = serde_json::to_vec(&json!({ "v": 3, "destination": destination, "credentials": credentials })).unwrap();
            decode_payload(&data, 0)
        };
        let base = json!({
            "id": "0F0E8A57-4D8C-4C61-9B26-7C3F7E0E9A11", "name": "Up", "preset": "customHTTP",
            "endpoint": "https://up.example.com/api/upload", "httpUploader": { "url": "{json:url}" },
        });
        assert!(decoded(base.clone(), json!({})).is_ok());
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove("httpUploader");
        assert_eq!(decoded(missing, json!({})).unwrap_err(), TransferError::NotTransfer);
        let mut broken = base.clone();
        broken["httpUploader"]["url"] = "{random}".into();
        assert_eq!(decoded(broken, json!({})).unwrap_err(), TransferError::NotTransfer);
        let mut insecure = base;
        insecure["endpoint"] = "http://up.example.com/u".into();
        assert_eq!(decoded(insecure, json!({})).unwrap_err(), TransferError::NotTransfer);
    }

    #[test]
    fn leaves_the_watermark_logo_out() {
        use crate::watermark::WatermarkPosition;
        let round_trip = |watermark: Watermark| {
            let mut destination = open(FULL, CODE).unwrap().destination;
            destination.image_processing = Some(ImageProcessing { watermark: Some(watermark), ..ImageProcessing::default() });
            let payload = TransferPayload {
                sync: None,
                edge_key: None,
                destination,
                credentials: StorageCredentials {
                    access_key_id: "a".into(),
                    secret_access_key: "b".into(),
                    session_token: None,
                    cloudflare_token: None,
                    short_link_token: None,
                    key_passphrase: None,
                },
                custom_template: None,
            };
            let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
            assert!(json["destination"]["imageProcessing"].get("watermark").is_none_or(|watermark| watermark.get("logo").is_none()));
            let code = generate_code();
            open(&seal(&payload, &code).unwrap(), &code).unwrap().destination.image_processing.and_then(|processing| processing.watermark)
        };
        let both = Watermark { text: Some(" © Me ".into()), logo: Some(true), position: WatermarkPosition::TopLeft, opacity: 80, scale: 10 };
        assert_eq!(
            round_trip(both),
            Some(Watermark { text: Some("© Me".into()), logo: None, position: WatermarkPosition::TopLeft, opacity: 80, scale: 10 })
        );
        assert_eq!(round_trip(Watermark { logo: Some(true), ..Watermark::default() }), None);
    }

    #[test]
    fn carries_history_sync_only_when_asked() {
        let mut payload = webdav_payload();
        let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        assert!(json.get("sync").is_none());
        let key = crate::sync::crypto::base64url(&[7u8; 32]);
        payload.sync = Some(crate::sync::SyncGrant { id: "Q2v8Zr4NkT6pWm1XyB7cHd".into(), epoch: 2, key: key.clone() });
        let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        assert_eq!(json["sync"], serde_json::json!({ "id": "Q2v8Zr4NkT6pWm1XyB7cHd", "epoch": 2, "key": key }));
        // The format version doesn't change.
        assert_eq!(json["v"], 2);
        let opened = open(&seal(&payload, CODE).unwrap(), CODE).unwrap();
        assert_eq!(opened.sync, payload.sync);
        // Anything unreadable in it is left out, the rest of the import stays.
        for bad in [serde_json::json!("x"), serde_json::json!({ "id": "a", "epoch": 0, "key": key }), serde_json::json!({ "id": "a", "epoch": 1, "key": "short" })] {
            assert_eq!(sync_grant(Some(&bad)), None, "{bad}");
        }
        // The shared vectors have none.
        assert_eq!(open(FULL, CODE).unwrap().sync, None);
    }

    #[test]
    fn edge_travels_with_its_key() {
        let mut destination = crate::cloudflare_setup::destination("R2", "0123456789abcdef0123456789abcdef", "aktar", "https://files.example.com", true);
        destination.id = "1C6B1A5E-4D2F-4F7A-9E3B-2A1D0C9B8E7F".into();
        destination.edge = Some(crate::edge::tests::sample());
        let key = "edge_test-vector-key-0000000000000000000000000000";
        let payload = TransferPayload {
            destination: destination.clone(),
            credentials: StorageCredentials { access_key_id: "AKID".into(), secret_access_key: "secret".into(), ..Default::default() },
            custom_template: None,
            sync: None,
            edge_key: Some(key.into()),
        };
        let json: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        assert_eq!(json["credentials"]["edgeKey"], key);
        assert_eq!(json["destination"]["edge"]["worker"], "aktar-edge-aktar");
        assert_eq!(json["destination"]["edge"]["mode"], "route");
        // Still format 1: an older app ignores both.
        assert_eq!(json["v"], 1);
        let opened = open(&seal(&payload, CODE).unwrap(), CODE).unwrap();
        assert_eq!(opened.destination.edge, destination.edge);
        assert_eq!(opened.edge_key.as_deref(), Some(key));

        // Without Edge the key stays behind, and one that comes without the
        // Edge it's for is dropped.
        let mut plain = payload.clone();
        plain.destination.edge = None;
        let json: Value = serde_json::from_slice(&encode_payload(&plain, 1_000)).unwrap();
        assert!(json["credentials"].get("edgeKey").is_none() && json["destination"].get("edge").is_none());
        let mut root: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        root["destination"].as_object_mut().unwrap().remove("edge");
        let decoded = decode_payload(root.to_string().as_bytes(), 1_000).unwrap();
        assert_eq!((decoded.destination.edge, decoded.edge_key), (None, None));
        // An Edge object it can't read leaves the rest of the import.
        let mut root: Value = serde_json::from_slice(&encode_payload(&payload, 1_000)).unwrap();
        root["destination"]["edge"] = serde_json::json!({ "url": 5 });
        let decoded = decode_payload(root.to_string().as_bytes(), 1_000).unwrap();
        assert_eq!(decoded.destination.bucket, "aktar");
        assert_eq!(decoded.edge_key, None);
        // The shared vectors have neither.
        let full = open(FULL, CODE).unwrap();
        assert_eq!((full.destination.edge, full.edge_key), (None, None));
    }
}
