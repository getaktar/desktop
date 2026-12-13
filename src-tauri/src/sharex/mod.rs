//! "Import from ShareX" (the Mac repo's docs/sharex-import.md): ShareX's own
//! settings become Aktar destinations, its URL-shortener custom uploaders
//! short link settings (through the `.sxcu` import), and its upload history
//! Aktar's history. Ported from ShareX's `develop` branch:
//! `PersonalPathManager.cs`, `SystemOptions.cs`, `SettingManager.cs`,
//! `AppPaths.cs`, `AmazonS3.cs`, `BackblazeB2.cs`, `UploadersConfig.cs`,
//! `DPAPIEncryptedStringValueProvider.cs` and `HistoryManagerSQLite.cs`.
//!
//! Secrets are never logged, and go straight to Credential Manager.

pub mod commands;
mod platform;

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::destinations::{DestinationConfig, ProviderPreset};
use crate::output::DEFAULT_OBJECT_PATH_TEMPLATE;
use crate::short_links::sharex::ShareXImport;
use crate::t;

/// The largest settings file (or backup) read.
pub const MAX_CONFIG_BYTES: u64 = 5 * 1024 * 1024;
/// ApplicationConfig.json is only read for two settings.
const MAX_APPLICATION_CONFIG_BYTES: u64 = 20 * 1024 * 1024;
const DPAPI_TAG: &str = "$DPAPIEncrypted$";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ShareX_is1";
const SYSTEM_OPTIONS_KEY: &str = r"SOFTWARE\ShareX";
const CONFIG_FILE: &str = "UploadersConfig.json";
/// ShareX's default `ObjectPrefix` and `B2UploadPath`.
const DEFAULT_PREFIX: &str = "ShareX/%y/%mo";

// MARK: - Finding ShareX's folder

/// Where ShareX keeps things on this PC, as found in Windows (or made up
/// by a test).
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Folders ShareX.exe may be in, most likely first.
    pub exe_folders: Vec<PathBuf>,
    /// `SystemOptions.PersonalPath`: HKLM's, else HKCU's.
    pub registry_personal_path: Option<String>,
    pub documents: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
}

impl Places {
    pub fn of_this_pc() -> Self {
        let mut exe_folders: Vec<PathBuf> = Vec::new();
        for local_machine in [false, true] {
            if let Some(location) = platform::registry_value(local_machine, UNINSTALL_KEY, "InstallLocation") {
                exe_folders.push(PathBuf::from(location.trim()));
            }
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            exe_folders.push(PathBuf::from(program_files).join("ShareX"));
        }
        exe_folders.dedup();
        let registry_personal_path = platform::registry_value(true, SYSTEM_OPTIONS_KEY, "PersonalPath")
            .or_else(|| platform::registry_value(false, SYSTEM_OPTIONS_KEY, "PersonalPath"));
        let documents = platform::documents_folder().or_else(|| std::env::var_os("USERPROFILE").map(|profile| PathBuf::from(profile).join("Documents")));
        Self { exe_folders, registry_personal_path, documents, local_app_data: std::env::var_os("LOCALAPPDATA").map(PathBuf::from) }
    }

    /// The folder ShareX.exe is in, if it's in one of them.
    fn exe_folder(&self) -> Option<&Path> {
        self.exe_folders.iter().find(|folder| folder.join("ShareX.exe").is_file()).map(PathBuf::as_path)
    }
}

/// ShareX's personal folder, when it exists, in ShareX's own order
/// (`PersonalPathManager.Initialize`): a portable install's `ShareX`
/// folder, the registry's PersonalPath, PersonalPath.cfg (next to the exe,
/// in Documents\ShareX, or the older one in %LOCALAPPDATA%\ShareX), and
/// Documents\ShareX.
pub fn personal_folder(places: &Places) -> Option<PathBuf> {
    let exe = places.exe_folder();
    let resolve = |raw: &str| {
        let expanded = expand_folder_variables(raw.trim(), places);
        match exe {
            Some(exe) if !is_rooted(&expanded) => exe.join(expanded),
            _ => PathBuf::from(expanded),
        }
    };
    if let Some(exe) = exe.filter(|exe| exe.join("Portable").is_file()) {
        return existing_folder(exe.join("ShareX"));
    }
    if let Some(path) = places.registry_personal_path.as_deref().filter(|path| !path.trim().is_empty()) {
        return existing_folder(resolve(path));
    }
    let configs = [
        exe.map(|exe| exe.join("PersonalPath.cfg")),
        places.documents.as_ref().map(|documents| documents.join("ShareX").join("PersonalPath.cfg")),
        places.local_app_data.as_ref().map(|local| local.join("ShareX").join("PersonalPath.cfg")),
    ];
    for config in configs.into_iter().flatten() {
        let Ok(text) = read_text(&config, 64 * 1024) else { continue };
        if !text.trim().is_empty() {
            return existing_folder(resolve(&text));
        }
    }
    places.documents.as_ref().map(|documents| documents.join("ShareX")).and_then(existing_folder)
}

fn existing_folder(path: PathBuf) -> Option<PathBuf> {
    path.is_dir().then_some(path)
}

/// A drive (`C:\`), UNC (`\\server`) or absolute path.
fn is_rooted(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('\\') || path.starts_with('/') || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// `FileHelpers.ExpandFolderVariables`: `%MyDocuments%` and the other
/// special folder names, then environment variables.
fn expand_folder_variables(text: &str, places: &Places) -> String {
    let mut expanded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        expanded.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            expanded.push_str(&rest[start..]);
            rest = "";
            break;
        };
        match folder_variable(&after[..end], places) {
            Some(value) => {
                expanded.push_str(&value);
                rest = &after[end + 1..];
            }
            None => {
                expanded.push('%');
                rest = after;
            }
        }
    }
    expanded.push_str(rest);
    expanded
}

fn folder_variable(name: &str, places: &Places) -> Option<String> {
    let variable = |key: &str| std::env::var(key).ok().filter(|value| !value.is_empty());
    let profile = |folder: &str| variable("USERPROFILE").map(|profile| Path::new(&profile).join(folder).to_string_lossy().into_owned());
    match name.to_ascii_lowercase().as_str() {
        "" => None,
        "mydocuments" | "personal" => places.documents.as_ref().map(|documents| documents.to_string_lossy().into_owned()),
        "desktop" | "desktopdirectory" => profile("Desktop"),
        "mypictures" => profile("Pictures"),
        "myvideos" => profile("Videos"),
        "mymusic" => profile("Music"),
        "userprofile" => variable("USERPROFILE"),
        "applicationdata" => variable("APPDATA"),
        "localapplicationdata" => places.local_app_data.as_ref().map(|local| local.to_string_lossy().into_owned()).or_else(|| variable("LOCALAPPDATA")),
        "programfiles" => variable("ProgramFiles"),
        "programfilesx86" => variable("ProgramFiles(x86)"),
        "commonapplicationdata" => variable("ProgramData"),
        _ => variable(name),
    }
}

/// A small text file, read while ShareX may have it open, without a BOM.
fn read_text(path: &Path, max_bytes: u64) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    if file.metadata().map_err(|error| error.to_string())?.len() > max_bytes {
        return Err(t!("This file is too large to be ShareX’s settings."));
    }
    let mut data = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut data).map_err(|error| error.to_string())?;
    Ok(text_without_bom(&data))
}

fn text_without_bom(data: &[u8]) -> String {
    let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
    String::from_utf8_lossy(data).into_owned()
}

