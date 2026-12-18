//! Import from Another Service (the Mac repo's docs/aktar-edge.md, N4):
//! reading Zipline's and chibisafe's listings and XBackBone's export
//! folder, the old URLs of their files and short links (with the pinned
//! path encoding), the resumable import itself, the redirects and counts
//! sent to Aktar Edge, and the three redirect map formats.
//! `docs/import-vectors.json` (a byte-for-byte copy of the Mac repo's
//! `docs/edge/import-vectors.json`) pins all of it. Nothing here touches
//! the app: `import_commands` wires it to the uploads, the network and the
//! windows.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::t;

/// The services an import reads, in the picker's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportService {
    Zipline,
    Chibisafe,
    Xbackbone,
}

impl ImportService {
    /// The id in the state file, the redirects' `source` and the history
    /// record's `source`.
    pub fn id(self) -> &'static str {
        match self {
            Self::Zipline => "zipline",
            Self::Chibisafe => "chibisafe",
            Self::Xbackbone => "xbackbone",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Zipline => "Zipline",
            Self::Chibisafe => "chibisafe",
            Self::Xbackbone => "XBackBone",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "zipline" => Some(Self::Zipline),
            "chibisafe" => Some(Self::Chibisafe),
            "xbackbone" => Some(Self::Xbackbone),
            _ => None,
        }
    }
}

/// Whether an import can go to this destination: any the app uploads to,
/// except ones that encrypt uploads (their files can't be opened from a
/// redirect) and S3-compatible ones without a public base URL (the source
/// of a finished move: every upload to it would stop).
pub fn can_import_to(destination: &crate::destinations::DestinationConfig) -> bool {
    destination.encryption.is_none() && !(destination.kind() == crate::destinations::StorageKind::S3 && destination.public_base_url.trim().is_empty())
}

/// The name history shows for an imported record's `source`.
pub fn source_name(source: &str) -> Option<&'static str> {
    ImportService::from_id(source).map(ImportService::name)
}

/// Where a file's bytes are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    /// Downloaded from this URL (with the token when it's the service's
    /// own address).
    Url(String),
    /// XBackBone: this path under the export's `storage/` folder.
    Storage(String),
}

/// One file of the service, as the vectors' `expected.items` have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportItem {
    pub source_id: String,
    /// The name it's uploaded with: the original name where the service
    /// kept one.
    pub file_name: String,
    pub size: Option<u64>,
    pub content_type: Option<String>,
    /// Unix seconds; None when the service's date can't be read (the
    /// upload's own date is used then).
    pub created_at: Option<i64>,
    pub views: Option<u64>,
    pub download: Download,
    /// XBackBone's `published`; the other services list public files only.
    pub published: Option<bool>,
    /// Its links on the old service, path-encoded.
    pub old_urls: Vec<String>,
}

/// A Zipline URL that becomes a redirect only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortLink {
    pub path: String,
    pub destination: String,
    pub views: u64,
}

// MARK: - Addresses and the path encoding

/// The service's address as typed: https:// added when there's no scheme,
/// no trailing slash, nothing after a `?` or `#`, scheme and host
/// lowercased. None when it isn't an http(s) address with a host.
pub fn normalize_base(address: &str) -> Option<String> {
    let mut value = address.trim().to_string();
    if value.is_empty() {
        return None;
    }
    if !has_scheme(&value) {
        value = format!("https://{value}");
    }
    let (scheme, rest) = value.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    let (host, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if host.is_empty() {
        return None;
    }
    let base = format!("{scheme}://{}{}", host.to_ascii_lowercase(), path.trim_end_matches('/'));
    url::Url::parse(&base).ok().filter(|url| url.host_str().is_some_and(|host| !host.is_empty()))?;
    Some(base)
}

fn has_scheme(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once("://") else { return false };
    let mut characters = scheme.chars();
    characters.next().is_some_and(|first| first.is_ascii_alphabetic()) && characters.all(|character| character.is_ascii_alphanumeric() || matches!(character, '+' | '.' | '-'))
}

/// A path as browsers send it (the vectors' `pathEncoding`): UTF-8 bytes
/// below 0x21 or above 0x7E and `" # < > ? ` { } %` become %XX (uppercase
/// hex); everything else, `/` included, stays.
pub fn encode_old_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if !(0x21..=0x7e).contains(&byte) || matches!(byte, b'"' | b'#' | b'<' | b'>' | b'?' | b'`' | b'{' | b'}' | b'%') {
            encoded.push_str(&format!("%{byte:02X}"));
        } else {
            encoded.push(byte as char);
        }
    }
    encoded
}

/// The scheme and host part of an http(s) URL (`https://host`), and the
/// rest.
fn split_origin(url: &str) -> Option<(&str, &str)> {
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let after = scheme_end + 3;
    let host_end = url[after..].find(['/', '?', '#']).map_or(url.len(), |index| after + index);
    let host = &url[after..host_end];
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return None;
    }
    Some((&url[..host_end], &url[host_end..]))
}

/// A full URL with its path encoded like `encode_old_path`; None when it
/// isn't an http(s) URL.
pub fn encode_old_url(url: &str) -> Option<String> {
    let (origin, rest) = split_origin(url.trim())?;
    Some(format!("{origin}{}", encode_old_path(rest)))
}

/// The path of an (encoded) old URL after its host, `/` when it has none.
pub fn old_url_path(url: &str) -> String {
    match split_origin(url) {
        Some((_, rest)) if rest.starts_with('/') => rest.to_string(),
        _ => "/".to_string(),
    }
}

/// The lowercased host of a URL, without its port.
pub fn url_host(url: &str) -> Option<String> {
    url::Url::parse(url).ok()?.host_str().filter(|host| !host.is_empty()).map(str::to_ascii_lowercase)
}

/// Whether a download goes to the service itself, so it gets the token: a
/// chibisafe file's `url` may be on another host (a CDN), which mustn't
/// see it.
pub fn sends_token_to(base: &str, url: &str) -> bool {
    let origin = |value: &str| split_origin(value).map(|(origin, _)| origin.to_ascii_lowercase());
    origin(base).is_some() && origin(base) == origin(url)
}

/// Unix seconds from an ISO date, or XBackBone's "YYYY-MM-DD HH:MM:SS"
/// (UTC).
pub fn parse_service_date(value: &str) -> Option<i64> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(date) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(date.timestamp());
    }
    ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| chrono::NaiveDateTime::parse_from_str(text, format).ok())
        .map(|date| date.and_utc().timestamp())
}

/// A file name safe to write in the download folder: no folders, never
/// empty. The upload keeps the name as it is otherwise.
pub fn download_file_name(name: &str) -> String {
    let cleaned = name.replace(['/', '\\'], "_");
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned.chars().all(|character| character == '.') {
        "file".to_string()
    } else {
        cleaned.to_string()
    }
}

// MARK: - Requests

/// The header the service takes its token in.
pub fn auth_header(service: ImportService) -> &'static str {
    match service {
        ImportService::Zipline => "Authorization",
        _ => "x-api-key",
    }
}

/// The listing page `page` (from 1), relative to the address.
pub fn files_path(service: ImportService, page: usize) -> String {
    match service {
        ImportService::Zipline => format!("/api/user/files?page={page}&perpage=100"),
        _ => format!("/api/files?page={page}&limit=50"),
    }
}

pub const ZIPLINE_URLS_PATH: &str = "/api/user/urls";

// MARK: - Listings

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_f64().filter(|number| number.is_finite() && *number >= 0.0).map(|number| number as u64))
}

fn id_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// One page of Zipline's `GET /api/user/files`: its files, and how many
/// pages there are.
pub fn zipline_page(json: &Value, base: &str) -> (Vec<ImportItem>, usize) {
    let items = json["page"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let id = id_of(&file["id"])?;
            let name = text(&file["name"])?;
            Some(ImportItem {
                file_name: text(&file["originalName"]).unwrap_or(name).to_string(),
                size: count(&file["size"]),
                content_type: text(&file["type"]).map(str::to_string),
                created_at: text(&file["createdAt"]).and_then(parse_service_date),
                views: Some(count(&file["views"]).unwrap_or(0)),
                download: Download::Url(format!("{base}/api/user/files/{}/raw", super::encode_component(&id))),
                published: None,
                old_urls: vec![format!("{base}{}", encode_old_path(&format!("/u/{name}"))), format!("{base}{}", encode_old_path(&format!("/raw/{name}")))],
                source_id: id,
            })
        })
        .collect();
    (items, count(&json["pages"]).map_or(1, |pages| pages as usize))
}

/// A v6 file's `url`, encoded. One on an internal address (a host that's
/// a single label without a dot, other than localhost, such as
/// `http://chibisafe_server:8000/x.png` from chibisafe's bundled Caddy
/// setup) is read from the service's own address instead: `<base>/<path>`.
pub fn chibisafe_url(url: &str, base: &str) -> Option<String> {
    let encoded = encode_old_url(url)?;
    if !is_internal_host(url) {
        return Some(encoded);
    }
    let path = split_origin(&encoded).map_or("/", |(_, rest)| rest);
    Some(format!("{base}{}", if path.starts_with('/') { path.to_string() } else { format!("/{path}") }))
}

