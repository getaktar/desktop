//! Non-secret destination configuration, persisted as JSON. Secrets never
//! live here, see `credentials`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::output::OutputMode;
use crate::routing::FileRouting;
use crate::short_links::definition::ShortLinkSettings;
use crate::thumbnails::ThumbnailMode;
use crate::watched::model::Hook;
use crate::t;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderPreset {
    #[serde(rename = "cloudflareR2")]
    CloudflareR2,
    #[serde(rename = "amazonS3")]
    AmazonS3,
    #[serde(rename = "minIO")]
    MinIO,
    #[serde(rename = "backblazeB2")]
    BackblazeB2,
    #[serde(rename = "digitalOceanSpaces")]
    DigitalOceanSpaces,
    #[serde(rename = "customS3")]
    CustomS3,
    /// Any WebDAV server: Nextcloud, ownCloud, Synology, a Hetzner Storage
    /// Box, Apache or nginx, `rclone serve webdav`. `endpoint` is the folder
    /// uploads go into, `bucket` and `region` are empty, and the user name
    /// and password are kept as the access key ID and secret.
    #[serde(rename = "webdav")]
    Webdav,
    /// Any SSH server with SFTP: OpenSSH, a Hetzner Storage Box, Synology,
    /// a VPS. `endpoint` is `host` or `host:port`, `bucket` the folder on
    /// the server, the user name the access key ID and the password or
    /// private key the secret; the host key is `ssh_host_key`.
    #[serde(rename = "sftp")]
    Sftp,
    /// A custom uploader (the Mac repo's docs/custom-uploaders.md): an
    /// HTTP endpoint described by `http_uploader`. `endpoint` is the
    /// Request URL, `bucket`, `region` and `public_base_url` are empty, and
    /// the token is kept as the secret.
    #[serde(rename = "customHTTP")]
    CustomHttp,
    /// Any FTP server (the Mac repo's docs/more-destinations.md, "FTP and
    /// FTPS"): `endpoint` is `host` or `host:port`, `bucket` the folder,
    /// the user name and password the access key ID and secret.
    #[serde(rename = "ftp")]
    Ftp,
    /// FTP over TLS, explicit (`AUTH TLS`) or implicit (`ftps_mode`).
    #[serde(rename = "ftps")]
    Ftps,
    /// An SSH server with `scp` but maybe not SFTP: the same fields as SFTP.
    #[serde(rename = "scp")]
    Scp,
    /// WebDAV for the files, Nextcloud's share API for the links
    /// (`nextcloud`). Its own preset so an older version doesn't take it
    /// for plain WebDAV and make links from an empty Public Base URL.
    #[serde(rename = "nextcloud")]
    Nextcloud,
    /// A GitHub repository (`bucket` is `owner/repo`, `github_branch` the
    /// branch), linked through jsDelivr, raw.githubusercontent.com or a
    /// custom Public Base URL. The token is the secret.
    #[serde(rename = "github")]
    Github,
    /// A self-hosted Immich library, linked through Immich's shared links.
    /// The API key is the secret.
    #[serde(rename = "immich")]
    Immich,
    /// pCloud through its API, signed in with OAuth: `endpoint` is the API
    /// host, `bucket` the folder, the access token the secret.
    #[serde(rename = "pcloud")]
    Pcloud,
    /// A folder on this computer (`endpoint` is its path): a folder a web
    /// server serves, a synced folder, a mounted NAS share. Never sent to
    /// another device.
    #[serde(rename = "localFolder")]
    LocalFolder,
}

/// The kind of storage a destination is, told by its preset rather than a
/// field of its own (docs/storage-backends.md in the Mac repo): an older
/// version skips fields it doesn't know, so it would read a WebDAV
/// destination with an S3 preset as S3, while an unknown preset makes it
/// unreadable there and kept as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageKind {
    S3,
    Webdav,
    Sftp,
    Http,
    Ftp,
    Scp,
    Github,
    Immich,
    Pcloud,
    Local,
}

impl StorageKind {
    /// What a destination of this kind keeps in its credentials: S3, WebDAV,
    /// SFTP, FTP and SCP a user name (or key ID) and a secret; a custom
    /// uploader, GitHub, Immich and pCloud only a token; a local folder
    /// nothing.
    pub fn credentials(self) -> CredentialStyle {
        match self {
            StorageKind::S3 | StorageKind::Webdav | StorageKind::Sftp | StorageKind::Ftp | StorageKind::Scp => CredentialStyle::UserAndSecret,
            // A custom uploader may need no token at all.
            StorageKind::Http => CredentialStyle::Token { required: false },
            StorageKind::Github | StorageKind::Immich | StorageKind::Pcloud => CredentialStyle::Token { required: true },
            StorageKind::Local => CredentialStyle::None,
        }
    }
}

/// See `StorageKind::credentials`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialStyle {
    UserAndSecret,
    Token { required: bool },
    None,
}

/// FTPS: `AUTH TLS` on the normal port, or TLS from the first byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FtpsMode {
    #[default]
    Explicit,
    Implicit,
}

/// Where a Nextcloud destination's links come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NextcloudLinks {
    /// The share page (`https://host/s/<token>`).
    #[default]
    Page,
    /// The share page's `/download`.
    Download,
    /// The Public Base URL with the key, as for WebDAV.
    #[serde(rename = "publicBaseURL")]
    PublicBaseUrl,
}

/// A Nextcloud destination's server and folder (the WebDAV endpoint is
/// built from them).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NextcloudSettings {
    /// `https://cloud.example.com`, maybe with a path.
    pub server: String,
    /// From `/ocs/v2.php/cloud/user`; may differ from the login.
    #[serde(default)]
    pub user_id: String,
    /// Relative to the user's root, "Aktar" by default.
    #[serde(default)]
    pub folder: String,
    #[serde(default, deserialize_with = "lenient_links")]
    pub links: NextcloudLinks,
}

fn lenient_links<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<NextcloudLinks, D::Error> {
    Ok(lenient::<D, NextcloudLinks>(deserializer)?.unwrap_or_default())
}

/// Immich: a link to its share page, or to the file itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImmichLinks {
    #[default]
    Page,
    Original,
}

/// What a destination's storage can do. Code asks the destination, not the
/// preset, so a kind without, say, presigned URLs never gets to the code
/// that needs them, and the controls for it can be hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// Files are addressed by key: Aktar picks the name, and can delete,
    /// replace, move and list by it. A custom uploader's server picks the
    /// name, so none of that applies there.
    pub keys: bool,
    pub upload: bool,
    pub delete: bool,
    pub exists: bool,
    #[serde(rename = "publicURL")]
    pub public_url: bool,
    /// A file's link is the Public Base URL with its key, made with no
    /// request. Without it the link is the one kept with the upload (or one
    /// the storage makes on request), and share pages, galleries,
    /// encrypted links and text pages are off: a page links to the files
    /// next to it.
    pub key_links: bool,
    /// Listing a folder: bucket browser, library, file requests'
    /// collection, thumbnail cleanup.
    pub list: bool,
    /// Server-side copy, which moves and renames are made of.
    pub copy: bool,
    /// Uploads that fail rather than replace a file that appeared at their
    /// key (If-None-Match: *); without them, short keys check first.
    pub conditional_writes: bool,
    /// Multipart uploads for files over `SINGLE_UPLOAD_LIMIT`, which can be
    /// continued after a restart.
    pub multipart: bool,
    /// Presigned links (Link: 5 min ... 7 days, Copy Temporary Link).
    pub temporary_links: bool,
    /// Lifecycle rules, which "Delete after" relies on.
    pub expiry_rules: bool,
    /// Request Files: presigned PUTs and the bucket's CORS rules.
    pub file_requests: bool,
    pub bucket_thumbnails: bool,
    pub share_pages: bool,
    /// Set Up Cloudflare R2.
    pub cloudflare_setup: bool,
}

impl ProviderPreset {
    /// Whether uploads can be made conditional (If-None-Match: *), so a
    /// file never lands on one that appeared at its key in the meantime.
    pub fn supports_conditional_writes(self) -> bool {
        matches!(self, ProviderPreset::AmazonS3 | ProviderPreset::CloudflareR2)
    }

    pub fn kind(self) -> StorageKind {
        match self {
            ProviderPreset::CloudflareR2
            | ProviderPreset::AmazonS3
            | ProviderPreset::MinIO
            | ProviderPreset::BackblazeB2
            | ProviderPreset::DigitalOceanSpaces
            | ProviderPreset::CustomS3 => StorageKind::S3,
            ProviderPreset::Webdav | ProviderPreset::Nextcloud => StorageKind::Webdav,
            ProviderPreset::Sftp => StorageKind::Sftp,
            ProviderPreset::CustomHttp => StorageKind::Http,
            ProviderPreset::Ftp | ProviderPreset::Ftps => StorageKind::Ftp,
            ProviderPreset::Scp => StorageKind::Scp,
            ProviderPreset::Github => StorageKind::Github,
            ProviderPreset::Immich => StorageKind::Immich,
            ProviderPreset::Pcloud => StorageKind::Pcloud,
            ProviderPreset::LocalFolder => StorageKind::Local,
        }
    }

