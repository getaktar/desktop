//! Aktar Edge (the Mac repo's docs/aktar-edge.md): an optional Cloudflare
//! Worker in the user's own account, in front of the bucket a destination
//! uploads to. Without it nothing here runs and the destination works as
//! before.
//!
//! - `installer`: setting it up, updating and removing it with a pasted
//!   Cloudflare API token (never kept), and the multipart body the Worker
//!   is uploaded with.
//! - `admin`: the Worker's own API, with the edge key as the bearer token.
//! - `stats`: views, downloads and the first view of uploads (E1).
//! - `events`: the notifications made from the Worker's events (E1).
//! - `links`: download limits and one-time links (E2), and the Edge links
//!   made on this PC for each upload.
//! - `feedback`: comments and reactions on share pages (E4).
//! - `moving`: Move and Keep Links, and Edge on a non-R2 destination (O4).
//! - `service_import`: Import from Zipline, XBackBone and chibisafe, old
//!   links redirected (N4); `import_commands` wires it to the app.
//! - `commands`: what the windows call.
//!
//! The Worker is the `getaktar/edge` repository's `dist/aktar-edge.mjs`,
//! copied byte for byte into `resources/aktar-edge.mjs`; a test checks it
//! against `docs/edge-vectors.json`.

pub mod admin;
pub mod cleanups;
pub mod commands;
pub mod events;
pub mod feedback;
pub mod import_commands;
pub mod installer;
pub mod links;
pub mod moving;
pub mod service_import;
pub mod stats;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::destinations::DestinationConfig;

/// The Worker this app sets up and updates to.
pub const WORKER_SCRIPT: &str = include_str!("../../resources/aktar-edge.mjs");
/// Its version and the compatibility date it's uploaded with, as the
/// vectors have them (`worker.version`, `worker.compatibilityDate`).
pub const WORKER_VERSION: &str = "1.0.0";
pub const COMPATIBILITY_DATE: &str = "2026-12-01";
/// The module's name in the upload.
pub const MAIN_MODULE: &str = "aktar-edge.mjs";
/// What `/_aktar/v1/info` says it is.
pub const APP_NAME: &str = "aktar-edge";

/// How the Worker is reached (docs/aktar-edge.md, "Where it runs").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EdgeMode {
    /// A Workers route on the destination's own domain: every link goes
    /// through the Worker.
    Route,
    /// `aktar-edge-<bucket>.<subdomain>.workers.dev`: only links made
    /// through Edge do.
    WorkersDev,
}

/// Which events the app turns into notifications; a field left out is on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeNotify {
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_bool")]
    pub first_view: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_bool")]
    pub limit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_bool")]
    pub comments: Option<bool>,
}

impl EdgeNotify {
    pub fn first_view(&self) -> bool {
        self.first_view != Some(false)
    }

    pub fn limit(&self) -> bool {
        self.limit != Some(false)
    }

    pub fn comments(&self) -> bool {
        self.comments != Some(false)
    }

    /// The Worker's `notifyKinds` for these toggles.
    pub fn kinds(&self) -> Vec<&'static str> {
        let mut kinds = Vec::new();
        if self.first_view() {
            kinds.push(events::FIRST_VIEW);
        }
        if self.limit() {
            kinds.push(events::LIMIT_REACHED);
        }
        if self.comments() {
            kinds.push(events::COMMENT);
        }
        kinds
    }
}

/// A destination's `edge` object in destinations.json and the transfer
/// payload. Keys this version doesn't know (from a newer app) are kept as
/// they are, so saving here doesn't drop them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeSettings {
    /// The Edge base, without a trailing slash.
    pub url: String,
    /// One this version doesn't know reads as workers.dev, which claims
    /// the least (normal links aren't counted).
    #[serde(default = "default_mode", deserialize_with = "lenient_mode")]
    pub mode: EdgeMode,
    pub account_id: String,
    pub worker: String,
    pub database_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turnstile_site_key: Option<String>,
    /// The version `/_aktar/v1/info` last said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_notify")]
    pub notify: Option<EdgeNotify>,
    /// New share pages get comments and reactions (E4).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_bool")]
    pub comments: Option<bool>,
    /// The default long link for the destination's copied link (E3).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_u32")]
    pub link_days: Option<u32>,
    /// Routes made by Add <old host> to Edge (N4) for another service's
    /// old host, on the same Worker; Remove Edge deletes them too.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_hosts")]
    pub hosts: Option<Vec<EdgeHost>>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// A Workers route for an old host on the destination's Worker (N4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeHost {
    pub host: String,
    pub zone_id: String,
    pub route_id: String,
}