/// A host that's one label without a dot (not localhost, not an IPv6
/// address): only reachable inside the service's own network.
pub fn is_internal_host(url: &str) -> bool {
    let Some(scheme_end) = url.find("://") else { return false };
    let scheme = &url[..scheme_end];
    if scheme.is_empty() || !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) {
        return false;
    }
    let after = &url[scheme_end + 3..];
    let authority = &after[..after.find(['/', '?', '#']).unwrap_or(after.len())];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, rest)| rest);
    if host_port.is_empty() || host_port.contains(['[', ']']) || host_port.chars().any(char::is_whitespace) {
        return false;
    }
    let (host, port) = host_port.split_once(':').unwrap_or((host_port, ""));
    if host.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let host = host.to_ascii_lowercase();
    !host.contains('.') && host != "localhost"
}

/// One page of chibisafe's `GET /api/files`: its files, and how many there
/// are in all.
pub fn chibisafe_page(json: &Value, base: &str) -> (Vec<ImportItem>, usize) {
    let items: Vec<ImportItem> = json["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let id = id_of(&file["uuid"])?;
            let name = text(&file["name"])?;
            let url = text(&file["url"]).and_then(|url| chibisafe_url(url, base)).unwrap_or_else(|| format!("{base}{}", encode_old_path(&format!("/{name}"))));
            Some(ImportItem {
                source_id: id,
                file_name: text(&file["original"]).unwrap_or(name).to_string(),
                size: count(&file["size"]),
                content_type: text(&file["type"]).map(str::to_string),
                created_at: text(&file["createdAt"]).and_then(parse_service_date),
                views: None,
                download: Download::Url(url.clone()),
                published: None,
                old_urls: vec![url],
            })
        })
        .collect();
    let total = count(&json["count"]).map_or(items.len(), |total| total as usize);
    (items, total)
}

/// chibisafe v7's listing (`GET /api/v1/files`) from `offset`. Tried
/// first; a 404 there means v6 (`files_path`).
pub fn chibisafe_v7_path(offset: usize) -> String {
    format!("/api/v1/files?limit=50&offset={offset}")
}

/// One page of chibisafe v7's `GET /api/v1/files`: its files and how many
/// there are in all. There's no `url`: a file's link is `<base>/<filename>`;
/// its name `fileMetadata.originalFilename`, else `filename`.
pub fn chibisafe_v7_page(json: &Value, base: &str) -> (Vec<ImportItem>, usize) {
    let items: Vec<ImportItem> = json["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let id = id_of(&file["uuid"])?;
            let name = text(&file["filename"])?;
            let metadata = &file["fileMetadata"];
            let url = format!("{base}{}", encode_old_path(&format!("/{name}")));
            Some(ImportItem {
                source_id: id,
                file_name: text(&metadata["originalFilename"]).unwrap_or(name).to_string(),
                size: count(&metadata["size"]),
                content_type: text(&metadata["mimeType"]).map(str::to_string),
                created_at: text(&file["createdAt"]).and_then(parse_service_date),
                views: None,
                download: Download::Url(url.clone()),
                published: None,
                old_urls: vec![url],
            })
        })
        .collect();
    let total = count(&json["count"]).map_or(items.len(), |total| total as usize);
    (items, total)
}

/// A short link skipped because its destination isn't https (the Worker
/// takes https targets only).
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedShortLink {
    pub path: String,
}

/// Zipline's `GET /api/user/urls`: every short link with a destination.
pub fn zipline_urls(json: &Value) -> Vec<ShortLink> {
    let list = json.as_array().or_else(|| json["urls"].as_array());
    let mut links = Vec::new();
    for url in list.into_iter().flatten() {
        let (Some(code), Some(destination)) = (text(&url["vanity"]).or_else(|| text(&url["code"])), text(&url["destination"])) else { continue };
        let path = encode_old_path(&format!("/go/{code}"));
        links.push(ShortLink { path, destination: destination.to_string(), views: count(&url["views"]).unwrap_or(0) });
    }
    links
}

fn is_https(link: &str) -> bool {
    link.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("https://"))
}

/// Zipline's short links with an https destination, and the ones skipped
/// when none of them goes to an imported file (`redirect_entries_counting`
/// maps those first).
#[cfg(test)]
pub fn zipline_short_links(json: &Value) -> (Vec<ShortLink>, Vec<SkippedShortLink>) {
    let (links, skipped): (Vec<ShortLink>, Vec<ShortLink>) = zipline_urls(json).into_iter().partition(|link| is_https(&link.destination));
    (links, skipped.into_iter().map(|link| SkippedShortLink { path: link.path }).collect())
}

/// A row of the vectors' query on XBackBone's SQLite file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct XBackBoneRow {
    pub code: String,
    pub filename: String,
    pub storage_path: String,
    pub published: bool,
    pub created_at: Option<String>,
    pub user_code: String,
}

/// XBackBone's export: the SQLite file and the folder its files are in.
pub const XBACKBONE_DATABASE: &str = "resources/database/xbackbone.db";
pub const XBACKBONE_STORAGE: &str = "storage";
pub const XBACKBONE_QUERY: &str = "SELECT uploads.code, uploads.filename, uploads.storage_path, uploads.published, uploads.created_at, users.user_code FROM uploads JOIN users ON users.id = uploads.user_id ORDER BY uploads.id";