    /// What a destination with this preset can do (see `Capabilities`), as
    /// far as the preset tells: some depend on its settings too
    /// (`DestinationConfig::capabilities`), and these are the ones of a
    /// new destination of the preset.
    pub fn capabilities(self) -> Capabilities {
        let kind = self.kind();
        let s3 = kind == StorageKind::S3;
        let keys = !matches!(kind, StorageKind::Http | StorageKind::Immich);
        // Links made from the key alone: not Nextcloud's share links (its
        // default), pCloud's public links or a server's own answer.
        let key_links = keys && !matches!(self, ProviderPreset::Nextcloud | ProviderPreset::Pcloud | ProviderPreset::LocalFolder);
        // SCP lists, copies and renames nothing, and without shell
        // commands (a new one's) can't ask or delete either.
        let scp = kind == StorageKind::Scp;
        Capabilities {
            keys,
            upload: true,
            // Immich deletes by its upload's record (`remote`).
            delete: (keys && !scp) || kind == StorageKind::Immich,
            exists: keys && !scp,
            public_url: key_links,
            key_links,
            list: keys && !scp,
            copy: keys && !scp,
            conditional_writes: (s3 && self.supports_conditional_writes()) || matches!(kind, StorageKind::Github | StorageKind::Local),
            multipart: s3,
            temporary_links: s3,
            expiry_rules: s3,
            file_requests: s3,
            bucket_thumbnails: keys,
            // GitHub's default links (jsDelivr) serve HTML as text.
            share_pages: key_links && kind != StorageKind::Github,
            cloudflare_setup: self == ProviderPreset::CloudflareR2,
        }
    }

    /// The raw value the Mac app uses, which the local API reports as `provider`.
    pub fn raw_value(self) -> &'static str {
        match self {
            ProviderPreset::CloudflareR2 => "cloudflareR2",
            ProviderPreset::AmazonS3 => "amazonS3",
            ProviderPreset::MinIO => "minIO",
            ProviderPreset::BackblazeB2 => "backblazeB2",
            ProviderPreset::DigitalOceanSpaces => "digitalOceanSpaces",
            ProviderPreset::CustomS3 => "customS3",
            ProviderPreset::Webdav => "webdav",
            ProviderPreset::Sftp => "sftp",
            ProviderPreset::CustomHttp => "customHTTP",
            ProviderPreset::Ftp => "ftp",
            ProviderPreset::Ftps => "ftps",
            ProviderPreset::Scp => "scp",
            ProviderPreset::Nextcloud => "nextcloud",
            ProviderPreset::Github => "github",
            ProviderPreset::Immich => "immich",
            ProviderPreset::Pcloud => "pcloud",
            ProviderPreset::LocalFolder => "localFolder",
        }
    }

    pub fn display_name(self) -> String {
        match self {
            ProviderPreset::CloudflareR2 => "Cloudflare R2".into(),
            ProviderPreset::AmazonS3 => "Amazon S3".into(),
            ProviderPreset::MinIO => "MinIO".into(),
            ProviderPreset::BackblazeB2 => "Backblaze B2".into(),
            ProviderPreset::DigitalOceanSpaces => "DigitalOcean Spaces".into(),
            ProviderPreset::CustomS3 => t!("Other S3-Compatible"),
            ProviderPreset::Webdav => "WebDAV".into(),
            ProviderPreset::Sftp => "SFTP".into(),
            ProviderPreset::CustomHttp => t!("Custom Uploader"),
            ProviderPreset::Ftp => "FTP".into(),
            ProviderPreset::Ftps => "FTPS".into(),
            ProviderPreset::Scp => "SCP".into(),
            ProviderPreset::Nextcloud => "Nextcloud".into(),
            ProviderPreset::Github => t!("GitHub Repository"),
            ProviderPreset::Immich => "Immich".into(),
            ProviderPreset::Pcloud => "pCloud".into(),
            ProviderPreset::LocalFolder => t!("Folder"),
        }
    }
}

/// Every preset, in the order the destination form offers them.
pub const PRESETS: [ProviderPreset; 17] = [
    ProviderPreset::CloudflareR2,
    ProviderPreset::AmazonS3,
    ProviderPreset::MinIO,
    ProviderPreset::BackblazeB2,
    ProviderPreset::DigitalOceanSpaces,
    ProviderPreset::CustomS3,
    ProviderPreset::Webdav,
    ProviderPreset::Nextcloud,
    ProviderPreset::Sftp,
    ProviderPreset::Ftp,
    ProviderPreset::Ftps,
    ProviderPreset::Scp,
    ProviderPreset::Github,
    ProviderPreset::Immich,
    ProviderPreset::Pcloud,
    ProviderPreset::LocalFolder,
    ProviderPreset::CustomHttp,
];

/// A preset as the destination form gets it, so it can show the fields and
/// controls of the kind being picked before anything is saved.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetInfo {
    pub preset: ProviderPreset,
    pub kind: StorageKind,
    pub capabilities: Capabilities,
}

pub fn preset_infos() -> Vec<PresetInfo> {
    // pCloud only once this build has its app registration (storage::pcloud::CLIENT_ID).
    PRESETS.iter().filter(|&&preset| preset != ProviderPreset::Pcloud || crate::storage::pcloud::is_configured()).map(|&preset| PresetInfo { preset, kind: preset.kind(), capabilities: preset.capabilities() }).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinationConfig {
    pub id: String,
    pub name: String,
    pub preset: ProviderPreset,
    #[serde(rename = "accountID", default)]
    pub account_id: Option<String>,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    #[serde(rename = "publicBaseURL")]
    pub public_base_url: String,
    pub object_path_template: String,
    pub force_path_style: bool,
    #[serde(default)]
    pub is_default: bool,
    /// What's copied after an upload here; none follows Settings > Output.
    /// With the fields below, destinations work as upload profiles
    /// ("Builds", "Logs", "Screenshots"), even several on one bucket.
    #[serde(default, deserialize_with = "lenient")]
    pub output_mode: Option<OutputMode>,
    /// "Delete after" for uploads here, in days (0 keeps them); none until
    /// it's picked for this destination, when Settings' last choice applies.
    #[serde(default)]
    pub expiry_days: Option<u32>,
    /// Copy a temporary link valid this many seconds (one of
    /// `TEMPORARY_LINK_SECONDS`) after each upload instead of the public
    /// URL; none copies the public URL.
    #[serde(default)]
    pub temporary_link: Option<u64>,
    /// What to strip from photos before they're uploaded here; none is
    /// `ImageMetadataPolicy::default()` (remove the location).
    #[serde(default, deserialize_with = "lenient")]
    pub image_metadata: Option<ImageMetadataPolicy>,
    /// How folders are uploaded here; none is `FolderUploadMode::default()`
    /// (as a ZIP).
    #[serde(default, deserialize_with = "lenient")]
    pub folder_upload: Option<FolderUploadMode>,
    /// Converting, recompressing and resizing photos before they're
    /// uploaded here; none leaves them as they are.
    #[serde(default, deserialize_with = "lenient")]
    pub image_processing: Option<ImageProcessing>,
    /// Videos converted to MP4 before they're uploaded here; none leaves
    /// them as they are (the Mac repo's docs/screen-recording.md, part 3).
    /// An unknown format reads as none.
    #[serde(default, deserialize_with = "lenient_video", skip_serializing_if = "Option::is_none")]
    pub video_processing: Option<crate::media_processing::VideoProcessing>,
    /// AIFF, AIFC and CAF converted to WAV; none leaves them as they are.
    #[serde(default, deserialize_with = "lenient_audio", skip_serializing_if = "Option::is_none")]
    pub audio_processing: Option<crate::media_processing::AudioProcessing>,
    /// Where thumbnails of uploads here are kept; none is
    /// `ThumbnailMode::default()` (on this PC). See `thumbnail_mode`.
    #[serde(default, deserialize_with = "crate::thumbnails::lenient_mode")]
    pub thumbnails: Option<ThumbnailMode>,
    /// The bucket folder for `ThumbnailMode::Bucket`; none is
    /// `thumbnails::DEFAULT_PREFIX`. See `bucket_thumbnail_prefix`.
    #[serde(default)]
    pub thumbnail_prefix: Option<String>,
    /// The kinds of files and extensions that come here when an upload
    /// doesn't name a destination; see `routing`.
    #[serde(default, deserialize_with = "crate::routing::lenient")]
    pub use_for: Option<FileRouting>,
    /// Uploads here are sent with a one-minute cache time, so a replaced
    /// file shows up everywhere within about a minute.
    #[serde(default)]
    pub short_cache: Option<bool>,
    /// The Cloudflare zone whose cache is cleared for a replaced file; the
    /// token is in Credential Manager with the keys (`StorageCredentials`).
    #[serde(default)]
    pub cloudflare_zone_id: Option<String>,
    /// Run after each upload and replace here (not for a watched folder's
    /// files, which run their folder's own).
    #[serde(default, deserialize_with = "lenient")]
    pub hooks: Option<Vec<Hook>>,
    /// The link shortener uploads here go through; none is off. Its token
    /// is in Credential Manager with the keys (`StorageCredentials`).
    /// Settings this version can't use (an unknown provider) read as off.
    #[serde(default, deserialize_with = "crate::short_links::definition::lenient")]
    pub short_links: Option<ShortLinkSettings>,
    /// "Share Page": each upload's link is a page next to the file, with a
    /// preview and a download button (docs/share-pages.md). None is off.
    #[serde(default)]
    pub share_page: Option<bool>,
    /// Encrypted links: files are encrypted here before they go up; none
    /// is off. A value this version doesn't know reads as off.
    #[serde(default, deserialize_with = "lenient")]
    pub encryption: Option<EncryptionMode>,
    /// Which link is copied after an upload here; none is `Best` (the
    /// short link, else the page's, else the file's). A value this version
    /// doesn't know reads as none. See `copied_link`.
    #[serde(default, deserialize_with = "crate::copied_link::lenient", skip_serializing_if = "Option::is_none")]
    pub copied_link: Option<crate::copied_link::CopiedLink>,
    /// A script run on a copy of each file before it's uploaded here
    /// (`before_upload`); its full path. None is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_upload_script: Option<String>,
    /// The S3-compatible service an Other S3-Compatible destination was set
    /// up for (`s3_providers`), for its name; None is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s3_provider: Option<String>,
    /// The page origin file requests' CORS rule was set up for on this
    /// bucket. Not transferred to other devices.
    #[serde(default)]
    pub request_cors_origin: Option<String>,
    /// SFTP: the server's public key in OpenSSH format (`ssh-ed25519
    /// AAAA...`), trusted on first use. A connection showing another key
    /// is refused. Not a secret: it travels in QR transfers.
    #[serde(default)]
    pub ssh_host_key: Option<String>,
    /// "Keep Deleted Files for 30 Days": deleted files go to a trash
    /// folder in the bucket first (`trash`, the Mac repo's docs/trash.md).
    /// Only `false` turns it off; none (and anything this version can't
    /// read) is on.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub trash: Option<bool>,
    /// Custom uploader: how the file is sent and the link read back
    /// (`custom_uploader::HttpUploader`). None for other kinds.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub http_uploader: Option<crate::custom_uploader::HttpUploader>,
    /// FTPS: explicit (none) or implicit TLS.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub ftps_mode: Option<FtpsMode>,
    /// FTPS: the server certificate trusted on first use, `SHA256:...` of
    /// its DER. Not a secret: it travels in QR transfers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_cert_fingerprint: Option<String>,
    /// SCP: the server runs `rm`, `mv`, `stat` and `mkdir` (set by Test
    /// Connection). None is false.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub scp_commands: Option<bool>,
    /// Nextcloud: the server, user and folder, and where links come from.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub nextcloud: Option<NextcloudSettings>,
    /// GitHub: the branch files are committed to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_branch: Option<String>,
    /// Immich: share pages (none) or the original files.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub immich_links: Option<ImmichLinks>,
    /// A custom uploader filled in from the upload provider list
    /// (`upload_providers`, "imgur"); dropped by "Edit as Custom Uploader".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_provider: Option<String>,
    /// The look of every page written for this destination (share pages,
    /// galleries, text, encrypted, request and closed pages); none is the
    /// default look. A field this version can't read is left out.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub page_theme: Option<crate::share_page::theme::PageTheme>,
    /// "Also Copy To" (the Mac repo's docs/mirror-destinations.md): the
    /// ids of up to 3 other destinations that get a copy of every upload.
    /// Local ids: never in a transfer or an import.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub mirrors: Option<Vec<String>>,
    /// "If an Upload Fails, Use": the id of the destination that takes an
    /// upload this one couldn't. None is none.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    /// Aktar Edge (the Mac repo's docs/aktar-edge.md): the Worker in front
    /// of this bucket, when it's set up. Its key is in Credential Manager
    /// (`credentials::load_edge_key`). Only on S3-compatible destinations;
    /// one this version can't read is left out.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub edge: Option<crate::edge::EdgeSettings>,
}

/// A destination as the windows get it: its settings, plus its kind and
/// what that can do, so a control the kind can't use can be hidden. Only
/// for the windows; destinations.json keeps `DestinationConfig` alone, and
/// the two extra fields are ignored when a window sends a destination back.
#[derive(Debug, Clone, Serialize)]
pub struct DestinationView {
    #[serde(flatten)]
    pub config: DestinationConfig,
    pub kind: StorageKind,
    pub capabilities: Capabilities,
    /// SFTP: the `SHA256:...` fingerprint of `ssh_host_key`, for the form.
    #[serde(rename = "sshHostKeyFingerprint", skip_serializing_if = "Option::is_none")]
    pub ssh_host_key_fingerprint: Option<String>,
}

impl From<DestinationConfig> for DestinationView {
    fn from(config: DestinationConfig) -> Self {
        let ssh_host_key_fingerprint = config.ssh_host_key.as_deref().and_then(crate::storage::sftp::fingerprint_of);
        Self { kind: config.kind(), capabilities: config.capabilities(), ssh_host_key_fingerprint, config }
    }
}

/// How an encrypted destination's key is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EncryptionMode {
    /// "Key in the Link": a random key in the link's fragment.
    Link,
    /// "Ask for a Password": asked for each upload made by hand.
    Password,
}