/// What's in a ShareX personal folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub folder: PathBuf,
    /// The uploaders' settings, which may be in another folder.
    pub uploaders_config: PathBuf,
    /// History.db, else History.json; none when neither is there.
    pub history: Option<PathBuf>,
}

/// The settings and history in ShareX's personal folder: UploadersConfig
/// from `CustomUploadersConfigPath` when that folder has it, the
/// machine-specific `UploadersConfig-<machine>.json` when it exists
/// (unless ApplicationConfig turned it off), else `UploadersConfig.json`.
pub fn locate(folder: &Path, machine_name: Option<&str>, places: &Places) -> Option<Located> {
    let application: Value = read_text(&folder.join("ApplicationConfig.json"), MAX_APPLICATION_CONFIG_BYTES)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null);
    let machine_specific = application.get("UseMachineSpecificUploadersConfig").and_then(Value::as_bool);
    let config_in = |directory: &Path| -> Option<PathBuf> {
        let machine = machine_name
            .map(|name| sanitize_file_name(&name.to_lowercase()))
            .filter(|name| !name.is_empty() && machine_specific != Some(false))
            .map(|name| directory.join(format!("UploadersConfig-{name}.json")))
            .filter(|path| path.is_file());
        machine.or_else(|| Some(directory.join(CONFIG_FILE)).filter(|path| path.is_file()))
    };
    let custom = application
        .get("CustomUploadersConfigPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(expand_folder_variables(path, places)));
    let uploaders_config = custom.as_deref().and_then(config_in).or_else(|| config_in(folder))?;
    let history = ["History.db", "History.json"].iter().map(|name| folder.join(name)).find(|path| path.is_file());
    Some(Located { folder: folder.to_path_buf(), uploaders_config, history })
}

/// `FileHelpers.SanitizeFileName`: trimmed, without the characters Windows
/// doesn't allow in a file name.
pub fn sanitize_file_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control() && !matches!(c, '"' | '<' | '>' | '|' | ':' | '*' | '?' | '\\' | '/')).collect()
}

/// The text of a picked `UploadersConfig.json`, or of the one at the root
/// of a `.sxb` backup (a ZIP).
pub fn read_picked(path: &Path) -> Result<String, String> {
    let invalid = || t!("This isn’t ShareX’s UploadersConfig.json or a ShareX backup (.sxb).");
    let is_backup = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("sxb"));
    if !is_backup {
        return read_text(path, MAX_CONFIG_BYTES);
    }
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    if file.metadata().map_err(|error| error.to_string())?.len() > 64 * MAX_CONFIG_BYTES {
        return Err(invalid());
    }
    let mut archive = zip::ZipArchive::new(file).map_err(|_| invalid())?;
    let name = archive.file_names().filter_map(Result::ok).find(|name| name.eq_ignore_ascii_case(CONFIG_FILE)).map(|name| name.into_owned()).ok_or_else(invalid)?;
    let entry = archive.by_name(&name).map_err(|_| invalid())?;
    if entry.size() > MAX_CONFIG_BYTES {
        return Err(t!("This file is too large to be ShareX’s settings."));
    }
    let mut data = Vec::new();
    entry.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut data).map_err(|_| invalid())?;
    Ok(text_without_bom(&data))
}

// MARK: - Destinations

/// A secret key as ShareX keeps it.
#[derive(Clone, PartialEq, Eq)]
pub enum Secret {
    Known(String),
    /// `$DPAPIEncrypted$` that can't be decrypted here (another user's or
    /// PC's file).
    Unreadable,
    Missing,
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Secret::Known(_) => "Known(..)",
            Secret::Unreadable => "Unreadable",
            Secret::Missing => "Missing",
        })
    }
}

/// A `[JsonEncrypt]` field: plain text in older files, else
/// `$DPAPIEncrypted$` + base64 of `CryptProtectData`'s output.
pub fn read_secret(value: Option<&Value>, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Secret {
    use base64::Engine;
    let Some(text) = value.and_then(Value::as_str).filter(|text| !text.is_empty()) else { return Secret::Missing };
    let Some(encoded) = text.strip_prefix(DPAPI_TAG) else { return Secret::Known(text.trim().to_string()) };
    base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()
        .and_then(|sealed| unprotect(&sealed))
        .and_then(|plain| String::from_utf8(plain).ok())
        .map(|plain| plain.trim().to_string())
        .filter(|plain| !plain.is_empty())
        .map_or(Secret::Unreadable, Secret::Known)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UploaderKind {
    AmazonS3,
    BackblazeB2,
    /// An account in `FTPAccountList` with protocol SFTP.
    Sftp,
    /// The ownCloud / Nextcloud uploader, which is WebDAV.
    OwnCloud,
    /// A WebDAV server from PicList (`custom_uploader::import`).
    Webdav,
    /// An account in `FTPAccountList` with protocol FTP or FTPS.
    Ftp,
    /// The ownCloud / Nextcloud uploader with share links.
    Nextcloud,
    /// Imgur (the upload provider list's `imgur`): its secret is the
    /// user's Client ID.
    Imgur,
    /// ShareX's "Shared folder" (`LocalhostAccountList`), PicList's local:
    /// no credentials.
    LocalFolder,
    /// A GitHub repository (PicGo / PicList): its secret is the token.
    Github,
}

/// A destination found in ShareX's settings, before the review.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub review_id: String,
    pub kind: UploaderKind,
    /// A new ID; the endpoint is empty for B2 until `b2_authorize_account`
    /// answered.
    pub config: DestinationConfig,
    pub access_key_id: String,
    pub secret: Secret,
    /// ShareX's base URL for its uploads here (`GetObjectBaseURL`), which
    /// history entries are matched against; none when it can't be known.
    pub sharex_base_url: Option<String>,
    pub notes: Vec<String>,
    /// SFTP: the private key's passphrase.
    pub key_passphrase: Option<String>,
    /// SFTP: ShareX's `Keypath`, the key file on this PC, read before the
    /// review (`commands::scan`) into `secret`.
    pub key_path: Option<String>,
}

impl Candidate {
    /// The review asks for a secret: none was found, or it can't be read.
    /// A local folder has none.
    pub fn needs_secret(&self) -> bool {
        self.kind != UploaderKind::LocalFolder && !matches!(self.secret, Secret::Known(_))
    }
}

/// Something in ShareX's settings that isn't imported, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

/// A URL shortener custom uploader, read like a `.sxcu` file.
#[derive(Debug, Clone)]
pub struct ShortenerCandidate {
    pub review_id: String,
    pub import: ShareXImport,
}

/// Everything found in an UploadersConfig.json.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub destinations: Vec<Candidate>,
    pub shorteners: Vec<ShortenerCandidate>,
    /// Custom uploaders (the Mac repo's docs/custom-uploaders.md).
    pub uploaders: Vec<crate::custom_uploader::import::UploaderCandidate>,
    pub skipped: Vec<Skipped>,
}

/// DPAPI on Windows (ShareX's encrypted secrets); nothing elsewhere.
pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    platform::unprotect(data)
}