/// Reads the uploads from an XBackBone export folder (the one with
/// `storage/` and `resources/database/xbackbone.db`), opening the database
/// read-only.
pub fn read_xbackbone(folder: &Path) -> Result<Vec<XBackBoneRow>, String> {
    use rusqlite::types::Value as Sql;
    let database = folder.join(XBACKBONE_DATABASE);
    if !database.is_file() || !folder.join(XBACKBONE_STORAGE).is_dir() {
        return Err(t!("Pick XBackBone’s folder: the one with storage and resources/database/xbackbone.db in it."));
    }
    let unreadable = |error: rusqlite::Error| t!("XBackBone’s database couldn’t be read. {0}", error);
    let connection = rusqlite::Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(unreadable)?;
    let mut statement = connection.prepare(XBACKBONE_QUERY).map_err(unreadable)?;
    let as_text = |value: Sql| match value {
        Sql::Text(text) => Some(text),
        Sql::Integer(number) => Some(number.to_string()),
        Sql::Real(number) => Some(number.to_string()),
        _ => None,
    };
    let rows = statement
        .query_map([], |row| {
            let value = |index: usize| row.get::<_, Sql>(index);
            Ok((value(0)?, value(1)?, value(2)?, value(3)?, value(4)?, value(5)?))
        })
        .map_err(unreadable)?;
    let mut out = Vec::new();
    for row in rows {
        let (code, filename, storage_path, published, created_at, user_code) = row.map_err(unreadable)?;
        let published = match &published {
            Sql::Integer(number) => *number != 0,
            Sql::Text(text) => text == "1" || text.eq_ignore_ascii_case("true"),
            _ => false,
        };
        // A whole number is Unix seconds; text is "YYYY-MM-DD HH:MM:SS".
        let created_at = match created_at {
            Sql::Integer(seconds) => chrono::DateTime::from_timestamp(seconds, 0).map(|date| date.format("%Y-%m-%d %H:%M:%S").to_string()),
            other => as_text(other),
        };
        out.push(XBackBoneRow {
            code: as_text(code).unwrap_or_default(),
            filename: as_text(filename).unwrap_or_default(),
            storage_path: as_text(storage_path).unwrap_or_default(),
            published,
            created_at,
            user_code: as_text(user_code).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// XBackBone's uploads as items: old URLs `/<user_code>/<code>`,
/// `/<user_code>/<code>.<ext>` (when the name has one) and
/// `/<user_code>/<code>/raw`.
pub fn xbackbone_items(rows: &[XBackBoneRow], base: &str) -> Vec<ImportItem> {
    rows.iter()
        .filter(|row| !row.code.is_empty() && !row.user_code.is_empty() && !row.filename.is_empty() && !row.storage_path.is_empty())
        .map(|row| {
            let (_, extension) = crate::util::split_extension(&row.filename);
            let path = format!("/{}/{}", row.user_code, row.code);
            let mut paths = vec![path.clone()];
            if !extension.is_empty() {
                paths.push(format!("{path}.{extension}"));
            }
            paths.push(format!("{path}/raw"));
            ImportItem {
                source_id: row.code.clone(),
                file_name: row.filename.clone(),
                size: None,
                content_type: None,
                created_at: row.created_at.as_deref().and_then(parse_service_date),
                views: None,
                download: Download::Storage(row.storage_path.clone()),
                published: Some(row.published),
                old_urls: paths.iter().map(|path| format!("{base}{}", encode_old_path(path))).collect(),
            }
        })
        .collect()
}

/// The file of an XBackBone upload under the export's `storage/` folder;
/// None for a path that would leave it.
pub fn storage_file(folder: &Path, storage_path: &str) -> Option<PathBuf> {
    let relative = Path::new(storage_path);
    if storage_path.is_empty() || !relative.components().all(|component| matches!(component, Component::Normal(_))) {
        return None;
    }
    Some(folder.join(XBACKBONE_STORAGE).join(relative))
}

/// Asks for a path under the service's address (with its token) and gives
/// back the parsed JSON.
pub(crate) trait ServiceApi: Sync {
    async fn get_json(&self, path: &str) -> Result<Value, String>;
    /// `get_json`, with None when the service answers 404.
    async fn get_json_unless_missing(&self, path: &str) -> Result<Option<Value>, String>;
}

/// Stops a listing that never ends.
const MAX_PAGES: usize = 10_000;

/// Every file of Zipline or chibisafe, page by page as the vectors'
/// requests have it; `listed` hears how many so far.
pub(crate) async fn list_items<A: ServiceApi>(service: ImportService, base: &str, api: &A, listed: &(dyn Fn(usize) + Sync)) -> Result<Vec<ImportItem>, String> {
    if service == ImportService::Chibisafe {
        if let Some(items) = chibisafe_v7_items(base, api, listed).await? {
            return Ok(items);
        }
    }
    let mut items: Vec<ImportItem> = Vec::new();
    let mut seen = HashSet::new();
    for page in 1..=MAX_PAGES {
        let json = api.get_json(&files_path(service, page)).await?;
        let (found, limit) = match service {
            ImportService::Zipline => zipline_page(&json, base),
            _ => chibisafe_page(&json, base),
        };
        let empty = found.is_empty();
        items.extend(found.into_iter().filter(|item| seen.insert(item.source_id.clone())));
        listed(items.len());
        let last = match service {
            ImportService::Zipline => page >= limit,
            _ => items.len() >= limit,
        };
        if last || empty {
            break;
        }
    }
    Ok(items)
}

/// chibisafe v7's files, by offset until its `count`; None when the first
/// request answers 404 (a v6 server, which `list_items` reads instead).
async fn chibisafe_v7_items<A: ServiceApi>(base: &str, api: &A, listed: &(dyn Fn(usize) + Sync)) -> Result<Option<Vec<ImportItem>>, String> {
    let mut items: Vec<ImportItem> = Vec::new();
    let mut seen = HashSet::new();
    let mut offset = 0;
    for request in 0..MAX_PAGES {
        let path = chibisafe_v7_path(offset);
        let json = if request == 0 {
            match api.get_json_unless_missing(&path).await? {
                Some(json) => json,
                None => return Ok(None),
            }
        } else {
            api.get_json(&path).await?
        };
        let (found, total) = chibisafe_v7_page(&json, base);
        let returned = json["results"].as_array().map_or(0, Vec::len);
        items.extend(found.into_iter().filter(|item| seen.insert(item.source_id.clone())));
        listed(items.len());
        offset += returned;
        if returned == 0 || offset >= total {
            break;
        }
    }
    Ok(Some(items))
}

// MARK: - State

/// `import-<service>-<hash of the address and target>.json` next to the
/// app's data: one state per address and target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportState {
    pub service: ImportService,
    pub base: String,
    pub target_id: String,
    /// Source id to the file's new link.
    pub done: BTreeMap<String, String>,
    /// Source id to the new object key, for the counts.
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// Source ids whose views Edge has (sent once: the Worker adds them up).
    #[serde(default)]
    pub counted: Vec<String>,
    /// The last run went through every file with none failed and wasn't
    /// stopped. The state is kept after that too (so importing the same
    /// address again skips files still in history); this only tells the
    /// sheet not to say an earlier import stopped. Written only when true
    /// (`finished?: true`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finished: bool,
}

impl ImportState {
    pub fn new(service: ImportService, base: &str, target_id: &str) -> Self {
        Self { service, base: base.to_string(), target_id: target_id.to_string(), done: BTreeMap::new(), keys: BTreeMap::new(), counted: Vec::new(), finished: false }
    }
}

/// The first 16 hex characters of the SHA-256 of the lowercased address,
/// a newline and the target's id, so importing the same address into A,
/// then B, then A again skips what A already has.
pub fn state_file_name(service: ImportService, base: &str, target_id: &str) -> String {
    use sha2::Digest;
    let hash = crate::util::hex(&sha2::Sha256::digest(format!("{}\n{}", base.to_lowercase(), target_id).as_bytes()));
    format!("import-{}-{}.json", service.id(), &hash[..16])
}

/// A state file, leniently: entries that aren't text are left out; None
/// when its service, address or target can't be read.
pub fn decode_state(bytes: &[u8]) -> Option<ImportState> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let service = ImportService::from_id(value["service"].as_str()?)?;
    let strings = |value: &Value| -> BTreeMap<String, String> {
        value.as_object().into_iter().flatten().filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string()))).collect()
    };
    Some(ImportState {
        service,
        base: value["base"].as_str()?.to_string(),
        target_id: value["targetId"].as_str()?.to_string(),
        done: strings(&value["done"]),
        keys: strings(&value["keys"]),
        counted: value["counted"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_string)).collect(),
        finished: value["finished"].as_bool().unwrap_or(false),
    })
}

/// The saved state when it's for the same import into the same
/// destination; a new one otherwise.
pub fn resume_state(saved: Option<ImportState>, service: ImportService, base: &str, target_id: &str) -> ImportState {
    saved.filter(|saved| saved.service == service && saved.base == base && saved.target_id == target_id).unwrap_or_else(|| ImportState::new(service, base, target_id))
}

/// Done files of this listing whose history record was deleted (one in
/// the Trash still counts: it can be restored) are imported again, so
/// their `done` and `keys` entries go; `counted` stays (the Worker has
/// their views already). How many done files are still in history, which
/// this run skips as already imported.
pub fn forget_deleted(items: &[ImportItem], state: &mut ImportState, in_history: &dyn Fn(&str) -> bool) -> usize {
    let mut kept = 0;
    for item in items {
        let id = &item.source_id;
        if !state.done.contains_key(id) {
            continue;
        }
        if state.keys.get(id).is_some_and(|key| !key.is_empty() && in_history(key)) {
            kept += 1;
        } else {
            state.done.remove(id);
            state.keys.remove(id);
        }
    }
    kept
}

/// Reads and writes one import's state file.
pub struct StateFile {
    path: PathBuf,
}

impl StateFile {
    pub fn new(directory: &Path, service: ImportService, base: &str, target_id: &str) -> Self {
        Self { path: directory.join(state_file_name(service, base, target_id)) }
    }

    pub fn load(&self) -> Option<ImportState> {
        std::fs::read(&self.path).ok().and_then(|bytes| decode_state(&bytes))
    }

    pub fn save(&self, state: &ImportState) {
        crate::util::write_json_atomically(&self.path, state);
    }

}

// MARK: - The import

/// How far an import is: "Imported 12 of 40 files".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProgress {
    /// Files this run imported (not the ones done before).
    pub imported: usize,
    pub failed: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportFailure {
    pub source_id: String,
    pub file_name: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub progress: ImportProgress,
    pub failures: Vec<ImportFailure>,
    pub cancelled: bool,
}

/// What an uploaded file got: its permanent link and object key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uploaded {
    pub link: String,
    pub key: String,
}

/// Downloads a file and uploads it to the target (the app's normal
/// upload).
pub(crate) trait ImportTransfer: Sync {
    async fn transfer(&self, item: &ImportItem) -> Result<Uploaded, String>;
}

/// Every file not done yet, one at a time: its new link and key go into
/// the state, saved after each file. A failure is counted and the import
/// goes on; Cancel stops before the next file (and the transfer itself may
/// stop the one going). The progress counts only this run's files: one
/// done before (already imported) is in neither `imported` nor `total`,
/// and with nothing to do no progress is reported at all.
pub(crate) async fn run_import<T: ImportTransfer>(
    items: &[ImportItem],
    state: &mut ImportState,
    transfer: &T,
    save: &(dyn Fn(&ImportState) + Sync),
    report: &(dyn Fn(ImportProgress) + Sync),
    cancel: &AtomicBool,
) -> RunResult {
    let pending: Vec<&ImportItem> = items.iter().filter(|item| !state.done.contains_key(&item.source_id)).collect();
    let total = pending.len();
    let mut failures = Vec::new();
    let mut imported = 0;
    if total > 0 {
        report(ImportProgress { imported, failed: 0, total });
    }
    let mut cancelled = false;
    for item in pending {
        if state.done.contains_key(&item.source_id) {
            continue;
        }
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            break;
        }
        match transfer.transfer(item).await {
            Ok(uploaded) => {
                state.done.insert(item.source_id.clone(), uploaded.link);
                state.keys.insert(item.source_id.clone(), uploaded.key);
                imported += 1;
                save(state);
            }
            Err(message) => {
                if cancel.load(Ordering::SeqCst) {
                    cancelled = true;
                    break;
                }
                failures.push(ImportFailure { source_id: item.source_id.clone(), file_name: item.file_name.clone(), message });
            }
        }
        report(ImportProgress { imported, failed: failures.len(), total });
    }
    RunResult { progress: ImportProgress { imported, failed: failures.len(), total }, failures, cancelled }
}