/// `hosts`, leniently: entries without a host, zone or route are left
/// out, and none left reads as no list.
fn lenient_hosts<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<EdgeHost>>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let hosts: Vec<EdgeHost> = value
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<EdgeHost>(entry).ok())
        .collect();
    Ok(clean_hosts(hosts))
}

/// Hosts lowercased with plain ids, one route per host; None when none is
/// left.
fn clean_hosts(hosts: Vec<EdgeHost>) -> Option<Vec<EdgeHost>> {
    let plain = |text: &str| !text.is_empty() && text.len() <= 128 && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    let mut kept: Vec<EdgeHost> = Vec::new();
    for mut entry in hosts {
        entry.host = entry.host.trim().to_ascii_lowercase();
        let host_ok = !entry.host.is_empty() && entry.host.len() <= 253 && entry.host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.');
        if !host_ok || !plain(&entry.zone_id) || !plain(&entry.route_id) {
            continue;
        }
        kept.retain(|existing| existing.host != entry.host);
        kept.push(entry);
    }
    (!kept.is_empty()).then_some(kept)
}

/// The hosts with `added` in them, in place of an earlier route for the
/// same host.
pub fn with_edge_host(hosts: Option<Vec<EdgeHost>>, added: EdgeHost) -> Option<Vec<EdgeHost>> {
    let mut list = hosts.unwrap_or_default();
    list.push(added);
    clean_hosts(list)
}

fn default_mode() -> EdgeMode {
    EdgeMode::WorkersDev
}

fn lenient_mode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<EdgeMode, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()).unwrap_or(EdgeMode::WorkersDev))
}

fn lenient_bool<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| value.as_bool()))
}

fn lenient_u32<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| value.as_u64()).and_then(|days| u32::try_from(days).ok()))
}

fn lenient_notify<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<EdgeNotify>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

impl EdgeSettings {
    pub fn notify(&self) -> EdgeNotify {
        self.notify.clone().unwrap_or_default()
    }

    /// Settings that can't be right are dropped: the URL must be an https
    /// address (kept without a trailing slash), and the names plain.
    pub fn sanitized(mut self) -> Option<Self> {
        self.url = self.url.trim().trim_end_matches('/').to_string();
        let parsed = url::Url::parse(&self.url).ok()?;
        if parsed.scheme() != "https" || parsed.host_str().is_none_or(str::is_empty) {
            return None;
        }
        let plain = |text: &str| !text.is_empty() && text.len() <= 128 && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        self.account_id = self.account_id.trim().to_string();
        self.worker = self.worker.trim().to_string();
        self.database_id = self.database_id.trim().to_string();
        if !plain(&self.account_id) || !plain(&self.worker) || !plain(&self.database_id) {
            return None;
        }
        self.zone_id = self.zone_id.take().map(|id| id.trim().to_string()).filter(|id| plain(id));
        self.route_id = self.route_id.take().map(|id| id.trim().to_string()).filter(|id| plain(id));
        self.turnstile_site_key = self.turnstile_site_key.take().filter(|key| plain(key));
        self.version = self.version.take().filter(|version| parse_version(version).is_some());
        if self.notify.as_ref().is_some_and(|notify| *notify == EdgeNotify::default()) {
            self.notify = None;
        }
        if self.link_days.is_some_and(|days| days != 30 && days != 365) {
            self.link_days = None;
        }
        self.hosts = self.hosts.take().and_then(clean_hosts);
        Some(self)
    }
}

/// Whether the setup is offered: Cloudflare R2 with its account id, or
/// another S3-compatible destination whose public links are on a domain
/// of its own (O4, `moving::setup_option`). Only S3-compatible
/// destinations keep an `edge` object (`sanitize`).
pub fn can_set_up(destination: &DestinationConfig) -> bool {
    matches!(moving::setup_option(destination), Some(moving::SetupOption::R2 | moving::SetupOption::S3))
}

/// Why the setup isn't offered, for the commands that refuse it.
pub fn cannot_set_up_message(destination: &DestinationConfig) -> String {
    match moving::setup_option(destination) {
        Some(moving::SetupOption::Unavailable(reason)) => reason,
        _ => crate::t!("Aktar Edge needs a Cloudflare R2 destination."),
    }
}

// MARK: - Names