/// Reads an UploadersConfig.json. `unprotect` is DPAPI on Windows.
pub fn parse_uploaders_config(text: &str, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Result<Parsed, String> {
    let root: Value = serde_json::from_str(text).map_err(|_| t!("This isn’t ShareX’s UploadersConfig.json or a ShareX backup (.sxb)."))?;
    let root = root.as_object().ok_or_else(|| t!("This isn’t ShareX’s UploadersConfig.json or a ShareX backup (.sxb)."))?;
    let mut parsed = Parsed::default();
    if let Some(candidate) = root.get("AmazonS3Settings").and_then(|settings| s3_candidate(settings, unprotect)) {
        parsed.destinations.push(candidate);
    }
    if let Some(candidate) = b2_candidate(root, unprotect) {
        parsed.destinations.push(candidate);
    }
    ftp_candidates(root, unprotect, &mut parsed);
    if let Some(candidate) = owncloud_candidate(root, unprotect) {
        parsed.destinations.push(candidate);
    }
    if let Some(candidate) = imgur_candidate(root) {
        parsed.destinations.push(candidate);
    }
    localhost_candidates(root, &mut parsed);
    let not_storage = t!("Aktar can’t upload there.");
    let configured = |key: &str| root.get(key).is_some_and(|value| value.is_object() || value.as_array().is_some_and(|list| !list.is_empty()));
    for (key, name) in [
        ("FlickrOAuthInfo", "Flickr"),
        ("GistOAuth2Info", "GitHub Gist"),
        ("DropboxOAuth2Info", "Dropbox"),
        ("OneDriveV2OAuth2Info", "OneDrive"),
        ("GoogleDriveOAuth2Info", "Google Drive"),
        ("BoxOAuth2Info", "Box"),
        ("GoogleCloudStorageOAuth2Info", "Google Cloud Storage"),
    ] {
        if configured(key) {
            parsed.skipped.push(Skipped { name: name.into(), reason: not_storage.clone() });
        }
    }
    if root.get("SeafileAPIURL").and_then(Value::as_str).is_some_and(|value| !value.trim().is_empty()) {
        parsed.skipped.push(Skipped { name: "Seafile".into(), reason: not_storage.clone() });
    }
    for (index, uploader) in root.get("CustomUploadersList").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let name = uploader.get("Name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()).map_or_else(|| t!("Custom uploader {0}", index + 1), str::to_string);
        if !is_shortener(uploader) {
            // A file uploader becomes a custom uploader (docs/custom-uploaders.md).
            match uploader.as_object().ok_or_else(|| t!("This ShareX file can’t be read.")).and_then(crate::custom_uploader::import::sharex) {
                Ok(mut candidate) => {
                    candidate.review_id = format!("uploader-{index}");
                    parsed.uploaders.push(candidate);
                }
                Err(reason) => parsed.skipped.push(Skipped { name, reason }),
            }
            continue;
        }
        let mut uploader = uploader.clone();
        if let Some(object) = uploader.as_object_mut() {
            // A number (flags) in some versions; the .sxcu reader wants names.
            object.insert("DestinationType".into(), Value::String("URLShortener".into()));
        }
        let data = serde_json::to_vec(&uploader).unwrap_or_default();
        match crate::short_links::sharex::parse(&data, true) {
            Ok(import) => parsed.shorteners.push(ShortenerCandidate { review_id: format!("shortener-{index}"), import }),
            Err(error) => parsed.skipped.push(Skipped { name, reason: error.to_string() }),
        }
    }
    Ok(parsed)
}

/// `CustomUploaderDestinationType` includes `URLShortener`: a name in a
/// comma-separated list, or the flag 8.
fn is_shortener(uploader: &Value) -> bool {
    match uploader.get("DestinationType") {
        Some(Value::String(types)) => types.split(',').any(|kind| kind.trim().eq_ignore_ascii_case("URLShortener")),
        Some(Value::Number(flags)) => flags.as_u64().is_some_and(|flags| flags & 8 != 0),
        _ => false,
    }
}

fn text<'a>(object: &'a Value, key: &str) -> &'a str {
    object.get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default()
}

fn flag(object: &Value, key: &str) -> bool {
    object.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// `URLHelpers.FixPrefix`: https:// when there's no scheme.
fn with_scheme(url: &str) -> String {
    let url = url.trim();
    if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    }
}

/// `URLHelpers.CombineURL` of two parts.
fn combine_url(left: &str, right: &str) -> String {
    match (left.trim_end_matches('/'), right.trim_start_matches('/')) {
        ("", right) => right.to_string(),
        (left, "") => left.to_string(),
        (left, right) => format!("{left}/{right}"),
    }
}

/// `AmazonS3.GetRegion` for an empty Region: `s3.<region>.amazonaws.com`
/// or `s3-<region>.amazonaws.com`, else us-east-1.
pub fn region_from_endpoint(endpoint: &str) -> String {
    const DEFAULT: &str = "us-east-1";
    let mut url = endpoint;
    if let Some(index) = url.find("//") {
        url = &url[index + 2..];
    }
    let url = url.strip_suffix('/').unwrap_or(url);
    let Some(aws) = url.find(".amazonaws.com") else { return DEFAULT.into() };
    let service_and_region = &url[..aws];
    let service_and_region = match service_and_region.strip_prefix("s3-") {
        Some(rest) => format!("s3.{rest}"),
        None => service_and_region.to_string(),
    };
    match service_and_region.rfind('.') {
        Some(separator) => service_and_region[separator + 1..].to_string(),
        None => DEFAULT.into(),
    }
}

/// The region in a B2 S3 endpoint (`s3.<region>.backblazeb2.com`).
fn b2_region(host: &str) -> Option<String> {
    let rest = host.strip_prefix("s3.")?.strip_suffix(".backblazeb2.com")?;
    (!rest.is_empty() && !rest.contains('.')).then(|| rest.to_string())
}

pub(crate) fn host_of(endpoint: &str) -> String {
    url::Url::parse(endpoint).ok().and_then(|url| url.host_str().map(str::to_ascii_lowercase)).unwrap_or_default()
}

/// The provider a ShareX endpoint is on.
pub fn preset_for(host: &str) -> ProviderPreset {
    let is = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    if host.ends_with(".r2.cloudflarestorage.com") {
        ProviderPreset::CloudflareR2
    } else if b2_region(host).is_some() {
        ProviderPreset::BackblazeB2
    } else if is("digitaloceanspaces.com") {
        ProviderPreset::DigitalOceanSpaces
    } else if is("amazonaws.com") {
        ProviderPreset::AmazonS3
    } else {
        ProviderPreset::CustomS3
    }
}

pub(crate) fn new_destination(name: String, preset: ProviderPreset) -> DestinationConfig {
    DestinationConfig {
        id: crate::util::new_id(),
        name,
        preset,
        account_id: None,
        endpoint: String::new(),
        region: String::new(),
        bucket: String::new(),
        public_base_url: String::new(),
        object_path_template: DEFAULT_OBJECT_PATH_TEMPLATE.into(),
        force_path_style: false,
        is_default: false,
        output_mode: None,
        expiry_days: None,
        temporary_link: None,
        image_metadata: None,
        folder_upload: None,
        image_processing: None,
        video_processing: None,
        audio_processing: None,
        thumbnails: None,
        thumbnail_prefix: None,
        use_for: None,
        short_cache: None,
        cloudflare_zone_id: None,
        hooks: None,
        short_links: None,
        share_page: None,
        encryption: None,
        copied_link: None,
        before_upload_script: None,
        s3_provider: None,
        request_cors_origin: None,
        ssh_host_key: None,
        trash: None,
        http_uploader: None,
        ftps_mode: None,
        tls_cert_fingerprint: None,
        scp_commands: None,
        nextcloud: None,
        github_branch: None,
        immich_links: None,
        upload_provider: None,
        page_theme: None,
        mirrors: None,
        fallback: None,
        edge: None,
    }
}