// MARK: - Old links

/// One line of the redirect map: an old URL and where it goes now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RedirectEntry {
    pub old: String,
    pub new: String,
}

/// Every old URL of an imported file to its new link, then each short
/// link from `/go/<code>` on the service's address: to the new link when
/// its destination is an imported file's old URL, else to the
/// destination. An XBackBone file that wasn't published gets none: its
/// old links only ever worked for its owner.
#[cfg(test)]
pub fn redirect_entries(base: &str, items: &[ImportItem], done: &BTreeMap<String, String>, short_links: &[ShortLink]) -> Vec<RedirectEntry> {
    redirect_entries_counting(base, items, done, short_links).0
}

/// `redirect_entries`, and how many short links were left out because
/// their target isn't https (the Worker takes https targets only). A short
/// link's destination is matched with the imported files' old URLs first,
/// also as https when it's `http://`, so one to an old file still gets the
/// file's new https link.
pub fn redirect_entries_counting(base: &str, items: &[ImportItem], done: &BTreeMap<String, String>, short_links: &[ShortLink]) -> (Vec<RedirectEntry>, usize) {
    let mut entries = Vec::new();
    let mut by_old: HashMap<&str, &str> = HashMap::new();
    for item in items.iter().filter(|item| item.published != Some(false)) {
        let Some(link) = done.get(&item.source_id) else { continue };
        for old in &item.old_urls {
            entries.push(RedirectEntry { old: old.clone(), new: link.clone() });
            by_old.insert(old, link);
        }
    }
    let mut skipped = 0;
    for short in short_links {
        let as_https = short.destination.get(..7).filter(|start| start.eq_ignore_ascii_case("http://")).map(|_| format!("https://{}", &short.destination[7..]));
        let imported = [Some(short.destination.clone()), as_https]
            .into_iter()
            .flatten()
            .find_map(|destination| by_old.get(destination.as_str()).or_else(|| encode_old_url(&destination).and_then(|encoded| by_old.get(encoded.as_str()))).copied());
        let target = imported.map_or(short.destination.clone(), str::to_string);
        if !is_https(&target) {
            skipped += 1;
            continue;
        }
        entries.push(RedirectEntry { old: format!("{base}{}", short.path), new: target });
    }
    (entries, skipped)
}

/// The old hosts the redirects are for (lowercased, in order of first use).
pub fn old_hosts(entries: &[RedirectEntry]) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for host in entries.iter().filter_map(|entry| url_host(&entry.old)) {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

/// A redirect as `PUT admin/redirects` takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EdgeRedirect {
    pub host: String,
    pub path: String,
    pub target: String,
    pub source: String,
}

pub fn edge_redirects(entries: &[RedirectEntry], source: ImportService) -> Vec<EdgeRedirect> {
    entries
        .iter()
        .filter_map(|entry| {
            let host = url_host(&entry.old)?;
            let path = old_url_path(&entry.old);
            (path != "/").then(|| EdgeRedirect { host, path, target: entry.new.clone(), source: source.id().to_string() })
        })
        .collect()
}

/// Old views as `POST admin/stats/import` takes them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EdgeStat {
    pub key: String,
    pub views: u64,
    pub downloads: u64,
}

/// The old views of each imported file that has some and wasn't counted
/// yet, by its new key, with its source id.
pub fn stat_items(items: &[ImportItem], state: &ImportState) -> Vec<(EdgeStat, String)> {
    let counted: HashSet<&str> = state.counted.iter().map(String::as_str).collect();
    items
        .iter()
        .filter_map(|item| {
            let key = state.keys.get(&item.source_id).filter(|key| !key.is_empty())?;
            let views = item.views.filter(|views| *views > 0)?;
            (!counted.contains(item.source_id.as_str())).then(|| (EdgeStat { key: key.clone(), views, downloads: 0 }, item.source_id.clone()))
        })
        .collect()
}

pub const REDIRECT_BATCH: usize = 1000;
pub const STATS_BATCH: usize = 5000;

/// The target's Aktar Edge, as the import sends to it.
pub(crate) trait EdgeImportSink: Sync {
    async fn put_redirects(&self, items: &[EdgeRedirect]) -> Result<(), String>;
    async fn import_stats(&self, items: &[EdgeStat]) -> Result<(), String>;
}

impl EdgeImportSink for super::admin::Admin {
    async fn put_redirects(&self, items: &[EdgeRedirect]) -> Result<(), String> {
        super::admin::Admin::put_redirects(self, items).await.map(drop)
    }

    async fn import_stats(&self, items: &[EdgeStat]) -> Result<(), String> {
        super::admin::Admin::import_stats(self, items).await.map(drop)
    }
}

/// Sends the redirects (batches of 1000, every run: they replace by host
/// and path) and the views not sent yet (batches of 5000), marking those
/// counted in the state. How many redirects and counts went.
pub(crate) async fn send_to_edge<S: EdgeImportSink>(entries: &[RedirectEntry], items: &[ImportItem], state: &mut ImportState, sink: &S, save: &(dyn Fn(&ImportState) + Sync)) -> Result<(usize, usize), String> {
    let redirects = edge_redirects(entries, state.service);
    for batch in redirects.chunks(REDIRECT_BATCH) {
        sink.put_redirects(batch).await?;
    }
    let stats = stat_items(items, state);
    for batch in stats.chunks(STATS_BATCH) {
        let items: Vec<EdgeStat> = batch.iter().map(|(stat, _)| stat.clone()).collect();
        sink.import_stats(&items).await?;
        state.counted.extend(batch.iter().map(|(_, id)| id.clone()));
        save(state);
    }
    Ok((redirects.len(), stats.len()))
}

// MARK: - Redirect maps

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RedirectMapFormat {
    /// `old URL,new URL`
    Csv,
    /// A Cloudflare or Netlify `_redirects` file.
    Redirects,
    /// An nginx `map` block.
    Nginx,
}

impl RedirectMapFormat {
    /// The file it's saved as, and the save dialog's filter.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Csv => "redirects.csv",
            Self::Redirects => "_redirects",
            Self::Nginx => "redirects.nginx.conf",
        }
    }

    /// The save dialog's filter; `_redirects` has no extension to filter by.
    pub fn filter(self) -> Option<(&'static str, &'static [&'static str])> {
        match self {
            Self::Csv => Some(("CSV", &["csv"])),
            Self::Redirects => None,
            Self::Nginx => Some(("nginx", &["conf"])),
        }
    }
}