/// `aktar-edge-<bucket>`: lowercase, every run of other characters than
/// a-z and 0-9 one hyphen, cut to 63 characters, no trailing hyphen. The
/// database has the same name.
pub fn worker_name(bucket: &str) -> String {
    let mut name = String::from("aktar-edge-");
    let mut hyphen = true;
    for character in bucket.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            name.push(character);
            hyphen = false;
        } else if !hyphen {
            name.push('-');
            hyphen = true;
        }
    }
    name.truncate(63);
    while name.ends_with('-') {
        name.pop();
    }
    name
}

// MARK: - The edge key

/// A new edge key: `edge_` and 32 random bytes, base64url without padding.
pub fn new_edge_key() -> String {
    let mut bytes = [0u8; 32];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    format!("edge_{}", URL_SAFE_NO_PAD.encode(bytes))
}

/// Whether a key from a transfer or the store looks like one.
pub fn is_edge_key(key: &str) -> bool {
    key.len() >= 16 && key.len() <= 200 && key.starts_with("edge_") && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    use hmac::{KeyInit, Mac};
    let mut mac = <hmac::Hmac<sha2::Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(message);
    let mut out = [0u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

/// The key long private links are signed with (E3).
pub fn link_key(edge_key: &str) -> [u8; 32] {
    hmac_sha256(edge_key.as_bytes(), b"aktar-edge-link-key-v1")
}

/// A long private link's token for `key`, valid until `expires` (Unix
/// seconds), made on the device: `payload.sig`.
pub fn link_token(edge_key: &str, key: &str, expires: i64) -> String {
    let json = serde_json::json!({ "k": key, "x": expires }).to_string();
    let payload = URL_SAFE_NO_PAD.encode(json.as_bytes());
    let signature = hmac_sha256(&link_key(edge_key), format!("aktar-edge-link-v1:{payload}").as_bytes());
    format!("{payload}.{}", URL_SAFE_NO_PAD.encode(&signature[..16]))
}

/// The long private link itself: the token and the file's name.
pub fn link_url(edge: &EdgeSettings, edge_key: &str, key: &str, expires: i64) -> String {
    let name = key.rsplit('/').next().unwrap_or(key);
    format!("{}/_aktar/s/{}/{}", edge.url, link_token(edge_key, key, expires), encode_component(name))
}

// MARK: - Long private links (E3)

/// The latest a long link may end: the year 2100's last second, plus the
/// most a local time zone is ahead of UTC (a date picked "until" ends at
/// 23:59:59 local time).
pub const LATEST_EXPIRY: i64 = 4_133_980_799 + 14 * 3600;
/// Presigned links end after 7 days at most; longer ones need Edge.
pub const PRESIGNED_MAX_SECONDS: u64 = 604_800;

/// Whether `expires` (Unix seconds) is one a long link may have: at least
/// a minute from `now`, by the year 2100.
pub fn valid_expiry(expires: i64, now: i64) -> bool {
    expires >= now + 60 && expires <= LATEST_EXPIRY
}

/// The destination's long link default (30 or 365 days) when its uploads
/// copy one: Edge with `linkDays` on a destination that makes temporary
/// links.
pub fn link_days(destination: &DestinationConfig) -> Option<u32> {
    destination.edge.as_ref().and_then(|edge| edge.link_days).filter(|_| destination.capabilities().temporary_links)
}

/// The long link an upload copies on a destination set to one, and when
/// it ends (Unix seconds); none without Edge, `linkDays` or the edge key
/// here (the upload then copies the 7-day temporary link it falls back to).
pub fn long_link_for(destination: &DestinationConfig, key: &str) -> Option<(String, i64)> {
    let days = link_days(destination)?;
    let (edge, edge_key) = edge_with_key(destination)?;
    let expires = crate::util::now_millis() / 1000 + i64::from(days) * 86_400;
    Some((link_url(&edge, &edge_key, key, expires), expires))
}

/// Whether `link` is a long link on the destination's Edge.
pub fn is_long_link(destination: &DestinationConfig, link: &str) -> bool {
    destination.edge.as_ref().is_some_and(|edge| link.starts_with(&format!("{}/_aktar/s/", edge.url)))
}

/// As JavaScript's encodeURIComponent.
pub fn encode_component(text: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(text, SET).to_string()
}

// MARK: - Versions

/// `major.minor.patch`, anything after a `-` or `+` left out.
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.trim().split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
    let version = (parts.next()??, parts.next().unwrap_or(Some(0))?, parts.next().unwrap_or(Some(0))?);
    parts.next().is_none().then_some(version)
}

/// How the deployed Worker compares with the bundled one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum VersionState {
    UpToDate,
    /// The bundled Worker is newer: Update Edge.
    UpdateAvailable,
    /// The deployed one is newer than this app knows: never downgraded.
    NewerThanApp,
    Unknown,
}