/// A custom domain or URL with ShareX syntax in it (`$prompt$`, `{...}`)
/// can't be a fixed base URL.
fn has_sharex_syntax(url: &str) -> bool {
    url.contains('$') || url.contains('{')
}

/// The template notes for a review, and the template.
fn template_with_notes(prefix: &str, notes: &mut Vec<String>) -> String {
    let (template, dropped) = convert_prefix(prefix);
    if !dropped.is_empty() {
        notes.push(t!("ShareX’s path {0} uses {1}, which Aktar doesn’t have, so Aktar’s default path is used.", prefix, dropped.join(" ")));
    }
    template
}

fn secret_notes(secret: &Secret, notes: &mut Vec<String>) {
    if *secret == Secret::Unreadable {
        notes.push(t!("ShareX encrypted this key for another Windows user or PC. Paste the secret key from your provider."));
    }
}

fn password_notes(secret: &Secret, notes: &mut Vec<String>) {
    if *secret == Secret::Unreadable {
        notes.push(t!("ShareX encrypted this password for another Windows user or PC. Enter the password."));
    }
}

/// The Amazon S3 uploader, when `AccessKeyID`, `Endpoint` and `Bucket`
/// are set.
fn s3_candidate(settings: &Value, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Candidate> {
    let access_key_id = text(settings, "AccessKeyID");
    let raw_endpoint = text(settings, "Endpoint");
    let bucket = text(settings, "Bucket");
    if access_key_id.is_empty() || raw_endpoint.is_empty() || bucket.is_empty() {
        return None;
    }
    let endpoint = with_scheme(raw_endpoint).trim_end_matches('/').to_string();
    let host = host_of(&endpoint);
    let preset = preset_for(&host);
    let mut notes = Vec::new();
    let mut config = new_destination(format!("ShareX: {bucket}"), preset);
    config.region = match text(settings, "Region") {
        "" if preset == ProviderPreset::CloudflareR2 => "auto".into(),
        // B2's S3 API signs with its own region.
        "" if preset == ProviderPreset::BackblazeB2 => b2_region(&host).unwrap_or_else(|| "us-east-1".into()),
        "" => region_from_endpoint(raw_endpoint),
        region => region.to_string(),
    };
    if preset == ProviderPreset::CloudflareR2 {
        config.account_id = host.split('.').next().map(str::to_string).filter(|account| !account.is_empty());
    }
    config.endpoint = endpoint;
    config.bucket = bucket.to_string();
    config.force_path_style = flag(settings, "UsePathStyle");
    // `GetObjectBaseURL`.
    let custom_domain = text(settings, "CustomDomain");
    let sharex_base_url = if flag(settings, "UseCustomCNAME") && !custom_domain.is_empty() {
        if has_sharex_syntax(custom_domain) {
            notes.push(t!("The custom domain {0} uses ShareX syntax. Enter the public URL in the destination’s settings.", custom_domain));
            None
        } else {
            Some(with_scheme(custom_domain).trim_end_matches('/').to_string())
        }
    } else {
        Some(with_scheme(&combine_url(raw_endpoint, bucket)))
    };
    config.public_base_url = sharex_base_url.clone().unwrap_or_default();
    let prefix = settings.get("ObjectPrefix").and_then(Value::as_str).unwrap_or(DEFAULT_PREFIX);
    config.object_path_template = template_with_notes(prefix, &mut notes);
    if ["RemoveExtensionImage", "RemoveExtensionVideo", "RemoveExtensionText"].iter().any(|key| flag(settings, key)) {
        notes.push(t!("ShareX removed file extensions here; Aktar keeps them."));
    }
    let secret = read_secret(settings.get("SecretAccessKey"), unprotect);
    secret_notes(&secret, &mut notes);
    Some(Candidate {
        review_id: "s3".into(),
        kind: UploaderKind::AmazonS3,
        config,
        access_key_id: access_key_id.to_string(),
        secret,
        sharex_base_url,
        notes,
        key_passphrase: None,
        key_path: None,
    })
}

/// The Backblaze B2 uploader, when its key ID and bucket name are set. Its
/// S3 endpoint (and the public URL, without a custom one) come from
/// `b2_authorize_account` (`apply_b2_authorization`).
fn b2_candidate(root: &serde_json::Map<String, Value>, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Candidate> {
    let settings = Value::Object(root.clone());
    let key_id = text(&settings, "B2ApplicationKeyId");
    let bucket = text(&settings, "B2BucketName");
    if key_id.is_empty() || bucket.is_empty() {
        return None;
    }
    let mut notes = Vec::new();
    let mut config = new_destination(format!("ShareX: {bucket} (B2)"), ProviderPreset::BackblazeB2);
    config.bucket = bucket.to_string();
    let custom_url = text(&settings, "B2CustomUrl");
    let mut sharex_base_url = None;
    if flag(&settings, "B2UseCustomUrl") && !custom_url.is_empty() {
        if has_sharex_syntax(custom_url) {
            notes.push(t!("The custom domain {0} uses ShareX syntax. Enter the public URL in the destination’s settings.", custom_url));
        } else {
            sharex_base_url = Some(with_scheme(custom_url).trim_end_matches('/').to_string());
            config.public_base_url = sharex_base_url.clone().unwrap_or_default();
        }
    }
    let prefix = settings.get("B2UploadPath").and_then(Value::as_str).unwrap_or(DEFAULT_PREFIX);
    config.object_path_template = template_with_notes(prefix, &mut notes);
    let secret = read_secret(settings.get("B2ApplicationKey"), unprotect);
    secret_notes(&secret, &mut notes);
    Some(Candidate {
        review_id: "b2".into(),
        kind: UploaderKind::BackblazeB2,
        config,
        access_key_id: key_id.to_string(),
        secret,
        sharex_base_url,
        notes,
        key_passphrase: None,
        key_path: None,
    })
}

/// `FTPProtocol`: a name (ShareX writes enums as strings) or its number
/// (FTP 0, FTPS 1, SFTP 2).
fn ftp_protocol(account: &Value) -> &'static str {
    match account.get("Protocol") {
        Some(Value::String(name)) if name.eq_ignore_ascii_case("SFTP") => "SFTP",
        Some(Value::String(name)) if name.eq_ignore_ascii_case("FTPS") => "FTPS",
        Some(Value::Number(number)) if number.as_u64() == Some(2) => "SFTP",
        Some(Value::Number(number)) if number.as_u64() == Some(1) => "FTPS",
        _ => "FTP",
    }
}

/// `BrowserProtocol`: the scheme of the account's links (http 0, https 1,
/// ftp 2, ftps 3, file 4, sftp 5).
fn browser_scheme(account: &Value) -> &'static str {
    const SCHEMES: [&str; 6] = ["http", "https", "ftp", "ftps", "file", "sftp"];
    match account.get("BrowserProtocol") {
        Some(Value::String(name)) => SCHEMES.iter().find(|scheme| scheme.eq_ignore_ascii_case(name.trim())).copied().unwrap_or("http"),
        Some(Value::Number(number)) => number.as_u64().and_then(|index| SCHEMES.get(index as usize)).copied().unwrap_or("http"),
        _ => "http",
    }
}

/// `host`, or `host:port` for a port other than 22 (`[v6]:port` for an
/// IPv6 address).
pub(crate) fn sftp_endpoint(host: &str, port: u16) -> String {
    let bracketed = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
    if port == crate::storage::sftp::DEFAULT_PORT {
        host.to_string()
    } else {
        format!("{bracketed}:{port}")
    }
}