fn csv_field(value: &str) -> String {
    if value.contains(['"', ',', '\r', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn nginx_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn redirect_map(entries: &[RedirectEntry], format: RedirectMapFormat) -> String {
    match format {
        RedirectMapFormat::Csv => {
            let mut out = String::from("old URL,new URL\n");
            for entry in entries {
                out.push_str(&format!("{},{}\n", csv_field(&entry.old), csv_field(&entry.new)));
            }
            out
        }
        RedirectMapFormat::Redirects => entries.iter().map(|entry| format!("{} {} 301\n", old_url_path(&entry.old), entry.new)).collect(),
        RedirectMapFormat::Nginx => {
            let mut out = String::from("# Aktar redirect map. Inside the old host's server block add:\n#   if ($aktar_redirect) { return 301 $aktar_redirect; }\nmap $request_uri $aktar_redirect {\n    default \"\";\n");
            for entry in entries {
                out.push_str(&format!("    {} {};\n", nginx_string(&old_url_path(&entry.old)), nginx_string(&entry.new)));
            }
            out.push_str("}\n");
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../docs/import-vectors.json")).unwrap()
    }

    /// An item as the vectors' `expected.items` write it.
    fn as_json(item: &ImportItem) -> Value {
        match &item.download {
            Download::Url(url) => json!({
                "sourceId": item.source_id, "fileName": item.file_name, "size": item.size, "contentType": item.content_type,
                "createdAt": item.created_at, "views": item.views, "download": url, "oldURLs": item.old_urls,
            }),
            Download::Storage(path) => json!({
                "sourceId": item.source_id, "fileName": item.file_name, "storagePath": path, "published": item.published,
                "createdAt": item.created_at, "views": item.views, "oldURLs": item.old_urls,
            }),
        }
    }

    /// `pages` by page number; `v7` (chibisafe v7) by request, or None
    /// for a v6 server that answers 404 there.
    struct FakeApi {
        pages: Vec<Value>,
        v7: Option<Vec<Value>>,
        asked: Mutex<Vec<String>>,
    }

    impl FakeApi {
        fn v6(pages: Vec<Value>) -> Self {
            FakeApi { pages, v7: None, asked: Mutex::new(Vec::new()) }
        }

        fn v7(pages: Vec<Value>) -> Self {
            FakeApi { pages: Vec::new(), v7: Some(pages), asked: Mutex::new(Vec::new()) }
        }
    }

    impl ServiceApi for FakeApi {
        async fn get_json(&self, path: &str) -> Result<Value, String> {
            let mut asked = self.asked.lock().unwrap();
            asked.push(path.to_string());
            if path.starts_with("/api/v1/files") {
                let request = asked.iter().filter(|earlier| earlier.starts_with("/api/v1/files")).count();
                return self.v7.as_ref().and_then(|pages| pages.get(request - 1)).cloned().ok_or_else(|| "no such page".to_string());
            }
            let page: usize = path.split("page=").nth(1).and_then(|rest| rest.split('&').next()).and_then(|page| page.parse().ok()).unwrap_or(1);
            self.pages.get(page - 1).cloned().ok_or_else(|| "no such page".to_string())
        }

        async fn get_json_unless_missing(&self, path: &str) -> Result<Option<Value>, String> {
            if path.starts_with("/api/v1/files") && self.v7.is_none() {
                self.asked.lock().unwrap().push(path.to_string());
                return Ok(None);
            }
            self.get_json(path).await.map(Some)
        }
    }

    #[tokio::test]
    async fn listings_match_the_vectors() {
        let vectors = vectors();
        for (service, key) in [(ImportService::Zipline, "zipline"), (ImportService::Chibisafe, "chibisafe")] {
            let entry = &vectors[key];
            let base = entry["base"].as_str().unwrap();
            assert_eq!(auth_header(service), entry["auth"]["header"].as_str().unwrap());
            let api = FakeApi::v6(entry["input"]["files"].as_array().unwrap().clone());
            let items = list_items(service, base, &api, &|_| {}).await.unwrap();
            let written: Vec<Value> = items.iter().map(as_json).collect();
            assert_eq!(Value::Array(written), entry["expected"]["items"], "{key}");
            // The pages it asked for, as the vectors' requests have them:
            // chibisafe's v7 listing first, which a v6 server answers 404.
            let pattern = entry["requests"]["files"].as_str().unwrap();
            let mut expected: Vec<String> = (1..=api.pages.len()).map(|page| pattern.replace("<n>", &page.to_string())).collect();
            if service == ImportService::Chibisafe {
                expected.insert(0, entry["requests"]["v7Files"].as_str().unwrap().replace("<offset>", "0"));
            }
            assert_eq!(*api.asked.lock().unwrap(), expected);
            if service == ImportService::Zipline {
                let raw = entry["requests"]["raw"].as_str().unwrap();
                assert_eq!(items[0].download, Download::Url(format!("{base}{}", raw.replace("<id>", "cm1a"))));
            }
        }
    }

    #[test]
    fn chibisafe_internal_urls_are_read_from_the_service() {
        let base = "https://safe.example.com";
        assert_eq!(chibisafe_url("http://chibisafe_server:8000/a b.png", base).as_deref(), Some("https://safe.example.com/a%20b.png"));
        // The rest of the url is encoded like any old URL (`encode_old_url`).
        assert_eq!(chibisafe_url("http://backend/x.png?v=1", base), encode_old_url("https://safe.example.com/x.png?v=1"));
        assert_eq!(chibisafe_url("http://user@chibisafe_server/x.png", base).as_deref(), Some("https://safe.example.com/x.png"));
        // Localhost, a dotted host, an IP and IPv6 stay as they are.
        assert_eq!(chibisafe_url("http://localhost:8000/x.png", base).as_deref(), Some("http://localhost:8000/x.png"));
        assert_eq!(chibisafe_url("https://cdn.safe.example.com/x.png", base).as_deref(), Some("https://cdn.safe.example.com/x.png"));
        assert_eq!(chibisafe_url("https://192.168.1.4/x.png", base).as_deref(), Some("https://192.168.1.4/x.png"));
        assert!(!is_internal_host("http://[::1]:8000/x.png"));
        assert!(!is_internal_host("http://LOCALHOST/x.png"));
        assert!(is_internal_host("http://user@chibisafe_server/x.png"));
        assert!(!is_internal_host("not a url"));
    }

    #[tokio::test]
    async fn chibisafe_v7_matches_the_vectors() {
        let entry = &vectors()["chibisafe"];
        let base = entry["base"].as_str().unwrap();
        let v7 = &entry["v7"];
        let api = FakeApi::v7(v7["input"]["files"].as_array().unwrap().clone());
        let items = list_items(ImportService::Chibisafe, base, &api, &|_| {}).await.unwrap();
        let written: Vec<Value> = items.iter().map(as_json).collect();
        assert_eq!(Value::Array(written), v7["expected"]["items"]);
        let asked: Vec<Value> = api.asked.lock().unwrap().iter().map(|path| Value::String(path.clone())).collect();
        assert_eq!(Value::Array(asked), v7["expected"]["requests"]);
        assert_eq!(chibisafe_v7_path(0), entry["requests"]["v7Files"].as_str().unwrap().replace("<offset>", "0"));
    }

    #[tokio::test]
    async fn chibisafe_v7_pages_by_offset_until_its_count() {
        let file = |uuid: &str| json!({ "uuid": uuid, "filename": format!("{uuid}.png"), "fileMetadata": { "originalFilename": null, "size": 1, "mimeType": "image/png" } });
        let first: Vec<Value> = (0..50).map(|index| file(&format!("a{index}"))).collect();
        let api = FakeApi::v7(vec![json!({ "count": 52, "results": first }), json!({ "count": 52, "results": [file("b0"), file("b1")] })]);
        let listed = Mutex::new(Vec::new());
        let items = list_items(ImportService::Chibisafe, "https://safe.example.com", &api, &|count| listed.lock().unwrap().push(count)).await.unwrap();
        assert_eq!(items.len(), 52);
        assert_eq!(*api.asked.lock().unwrap(), ["/api/v1/files?limit=50&offset=0", "/api/v1/files?limit=50&offset=50"]);
        assert_eq!(*listed.lock().unwrap(), [50, 52]);
        assert_eq!(items[51].old_urls, ["https://safe.example.com/b1.png"]);
    }

    #[test]
    fn short_links_match_the_vectors() {
        let entry = &vectors()["zipline"];
        let (links, skipped) = zipline_short_links(&entry["input"]["urls"]);
        let written: Vec<Value> = links.iter().map(|link| json!({ "path": link.path, "destination": link.destination, "views": link.views })).collect();
        assert_eq!(Value::Array(written), entry["expected"]["shortLinks"]);
        let skipped: Vec<Value> = skipped.iter().map(|link| json!({ "path": link.path, "reason": "not https" })).collect();
        assert_eq!(Value::Array(skipped), entry["expected"]["skippedShortLinks"]);
        // Also inside an object.
        assert_eq!(zipline_short_links(&json!({ "urls": entry["input"]["urls"] })).0, links);
        assert_eq!(ZIPLINE_URLS_PATH, entry["requests"]["urls"].as_str().unwrap());
    }

    #[test]
    fn xbackbone_rows_match_the_vectors() {
        let entry = &vectors()["xbackbone"];
        assert_eq!(XBACKBONE_QUERY, entry["query"].as_str().unwrap());
        assert_eq!(XBACKBONE_DATABASE, entry["database"].as_str().unwrap());
        assert_eq!(format!("{XBACKBONE_STORAGE}/"), entry["storage"].as_str().unwrap());
        let rows: Vec<XBackBoneRow> = entry["input"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| XBackBoneRow {
                code: row["code"].as_str().unwrap().into(),
                filename: row["filename"].as_str().unwrap().into(),
                storage_path: row["storage_path"].as_str().unwrap().into(),
                published: row["published"].as_i64() == Some(1),
                created_at: row["created_at"].as_str().map(str::to_string),
                user_code: row["user_code"].as_str().unwrap().into(),
            })
            .collect();
        let items = xbackbone_items(&rows, entry["base"].as_str().unwrap());
        let written: Vec<Value> = items.iter().map(as_json).collect();
        assert_eq!(Value::Array(written), entry["expected"]["items"]);
    }

    /// A small XBackBone export made here: the vectors' rows in a real
    /// SQLite file, read back through `read_xbackbone`.
    #[test]
    fn reads_an_xbackbone_export_read_only() {
        let folder = std::env::temp_dir().join(format!("aktar-xbb-{}", crate::util::new_id()));
        std::fs::create_dir_all(folder.join("storage/a1b2c3")).unwrap();
        std::fs::create_dir_all(folder.join("resources/database")).unwrap();
        // Not an export yet: says which folder to pick.
        assert!(read_xbackbone(&folder).unwrap_err().contains("xbackbone.db"));
        let database = folder.join(XBACKBONE_DATABASE);
        {
            let connection = rusqlite::Connection::open(&database).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT, user_code TEXT);
                     CREATE TABLE uploads (id INTEGER PRIMARY KEY, user_id INTEGER, code TEXT, filename TEXT, storage_path TEXT, published INTEGER, created_at TIMESTAMP);
                     INSERT INTO users VALUES (1, 'me', 'a1b2c3');
                     INSERT INTO uploads VALUES (1, 1, '5f8a2b', 'diagram final.png', 'a1b2c3/5f8a2b.png', 1, '2023-01-02 03:04:05');
                     INSERT INTO uploads VALUES (2, 1, '9e7d', 'notes', 'a1b2c3/9e7d', 0, '2023-02-03 00:00:00');
                     INSERT INTO uploads VALUES (3, 1, 'z1', 'epoch.txt', 'a1b2c3/z1.txt', 1, 1672628645);",
                )
                .unwrap();
        }
        let before = std::fs::read(&database).unwrap();
        let rows = read_xbackbone(&folder).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], XBackBoneRow { code: "5f8a2b".into(), filename: "diagram final.png".into(), storage_path: "a1b2c3/5f8a2b.png".into(), published: true, created_at: Some("2023-01-02 03:04:05".into()), user_code: "a1b2c3".into() });
        assert!(!rows[1].published);
        let items = xbackbone_items(&rows, "https://xbb.example.com");
        assert_eq!(items[0].created_at, Some(1_672_628_645));
        assert_eq!(items[2].created_at, Some(1_672_628_645));
        // Opened read-only: the file is as it was.
        assert_eq!(std::fs::read(&database).unwrap(), before);
        assert_eq!(storage_file(&folder, "a1b2c3/5f8a2b.png"), Some(folder.join("storage").join("a1b2c3/5f8a2b.png")));
        assert_eq!(storage_file(&folder, "../secret"), None);
        assert_eq!(storage_file(&folder, "/etc/passwd"), None);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn imports_leave_out_destinations_that_encrypt() {
        let mut destination = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://files.example.com", true);
        assert!(can_import_to(&destination));
        for mode in [crate::destinations::EncryptionMode::Link, crate::destinations::EncryptionMode::Password] {
            destination.encryption = Some(mode);
            assert!(!can_import_to(&destination));
        }
        // The old destination of a finished move has no public address.
        destination.encryption = None;
        destination.public_base_url = String::new();
        assert!(!can_import_to(&destination));
        destination.public_base_url = "https://new.example.com".into();
        assert!(can_import_to(&destination));
    }

    #[test]
    fn path_encoding_follows_the_vectors() {
        assert!(vectors()["pathEncoding"].as_str().unwrap().contains("uppercase hex"));
        assert_eq!(encode_old_path("/u/report#1.pdf"), "/u/report%231.pdf");
        assert_eq!(encode_old_path("/u/çay.txt"), "/u/%C3%A7ay.txt");
        assert_eq!(encode_old_path("/a b\"<>?`{}%~!"), "/a%20b%22%3C%3E%3F%60%7B%7D%25~!");
        assert_eq!(encode_old_url("https://cdn.safe.example.com/x9 y.zip").as_deref(), Some("https://cdn.safe.example.com/x9%20y.zip"));
        assert_eq!(encode_old_url("ftp://x/y"), None);
        assert_eq!(old_url_path("https://zip.example.com/u/a%20b.png"), "/u/a%20b.png");
        assert_eq!(old_url_path("https://zip.example.com"), "/");
        assert_eq!(url_host("https://Zip.Example.com:8443/u/a").as_deref(), Some("zip.example.com"));
    }

    #[test]
    fn addresses_dates_and_names() {
        assert_eq!(normalize_base(" Zip.Example.com/ ").as_deref(), Some("https://zip.example.com"));
        assert_eq!(normalize_base("HTTP://Files.Example.com/zipline//?x=1").as_deref(), Some("http://files.example.com/zipline"));
        assert_eq!(normalize_base("ftp://x.example.com"), None);
        assert_eq!(normalize_base(""), None);
        assert_eq!(normalize_base("https://"), None);
        assert!(sends_token_to("https://zip.example.com", "https://ZIP.example.com/api/user/files/1/raw"));
        assert!(!sends_token_to("https://safe.example.com", "https://cdn.safe.example.com/a.jpg"));
        assert!(!sends_token_to("https://safe.example.com", "http://safe.example.com/a.jpg"));
        assert_eq!(parse_service_date("2025-03-04T10:20:30.000Z"), Some(1_741_083_630));
        // Milliseconds (chibisafe v7's `.812Z`) floor to whole seconds.
        assert_eq!(parse_service_date("2026-12-09T08:00:00.812Z"), Some(1_796_803_200));
        assert_eq!(parse_service_date("2026-12-09T08:00:00.999"), Some(1_796_803_200));
        assert_eq!(parse_service_date("2023-01-02 03:04:05"), Some(1_672_628_645));
        assert_eq!(parse_service_date("soon"), None);
        assert_eq!(download_file_name("a/b\\c.png"), "a_b_c.png");
        assert_eq!(download_file_name(".."), "file");
        assert_eq!(state_file_name(ImportService::Zipline, "https://Zip.example.com", "A"), state_file_name(ImportService::Zipline, "https://zip.example.com", "A"));
        assert_ne!(state_file_name(ImportService::Zipline, "https://zip.example.com", "A"), state_file_name(ImportService::Zipline, "https://zip.example.com", "B"));
        let name = state_file_name(ImportService::Chibisafe, "https://Safe.example.com", "DEST");
        assert!(name.starts_with("import-chibisafe-") && name.ends_with(".json") && name.len() == "import-chibisafe-".len() + 16 + 5);
        use sha2::Digest;
        assert!(name.contains(&crate::util::hex(&sha2::Sha256::digest(b"https://safe.example.com\nDEST"))[..16]));
    }

    #[test]
    fn redirect_maps_match_the_vectors() {
        let entry = &vectors()["redirectMap"];
        let entries: Vec<RedirectEntry> = entry["input"].as_array().unwrap().iter().map(|line| RedirectEntry { old: line["old"].as_str().unwrap().into(), new: line["new"].as_str().unwrap().into() }).collect();
        assert_eq!(redirect_map(&entries, RedirectMapFormat::Csv), entry["csv"].as_str().unwrap());
        assert_eq!(redirect_map(&entries, RedirectMapFormat::Redirects), entry["redirects"].as_str().unwrap());
        assert_eq!(redirect_map(&entries, RedirectMapFormat::Nginx), entry["nginx"].as_str().unwrap());
    }

    #[test]
    fn redirect_map_file_names_are_kept_by_the_save_dialog() {
        let names: Vec<&str> = [RedirectMapFormat::Csv, RedirectMapFormat::Redirects, RedirectMapFormat::Nginx].iter().map(|format| format.file_name()).collect();
        assert_eq!(names, ["redirects.csv", "_redirects", "redirects.nginx.conf"]);
        // A filter's extension is the name's own, so the dialog adds none;
        // `_redirects` has no filter at all.
        for format in [RedirectMapFormat::Csv, RedirectMapFormat::Redirects, RedirectMapFormat::Nginx] {
            match format.filter() {
                Some((_, extensions)) => assert!(extensions.iter().any(|extension| format.file_name().ends_with(&format!(".{extension}"))), "{}", format.file_name()),
                None => assert!(!format.file_name().contains('.')),
            }
        }
    }

    fn zipline_items() -> (Vec<ImportItem>, Vec<ShortLink>) {
        let entry = &vectors()["zipline"];
        let mut items = Vec::new();
        for page in entry["input"]["files"].as_array().unwrap() {
            items.extend(zipline_page(page, "https://zip.example.com").0);
        }
        (items, zipline_short_links(&entry["input"]["urls"]).0)
    }

    #[test]
    fn short_links_to_an_http_old_file_url_get_its_new_link_before_the_https_check() {
        let (items, _) = zipline_items();
        let mut done = BTreeMap::new();
        done.insert("cm1a".to_string(), "https://files.example.com/2026/screen%20shot.png".to_string());
        let all = zipline_urls(&vectors()["zipline"]["input"]["urls"]);
        assert_eq!(all.len(), 3);
        let mut links = all.clone();
        links.push(ShortLink { path: "/go/old".into(), destination: "http://zip.example.com/u/Kq3x9.png".into(), views: 1 });
        let (entries, skipped) = redirect_entries_counting("https://zip.example.com", &items, &done, &links);
        let short: Vec<(&str, &str)> = entries.iter().filter(|entry| entry.old.contains("/go/")).map(|entry| (entry.old.as_str(), entry.new.as_str())).collect();
        assert_eq!(
            short,
            [
                ("https://zip.example.com/go/abc", "https://files.example.com/2026/screen%20shot.png"),
                ("https://zip.example.com/go/docs", "https://example.com/docs?a=1,2"),
                ("https://zip.example.com/go/old", "https://files.example.com/2026/screen%20shot.png"),
            ]
        );
        // Only the one to http://insecure.example.com/ is left out.
        assert_eq!(skipped, 1);
        assert_eq!(redirect_entries("https://zip.example.com", &items, &done, &links), entries);
    }

    #[test]
    fn redirects_follow_imported_files_and_short_links() {
        let (items, links) = zipline_items();
        let mut done = BTreeMap::new();
        done.insert("cm1a".to_string(), "https://files.example.com/2026/screen%20shot.png".to_string());
        // cm1b failed; cm1c is done.
        done.insert("cm1c".to_string(), "https://files.example.com/2026/%C3%A7ay.txt".to_string());
        let entries = redirect_entries("https://zip.example.com", &items, &done, &links);
        let lines: Vec<(&str, &str)> = entries.iter().map(|entry| (entry.old.as_str(), entry.new.as_str())).collect();
        assert_eq!(
            lines,
            [
                ("https://zip.example.com/u/Kq3x9.png", "https://files.example.com/2026/screen%20shot.png"),
                ("https://zip.example.com/raw/Kq3x9.png", "https://files.example.com/2026/screen%20shot.png"),
                ("https://zip.example.com/u/%C3%A7ay.txt", "https://files.example.com/2026/%C3%A7ay.txt"),
                ("https://zip.example.com/raw/%C3%A7ay.txt", "https://files.example.com/2026/%C3%A7ay.txt"),
                // The short link to an imported file goes to its new link.
                ("https://zip.example.com/go/abc", "https://files.example.com/2026/screen%20shot.png"),
                ("https://zip.example.com/go/docs", "https://example.com/docs?a=1,2"),
            ]
        );
        assert_eq!(old_hosts(&entries), ["zip.example.com"]);
        let redirects = edge_redirects(&entries, ImportService::Zipline);
        assert_eq!(redirects[0], EdgeRedirect { host: "zip.example.com".into(), path: "/u/Kq3x9.png".into(), target: "https://files.example.com/2026/screen%20shot.png".into(), source: "zipline".into() });
        assert_eq!(redirects[2].path, "/u/%C3%A7ay.txt");

        // An XBackBone file that wasn't published gets no redirect.
        let rows = vec![
            XBackBoneRow { code: "a".into(), filename: "a.png".into(), storage_path: "u/a.png".into(), published: true, created_at: None, user_code: "u".into() },
            XBackBoneRow { code: "b".into(), filename: "b".into(), storage_path: "u/b".into(), published: false, created_at: None, user_code: "u".into() },
        ];
        let items = xbackbone_items(&rows, "https://xbb.example.com");
        let done: BTreeMap<String, String> = [("a".to_string(), "https://n/a.png".to_string()), ("b".to_string(), "https://n/b".to_string())].into();
        let entries = redirect_entries("https://xbb.example.com", &items, &done, &[]);
        assert_eq!(entries.iter().map(|entry| entry.old.as_str()).collect::<Vec<_>>(), ["https://xbb.example.com/u/a", "https://xbb.example.com/u/a.png", "https://xbb.example.com/u/a/raw"]);
    }

    struct FakeTransfer {
        fails: HashSet<String>,
        seen: Mutex<Vec<String>>,
        cancel_after: Option<(usize, &'static AtomicBool)>,
    }

    impl ImportTransfer for FakeTransfer {
        async fn transfer(&self, item: &ImportItem) -> Result<Uploaded, String> {
            let mut seen = self.seen.lock().unwrap();
            seen.push(item.source_id.clone());
            if let Some((after, cancel)) = self.cancel_after {
                if seen.len() >= after {
                    cancel.store(true, Ordering::SeqCst);
                }
            }
            if self.fails.contains(&item.source_id) {
                return Err(format!("{} failed", item.source_id));
            }
            Ok(Uploaded { link: format!("https://files.example.com/{}", item.file_name), key: item.file_name.clone() })
        }
    }

    #[tokio::test]
    async fn imports_resume_skip_done_files_and_go_on_after_failures() {
        let (items, _) = zipline_items();
        let mut state = ImportState::new(ImportService::Zipline, "https://zip.example.com", "DEST");
        let saved = Mutex::new(Vec::<ImportState>::new());
        let reports = Mutex::new(Vec::<ImportProgress>::new());
        let transfer = FakeTransfer { fails: ["cm1b".to_string()].into(), seen: Mutex::new(Vec::new()), cancel_after: None };
        let cancel = AtomicBool::new(false);
        let result = run_import(&items, &mut state, &transfer, &|state| saved.lock().unwrap().push(state.clone()), &|progress| reports.lock().unwrap().push(progress), &cancel).await;
        assert_eq!(result.progress, ImportProgress { imported: 2, failed: 1, total: 3 });
        assert!(!result.cancelled);
        assert_eq!(result.failures, [ImportFailure { source_id: "cm1b".into(), file_name: "report#1.pdf".into(), message: "cm1b failed".into() }]);
        assert_eq!(state.done.get("cm1a").map(String::as_str), Some("https://files.example.com/screen shot.png"));
        assert_eq!(state.keys.get("cm1c").map(String::as_str), Some("çay.txt"));
        // Saved after each file that went up.
        assert_eq!(saved.lock().unwrap().len(), 2);
        assert_eq!(reports.lock().unwrap().last().copied(), Some(ImportProgress { imported: 2, failed: 1, total: 3 }));

        // A second run only tries what isn't done.
        let transfer = FakeTransfer { fails: HashSet::new(), seen: Mutex::new(Vec::new()), cancel_after: None };
        let result = run_import(&items, &mut state, &transfer, &|_| {}, &|_| {}, &cancel).await;
        assert_eq!(*transfer.seen.lock().unwrap(), ["cm1b"]);
        // Only that file is this run's: the two done before aren't counted.
        assert_eq!(result.progress, ImportProgress { imported: 1, failed: 0, total: 1 });
    }

    /// One state per address and target: importing the same address into
    /// A, then B, then A again skips what A already has.
    #[tokio::test]
    async fn importing_into_a_then_b_then_a_again_skips_what_a_has() {
        let (items, _) = zipline_items();
        let cancel = AtomicBool::new(false);
        let base = "https://zip.example.com";
        let folder = std::env::temp_dir().join(format!("aktar-import-aba-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let run = |target: &'static str| {
            let folder = folder.clone();
            let items = items.clone();
            let cancel = &cancel;
            async move {
                let file = StateFile::new(&folder, ImportService::Zipline, base, target);
                let mut state = resume_state(file.load(), ImportService::Zipline, base, target);
                forget_deleted(&items, &mut state, &|_| true);
                let transfer = FakeTransfer { fails: HashSet::new(), seen: Mutex::new(Vec::new()), cancel_after: None };
                run_import(&items, &mut state, &transfer, &|state| file.save(state), &|_| {}, cancel).await;
                state.finished = true;
                file.save(&state);
                let seen = transfer.seen.lock().unwrap().clone();
                seen
            }
        };
        assert_eq!(run("A").await.len(), 3);
        // B has none of them yet, so all go up again, into B.
        assert_eq!(run("B").await.len(), 3);
        // A's state is still there: nothing goes up twice.
        assert!(run("A").await.is_empty());
        assert_eq!(StateFile::new(&folder, ImportService::Zipline, base, "A").load().unwrap().target_id, "A");
        assert_eq!(StateFile::new(&folder, ImportService::Zipline, base, "B").load().unwrap().done.len(), 3);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[tokio::test]
    async fn importing_again_skips_files_still_in_history_and_reimports_deleted_ones() {
        let (items, _) = zipline_items();
        let cancel = AtomicBool::new(false);
        let mut state = ImportState::new(ImportService::Zipline, "https://zip.example.com", "DEST");
        let first = FakeTransfer { fails: HashSet::new(), seen: Mutex::new(Vec::new()), cancel_after: None };
        assert_eq!(forget_deleted(&items, &mut state, &|_| true), 0);
        run_import(&items, &mut state, &first, &|_| {}, &|_| {}, &cancel).await;
        assert_eq!(first.seen.lock().unwrap().len(), 3);
        state.counted.push("cm1a".into());

        // Every record still in history: nothing goes up again.
        let mut again = state.clone();
        assert_eq!(forget_deleted(&items, &mut again, &|_| true), 3);
        let second = FakeTransfer { fails: HashSet::new(), seen: Mutex::new(Vec::new()), cancel_after: None };
        let reports = Mutex::new(Vec::<ImportProgress>::new());
        let result = run_import(&items, &mut again, &second, &|_| {}, &|progress| reports.lock().unwrap().push(progress), &cancel).await;
        assert!(second.seen.lock().unwrap().is_empty());
        // Nothing to do: no "3 of 3" progress, straight to the summary.
        assert_eq!(result.progress, ImportProgress { imported: 0, failed: 0, total: 0 });
        assert!(reports.lock().unwrap().is_empty());
        assert_eq!(again, state);

        // The record of the first file was deleted: only it goes up again,
        // its entries replaced; its views aren't sent twice.
        let deleted = state.keys["cm1a"].clone();
        let mut third = state.clone();
        third.keys.insert("gone".into(), "gone.png".into());
        third.done.insert("gone".into(), "https://files.example.com/gone.png".into());
        assert_eq!(forget_deleted(&items, &mut third, &|key| key != deleted), 2);
        assert!(!third.done.contains_key("cm1a") && !third.keys.contains_key("cm1a"));
        // A done id the service no longer lists is left alone.
        assert!(third.done.contains_key("gone"));
        let transfer = FakeTransfer { fails: HashSet::new(), seen: Mutex::new(Vec::new()), cancel_after: None };
        run_import(&items, &mut third, &transfer, &|_| {}, &|_| {}, &cancel).await;
        assert_eq!(*transfer.seen.lock().unwrap(), ["cm1a"]);
        assert_eq!(third.keys["cm1a"], deleted);
        assert_eq!(third.counted, ["cm1a"]);
        assert!(stat_items(&items, &third).iter().all(|(_, id)| id != "cm1a"));

        // A done id without a key can't be found in history: imported again.
        let mut keyless = state.clone();
        keyless.keys.insert("cm1b".into(), String::new());
        assert_eq!(forget_deleted(&items, &mut keyless, &|_| true), 2);
        assert!(!keyless.done.contains_key("cm1b"));
    }

    #[tokio::test]
    async fn cancel_stops_before_the_next_file() {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        let (items, _) = zipline_items();
        let mut state = ImportState::new(ImportService::Zipline, "https://zip.example.com", "DEST");
        let transfer = FakeTransfer { fails: HashSet::new(), seen: Mutex::new(Vec::new()), cancel_after: Some((1, &CANCEL)) };
        let result = run_import(&items, &mut state, &transfer, &|_| {}, &|_| {}, &CANCEL).await;
        assert!(result.cancelled);
        assert_eq!(*transfer.seen.lock().unwrap(), ["cm1a"]);
        assert_eq!(result.progress, ImportProgress { imported: 1, failed: 0, total: 3 });
        // A file stopped by Cancel isn't counted as failed.
        CANCEL.store(false, Ordering::SeqCst);
        let mut state = ImportState::new(ImportService::Zipline, "https://zip.example.com", "DEST");
        let transfer = FakeTransfer { fails: ["cm1a".to_string()].into(), seen: Mutex::new(Vec::new()), cancel_after: Some((1, &CANCEL)) };
        let result = run_import(&items, &mut state, &transfer, &|_| {}, &|_| {}, &CANCEL).await;
        assert!(result.cancelled && result.failures.is_empty());
    }

    #[test]
    fn states_read_leniently_and_resume_only_the_same_import() {
        let mut state = ImportState::new(ImportService::Xbackbone, "https://xbb.example.com", "DEST");
        state.done.insert("a".into(), "https://n/a".into());
        state.keys.insert("a".into(), "a.png".into());
        state.counted.push("a".into());
        let bytes = serde_json::to_vec(&state).unwrap();
        let written: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(written, json!({ "service": "xbackbone", "base": "https://xbb.example.com", "targetId": "DEST", "done": { "a": "https://n/a" }, "keys": { "a": "a.png" }, "counted": ["a"] }));
        assert_eq!(decode_state(&bytes), Some(state.clone()));
        // An older state without keys or counted, and stray values.
        let older = decode_state(br#"{"service":"zipline","base":"https://z","targetId":"T","done":{"x":"https://n/x","y":5}}"#).unwrap();
        assert_eq!((older.done.len(), older.keys.len(), older.counted.len()), (1, 0, 0));
        assert_eq!(decode_state(br#"{"service":"imgur","base":"https://z","targetId":"T"}"#), None);
        assert_eq!(decode_state(b"nope"), None);
        // Another target starts over.
        assert_eq!(resume_state(Some(state.clone()), ImportService::Xbackbone, "https://xbb.example.com", "DEST"), state);
        assert!(resume_state(Some(state.clone()), ImportService::Xbackbone, "https://xbb.example.com", "OTHER").done.is_empty());
        assert!(resume_state(Some(state), ImportService::Zipline, "https://xbb.example.com", "DEST").done.is_empty());

        let folder = std::env::temp_dir().join(format!("aktar-import-state-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = StateFile::new(&folder, ImportService::Zipline, "https://zip.example.com", "DEST");
        assert_eq!(file.load(), None);
        let state = ImportState::new(ImportService::Zipline, "https://zip.example.com", "DEST");
        file.save(&state);
        assert!(folder.join(state_file_name(ImportService::Zipline, "https://zip.example.com", "DEST")).is_file());
        assert_eq!(file.load(), Some(state));
        // A finished import's state says so, and reads back as finished.
        let mut finished = ImportState::new(ImportService::Zipline, "https://z", "T");
        finished.finished = true;
        assert_eq!(serde_json::to_value(&finished).unwrap()["finished"], json!(true));
        assert!(decode_state(br#"{"service":"zipline","base":"https://z","targetId":"T","done":{},"finished":true}"#).unwrap().finished);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[derive(Default)]
    struct FakeEdge {
        redirects: Mutex<Vec<usize>>,
        stats: Mutex<Vec<Vec<EdgeStat>>>,
        fail_stats: bool,
    }

    impl EdgeImportSink for FakeEdge {
        async fn put_redirects(&self, items: &[EdgeRedirect]) -> Result<(), String> {
            self.redirects.lock().unwrap().push(items.len());
            Ok(())
        }
        async fn import_stats(&self, items: &[EdgeStat]) -> Result<(), String> {
            if self.fail_stats {
                return Err("Aktar Edge can’t be reached right now.".into());
            }
            self.stats.lock().unwrap().push(items.to_vec());
            Ok(())
        }
    }

    #[tokio::test]
    async fn redirects_go_in_batches_and_views_only_once() {
        // 1,201 files, every other one with views.
        let items: Vec<ImportItem> = (0..1201)
            .map(|index| ImportItem {
                source_id: format!("f{index}"),
                file_name: format!("f{index}.png"),
                size: None,
                content_type: None,
                created_at: None,
                views: Some(if index % 2 == 0 { 3 } else { 0 }),
                download: Download::Url(format!("https://zip.example.com/api/user/files/f{index}/raw")),
                published: None,
                old_urls: vec![format!("https://zip.example.com/u/f{index}.png")],
            })
            .collect();
        let mut state = ImportState::new(ImportService::Zipline, "https://zip.example.com", "DEST");
        for item in &items {
            state.done.insert(item.source_id.clone(), format!("https://files.example.com/{}", item.file_name));
            state.keys.insert(item.source_id.clone(), item.file_name.clone());
        }
        let entries = redirect_entries("https://zip.example.com", &items, &state.done, &[]);
        let edge = FakeEdge::default();
        let saves = Mutex::new(0);
        let sent = send_to_edge(&entries, &items, &mut state, &edge, &|_| *saves.lock().unwrap() += 1).await.unwrap();
        assert_eq!(sent, (1201, 601));
        assert_eq!(*edge.redirects.lock().unwrap(), [1000, 201]);
        let stats = edge.stats.lock().unwrap().clone();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0][0], EdgeStat { key: "f0.png".into(), views: 3, downloads: 0 });
        assert_eq!(state.counted.len(), 601);
        assert_eq!(*saves.lock().unwrap(), 1);

        // A second run sends the redirects again but no views.
        let again = FakeEdge::default();
        assert_eq!(send_to_edge(&entries, &items, &mut state, &again, &|_| {}).await.unwrap(), (1201, 0));
        assert!(again.stats.lock().unwrap().is_empty());
        assert_eq!(again.redirects.lock().unwrap().len(), 2);

        // Counts that don't go through stay to send.
        let mut fresh = ImportState { counted: Vec::new(), ..state.clone() };
        let failing = FakeEdge { fail_stats: true, ..FakeEdge::default() };
        assert!(send_to_edge(&entries, &items, &mut fresh, &failing, &|_| {}).await.is_err());
        assert!(fresh.counted.is_empty());
    }

    #[tokio::test]
    async fn the_admin_client_sends_redirects_and_stats() {
        use crate::storage::test_server::{requests, serve, Reply};
        let (base, log) = serve(|request| match request.path() {
            "/_aktar/v1/admin/redirects" => Reply::json(200, r#"{"saved":1}"#),
            "/_aktar/v1/admin/stats/import" => Reply::json(200, r#"{"imported":1}"#),
            _ => Reply::json(404, r#"{"error":"No such admin endpoint."}"#),
        })
        .await;
        let admin = super::super::admin::Admin::new(&base, "edge_secret-key-for-tests").unwrap();
        let redirect = EdgeRedirect { host: "zip.example.com".into(), path: "/u/a.png".into(), target: "https://files.example.com/a.png".into(), source: "zipline".into() };
        assert_eq!(admin.put_redirects(std::slice::from_ref(&redirect)).await.unwrap(), 1);
        assert_eq!(admin.import_stats(&[EdgeStat { key: "a.png".into(), views: 12, downloads: 0 }]).await.unwrap(), 1);
        let sent = requests(&log);
        assert_eq!((sent[0].method.as_str(), sent[0].json()), ("PUT", json!({ "items": [{ "host": "zip.example.com", "path": "/u/a.png", "target": "https://files.example.com/a.png", "source": "zipline" }] })));
        assert_eq!((sent[1].method.as_str(), sent[1].json()), ("POST", json!({ "items": [{ "key": "a.png", "views": 12, "downloads": 0 }] })));
        assert!(sent.iter().all(|request| request.header("authorization") == Some("Bearer edge_secret-key-for-tests")));
    }
}