/// Video conversion, none when it's off or unreadable.
fn lenient_video<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<crate::media_processing::VideoProcessing>, D::Error> {
    Ok(lenient::<D, crate::media_processing::VideoProcessing>(deserializer)?.filter(|video| !video.is_off()))
}

/// Audio conversion, none when it's off or unreadable.
fn lenient_audio<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<crate::media_processing::AudioProcessing>, D::Error> {
    Ok(lenient::<D, crate::media_processing::AudioProcessing>(deserializer)?.filter(|audio| !audio.is_off()))
}

/// A setting this version can't read (a mode a newer one added, say) is
/// off rather than a destination, or a destinations.json, that can't be read.
fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> Result<Option<T>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// How long a temporary (presigned) link can stay valid, in seconds: 5 and
/// 15 minutes, 1 hour, 1 day and 7 days, the longest S3 allows. The minute
/// long ones are for confidential files: S3 can't count downloads, so a
/// link can't be single-use, but one that dies minutes after it's sent is
/// close.
pub const TEMPORARY_LINK_SECONDS: [u64; 5] = [300, 900, 3600, 86_400, 604_800];

/// What happens to a photo's metadata before it's uploaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageMetadataPolicy {
    /// Drops the GPS location and keeps everything else (camera, date,
    /// orientation, color profile), so a shared photo never gives away
    /// where it was taken.
    #[default]
    RemoveLocation,
    /// Drops EXIF, GPS, IPTC and XMP. Orientation and the color profile
    /// stay, so the image still looks the same.
    RemoveAll,
    KeepAll,
}

/// How a folder is uploaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderUploadMode {
    /// One .zip file, and one link to it.
    #[default]
    Zip,
    /// Every file under one new folder in the bucket, with the same
    /// subfolders, and all the links copied at the end.
    KeepStructure,
}

/// What happens to a photo's pixels before it's uploaded (the destination's
/// "Image Processing" settings), see `image_processing`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageProcessing {
    #[serde(default)]
    pub format: ImageFormat,
    /// Lossy quality, one of `IMAGE_QUALITIES`; none doesn't recompress.
    #[serde(default)]
    pub quality: Option<u8>,
    /// The longest side photos are scaled down to, one of `IMAGE_SIZES`;
    /// none keeps their size.
    #[serde(default)]
    pub max_long_edge: Option<u32>,
    /// Drawn on each photo (see `watermark`); none is no watermark.
    #[serde(default, deserialize_with = "crate::watermark::lenient", skip_serializing_if = "Option::is_none")]
    pub watermark: Option<crate::watermark::Watermark>,
}

/// The format photos are uploaded in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageFormat {
    #[default]
    Original,
    Webp,
    Avif,
    /// Every app and site opens it: HEIC photos become shareable.
    /// Transparency is flattened onto white.
    Jpeg,
    /// Lossless; quality doesn't apply.
    Png,
}

/// "Light", "Medium" and "Strong" compression.
pub const IMAGE_QUALITIES: [u8; 3] = [90, 80, 65];
pub const IMAGE_SIZES: [u32; 5] = [3840, 2560, 1920, 1280, 1024];

impl ImageProcessing {
    /// Whether it changes anything at all.
    pub fn is_active(&self) -> bool {
        self.format != ImageFormat::Original || self.quality.is_some() || self.max_long_edge.is_some() || self.has_watermark()
    }

    /// Whether a watermark is drawn: one with text or a logo.
    pub fn has_watermark(&self) -> bool {
        self.watermark.as_ref().is_some_and(|watermark| !watermark.is_empty())
    }
}

impl DestinationConfig {
    /// The provider as lists show it: the picked S3-compatible service, else
    /// the preset's name.
    pub fn provider_name(&self) -> String {
        match (self.preset, self.s3_provider.as_deref().and_then(crate::s3_providers::name)) {
            (ProviderPreset::CustomS3, Some(name)) => name,
            _ => self.preset.display_name(),
        }
    }

    pub fn kind(&self) -> StorageKind {
        self.preset.kind()
    }

    /// The preset's capabilities with what this destination's settings
    /// change: Nextcloud's and a local folder's links come from the key only
    /// with a Public Base URL, GitHub serves pages only behind a custom
    /// one, and SCP asks and deletes only with shell commands.
    pub fn capabilities(&self) -> Capabilities {
        let mut capabilities = self.preset.capabilities();
        let has_base = !self.public_base_url.trim().is_empty();
        let key_links = match self.preset {
            ProviderPreset::Nextcloud => self.nextcloud_links() == NextcloudLinks::PublicBaseUrl && has_base,
            ProviderPreset::LocalFolder => has_base,
            _ => capabilities.key_links,
        };
        capabilities.key_links = key_links;
        capabilities.public_url = key_links;
        capabilities.share_pages = key_links
            && match self.preset {
                ProviderPreset::Github => crate::storage::github::is_custom_link(&self.public_base_url),
                _ => true,
            };
        if self.preset == ProviderPreset::Scp && self.scp_commands == Some(true) {
            capabilities.exists = true;
            capabilities.delete = true;
        }
        capabilities
    }

    /// Whether a file of this name can go here: Immich takes photos and
    /// videos, a service from the upload provider list its own types
    /// (Imgur: images); everything else takes anything.
    pub fn takes(&self, filename: &str) -> bool {
        let mime = crate::output::content_type(filename);
        match self.kind() {
            StorageKind::Immich => crate::storage::immich::takes(filename, &mime),
            StorageKind::Http => self.upload_provider.as_deref().and_then(crate::upload_providers::find).is_none_or(|provider| provider.accepts(&mime)),
            _ => true,
        }
    }