/// The accounts in `FTPAccountList`: SFTP ones become SFTP destinations,
/// FTP and FTPS ones FTP and FTPS destinations (`FTPAccount.cs`).
fn ftp_candidates(root: &serde_json::Map<String, Value>, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>, parsed: &mut Parsed) {
    let Some(accounts) = root.get("FTPAccountList").and_then(Value::as_array) else { return };
    for (index, account) in accounts.iter().enumerate() {
        let name = Some(text(account, "Name")).filter(|name| !name.is_empty()).map_or_else(|| t!("FTP account {0}", index + 1), str::to_string);
        let protocol = ftp_protocol(account);
        let candidate = if protocol == "SFTP" { sftp_candidate(account, &name, index, unprotect) } else { ftp_candidate(account, &name, index, protocol, unprotect) };
        match candidate {
            Some(candidate) => parsed.destinations.push(candidate),
            None => parsed.skipped.push(Skipped { name: format!("{name} ({protocol})"), reason: t!("It has no server or user name.") }),
        }
    }
}

/// Where an account's files go and how they're linked to, as ShareX
/// works it out (`GetSubFolderPath` / `GetUriPath`): with "auto add sub
/// folder path" (ShareX's default) the sub folder is part of each file's
/// key, so links are the HTTP home path plus the key; without it the sub
/// folder is the base folder, and links are the home path plus the name.
/// Returns the base folder (relative to the account's own) and ShareX's
/// base URL, when it can be one.
fn folder_and_links(account: &Value, host: &str, scheme: &str, config: &mut DestinationConfig, notes: &mut Vec<String>) -> (String, Option<String>) {
    let sub_folder = text(account, "SubFolderPath").replace("%host", host);
    let auto_add = account.get("HttpHomePathAutoAddSubFolderPath").and_then(Value::as_bool).unwrap_or(true);
    let folder = if auto_add {
        config.object_path_template = template_with_notes(&sub_folder, notes);
        if sub_folder.starts_with('/') { "/".into() } else { String::new() }
    } else {
        // The folder itself can't change from one upload to the next here.
        let fixed: Vec<&str> = sub_folder.split('/').take_while(|segment| !segment.contains('%')).collect();
        let fixed = fixed.join("/");
        if fixed.len() < sub_folder.len() {
            notes.push(t!("ShareX’s folder {0} changes with each upload. Aktar uploads into {1}.", sub_folder.as_str(), if fixed.is_empty() { "~" } else { fixed.as_str() }));
        }
        config.object_path_template = "{filename}.{ext}".into();
        fixed.trim_end_matches('/').to_string()
    };

    // `GetHttpHomePath`, and the host (without "ftp.") when it's empty.
    let home = text(account, "HttpHomePath").replace("%host", host);
    let sharex_base_url = if !matches!(scheme, "http" | "https") {
        notes.push(t!("ShareX linked to these files with {0}://. Enter the web address they’re served from as the Public Base URL.", scheme));
        None
    } else if home.is_empty() {
        (!host.is_empty()).then(|| format!("{scheme}://{}", host.strip_prefix("ftp.").unwrap_or(host)))
    } else if has_sharex_syntax(&home) || home.contains('%') || home.contains('?') {
        notes.push(t!("The custom domain {0} uses ShareX syntax. Enter the public URL in the destination’s settings.", home.as_str()));
        None
    } else {
        // A scheme typed into the home path wins (ShareX itself can't
        // parse one there).
        let (scheme, rest) = home.split_once("://").unwrap_or((scheme, home.as_str()));
        Some(format!("{}://{}", scheme.to_ascii_lowercase(), rest.trim_end_matches('/')))
    };
    config.public_base_url = sharex_base_url.clone().unwrap_or_default();
    if flag(account, "HttpHomePathNoExtension") {
        notes.push(t!("ShareX removed file extensions here; Aktar keeps them."));
    }
    (folder, sharex_base_url)
}