pub fn version_state(deployed: Option<&str>) -> VersionState {
    let (Some(deployed), Some(bundled)) = (deployed.and_then(parse_version), parse_version(WORKER_VERSION)) else {
        return VersionState::Unknown;
    };
    match bundled.cmp(&deployed) {
        std::cmp::Ordering::Equal => VersionState::UpToDate,
        std::cmp::Ordering::Greater => VersionState::UpdateAvailable,
        std::cmp::Ordering::Less => VersionState::NewerThanApp,
    }
}

// MARK: - Where it's kept

/// The destination's Edge with its key from the credential store, when
/// both are there.
pub fn edge_with_key(destination: &DestinationConfig) -> Option<(EdgeSettings, String)> {
    let edge = destination.edge.clone()?;
    let key = crate::credentials::load_edge_key(&destination.id)?;
    Some((edge, key))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn vectors() -> serde_json::Value {
        serde_json::from_str(include_str!("../../../docs/edge-vectors.json")).unwrap()
    }

    pub fn sample() -> EdgeSettings {
        EdgeSettings {
            url: "https://files.example.com".into(),
            mode: EdgeMode::Route,
            account_id: "0123456789abcdef0123456789abcdef".into(),
            worker: "aktar-edge-aktar".into(),
            database_id: "11111111-2222-3333-4444-555555555555".into(),
            zone_id: Some("fedcba9876543210fedcba9876543210".into()),
            route_id: Some("route1".into()),
            turnstile_site_key: None,
            version: Some("1.0.0".into()),
            notify: None,
            comments: None,
            link_days: None,
            hosts: None,
            other: Default::default(),
        }
    }

    #[test]
    fn the_bundled_worker_is_the_one_in_the_vectors() {
        use sha2::Digest;
        let vectors = vectors();
        let worker = &vectors["worker"];
        assert_eq!(crate::util::hex(&sha2::Sha256::digest(WORKER_SCRIPT.as_bytes())), worker["sha256"].as_str().unwrap());
        assert_eq!(WORKER_SCRIPT.len() as u64, worker["bytes"].as_u64().unwrap());
        assert_eq!(WORKER_VERSION, worker["version"].as_str().unwrap());
        assert_eq!(COMPATIBILITY_DATE, worker["compatibilityDate"].as_str().unwrap());
    }

    #[test]
    fn names_match_the_vectors() {
        for entry in vectors()["names"].as_array().unwrap() {
            let name = worker_name(entry["bucket"].as_str().unwrap());
            assert_eq!(name, entry["worker"].as_str().unwrap());
            assert_eq!(name, entry["database"].as_str().unwrap());
        }
    }

    #[test]
    fn links_match_the_vectors() {
        let vectors = vectors();
        let edge_key = vectors["edgeKey"].as_str().unwrap();
        assert_eq!(crate::util::hex(&link_key(edge_key)), vectors["linkKeyHex"].as_str().unwrap());
        let edge = sample();
        for link in vectors["links"].as_array().unwrap() {
            let key = link["key"].as_str().unwrap();
            let expires = link["expires"].as_i64().unwrap();
            assert_eq!(serde_json::json!({ "k": key, "x": expires }).to_string(), link["json"].as_str().unwrap());
            assert_eq!(link_token(edge_key, key, expires), link["token"].as_str().unwrap());
            assert!(link["token"].as_str().unwrap().starts_with(link["payload"].as_str().unwrap()));
            assert!(link["token"].as_str().unwrap().ends_with(link["sig"].as_str().unwrap()));
            assert_eq!(link_url(&edge, edge_key, key, expires), link["url"].as_str().unwrap());
        }
    }

    #[test]
    fn edge_keys() {
        let key = new_edge_key();
        assert_eq!(key.len(), 48);
        assert!(is_edge_key(&key));
        assert_ne!(key, new_edge_key());
        assert!(is_edge_key(vectors()["edgeKey"].as_str().unwrap()));
        assert!(!is_edge_key("edge_a b"));
        assert!(!is_edge_key("key_0000000000000000000"));
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.10"), Some((1, 10, 0)));
        assert_eq!(parse_version("2.0.0-beta.1"), Some((2, 0, 0)));
        assert_eq!(parse_version("x"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(version_state(Some("1.0.0")), VersionState::UpToDate);
        assert_eq!(version_state(Some("0.9.9")), VersionState::UpdateAvailable);
        assert_eq!(version_state(Some("1.0.1")), VersionState::NewerThanApp);
        assert_eq!(version_state(None), VersionState::Unknown);
    }

    #[test]
    fn settings_read_leniently_and_keep_unknown_keys() {
        let edge: EdgeSettings = serde_json::from_value(serde_json::json!({
            "url": "https://files.example.com/",
            "mode": "somethingNew",
            "accountId": "acc",
            "worker": "aktar-edge-aktar",
            "databaseId": "db",
            "notify": { "firstView": false, "limit": "yes" },
            "comments": "no",
            "linkDays": 30,
            "futureThing": { "a": 1 }
        }))
        .unwrap();
        assert_eq!(edge.mode, EdgeMode::WorkersDev);
        assert!(!edge.notify().first_view() && edge.notify().limit() && edge.notify().comments());
        assert_eq!(edge.notify().kinds(), ["limit_reached", "comment"]);
        assert_eq!(edge.comments, None);
        let edge = edge.sanitized().unwrap();
        assert_eq!(edge.url, "https://files.example.com");
        let written = serde_json::to_value(&edge).unwrap();
        assert_eq!(written["futureThing"]["a"], 1);
        assert_eq!(written["linkDays"], 30);
        assert!(written.get("zoneId").is_none());
        // Not https, or no names: dropped.
        assert!(EdgeSettings { url: "http://files.example.com".into(), ..sample() }.sanitized().is_none());
        assert!(EdgeSettings { worker: "a/b".into(), ..sample() }.sanitized().is_none());
    }

    #[test]
    fn extra_hosts_round_trip_and_read_leniently() {
        let edge: EdgeSettings = serde_json::from_value(serde_json::json!({
            "url": "https://files.example.com", "mode": "route", "accountId": "acc", "worker": "aktar-edge-aktar", "databaseId": "db",
            "hosts": [
                { "host": "Zip.Example.com", "zoneId": "zone2", "routeId": "r2" },
                { "host": "bad host", "zoneId": "z", "routeId": "r" },
                { "host": "x.example.com" },
                5
            ]
        }))
        .unwrap();
        assert_eq!(edge.hosts, Some(vec![EdgeHost { host: "zip.example.com".into(), zone_id: "zone2".into(), route_id: "r2".into() }]));
        let written = serde_json::to_value(edge.clone().sanitized().unwrap()).unwrap();
        assert_eq!(written["hosts"], serde_json::json!([{ "host": "zip.example.com", "zoneId": "zone2", "routeId": "r2" }]));
        // An older file without it, or with nothing usable, has none.
        let plain: EdgeSettings = serde_json::from_value(serde_json::json!({ "url": "https://f.example.com", "accountId": "a", "worker": "w", "databaseId": "d", "hosts": "no" })).unwrap();
        assert_eq!(plain.hosts, None);
        assert!(serde_json::to_value(&plain).unwrap().get("hosts").is_none());
        // Adding the same host again replaces its route.
        let hosts = with_edge_host(edge.hosts.clone(), EdgeHost { host: "ZIP.example.com".into(), zone_id: "zone2".into(), route_id: "r3".into() });
        assert_eq!(hosts.as_ref().map(|hosts| hosts[0].route_id.as_str()), Some("r3"));
        assert_eq!(with_edge_host(hosts, EdgeHost { host: "old.example.org".into(), zone_id: "z9".into(), route_id: "r9".into() }).unwrap().len(), 2);
    }

    #[test]
    fn long_links_need_edge_and_link_days() {
        let mut destination = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://files.example.com", true);
        assert_eq!(link_days(&destination), None);
        destination.edge = Some(sample());
        assert_eq!(link_days(&destination), None);
        destination.edge = Some(EdgeSettings { link_days: Some(30), ..sample() });
        assert_eq!(link_days(&destination), Some(30));
        assert!(is_long_link(&destination, "https://files.example.com/_aktar/s/abc.def/a.png"));
        assert!(!is_long_link(&destination, "https://files.example.com/a.png"));
        // Up to the year 2100, at least a minute away.
        let now = 1_800_000_000;
        assert!(valid_expiry(now + 60, now));
        assert!(!valid_expiry(now + 59, now));
        assert!(valid_expiry(4_133_980_799, now));
        assert!(!valid_expiry(4_134_100_000, now));
    }

    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(encode_component("Rapor Ekim 2026.pdf"), "Rapor%20Ekim%202026.pdf");
        assert_eq!(encode_component("a/b?c&d(e)!'*~"), "a%2Fb%3Fc%26d(e)!'*~");
        assert_eq!(encode_component("日本語"), "%E6%97%A5%E6%9C%AC%E8%AA%9E");
    }
}