    /// Nextcloud: where links come from (share pages by default).
    pub fn nextcloud_links(&self) -> NextcloudLinks {
        self.nextcloud.as_ref().map(|settings| settings.links).unwrap_or_default()
    }

    /// Whether an upload here can be deleted from its storage: by key,
    /// or a custom uploader's through its deletion link and Immich's
    /// through its record.
    pub fn can_delete(&self, deletion_url: bool, remote: Option<&crate::history::RemoteIds>) -> bool {
        match self.kind() {
            StorageKind::Http => deletion_url,
            StorageKind::Immich => remote.is_some_and(|remote| remote.id.is_some() || remote.link_id.is_some()),
            _ => self.capabilities().delete,
        }
    }

    /// `temporary_link` when this destination's kind can make temporary
    /// links; a value saved for one that can't is ignored.
    pub fn temporary_link_seconds(&self) -> Option<u64> {
        self.temporary_link.filter(|_| self.capabilities().temporary_links)
    }

    pub fn image_metadata(&self) -> ImageMetadataPolicy {
        self.image_metadata.unwrap_or_default()
    }

    pub fn folder_upload(&self) -> FolderUploadMode {
        self.folder_upload.unwrap_or_default()
    }

    pub fn short_cache(&self) -> bool {
        self.short_cache.unwrap_or(false)
    }

    /// Whether uploads here get a share page (encrypted ones always do).
    pub fn share_page(&self) -> bool {
        self.share_page.unwrap_or(false)
    }

    /// Whether deletes here go to the bucket's trash first.
    pub fn uses_trash(&self) -> bool {
        // The trash is a move: storage that can't copy or rename (SCP)
        // deletes for good.
        self.trash != Some(false) && self.capabilities().keys && self.capabilities().copy
    }

    /// The hooks that run after an upload or replace here.
    pub fn enabled_hooks(&self) -> Vec<Hook> {
        self.hooks.iter().flatten().filter(|hook| hook.enabled).cloned().collect()
    }

    /// The image processing to apply, or none when it's all off.
    pub fn image_processing(&self) -> Option<ImageProcessing> {
        self.image_processing.clone().filter(ImageProcessing::is_active)
    }

    /// Settings that can't be right (edited by hand, or from a newer
    /// version) are dropped, so they fall back to the defaults.
    pub(crate) fn sanitize(&mut self) {
        self.sanitize_links();
        // Only S3 has buckets, regions and path styles; the file keeps
        // the fields, empty (docs/storage-backends.md). SFTP, SCP, FTP and
        // pCloud keep their folder in `bucket`, GitHub its `owner/repo`.
        let kind = self.kind();
        if kind != StorageKind::S3 {
            if matches!(kind, StorageKind::Sftp | StorageKind::Scp | StorageKind::Ftp | StorageKind::Github | StorageKind::Pcloud) {
                self.bucket = self.bucket.trim().to_string();
            } else {
                self.bucket.clear();
            }
            self.region.clear();
            self.force_path_style = false;
            self.account_id = None;
        }
        if matches!(kind, StorageKind::Sftp | StorageKind::Scp) {
            // Written the one way (no comment), but one this version can't
            // read is kept as it is: dropping it would trust any server.
            self.ssh_host_key = self.ssh_host_key.take().map(|key| key.trim().to_string()).filter(|key| !key.is_empty()).map(|key| {
                crate::storage::sftp::parse_host_key(&key).map_or(key, |parsed| crate::storage::sftp::host_key_text(&parsed))
            });
        } else {
            self.ssh_host_key = None;
        }
        if self.preset == ProviderPreset::Ftps {
            // Explicit is written as nothing.
            if self.ftps_mode == Some(FtpsMode::Explicit) {
                self.ftps_mode = None;
            }
            self.tls_cert_fingerprint = self.tls_cert_fingerprint.take().map(|print| print.trim().to_string()).filter(|print| !print.is_empty());
        } else {
            self.ftps_mode = None;
            self.tls_cert_fingerprint = None;
        }
        if kind != StorageKind::Scp {
            self.scp_commands = None;
        }
        self.edge = self.edge.take().filter(|_| kind == StorageKind::S3).and_then(crate::edge::EdgeSettings::sanitized);
        if self.preset == ProviderPreset::Nextcloud {
            if let Some(settings) = &mut self.nextcloud {
                settings.server = settings.server.trim().trim_end_matches('/').to_string();
                settings.user_id = settings.user_id.trim().to_string();
                settings.folder = settings.folder.trim().trim_matches('/').to_string();
                if let Some(endpoint) = crate::storage::nextcloud::webdav_endpoint(settings) {
                    self.endpoint = endpoint;
                }
            }
            if self.nextcloud_links() != NextcloudLinks::PublicBaseUrl {
                self.public_base_url.clear();
            }
        } else {
            self.nextcloud = None;
        }
        if kind == StorageKind::Github {
            self.github_branch = self.github_branch.take().map(|branch| branch.trim().to_string()).filter(|branch| !branch.is_empty());
        } else {
            self.github_branch = None;
        }
        if kind != StorageKind::Immich || self.immich_links == Some(ImmichLinks::Page) {
            self.immich_links = None;
        }
        if kind == StorageKind::Pcloud {
            self.public_base_url.clear();
        }
        if kind == StorageKind::Local {
            self.endpoint = self.endpoint.trim().to_string();
        }
        if kind != StorageKind::Http {
            self.upload_provider = None;
        }
        if self.expiry_days.is_some_and(|days| days != 0 && !crate::expiry::is_valid(days)) {
            self.expiry_days = None;
        }
        if self.temporary_link.is_some_and(|seconds| !TEMPORARY_LINK_SECONDS.contains(&seconds)) {
            self.temporary_link = None;
        }
        if let Some(processing) = &mut self.image_processing {
            if processing.quality.is_some_and(|quality| !IMAGE_QUALITIES.contains(&quality)) {
                processing.quality = None;
            }
            if processing.max_long_edge.is_some_and(|size| !IMAGE_SIZES.contains(&size)) {
                processing.max_long_edge = None;
            }
            // Stored trimmed; one with neither text nor a logo is off.
            if let Some(watermark) = &mut processing.watermark {
                watermark.text = watermark.clean_text();
                if watermark.logo != Some(true) {
                    watermark.logo = None;
                }
            }
            if !processing.has_watermark() {
                processing.watermark = None;
            }
            if !processing.is_active() {
                self.image_processing = None;
            }
        }
        self.video_processing = self.video_processing.filter(|video| !video.is_off());
        self.audio_processing = self.audio_processing.filter(|audio| !audio.is_off());
        self.thumbnail_prefix = self
            .thumbnail_prefix
            .take()
            .filter(|prefix| crate::thumbnails::problem_with_prefix(prefix).is_none())
            .and_then(|prefix| crate::thumbnails::normalized_prefix(&prefix));
        self.use_for = self.use_for.take().and_then(FileRouting::sanitized);
        self.cloudflare_zone_id = self.cloudflare_zone_id.take().and_then(|zone| normalized_zone_id(&zone));
        if self.short_cache == Some(false) {
            self.short_cache = None;
        }
        if self.share_page == Some(false) {
            self.share_page = None;
        }
        // On is written as nothing, like on the Mac.
        if self.trash != Some(false) {
            self.trash = None;
        }
        self.request_cors_origin = self.request_cors_origin.take().filter(|origin| !origin.trim().is_empty());
        if self.hooks.as_ref().is_some_and(Vec::is_empty) {
            self.hooks = None;
        }
        if self.short_links.as_ref().is_some_and(|settings| settings.definition().is_none()) {
            self.short_links = None;
        }
        // A kind without keys has no thumbnails in the bucket, pages or
        // encryption (docs/custom-uploaders.md).
        if !self.capabilities().bucket_thumbnails && self.thumbnails == Some(crate::thumbnails::ThumbnailMode::Bucket) {
            self.thumbnails = Some(crate::thumbnails::ThumbnailMode::Local);
        }
        if !self.capabilities().share_pages {
            self.share_page = None;
            self.encryption = None;
        }
        // Only a kind that writes pages has a look for them.
        self.page_theme = self.page_theme.take().filter(|_| self.capabilities().share_pages || self.capabilities().file_requests).and_then(crate::share_page::theme::PageTheme::sanitized);
        if self.kind() == StorageKind::Http {
            self.public_base_url.clear();
            self.endpoint = self.endpoint.trim().to_string();
            let mut uploader = self.http_uploader.take().unwrap_or_default();
            uploader.sanitize();
            self.http_uploader = Some(uploader);
        } else {
            self.http_uploader = None;
        }
    }
}

/// The most mirrors a destination can have.
pub const MAX_MIRRORS: usize = 3;

impl DestinationConfig {
    /// The rules a destination's mirrors and fallback follow on their own:
    /// not itself, the fallback not also a mirror, no repeats, at most 3
    /// mirrors. Ids that don't exist are dropped by `prune_links`.
    fn sanitize_links(&mut self) {
        let fallback = self.fallback.take().map(|id| id.trim().to_string()).filter(|id| !id.is_empty() && !id.eq_ignore_ascii_case(&self.id));
        let mut mirrors: Vec<String> = Vec::new();
        for id in self.mirrors.take().unwrap_or_default() {
            let id = id.trim().to_string();
            let taken = id.is_empty()
                || id.eq_ignore_ascii_case(&self.id)
                || fallback.as_deref().is_some_and(|fallback| fallback.eq_ignore_ascii_case(&id))
                || mirrors.iter().any(|mirror| mirror.eq_ignore_ascii_case(&id));
            if !taken && mirrors.len() < MAX_MIRRORS {
                mirrors.push(id);
            }
        }
        self.fallback = fallback;
        self.mirrors = Some(mirrors).filter(|mirrors| !mirrors.is_empty());
    }