fn account_port(account: &Value) -> Option<u16> {
    account.get("Port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()).filter(|port| *port > 0)
}

/// One SFTP account; see `folder_and_links`.
fn sftp_candidate(account: &Value, name: &str, index: usize, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Candidate> {
    let host = text(account, "Host");
    let user = text(account, "Username");
    if host.is_empty() || user.is_empty() {
        return None;
    }
    let port = account_port(account).unwrap_or(crate::storage::sftp::DEFAULT_PORT);
    let mut notes = Vec::new();
    let mut config = new_destination(format!("ShareX: {name}"), ProviderPreset::Sftp);
    config.endpoint = sftp_endpoint(host, port);
    let (folder, sharex_base_url) = folder_and_links(account, host, browser_scheme(account), &mut config, &mut notes);
    config.bucket = folder;

    let key_path = Some(text(account, "Keypath")).filter(|path| !path.is_empty()).map(str::to_string);
    let secret = if key_path.is_some() { Secret::Missing } else { read_secret(account.get("Password"), unprotect) };
    password_notes(&secret, &mut notes);
    let key_passphrase = match read_secret(account.get("Passphrase"), unprotect) {
        Secret::Known(passphrase) => Some(passphrase),
        Secret::Unreadable => {
            notes.push(t!("ShareX encrypted the key’s passphrase for another Windows user or PC. Enter it in the destination’s settings after the import."));
            None
        }
        Secret::Missing => None,
    };
    Some(Candidate {
        review_id: format!("sftp-{index}"),
        kind: UploaderKind::Sftp,
        config,
        access_key_id: user.to_string(),
        secret,
        sharex_base_url,
        notes,
        key_passphrase: key_passphrase.filter(|_| key_path.is_some()),
        key_path,
    })
}

/// `FTPSEncryption`: Explicit (0) or Implicit (1), a name or its number.
fn ftps_implicit(account: &Value) -> bool {
    match account.get("FTPSEncryption") {
        Some(Value::String(name)) => name.eq_ignore_ascii_case("Implicit"),
        Some(Value::Number(number)) => number.as_u64() == Some(1),
        _ => false,
    }
}

/// `host`, or `host:port` for a port other than `default` (`[v6]:port`
/// for an IPv6 address).
fn ftp_endpoint(host: &str, port: u16, default: u16) -> String {
    if port == default {
        host.to_string()
    } else if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// One FTP or FTPS account (the Mac repo's docs/more-destinations.md,
/// "Imports"): the same folder and link rules as SFTP. Aktar connects
/// passively only; client certificates aren't supported.
fn ftp_candidate(account: &Value, name: &str, index: usize, protocol: &str, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Candidate> {
    let host = text(account, "Host");
    let user = text(account, "Username");
    if host.is_empty() || user.is_empty() {
        return None;
    }
    let ftps = protocol == "FTPS";
    let implicit = ftps && ftps_implicit(account);
    let default_port = if implicit { 990 } else { 21 };
    let port = account_port(account).unwrap_or(default_port);
    let mut notes = Vec::new();
    let mut config = new_destination(format!("ShareX: {name}"), if ftps { ProviderPreset::Ftps } else { ProviderPreset::Ftp });
    config.endpoint = ftp_endpoint(host, port, default_port);
    if implicit {
        config.ftps_mode = Some(crate::destinations::FtpsMode::Implicit);
    }
    let (folder, sharex_base_url) = folder_and_links(account, host, browser_scheme(account), &mut config, &mut notes);
    config.bucket = folder;
    if ftps && !text(account, "FTPSCertificateLocation").is_empty() {
        notes.push(t!("Client certificates aren’t supported."));
    }
    if flag(account, "IsActive") {
        notes.push(t!("Aktar uses passive mode."));
    }
    let secret = read_secret(account.get("Password"), unprotect);
    password_notes(&secret, &mut notes);
    Some(Candidate {
        review_id: format!("ftp-{index}"),
        kind: UploaderKind::Ftp,
        config,
        access_key_id: user.to_string(),
        secret,
        sharex_base_url,
        notes,
        key_passphrase: None,
        key_path: None,
    })
}

/// ShareX's "Shared folder" accounts (`LocalhostAccount.cs`): a folder on
/// this PC (`LocalhostRoot`) with the same sub folder and link rules as
/// FTP; without an HTTP home path ShareX linked with file://, which
/// Aktar does too without a Public Base URL.
fn localhost_candidates(root: &serde_json::Map<String, Value>, parsed: &mut Parsed) {
    let Some(accounts) = root.get("LocalhostAccountList").and_then(Value::as_array) else { return };
    for (index, account) in accounts.iter().enumerate() {
        let name = Some(text(account, "Name")).filter(|name| !name.is_empty()).map_or_else(|| t!("Shared folder {0}", index + 1), str::to_string);
        let root_folder = text(account, "LocalhostRoot");
        if root_folder.is_empty() {
            parsed.skipped.push(Skipped { name, reason: t!("It has no folder.") });
            continue;
        }
        let mut notes = Vec::new();
        let mut config = new_destination(format!("ShareX: {name}"), ProviderPreset::LocalFolder);
        let has_home = !text(account, "HttpHomePath").is_empty();
        let (folder, mut sharex_base_url) = if has_home {
            folder_and_links(account, "", "https", &mut config, &mut notes)
        } else {
            // Only the folder rules; the links are file:// ones.
            let mut ignored = Vec::new();
            let (folder, _) = folder_and_links(account, "", "https", &mut config, &mut ignored);
            notes.extend(ignored.into_iter().filter(|note| !note.contains("://")));
            config.public_base_url.clear();
            (folder, None)
        };
        // ShareX puts its port into the links' host.
        if let (Some(port), Some(base)) = (account_port(account).filter(|port| *port != 80), sharex_base_url.as_mut()) {
            if let Ok(mut url) = url::Url::parse(base) {
                if url.port().is_none() && url.set_port(Some(port)).is_ok() {
                    *base = url.as_str().trim_end_matches('/').to_string();
                    config.public_base_url = base.clone();
                }
            }
        }
        let separator = if root_folder.contains('\\') { '\\' } else { '/' };
        let folder = folder.trim_matches('/');
        config.endpoint = if folder.is_empty() {
            root_folder.to_string()
        } else {
            format!("{}{separator}{}", root_folder.trim_end_matches(['/', '\\']), folder.replace('/', &separator.to_string()))
        };
        parsed.destinations.push(Candidate {
            review_id: format!("localhost-{index}"),
            kind: UploaderKind::LocalFolder,
            config,
            access_key_id: String::new(),
            secret: Secret::Missing,
            sharex_base_url,
            notes,
            key_passphrase: None,
            key_path: None,
        });
    }
}

/// An Imgur destination: a custom uploader from the upload provider list,
/// with an empty Client ID until one is typed (ShareX's own Client ID is
/// ShareX's, never taken).
pub(crate) fn imgur_destination(name: String) -> DestinationConfig {
    let (endpoint, uploader) = crate::upload_providers::imgur_destination_parts();
    let mut config = new_destination(name, ProviderPreset::CustomHttp);
    config.endpoint = endpoint;
    config.object_path_template = "{filename}.{ext}".into();
    config.http_uploader = Some(uploader);
    config.upload_provider = Some("imgur".into());
    config
}

/// ShareX's Imgur uploader (`ImgurAccountType` anonymous or user), as an
/// Imgur destination with the user's own Client ID to enter.
fn imgur_candidate(root: &serde_json::Map<String, Value>) -> Option<Candidate> {
    let settings = Value::Object(root.clone());
    let signed_in = root.get("ImgurOAuth2Info").is_some_and(Value::is_object);
    let account_type = settings.get("ImgurAccountType");
    if account_type.is_none() && !signed_in {
        return None;
    }
    let user = match account_type {
        Some(Value::String(name)) => name.eq_ignore_ascii_case("User"),
        Some(Value::Number(number)) => number.as_u64() == Some(1),
        _ => signed_in,
    };
    let mut notes = vec![t!("Enter your Imgur Client ID.")];
    if user {
        notes.push(t!("Uploads will be anonymous: they won’t appear in your Imgur account."));
    }
    if settings.get("ImgurDirectLink").and_then(Value::as_bool) == Some(false) {
        notes.push(t!("ShareX copied Imgur’s page links; Aktar copies the image’s own link."));
    }
    if flag(&settings, "ImgurUploadSelectedAlbum") {
        notes.push(t!("Albums aren’t imported."));
    }
    if settings.get("ImgurThumbnailType").is_some_and(|value| !value.is_null()) {
        notes.push(t!("Imgur’s thumbnail type isn’t imported."));
    }
    Some(Candidate {
        review_id: "imgur".into(),
        kind: UploaderKind::Imgur,
        config: imgur_destination("ShareX: Imgur".into()),
        access_key_id: String::new(),
        secret: Secret::Missing,
        sharex_base_url: None,
        notes,
        key_passphrase: None,
        key_path: None,
    })
}

/// The ownCloud / Nextcloud uploader (`OwnCloud.cs`): WebDAV at
/// `<host>/remote.php/webdav/<path>`. With "create share" ShareX made a
/// share link for each file, which a Nextcloud destination does too;
/// without it, it's plain WebDAV, linked through the folder's public
/// address, which ShareX doesn't know.
fn owncloud_candidate(root: &serde_json::Map<String, Value>, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<Candidate> {
    let settings = Value::Object(root.clone());
    let host = text(&settings, "OwnCloudHost");
    let user = text(&settings, "OwnCloudUsername");
    if host.is_empty() || user.is_empty() {
        return None;
    }
    let mut notes = Vec::new();
    let path = Some(text(&settings, "OwnCloudPath")).filter(|path| !path.is_empty()).unwrap_or("/");
    let server = with_scheme(host);
    let secret = read_secret(settings.get("OwnCloudPassword"), unprotect);
    if flag(&settings, "OwnCloudCreateShare") {
        let server = server.trim_end_matches('/').to_string();
        let folder = path.trim_matches('/').to_string();
        let mut config = new_destination("ShareX: Nextcloud".into(), ProviderPreset::Nextcloud);
        // The login is the user id until Test Connection asks the server.
        config.endpoint = combine_url(&combine_url(&server, &format!("remote.php/dav/files/{user}")), &folder).trim_end_matches('/').to_string();
        config.object_path_template = "{filename}.{ext}".into();
        let links = if flag(&settings, "OwnCloudDirectLink") { crate::destinations::NextcloudLinks::Download } else { crate::destinations::NextcloudLinks::Page };
        config.nextcloud = Some(crate::destinations::NextcloudSettings { server, user_id: String::new(), folder, links });
        if crate::storage::webdav_base_url(&config.endpoint).is_err() {
            notes.push(t!("The Server URL has to start with https://. Only localhost can use http://."));
        }
        let mut dropped = Vec::new();
        if flag(&settings, "OwnCloudUsePreviewLinks") {
            dropped.push("OwnCloudUsePreviewLinks");
        }
        if flag(&settings, "OwnCloudAutoExpire") {
            dropped.push("OwnCloudAutoExpire / OwnCloudExpiryTime");
        }
        if flag(&settings, "OwnCloudAppendFileNameToURL") {
            dropped.push("OwnCloudAppendFileNameToURL");
        }
        if !dropped.is_empty() {
            notes.push(t!("Not imported: {0}.", dropped.join(", ")));
        }
        password_notes(&secret, &mut notes);
        return Some(Candidate {
            review_id: "owncloud".into(),
            kind: UploaderKind::Nextcloud,
            config,
            access_key_id: user.to_string(),
            secret,
            sharex_base_url: None,
            notes,
            key_passphrase: None,
            key_path: None,
        });
    }
    let mut config = new_destination("ShareX: ownCloud / Nextcloud".into(), ProviderPreset::Webdav);
    config.endpoint = combine_url(&combine_url(&server, "remote.php/webdav"), path).trim_end_matches('/').to_string();
    config.object_path_template = "{filename}.{ext}".into();
    if crate::storage::webdav_base_url(&config.endpoint).is_err() {
        notes.push(t!("The Server URL has to start with https://. Only localhost can use http://."));
    }
    notes.push(t!("Enter the web address this folder is served from as the Public Base URL."));
    password_notes(&secret, &mut notes);
    Some(Candidate {
        review_id: "owncloud".into(),
        kind: UploaderKind::OwnCloud,
        config,
        access_key_id: user.to_string(),
        secret,
        sharex_base_url: None,
        notes,
        key_passphrase: None,
        key_path: None,
    })
}

/// What `b2_authorize_account` (v3) says about the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct B2Authorization {
    /// `https://s3.<region>.backblazeb2.com`.
    pub s3_api_url: String,
    /// `https://f<NNN>.backblazeb2.com`.
    pub download_url: String,
}

pub fn parse_b2_authorization(body: &Value) -> Option<B2Authorization> {
    let storage = body.get("apiInfo")?.get("storageApi")?;
    let s3_api_url = storage.get("s3ApiUrl")?.as_str()?.trim().trim_end_matches('/').to_string();
    let download_url = storage.get("downloadUrl").and_then(Value::as_str).unwrap_or_default().trim().trim_end_matches('/').to_string();
    (!s3_api_url.is_empty()).then_some(B2Authorization { s3_api_url, download_url })
}

/// Fills in a B2 destination from its account's authorization: the S3
/// endpoint and region, and the public URL ShareX uses without a custom one
/// (`<downloadUrl>/file/<bucket>`).
pub fn apply_b2_authorization(candidate: &mut Candidate, authorization: &B2Authorization) {
    let config = &mut candidate.config;
    config.endpoint = authorization.s3_api_url.clone();
    config.region = b2_region(&host_of(&config.endpoint)).unwrap_or_else(|| "us-east-1".into());
    if candidate.sharex_base_url.is_none() && config.public_base_url.is_empty() && !authorization.download_url.is_empty() {
        // B2 bucket names are letters, digits and hyphens: nothing to encode.
        let base = format!("{}/file/{}", authorization.download_url, config.bucket);
        candidate.sharex_base_url = Some(base.clone());
        config.public_base_url = base;
    }
}

/// `GET https://api.backblazeb2.com/b2api/v3/b2_authorize_account` with the
/// key. Nothing about the key is logged.
pub async fn authorize_b2(key_id: &str, key: &str) -> Result<B2Authorization, String> {
    let client = crate::http::client_builder().timeout(std::time::Duration::from_secs(20)).build().map_err(|error| error.to_string())?;
    let response = client
        .get("https://api.backblazeb2.com/b2api/v3/b2_authorize_account")
        .basic_auth(key_id, Some(key))
        .send()
        .await
        .map_err(|_| t!("Backblaze couldn’t be reached."))?;
    if !response.status().is_success() {
        return Err(t!("Backblaze didn’t accept this key ({0}).", response.status().as_u16()));
    }
    let data = response.bytes().await.map_err(|_| t!("Backblaze couldn’t be reached."))?;
    let body: Value = serde_json::from_slice(&data).map_err(|_| t!("Backblaze couldn’t be reached."))?;
    parse_b2_authorization(&body).ok_or_else(|| t!("Backblaze couldn’t be reached."))
}

/// An endpoint typed in the review: https:// when it has no scheme, and
/// the region from it for B2.
pub fn apply_typed_endpoint(candidate: &mut Candidate, endpoint: &str) {
    let endpoint = with_scheme(endpoint).trim_end_matches('/').to_string();
    let host = host_of(&endpoint);
    candidate.config.region = b2_region(&host).unwrap_or_else(|| region_from_endpoint(&endpoint));
    candidate.config.endpoint = endpoint;
}

/// The endpoint as compared for "already in Aktar": no scheme, no trailing
/// slash, lowercase.
pub fn comparable_endpoint(endpoint: &str) -> String {
    let endpoint = endpoint.trim().to_ascii_lowercase();
    let endpoint = endpoint.split_once("://").map_or(endpoint.as_str(), |(_, rest)| rest);
    endpoint.trim_end_matches('/').to_string()
}

// MARK: - Path template

/// ShareX's NameParser tokens, longest first where one starts another.
const TOKENS: [&str; 37] = [
    "radjective", "ranimal", "remoji", "height", "width", "unix", "guid", "mon2", "iAa", "uln", "mon", "rna", "w2", "wy", "yy", "mo", "ms", "mi", "pm",
    "pn", "ia", "ib", "ix", "rn", "ra", "rx", "rf", "un", "cn", "y", "d", "h", "s", "t", "w", "i", "n",
];

/// ShareX's `ObjectPrefix` (or `B2UploadPath`) as an Aktar template, and
/// the parts that can't be (then the template is Aktar's default). The
/// key is the prefix plus `/{filename}.{ext}`.
pub fn convert_prefix(prefix: &str) -> (String, Vec<String>) {
    let prefix = prefix.trim().trim_matches('/');
    if prefix.is_empty() {
        return ("{filename}.{ext}".into(), Vec::new());
    }
    let mut converted = String::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut rest = prefix;
    while let Some(c) = rest.chars().next() {
        if c != '%' {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/') {
                converted.push(c);
            } else if !dropped.contains(&c.to_string()) {
                dropped.push(c.to_string());
            }
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let after = &rest[1..];
        let Some(token) = TOKENS.iter().find(|token| after.starts_with(**token)) else {
            dropped.push("%".into());
            rest = after;
            continue;
        };
        rest = &after[token.len()..];
        let random = matches!(*token, "ra" | "rna" | "rx" | "rn");
        // %ra{10}: a count for the random ones.
        if random && rest.starts_with('{') {
            if let Some(end) = rest.find('}').filter(|end| rest[1..*end].bytes().all(|byte| byte.is_ascii_digit())) {
                rest = &rest[end + 1..];
            }
        }
        match *token {
            "y" => converted.push_str("{year}"),
            "mo" => converted.push_str("{month}"),
            "d" => converted.push_str("{day}"),
            "guid" => converted.push_str("{uuid}"),
            _ if random => converted.push_str("{random}"),
            other => {
                let part = format!("%{other}");
                if !dropped.contains(&part) {
                    dropped.push(part);
                }
            }
        }
    }
    if dropped.is_empty() {
        (format!("{converted}/{{filename}}.{{ext}}"), dropped)
    } else {
        (DEFAULT_OBJECT_PATH_TEMPLATE.into(), dropped)
    }
}

// MARK: - History

/// One upload in ShareX's history, as far as Aktar needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub file_name: String,
    /// Unix milliseconds.
    pub date_time: Option<i64>,
    pub url: String,
    /// The uploader ShareX names, such as "Custom image uploader: catbox".
    pub host: String,
    /// A custom uploader's links; None when empty.
    pub thumbnail_url: Option<String>,
    pub deletion_url: Option<String>,
}

/// What an imported destination's history entries are recognized by: a
/// bucket destination's public base URL, or a custom uploader's name and
/// request URL.
#[derive(Debug, Clone)]
pub enum HistoryMatcher {
    Base(String),
    Uploader { name: String, endpoint: String },
}

impl HistoryMatcher {
    /// For a destination of either kind, from its name, endpoint and the
    /// ShareX base URL it was imported with.
    pub fn uploader(destination_name: &str, endpoint: &str) -> Self {
        let name = destination_name.strip_prefix("ShareX: ").unwrap_or(destination_name).to_string();
        HistoryMatcher::Uploader { name, endpoint: endpoint.to_string() }
    }

    /// The object key of `entry` under this destination, or None.
    pub fn key(&self, entry: &HistoryEntry) -> Option<String> {
        match self {
            HistoryMatcher::Base(base) => object_key_under(base, &entry.url),
            HistoryMatcher::Uploader { name, endpoint } => custom_uploader_key(entry, name, endpoint),
        }
    }
}

/// A custom uploader has no base URL (the Mac's `customUploaderKey`): an
/// entry is its own when ShareX names it as the uploader ("Custom image
/// uploader: <name>") or the link is on the request URL's host. The key is
/// the link's path, percent-decoded, without slashes at either end.
pub fn custom_uploader_key(entry: &HistoryEntry, name: &str, endpoint: &str) -> Option<String> {
    let url = url::Url::parse(entry.url.trim()).ok()?;
    let endpoint_host = url::Url::parse(endpoint.trim()).ok().and_then(|endpoint| endpoint.host_str().map(str::to_ascii_lowercase));
    let by_name = !name.is_empty() && entry.host.to_lowercase().ends_with(&format!(": {}", name.to_lowercase()));
    let by_host = endpoint_host.is_some() && url.host_str().map(str::to_ascii_lowercase) == endpoint_host;
    if !by_name && !by_host {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(url.path()).decode_utf8().map_or_else(|_| url.path().to_string(), |path| path.into_owned());
    let path = decoded.trim_matches('/');
    Some(if path.is_empty() { url.host_str().unwrap_or_default().to_string() } else { path.to_string() })
}

/// History.db (copied, with its -wal and -shm, to a temporary folder
/// first: ShareX may be running) or History.json.
pub fn read_history(path: &Path) -> Result<Vec<HistoryEntry>, String> {
    let is_db = path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("db"));
    if !is_db {
        let data = std::fs::read(path).map_err(|error| error.to_string())?;
        return Ok(parse_history_json(&text_without_bom(&data)));
    }
    let folder = std::env::temp_dir().join(format!("aktar-sharex-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let result = (|| {
        let copy = folder.join("History.db");
        std::fs::copy(path, &copy).map_err(|error| error.to_string())?;
        for suffix in ["-wal", "-shm"] {
            let mut side = path.as_os_str().to_owned();
            side.push(suffix);
            let side = PathBuf::from(side);
            if side.is_file() {
                std::fs::copy(&side, folder.join(format!("History.db{suffix}"))).map_err(|error| error.to_string())?;
            }
        }
        read_history_db(&copy).map_err(|error| error.to_string())
    })();
    let _ = std::fs::remove_dir_all(&folder);
    result
}

fn read_history_db(path: &Path) -> rusqlite::Result<Vec<HistoryEntry>> {
    let connection = rusqlite::Connection::open(path)?;
    // Older History.db files may lack a column: read what's there.
    let columns: Vec<String> = connection.prepare("PRAGMA table_info(History)")?.query_map([], |row| row.get::<_, String>(1))?.filter_map(Result::ok).collect();
    let column_or_empty = |name: &str| if columns.iter().any(|column| column.eq_ignore_ascii_case(name)) { name.to_string() } else { "NULL".to_string() };
    let sql = format!(
        "SELECT FileName, DateTime, URL, {}, {}, {} FROM History",
        column_or_empty("Host"),
        column_or_empty("ThumbnailURL"),
        column_or_empty("DeletionURL")
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([], |row| {
        let column = |index: usize| -> rusqlite::Result<String> {
            Ok(match row.get_ref(index)? {
                rusqlite::types::ValueRef::Text(text) => String::from_utf8_lossy(text).into_owned(),
                _ => String::new(),
            })
        };
        Ok(HistoryEntry {
            file_name: column(0)?,
            date_time: parse_sharex_date(&column(1)?),
            url: column(2)?,
            host: column(3)?,
            thumbnail_url: non_empty(column(4)?),
            deletion_url: non_empty(column(5)?),
        })
    })?;
    Ok(rows.filter_map(Result::ok).filter(|entry| !entry.url.trim().is_empty()).collect())
}

/// History.json: a JSON array, or (older ShareX) its objects without the
/// outer brackets.
pub fn parse_history_json(text: &str) -> Vec<HistoryEntry> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let wrapped = if trimmed.starts_with('[') { trimmed.to_string() } else { format!("[{trimmed}]") };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&wrapped) else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let url = item.get("URL").and_then(Value::as_str).unwrap_or_default().trim().to_string();
            let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            (!url.is_empty()).then(|| HistoryEntry {
                file_name: text("FileName"),
                date_time: item.get("DateTime").and_then(Value::as_str).and_then(parse_sharex_date),
                url,
                host: text("Host"),
                thumbnail_url: non_empty(text("ThumbnailURL")),
                deletion_url: non_empty(text("DeletionURL")),
            })
        })
        .collect()
}

fn non_empty(text: String) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// A `DateTime.ToString("o")`: with an offset (or Z), or without one, in
/// local time.
pub fn parse_sharex_date(text: &str) -> Option<i64> {
    let text = text.trim();
    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(date.timestamp_millis());
    }
    let naive = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
    use chrono::TimeZone;
    chrono::Local.from_local_datetime(&naive).earliest().map(|date| date.timestamp_millis())
}

/// ShareX's `TryGetObjectKey`: the object key of `url` when it lies under
/// `base_url` (same scheme, host and port, and the path starts with the
/// base's path plus `/`), percent-decoded.
pub fn object_key_under(base_url: &str, url: &str) -> Option<String> {
    let base = url::Url::parse(base_url).ok()?;
    let object = url::Url::parse(url.trim()).ok()?;
    if !base.scheme().eq_ignore_ascii_case(object.scheme())
        || !base.host_str()?.eq_ignore_ascii_case(object.host_str()?)
        || base.port_or_known_default() != object.port_or_known_default()
    {
        return None;
    }
    let base_path = base.path().trim_end_matches('/');
    let escaped = object.path().strip_prefix(base_path)?.strip_prefix('/')?;
    let key = percent_encoding::percent_decode_str(escaped).decode_utf8().ok()?.into_owned();
    (!key.is_empty()).then_some(key)
}

#[cfg(test)]
mod tests;