    /// Encrypted files only go to destinations that encrypt too.
    fn can_hold_copies_of(&self, other: &DestinationConfig) -> bool {
        other.encryption.is_none() || self.encryption.is_some()
    }

    /// The destinations its uploads are copied to, as they are now: only
    /// ones that exist, can hold its files and aren't `except` (the
    /// fallback that took the upload). Mirrors' own mirrors are never
    /// followed.
    pub fn mirror_destinations(&self, all: &[DestinationConfig], except: Option<&str>) -> Vec<DestinationConfig> {
        self.mirrors
            .iter()
            .flatten()
            .filter(|id| except.is_none_or(|except| !except.eq_ignore_ascii_case(id)) && !id.eq_ignore_ascii_case(&self.id))
            .filter_map(|id| all.iter().find(|destination| destination.id.eq_ignore_ascii_case(id)))
            .filter(|mirror| mirror.can_hold_copies_of(self))
            .take(MAX_MIRRORS)
            .cloned()
            .collect()
    }

    /// The destination that takes an upload this one couldn't, as it is
    /// now; its own fallback is never followed.
    pub fn fallback_destination(&self, all: &[DestinationConfig]) -> Option<DestinationConfig> {
        let id = self.fallback.as_deref()?;
        all.iter()
            .find(|destination| destination.id.eq_ignore_ascii_case(id) && !destination.id.eq_ignore_ascii_case(&self.id))
            .filter(|fallback| fallback.can_hold_copies_of(self))
            .cloned()
    }
}

/// Drops mirror and fallback ids that name no destination (one deleted
/// since, say) or one that can't hold an encrypted destination's files.
fn prune_links(destinations: &mut [DestinationConfig]) {
    let known: Vec<(String, bool)> = destinations.iter().map(|destination| (destination.id.to_ascii_uppercase(), destination.encryption.is_some())).collect();
    let allowed = |id: &str, encrypted: bool| known.iter().any(|(known, encrypts)| known.eq_ignore_ascii_case(id) && (*encrypts || !encrypted));
    for destination in destinations.iter_mut() {
        let encrypted = destination.encryption.is_some();
        if let Some(mirrors) = &mut destination.mirrors {
            mirrors.retain(|id| allowed(id, encrypted));
        }
        if destination.mirrors.as_ref().is_some_and(Vec::is_empty) {
            destination.mirrors = None;
        }
        if destination.fallback.as_deref().is_some_and(|id| !allowed(id, encrypted)) {
            destination.fallback = None;
        }
    }
}

/// A Cloudflare zone ID: 32 hex digits, as the dashboard shows it. None
/// when it can't be one.
pub fn normalized_zone_id(raw: &str) -> Option<String> {
    let zone = raw.trim().to_ascii_lowercase();
    (zone.len() == 32 && zone.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(zone)
}

#[derive(Debug, Default)]
struct Wrapper {
    destinations: Vec<DestinationConfig>,
    default_id: Option<String>,
    /// Destinations this version can't read (a kind of storage a newer
    /// one added, say), kept as they were so saving doesn't drop them.
    unreadable: Vec<serde_json::Value>,
}

/// destinations.json as it's saved. Each destination is read on its own,
/// so one this version can't read doesn't take the others with it.
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    destinations: Vec<serde_json::Value>,
    #[serde(rename = "defaultID", default)]
    default_id: Option<String>,
}

impl Wrapper {
    fn from_stored(stored: Stored) -> Self {
        let mut wrapper = Wrapper { default_id: stored.default_id, ..Default::default() };
        for value in stored.destinations {
            match serde_json::from_value::<DestinationConfig>(value.clone()) {
                Ok(destination) => wrapper.destinations.push(destination),
                Err(error) => {
                    log::warn!("Kept a destination this version can't read: {error}");
                    wrapper.unreadable.push(value);
                }
            }
        }
        wrapper
    }

    fn stored(&self) -> Stored {
        let readable = self.destinations.iter().filter_map(|destination| serde_json::to_value(destination).ok());
        Stored { destinations: readable.chain(self.unreadable.iter().cloned()).collect(), default_id: self.default_id.clone() }
    }
}

/// Reads destinations.json. A file that isn't JSON at all is copied to
/// destinations.unreadable.json first, so the next save can't lose it.
fn read_wrapper(path: &Path) -> Wrapper {
    let Ok(data) = std::fs::read(path) else { return Wrapper::default() };
    match serde_json::from_slice::<Stored>(&data) {
        Ok(stored) => Wrapper::from_stored(stored),
        Err(error) => {
            log::error!("Could not read {}: {error}", path.display());
            let _ = std::fs::copy(path, path.with_file_name("destinations.unreadable.json"));
            Wrapper::default()
        }
    }
}

pub struct DestinationStore {
    path: PathBuf,
    inner: Mutex<Wrapper>,
}

impl DestinationStore {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("destinations.json");
        let mut wrapper = read_wrapper(&path);
        wrapper.destinations.iter_mut().for_each(DestinationConfig::sanitize);
        prune_links(&mut wrapper.destinations);
        sync_default_flags(&mut wrapper);
        Self { path, inner: Mutex::new(wrapper) }
    }

    pub fn all(&self) -> Vec<DestinationConfig> {
        self.inner.lock().unwrap().destinations.clone()
    }

    pub fn default_destination(&self) -> Option<DestinationConfig> {
        let inner = self.inner.lock().unwrap();
        inner
            .destinations
            .iter()
            .find(|destination| Some(&destination.id) == inner.default_id.as_ref())
            .or_else(|| inner.destinations.first())
            .cloned()
    }

    /// Looks a destination up by ID (case-insensitively, since callers of
    /// the local API may lowercase it), or the default one for no ID.
    pub fn find(&self, id: Option<&str>) -> Option<DestinationConfig> {
        match id.map(str::trim).filter(|id| !id.is_empty()) {
            None => self.default_destination(),
            Some(id) => self
                .inner
                .lock()
                .unwrap()
                .destinations
                .iter()
                .find(|destination| destination.id.eq_ignore_ascii_case(id))
                .cloned(),
        }
    }

    pub fn add(&self, mut destination: DestinationConfig) {
        destination.sanitize();
        self.mutate(|wrapper| {
            if wrapper.destinations.is_empty() {
                destination.is_default = true;
                wrapper.default_id = Some(destination.id.clone());
            }
            wrapper.destinations.push(destination);
        });
    }

    pub fn update(&self, mut destination: DestinationConfig) {
        destination.sanitize();
        self.mutate(|wrapper| {
            if let Some(existing) = wrapper.destinations.iter_mut().find(|d| d.id == destination.id) {
                *existing = destination;
            }
        });
    }

    pub fn remove(&self, id: &str) {
        self.mutate(|wrapper| {
            wrapper.destinations.retain(|destination| destination.id != id);
            if wrapper.default_id.as_deref() == Some(id) {
                wrapper.default_id = wrapper.destinations.first().map(|d| d.id.clone());
            }
        });
        let _ = crate::credentials::delete(id);
        // The Worker keeps running in the account, as with Forget Edge.
        let _ = crate::credentials::delete_edge_key(id);
    }

    /// Changes one destination in place, e.g. the panel's "Delete after"
    /// or "Link" choice for it.
    pub fn modify(&self, id: &str, change: impl FnOnce(&mut DestinationConfig)) -> Option<DestinationConfig> {
        let mut changed = None;
        self.mutate(|wrapper| {
            if let Some(destination) = wrapper.destinations.iter_mut().find(|d| d.id == id) {
                change(destination);
                destination.sanitize();
                changed = Some(destination.clone());
            }
        });
        changed
    }

    pub fn set_default(&self, id: &str) {
        self.mutate(|wrapper| wrapper.default_id = Some(id.to_string()));
    }

    fn mutate(&self, change: impl FnOnce(&mut Wrapper)) {
        let mut inner = self.inner.lock().unwrap();
        change(&mut inner);
        prune_links(&mut inner.destinations);
        sync_default_flags(&mut inner);
        crate::util::write_json_atomically(&self.path, &inner.stored());
    }
}

/// `default_id` is what uploads use, so it wins; the per-destination flags
/// (which Settings shows) only decide when it points nowhere.
fn sync_default_flags(wrapper: &mut Wrapper) {
    let points_somewhere = wrapper
        .destinations
        .iter()
        .any(|destination| Some(&destination.id) == wrapper.default_id.as_ref());
    if !points_somewhere {
        wrapper.default_id = wrapper
            .destinations
            .iter()
            .find(|destination| destination.is_default)
            .or_else(|| wrapper.destinations.first())
            .map(|destination| destination.id.clone());
    }
    for destination in &mut wrapper.destinations {
        destination.is_default = Some(&destination.id) == wrapper.default_id.as_ref();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S3_PRESETS: [ProviderPreset; 6] = [
        ProviderPreset::CloudflareR2,
        ProviderPreset::AmazonS3,
        ProviderPreset::MinIO,
        ProviderPreset::BackblazeB2,
        ProviderPreset::DigitalOceanSpaces,
        ProviderPreset::CustomS3,
    ];

    #[test]
    fn trash_is_on_unless_false() {
        let base = serde_json::json!({
            "id": "A", "name": "N", "preset": "minIO", "endpoint": "https://e.example.com", "region": "", "bucket": "b",
            "publicBaseURL": "https://p.example.com", "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": false,
        });
        let read = |trash: Option<serde_json::Value>| {
            let mut value = base.clone();
            if let Some(trash) = trash {
                value["trash"] = trash;
            }
            let mut destination: DestinationConfig = serde_json::from_value(value).unwrap();
            destination.sanitize();
            destination
        };
        assert!(read(None).uses_trash());
        assert!(read(Some(true.into())).uses_trash());
        assert!(read(Some("off".into())).uses_trash());
        let off = read(Some(false.into()));
        assert!(!off.uses_trash());
        assert_eq!(serde_json::to_value(&off).unwrap()["trash"], false);
        // On is written as nothing.
        assert!(serde_json::to_value(read(Some(true.into()))).unwrap().get("trash").is_none());
    }

    #[test]
    fn presets_tell_the_kind() {
        for preset in S3_PRESETS {
            assert_eq!(preset.kind(), StorageKind::S3, "{preset:?}");
        }
        assert_eq!(ProviderPreset::Webdav.kind(), StorageKind::Webdav);
        assert_eq!(ProviderPreset::Webdav.raw_value(), "webdav");
        assert_eq!(ProviderPreset::Webdav.display_name(), "WebDAV");
        assert_eq!(serde_json::to_value(ProviderPreset::Webdav).unwrap(), "webdav");
        assert_eq!(serde_json::from_str::<ProviderPreset>(r#""webdav""#).unwrap(), ProviderPreset::Webdav);
        assert_eq!(ProviderPreset::Sftp.kind(), StorageKind::Sftp);
        assert_eq!(ProviderPreset::Sftp.display_name(), "SFTP");
        assert_eq!(serde_json::from_str::<ProviderPreset>(r#""sftp""#).unwrap(), ProviderPreset::Sftp);
        // Every preset is offered once, and its raw value is its JSON name.
        assert_eq!(ProviderPreset::CustomHttp.kind(), StorageKind::Http);
        assert_eq!(serde_json::from_str::<ProviderPreset>(r#""customHTTP""#).unwrap(), ProviderPreset::CustomHttp);
        assert_eq!(serde_json::to_value(StorageKind::Http).unwrap(), "http");
        assert_eq!(PRESETS.len(), S3_PRESETS.len() + 11);
        let more = [
            (ProviderPreset::Ftp, "ftp", StorageKind::Ftp),
            (ProviderPreset::Ftps, "ftps", StorageKind::Ftp),
            (ProviderPreset::Scp, "scp", StorageKind::Scp),
            (ProviderPreset::Nextcloud, "nextcloud", StorageKind::Webdav),
            (ProviderPreset::Github, "github", StorageKind::Github),
            (ProviderPreset::Immich, "immich", StorageKind::Immich),
            (ProviderPreset::Pcloud, "pcloud", StorageKind::Pcloud),
            (ProviderPreset::LocalFolder, "localFolder", StorageKind::Local),
        ];
        for (preset, raw, kind) in more {
            assert_eq!((preset.raw_value(), preset.kind()), (raw, kind));
            assert_eq!(serde_json::from_value::<ProviderPreset>(raw.into()).unwrap(), preset);
        }
        assert_eq!(serde_json::to_value(StorageKind::Local).unwrap(), "local");
        for preset in PRESETS {
            assert_eq!(serde_json::to_value(preset).unwrap(), preset.raw_value());
        }
    }

    #[test]
    fn capabilities_follow_kind_and_preset() {
        for preset in S3_PRESETS {
            let capabilities = preset.capabilities();
            // What every S3 destination can do, the same as before there
            // were capabilities.
            assert!(capabilities.upload && capabilities.delete && capabilities.exists && capabilities.public_url);
            assert!(capabilities.list && capabilities.copy);
            assert!(capabilities.multipart && capabilities.temporary_links && capabilities.expiry_rules && capabilities.file_requests);
            assert!(capabilities.bucket_thumbnails && capabilities.share_pages);
            assert_eq!(capabilities.conditional_writes, preset.supports_conditional_writes(), "{preset:?}");
            assert_eq!(capabilities.conditional_writes, matches!(preset, ProviderPreset::CloudflareR2 | ProviderPreset::AmazonS3));
            assert_eq!(capabilities.cloudflare_setup, preset == ProviderPreset::CloudflareR2, "{preset:?}");
        }
        // docs/storage-backends.md, Capabilities: WebDAV does everything
        // but what only S3 has.
        let webdav = ProviderPreset::Webdav.capabilities();
        assert!(webdav.upload && webdav.delete && webdav.exists && webdav.public_url && webdav.list && webdav.copy);
        assert!(webdav.bucket_thumbnails && webdav.share_pages);
        assert!(!webdav.conditional_writes && !webdav.multipart && !webdav.temporary_links);
        assert!(!webdav.expiry_rules && !webdav.file_requests && !webdav.cloudflare_setup);
        // SFTP: the same as WebDAV.
        assert_eq!(ProviderPreset::Sftp.capabilities(), webdav);
        assert!(webdav.keys && S3_PRESETS.iter().all(|preset| preset.capabilities().keys));
        // A custom uploader only uploads (docs/custom-uploaders.md).
        let http = ProviderPreset::CustomHttp.capabilities();
        assert!(http.upload && !http.keys);
        assert!(!http.delete && !http.exists && !http.public_url && !http.list && !http.copy && !http.bucket_thumbnails && !http.share_pages);
        assert!(!http.multipart && !http.temporary_links && !http.expiry_rules && !http.file_requests && !http.cloudflare_setup);
    }

    fn destination(preset: &str, extra: serde_json::Value) -> DestinationConfig {
        let mut value = serde_json::json!({
            "id": "M", "name": "N", "preset": preset, "endpoint": "e.example.com", "region": "auto", "bucket": " folder ",
            "publicBaseURL": "https://files.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": true,
        });
        for (key, field) in extra.as_object().unwrap() {
            value[key] = field.clone();
        }
        let mut destination: DestinationConfig = serde_json::from_value(value).unwrap();
        destination.sanitize();
        destination
    }

    #[test]
    fn newer_kinds_say_what_they_can_do() {
        // FTP: as WebDAV.
        let ftp = destination("ftps", serde_json::json!({"ftpsMode": "implicit", "tlsCertFingerprint": " SHA256:x "}));
        assert_eq!((ftp.bucket.as_str(), ftp.region.as_str(), ftp.force_path_style), ("folder", "", false));
        assert_eq!((ftp.ftps_mode, ftp.tls_cert_fingerprint.as_deref()), (Some(FtpsMode::Implicit), Some("SHA256:x")));
        let capabilities = ftp.capabilities();
        assert!(capabilities.key_links && capabilities.list && capabilities.copy && capabilities.share_pages && !capabilities.conditional_writes);
        // Plain FTP keeps no FTPS settings; explicit is written as nothing.
        assert_eq!(destination("ftp", serde_json::json!({"ftpsMode": "implicit"})).ftps_mode, None);
        assert_eq!(destination("ftps", serde_json::json!({"ftpsMode": "explicit"})).ftps_mode, None);
        // SCP asks and deletes only with shell commands; never lists.
        let scp = destination("scp", serde_json::json!({}));
        assert!(!scp.capabilities().exists && !scp.capabilities().delete && !scp.capabilities().list && !scp.uses_trash());
        let commands = destination("scp", serde_json::json!({"scpCommands": true}));
        assert!(commands.capabilities().exists && commands.capabilities().delete && !commands.capabilities().copy);
        assert!(commands.can_delete(false, None) && !scp.can_delete(false, None));
        // Nextcloud: share links aren't made from the key.
        let nextcloud = destination("nextcloud", serde_json::json!({"nextcloud": {"server": "https://cloud.example.com/", "userId": "me", "folder": "/Aktar/", "links": "page"}}));
        assert_eq!(nextcloud.endpoint, "https://cloud.example.com/remote.php/dav/files/me/Aktar");
        assert_eq!(nextcloud.public_base_url, "");
        assert!(!nextcloud.capabilities().key_links && !nextcloud.capabilities().share_pages && nextcloud.capabilities().list);
        let base = destination("nextcloud", serde_json::json!({"nextcloud": {"server": "https://c.example.com", "userId": "me", "folder": "A", "links": "publicBaseURL"}}));
        assert!(base.capabilities().key_links && base.capabilities().share_pages);
        // A links value from a newer version is the default.
        let odd = destination("nextcloud", serde_json::json!({"nextcloud": {"server": "https://c.example.com", "links": "someday"}}));
        assert_eq!(odd.nextcloud_links(), NextcloudLinks::Page);
        // GitHub: conditional writes; pages only behind a custom link.
        let github = destination("github", serde_json::json!({"githubBranch": " main ", "publicBaseURL": "https://cdn.jsdelivr.net/gh/me/r@main"}));
        assert_eq!((github.bucket.as_str(), github.github_branch.as_deref()), ("folder", Some("main")));
        assert!(github.capabilities().conditional_writes && !github.capabilities().share_pages);
        // Immich: no keys, deleted by its record.
        let immich = destination("immich", serde_json::json!({"immichLinks": "page"}));
        assert_eq!((immich.immich_links, immich.bucket.as_str()), (None, ""));
        assert!(!immich.capabilities().keys && !immich.uses_trash());
        let remote = crate::history::RemoteIds { id: Some("a".into()), ..Default::default() };
        assert!(immich.can_delete(false, Some(&remote)) && !immich.can_delete(false, None));
        // pCloud: links are requests; no Public Base URL.
        let pcloud = destination("pcloud", serde_json::json!({}));
        assert_eq!(pcloud.public_base_url, "");
        assert!(pcloud.capabilities().keys && !pcloud.capabilities().key_links && pcloud.uses_trash());
        // A folder: links from the key only with a Public Base URL.
        let local = destination("localFolder", serde_json::json!({"endpoint": " /srv/files "}));
        assert_eq!(local.endpoint, "/srv/files");
        assert!(local.capabilities().key_links && local.capabilities().conditional_writes);
        assert!(!destination("localFolder", serde_json::json!({"publicBaseURL": ""})).capabilities().share_pages);
        // Imgur is a custom uploader with a provider id; others drop it.
        assert_eq!(destination("customHTTP", serde_json::json!({"uploadProvider": "imgur"})).upload_provider.as_deref(), Some("imgur"));
        assert_eq!(destination("webdav", serde_json::json!({"uploadProvider": "imgur"})).upload_provider, None);
    }

    #[test]
    fn newer_kinds_round_trip_and_unknown_presets_are_kept() {
        let github = destination("github", serde_json::json!({"githubBranch": "main"}));
        let written = serde_json::to_value(&github).unwrap();
        assert_eq!((written["preset"].as_str(), written["githubBranch"].as_str()), (Some("github"), Some("main")));
        assert!(written.get("nextcloud").is_none() && written.get("scpCommands").is_none());
        assert_eq!(serde_json::from_value::<DestinationConfig>(written).unwrap(), github);
        let nextcloud = destination("nextcloud", serde_json::json!({"nextcloud": {"server": "https://c.example.com", "userId": "u", "folder": "A", "links": "download"}}));
        let written = serde_json::to_value(&nextcloud).unwrap();
        assert_eq!(written["nextcloud"]["links"], "download");
        assert_eq!(written["nextcloud"]["userId"], "u");
        assert_eq!(serde_json::from_value::<DestinationConfig>(written).unwrap(), nextcloud);
        // A preset from a version after this one: kept as it is.
        let stored = Stored {
            destinations: vec![serde_json::json!({"id": "Z", "name": "Box", "preset": "dropbox", "endpoint": "", "region": "", "bucket": "", "publicBaseURL": "", "objectPathTemplate": "", "forcePathStyle": false})],
            default_id: None,
        };
        let wrapper = Wrapper::from_stored(stored);
        assert!(wrapper.destinations.is_empty());
        assert_eq!(wrapper.stored().destinations[0]["preset"], "dropbox");
    }

    #[test]
    fn custom_uploaders_keep_only_what_they_can_use() {
        let json = r#"{"id":"H","name":"Up","preset":"customHTTP","endpoint":" https://up.example.com/api ","region":"auto","bucket":"b","publicBaseURL":"https://x.example.com","objectPathTemplate":"{filename}.{ext}","forcePathStyle":true,"sharePage":true,"encryption":"link","thumbnails":"bucket","httpUploader":{"method":"post","url":"{json:url}","deletionURL":" ","headers":[{"name":" ","value":"x"},{"name":"A","value":"b"}]},"futureField":1}"#;
        let mut config: DestinationConfig = serde_json::from_str(json).unwrap();
        config.sanitize();
        assert_eq!((config.bucket.as_str(), config.region.as_str(), config.public_base_url.as_str(), config.force_path_style), ("", "", "", false));
        assert_eq!(config.endpoint, "https://up.example.com/api");
        assert_eq!((config.share_page, config.encryption), (None, None));
        assert_eq!(config.thumbnails, Some(crate::thumbnails::ThumbnailMode::Local));
        assert!(!config.uses_trash());
        let uploader = config.http_uploader.as_ref().unwrap();
        assert_eq!(uploader.method, "POST");
        assert_eq!(uploader.deletion_url, None);
        assert_eq!(uploader.headers.len(), 1);
        // Written back with the Mac's names.
        let written = serde_json::to_value(&config).unwrap();
        assert_eq!(written["preset"], "customHTTP");
        assert_eq!(written["httpUploader"]["url"], "{json:url}");
        // Another kind keeps no definition.
        let mut s3: DestinationConfig = serde_json::from_str(&json.replace("customHTTP", "customS3")).unwrap();
        s3.sanitize();
        assert!(s3.http_uploader.is_none());
        // A definition this version can't read leaves the destination readable.
        let odd: DestinationConfig = serde_json::from_str(&json.replace(r#""httpUploader":{"#, r#""httpUploader":5,"x":{"#)).unwrap();
        assert!(odd.http_uploader.is_none());
    }

    #[test]
    fn sftp_keeps_its_folder_and_host_key() {
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
        let json = format!(
            r#"{{"id":"S","name":"Box","preset":"sftp","endpoint":"files.example.com:2222","region":"auto","bucket":" /var/www/files ","publicBaseURL":"https://files.example.com","objectPathTemplate":"{{uuid}}.{{ext}}","forcePathStyle":true,"sshHostKey":" {key} root@box "}}"#
        );
        let mut destination: DestinationConfig = serde_json::from_str(&json).unwrap();
        destination.sanitize();
        assert_eq!((destination.bucket.as_str(), destination.region.as_str(), destination.force_path_style), ("/var/www/files", "", false));
        // Stored the one way, without the comment.
        assert_eq!(destination.ssh_host_key.as_deref(), Some(key));
        let saved = serde_json::to_value(&destination).unwrap();
        assert_eq!(saved["sshHostKey"], key);
        let view = serde_json::to_value(DestinationView::from(destination.clone())).unwrap();
        assert_eq!(view["kind"], "sftp");
        assert!(view["sshHostKeyFingerprint"].as_str().unwrap().starts_with("SHA256:"));
        // One this version can't read is kept as it is.
        destination.ssh_host_key = Some("ssh-future AAAA".into());
        destination.sanitize();
        assert_eq!(destination.ssh_host_key.as_deref(), Some("ssh-future AAAA"));
        // Other kinds have no host key.
        destination.preset = ProviderPreset::Webdav;
        destination.sanitize();
        assert_eq!((destination.ssh_host_key.as_deref(), destination.bucket.as_str()), (None, ""));
    }

    #[test]
    fn the_form_gets_each_presets_capabilities() {
        let infos = serde_json::to_value(preset_infos()).unwrap();
        let infos = infos.as_array().unwrap();
        let hidden = usize::from(!crate::storage::pcloud::is_configured());
        assert_eq!(infos.len(), PRESETS.len() - hidden);
        let webdav = infos.iter().find(|info| info["preset"] == "webdav").unwrap();
        assert_eq!(webdav["kind"], "webdav");
        assert_eq!(webdav["capabilities"]["temporaryLinks"], false);
        assert_eq!(webdav["capabilities"]["expiryRules"], false);
        assert_eq!(webdav["capabilities"]["fileRequests"], false);
        assert_eq!(webdav["capabilities"]["sharePages"], true);
        let r2 = infos.iter().find(|info| info["preset"] == "cloudflareR2").unwrap();
        assert_eq!((r2["kind"].as_str(), r2["capabilities"]["cloudflareSetup"].as_bool()), (Some("s3"), Some(true)));
    }

    #[test]
    fn webdav_settings_s3_only_controls_are_ignored() {
        let json = r#"{"id":"W","name":"Cloud","preset":"webdav","endpoint":"https://cloud.example.com/remote.php/dav/files/me/aktar","region":"auto","bucket":"left over","publicBaseURL":"https://files.example.com","objectPathTemplate":"{uuid}.{ext}","forcePathStyle":true,"temporaryLink":3600,"expiryDays":7}"#;
        let mut destination: DestinationConfig = serde_json::from_str(json).unwrap();
        assert_eq!(destination.kind(), StorageKind::Webdav);
        // Kept as saved, but never used.
        assert_eq!(destination.temporary_link, Some(3600));
        assert_eq!(destination.temporary_link_seconds(), None);
        destination.sanitize();
        // The S3 fields are empty for WebDAV, as the file format says.
        assert_eq!((destination.bucket.as_str(), destination.region.as_str(), destination.force_path_style), ("", "", false));
        let view = serde_json::to_value(DestinationView::from(destination)).unwrap();
        assert_eq!(view["kind"], "webdav");
        assert_eq!(view["preset"], "webdav");
    }

    #[test]
    fn temporary_links_need_the_capability() {
        let mut destination: DestinationConfig = serde_json::from_str(&format!(r#"{{"id":"A",{BASE}}}"#)).unwrap();
        assert_eq!(destination.temporary_link_seconds(), None);
        destination.temporary_link = Some(3600);
        assert_eq!(destination.temporary_link_seconds(), Some(3600));
    }

    #[test]
    fn windows_get_kind_and_capabilities_but_the_file_does_not() {
        let destination: DestinationConfig = serde_json::from_str(&format!(r#"{{"id":"A",{BASE}}}"#)).unwrap();
        let view = serde_json::to_value(DestinationView::from(destination.clone())).unwrap();
        assert_eq!(view["id"], "A");
        assert_eq!(view["preset"], "minIO");
        assert_eq!(view["kind"], "s3");
        assert_eq!(view["capabilities"]["publicURL"], true);
        assert_eq!(view["capabilities"]["temporaryLinks"], true);
        assert_eq!(view["capabilities"]["conditionalWrites"], false);
        assert_eq!(view["capabilities"]["cloudflareSetup"], false);
        // Sent back by a window, the extra fields are dropped.
        let back: DestinationConfig = serde_json::from_value(view).unwrap();
        assert_eq!(back, destination);
        let saved = serde_json::to_value(&destination).unwrap();
        assert!(saved.get("kind").is_none() && saved.get("capabilities").is_none());
    }

    #[test]
    fn reads_share_pages_and_encryption() {
        let base = r#""id":"A","name":"N","preset":"minIO","endpoint":"e","region":"r","bucket":"b","publicBaseURL":"p","objectPathTemplate":"{uuid}.{ext}","forcePathStyle":true"#;
        let old: DestinationConfig = serde_json::from_str(&format!("{{{base}}}")).unwrap();
        assert!(!old.share_page());
        assert_eq!(old.encryption, None);
        let new: DestinationConfig = serde_json::from_str(&format!(r#"{{{base},"sharePage":true,"encryption":"link","requestCorsOrigin":"https://cdn.example.com"}}"#)).unwrap();
        assert!(new.share_page());
        assert_eq!(new.encryption, Some(EncryptionMode::Link));
        assert_eq!(new.request_cors_origin.as_deref(), Some("https://cdn.example.com"));
        let json = serde_json::to_string(&new).unwrap();
        assert!(json.contains(r#""sharePage":true"#) && json.contains(r#""encryption":"link""#), "{json}");
        // Unknown modes are off rather than a destinations.json that can't be read.
        let unknown: DestinationConfig = serde_json::from_str(&format!(r#"{{{base},"encryption":"quantum","sharePage":false}}"#)).unwrap();
        assert_eq!(unknown.encryption, None);
        let mut unknown = unknown;
        unknown.sanitize();
        assert_eq!(unknown.share_page, None);
    }

    #[test]
    fn reads_the_page_look_leniently() {
        use crate::share_page::theme::PageTheme;
        let s3 = destination("amazonS3", serde_json::json!({ "pageTheme": { "preset": "mono", "accent": "#ABCDEF", "logo": "nope", "hideBrand": true } }));
        assert_eq!(s3.page_theme, Some(PageTheme { preset: Some("mono".into()), accent: Some("#abcdef".into()), hide_brand: Some(true), ..PageTheme::default() }));
        assert!(serde_json::to_string(&s3).unwrap().contains(r##""pageTheme":{"preset":"mono","accent":"#abcdef","hideBrand":true}"##));
        // Not an object: no look, and the destination still reads.
        assert_eq!(destination("amazonS3", serde_json::json!({ "pageTheme": "dark" })).page_theme, None);
        // Empty: none. A kind without pages: none.
        assert_eq!(destination("amazonS3", serde_json::json!({ "pageTheme": { "name": "  " } })).page_theme, None);
        assert_eq!(destination("customHTTP", serde_json::json!({ "pageTheme": { "preset": "dark" }, "httpUploader": { "method": "post" } })).page_theme, None);
        // Absent is off, and isn't written.
        let plain = destination("amazonS3", serde_json::json!({}));
        assert!(!serde_json::to_string(&plain).unwrap().contains("pageTheme"));
    }

    const BASE: &str = r#""name":"N","preset":"minIO","endpoint":"e","region":"r","bucket":"b","publicBaseURL":"p","objectPathTemplate":"{uuid}.{ext}","forcePathStyle":true"#;

    #[test]
    fn mirrors_and_fallback_follow_their_rules() {
        // docs/mirror-destinations.md, Settings: not itself, the fallback not
        // also a mirror, at most 3, no repeats.
        let linked = destination("minIO", serde_json::json!({"mirrors": ["M", "A", "a", "B", "C", "D", " "], "fallback": "B"}));
        assert_eq!(linked.mirrors, Some(vec!["A".into(), "C".into(), "D".into()]));
        assert_eq!(linked.fallback.as_deref(), Some("B"));
        let own = destination("minIO", serde_json::json!({"fallback": "m"}));
        assert_eq!(own.fallback, None);
        // Older files have neither; nothing is written for none.
        let plain = destination("minIO", serde_json::json!({}));
        assert_eq!((plain.mirrors.clone(), plain.fallback.clone()), (None, None));
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("mirrors").is_none() && json.get("fallback").is_none());
        // A value an older or newer app wrote wrong is none, not a broken file.
        let odd = destination("minIO", serde_json::json!({"mirrors": "A", "fallback": 7}));
        assert_eq!((odd.mirrors, odd.fallback), (None, None));
    }

    #[test]
    fn drops_links_to_destinations_that_are_gone() {
        let directory = std::env::temp_dir().join(format!("aktar-destinations-links-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        let file = format!(
            r#"{{"destinations":[{{"id":"A",{BASE},"mirrors":["B","GONE"],"fallback":"GONE"}},{{"id":"B",{BASE},"fallback":"A"}},{{"id":"E",{BASE},"encryption":"link","mirrors":["A","B"],"fallback":"B"}}],"defaultID":"A"}}"#
        );
        std::fs::write(directory.join("destinations.json"), file).unwrap();
        let store = DestinationStore::load(&directory);
        let a = store.find(Some("A")).unwrap();
        assert_eq!(a.mirrors, Some(vec!["B".into()]));
        assert_eq!(a.fallback, None);
        // Encrypted files only go to destinations that encrypt too.
        let e = store.find(Some("E")).unwrap();
        assert_eq!((e.mirrors.clone(), e.fallback.clone()), (None, None));
        // Removing a destination drops it from the others.
        store.remove("B");
        assert_eq!(store.find(Some("A")).unwrap().mirrors, None);
        // At upload time: only ones that exist, never a chain.
        let mut all = store.all();
        let mut c = all[0].clone();
        c.id = "C".into();
        c.mirrors = Some(vec!["A".into()]);
        c.fallback = Some("A".into());
        all.push(c.clone());
        let mut a = all[0].clone();
        a.mirrors = Some(vec!["C".into(), "Z".into()]);
        a.fallback = Some("C".into());
        assert_eq!(a.mirror_destinations(&all, None).iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["C"]);
        assert!(a.mirror_destinations(&all, Some("C")).is_empty(), "the fallback that took it gets no copy");
        assert_eq!(a.fallback_destination(&all).unwrap().id, "C");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn keeps_destinations_it_cannot_read() {
        let directory = std::env::temp_dir().join(format!("aktar-destinations-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("destinations.json");
        // A kind of storage a newer version added, and a mode this one doesn't know.
        let newer = r#"{"id":"B","name":"Server","kind":"sftp","host":"example.com"}"#;
        let file = format!(r#"{{"destinations":[{{"id":"A",{BASE},"folderUpload":"someNewMode","outputMode":"someNewOutput"}},{newer}],"defaultID":"A"}}"#);
        std::fs::write(&path, file).unwrap();

        let store = DestinationStore::load(&directory);
        let all = store.all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "A");
        assert_eq!(all[0].folder_upload, None);
        assert_eq!(all[0].output_mode, None);

        // Saving keeps the one it couldn't read, as it was.
        store.modify("A", |destination| destination.name = "Renamed".into());
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let saved = saved["destinations"].as_array().unwrap().clone();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0]["name"], "Renamed");
        assert_eq!(saved[1], serde_json::from_str::<serde_json::Value>(newer).unwrap());

        // A file that isn't JSON is copied aside before anything replaces it.
        std::fs::write(&path, b"{not json").unwrap();
        assert!(DestinationStore::load(&directory).all().is_empty());
        assert_eq!(std::fs::read(directory.join("destinations.unreadable.json")).unwrap(), b"{not json");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn edge_round_trips_and_older_files_still_read() {
        let edge = serde_json::json!({
            "url": "https://files.example.com/", "mode": "route", "accountId": "acc", "worker": "aktar-edge-b",
            "databaseId": "db-1", "zoneId": "z1", "routeId": "r1", "version": "1.0.0",
            "notify": { "firstView": false }, "comments": true, "linkDays": 30, "newerField": [1, 2]
        });
        let r2 = destination("cloudflareR2", serde_json::json!({ "edge": edge }));
        let saved = r2.edge.clone().unwrap();
        assert_eq!(saved.url, "https://files.example.com");
        assert_eq!(saved.mode, crate::edge::EdgeMode::Route);
        assert!(!saved.notify().first_view() && saved.notify().limit());
        // Written back with every field, the unknown one included, and read
        // the same again.
        let written = serde_json::to_value(&r2).unwrap();
        assert_eq!(written["edge"]["newerField"], serde_json::json!([1, 2]));
        assert_eq!(written["edge"]["databaseId"], "db-1");
        let again: DestinationConfig = serde_json::from_value(written).unwrap();
        assert_eq!(again.edge, r2.edge);
        // Without it (an older file), none, and nothing is written.
        let plain = destination("cloudflareR2", serde_json::json!({}));
        assert_eq!(plain.edge, None);
        assert!(!serde_json::to_string(&plain).unwrap().contains("\"edge\""));
        // One that can't be read leaves the destination readable, without Edge.
        assert_eq!(destination("cloudflareR2", serde_json::json!({ "edge": "on" })).edge, None);
        assert_eq!(destination("cloudflareR2", serde_json::json!({ "edge": { "url": "https://x.example.com" } })).edge, None);
        // Only S3-compatible destinations have it.
        assert_eq!(destination("webdav", serde_json::json!({ "edge": edge })).edge, None);
        assert!(destination("backblazeB2", serde_json::json!({ "edge": edge })).edge.is_some());
    }

    #[test]
    fn reads_image_processing() {
        let old = r#"{"id":"A","name":"N","preset":"minIO","endpoint":"e","region":"r","bucket":"b","publicBaseURL":"p","objectPathTemplate":"{uuid}.{ext}","forcePathStyle":true}"#;
        let decoded: DestinationConfig = serde_json::from_str(old).unwrap();
        assert_eq!(decoded.image_processing, None);
        assert_eq!(decoded.image_processing(), None);

        let mut config = decoded.clone();
        config.image_processing = Some(ImageProcessing { format: ImageFormat::Webp, quality: Some(80), max_long_edge: Some(1920), watermark: None });
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains(r#""imageProcessing":{"format":"webp","quality":80,"maxLongEdge":1920}"#), "{json}");
        let round_trip: DestinationConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(round_trip, config);

        // Values no version offers are dropped, and nothing left is off.
        config.image_processing = Some(ImageProcessing { format: ImageFormat::Original, quality: Some(42), max_long_edge: Some(999), watermark: None });
        config.sanitize();
        assert_eq!(config.image_processing, None);
        let partial: ImageProcessing = serde_json::from_str(r#"{"format":"avif"}"#).unwrap();
        assert_eq!(partial, ImageProcessing { format: ImageFormat::Avif, quality: None, max_long_edge: None, watermark: None });
    }
}
