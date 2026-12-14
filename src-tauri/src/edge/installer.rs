//! Setting up, updating and removing Aktar Edge (docs/aktar-edge.md, E0)
//! with a Cloudflare API token the user pastes each time, from the same
//! kind of template link as Set Up Cloudflare R2 (`cloudflare_setup`). The
//! token is used for these requests and then forgotten; day to day the
//! app talks to the Worker with the edge key only.
//!
//! A step that fails leaves what was made before it: running the setup
//! again reuses the database and overwrites the script.

use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use super::{admin, worker_name, EdgeMode, EdgeSettings, COMPATIBILITY_DATE, MAIN_MODULE, WORKER_SCRIPT};
use crate::cloudflare_setup::{Account, Zone};
use crate::destinations::DestinationConfig;
use crate::t;

/// The Cloudflare page that makes the token, with what Edge needs chosen:
/// Workers scripts and routes, D1, R2 (so it also sets up R2: a superset
/// of `cloudflare_setup::token_url`), zone read and Turnstile. The
/// dashboard drops keys it doesn't know, so Turnstile is optional.
pub fn token_url() -> String {
    let permissions = r#"[{"key":"workers_scripts","type":"edit"},{"key":"workers_routes","type":"edit"},{"key":"d1","type":"edit"},{"key":"workers_r2","type":"edit"},{"key":"zone","type":"read"},{"key":"turnstile","type":"edit"}]"#;
    url::Url::parse_with_params(
        "https://dash.cloudflare.com/profile/api-tokens",
        [("permissionGroupKeys", permissions), ("accountId", "*"), ("zoneId", "all"), ("name", "Aktar Edge")],
    )
    .map(String::from)
    .unwrap_or_default()
}

/// Where workers.dev is turned on, when the account has no subdomain yet.
pub const WORKERS_DASHBOARD: &str = "https://dash.cloudflare.com/?to=/:account/workers-and-pages";

// MARK: - Progress

/// The steps the setup sheet lists, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    Database,
    Worker,
    Reach,
    Turnstile,
    Check,
    Save,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StageState {
    Running,
    Done,
    Failed,
    Skipped,
}

pub type Progress<'a> = &'a (dyn Fn(Stage, StageState) + Send + Sync);

/// Runs `step` as `stage`, saying when it starts, ends or fails.
async fn stage<T>(progress: Progress<'_>, stage: Stage, step: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    progress(stage, StageState::Running);
    let result = step.await;
    progress(stage, if result.is_ok() { StageState::Done } else { StageState::Failed });
    result
}

// MARK: - Cloudflare

/// A failed request: Cloudflare's own messages, and the HTTP status.
#[derive(Debug, Clone)]
pub struct CallError {
    pub status: Option<u16>,
    pub message: String,
}

impl From<CallError> for String {
    fn from(error: CallError) -> Self {
        error.message
    }
}

enum Body {
    None,
    Json(Value),
    Multipart { boundary: String, bytes: Vec<u8> },
}

/// Cloudflare's API with the pasted token. The token only goes into the
/// Authorization header, never into a message.
pub struct Cloudflare {
    api: String,
    token: String,
    client: reqwest::Client,
}

impl Cloudflare {
    pub fn new(token: &str) -> Result<Self, String> {
        Self::with_api(crate::cloudflare::API, token)
    }

    pub fn with_api(api: &str, token: &str) -> Result<Self, String> {
        // Uploading the Worker can take longer than the usual requests.
        let client = crate::http::client_builder().timeout(Duration::from_secs(60)).build().map_err(|error| error.to_string())?;
        Ok(Self { api: api.trim_end_matches('/').to_string(), token: token.trim().to_string(), client })
    }

    async fn call(&self, method: reqwest::Method, path: &str, body: Body) -> Result<Value, CallError> {
        let mut request = self.client.request(method, format!("{}/{path}", self.api)).bearer_auth(&self.token);
        request = match body {
            Body::None => request,
            Body::Json(value) => request.header("Content-Type", "application/json").body(value.to_string()),
            Body::Multipart { boundary, bytes } => request.header("Content-Type", format!("multipart/form-data; boundary={boundary}")).body(bytes),
        };
        let response = request
            .send()
            .await
            .map_err(|error| CallError { status: None, message: t!("Cloudflare didn’t answer. {0}", error.without_url()) })?;
        let status = response.status().as_u16();
        crate::cloudflare::result(response)
            .await
            .map_err(|message| CallError { status: Some(status), message: message.unwrap_or_else(|| t!("Cloudflare refused the request.")) })
    }

    async fn get(&self, path: &str) -> Result<Value, CallError> {
        self.call(reqwest::Method::GET, path, Body::None).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, CallError> {
        self.call(reqwest::Method::POST, path, Body::Json(body)).await
    }

    /// A delete where "not there" counts as done.
    async fn delete(&self, path: &str) -> Result<(), String> {
        match self.call(reqwest::Method::DELETE, path, Body::None).await {
            Ok(_) => Ok(()),
            Err(CallError { status: Some(404), .. }) => Ok(()),
            Err(error) => Err(error.message),
        }
    }

    /// `GET /user/tokens/verify` must say `active`.
    pub async fn verify(&self) -> Result<(), String> {
        let result = self.get("user/tokens/verify").await?;
        if result["status"].as_str().unwrap_or("active") != "active" {
            return Err(t!("This token isn’t active. Create a new one with the button above."));
        }
        Ok(())
    }

    pub async fn accounts(&self) -> Result<Vec<Account>, String> {
        let result = self.get("accounts?per_page=50").await?;
        Ok(items(&result)
            .filter_map(|item| {
                let id = item["id"].as_str().filter(|id| is_plain(id))?;
                Some(Account { id: id.to_string(), name: item["name"].as_str().unwrap_or(id).to_string() })
            })
            .collect())
    }

    pub async fn zones(&self, account: &str) -> Result<Vec<Zone>, String> {
        let result = self.get(&format!("zones?account.id={}&status=active&per_page=50", checked(account)?)).await?;
        Ok(items(&result)
            .filter_map(|item| {
                let id = item["id"].as_str().filter(|id| is_plain(id))?;
                Some(Zone { id: id.to_string(), name: item["name"].as_str()?.to_ascii_lowercase() })
            })
            .collect())
    }

    /// Step 1: the database named like the Worker, reused when it's there
    /// (a reinstall keeps its counts).
    pub async fn database(&self, account: &str, name: &str) -> Result<String, String> {
        let account = checked(account)?;
        let found = self.get(&format!("accounts/{account}/d1/database?name={name}")).await?;
        if let Some(id) = items(&found).filter(|item| item["name"].as_str() == Some(name)).find_map(|item| item["uuid"].as_str().filter(|id| is_plain(id))) {
            return Ok(id.to_string());
        }
        let made = self.post(&format!("accounts/{account}/d1/database"), json!({ "name": name })).await?;
        made["uuid"].as_str().filter(|id| is_plain(id)).map(str::to_string).ok_or_else(|| t!("Cloudflare refused the request."))
    }

    /// Step 3: uploads the bundled Worker with its bindings.
    pub async fn upload(&self, account: &str, worker: &str, bindings: &Bindings<'_>) -> Result<(), String> {
        let boundary = new_boundary();
        let bytes = upload_body(&boundary, bindings, WORKER_SCRIPT);
        let path = format!("accounts/{}/workers/scripts/{}", checked(account)?, checked(worker)?);
        self.call(reqwest::Method::PUT, &path, Body::Multipart { boundary, bytes }).await.map(drop).map_err(String::from)
    }

    /// Step 4, route mode: the route `<host>/*` to the Worker, or the one
    /// already there for it. Another Worker's route on the host stops it.
    pub async fn route(&self, zone: &str, host: &str, worker: &str) -> Result<String, String> {
        let zone = checked(zone)?;
        let pattern = format!("{host}/*");
        let routes = self.get(&format!("zones/{zone}/workers/routes")).await?;
        if let Some(route) = items(&routes).find(|route| route["pattern"].as_str() == Some(pattern.as_str())) {
            if route["script"].as_str() != Some(worker) {
                return Err(t!("Another Worker already answers on {0}.", host));
            }
            if let Some(id) = route["id"].as_str() {
                return Ok(id.to_string());
            }
        }
        let made = self.post(&format!("zones/{zone}/workers/routes"), json!({ "pattern": pattern, "script": worker })).await?;
        made["id"].as_str().map(str::to_string).ok_or_else(|| t!("Cloudflare refused the request."))
    }

    /// Step 4, workers.dev: the account's subdomain, with the Worker
    /// turned on there. Returns the Worker's address.
    pub async fn workers_dev(&self, account: &str, worker: &str) -> Result<String, String> {
        let account = checked(account)?;
        let not_on = || t!("Turn on workers.dev in your Cloudflare dashboard first (Workers & Pages), then try again.");
        let subdomain = match self.get(&format!("accounts/{account}/workers/subdomain")).await {
            Ok(result) => result["subdomain"].as_str().map(str::to_string).filter(|name| !name.is_empty()).ok_or_else(not_on)?,
            Err(CallError { status: Some(404), .. }) => return Err(not_on()),
            Err(error) => return Err(error.message),
        };
        if !is_plain(&subdomain) {
            return Err(t!("Cloudflare refused the request."));
        }
        self.post(&format!("accounts/{account}/workers/scripts/{}/subdomain", checked(worker)?), json!({ "enabled": true, "previews_enabled": false })).await?;
        Ok(format!("https://{worker}.{subdomain}.workers.dev"))
    }

    /// Step 5: a Turnstile widget for the Edge host, its site key and
    /// secret. Any failure skips it.
    pub async fn turnstile(&self, account: &str, bucket: &str, host: &str) -> Option<(String, String)> {
        let path = format!("accounts/{}/challenges/widgets", checked(account).ok()?);
        let result = self.post(&path, json!({ "name": format!("Aktar Edge {bucket}"), "domains": [host], "mode": "managed" })).await.ok()?;
        let site_key = result["sitekey"].as_str().filter(|key| is_plain(key))?.to_string();
        let secret = result["secret"].as_str().filter(|secret| !secret.is_empty())?.to_string();
        Some((site_key, secret))
    }
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

/// IDs as Cloudflare gives them (hex, UUIDs, names of letters, digits and
/// hyphens), so nothing else ends up in a request path.
fn is_plain(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn checked(id: &str) -> Result<&str, String> {
    if is_plain(id) {
        Ok(id)
    } else {
        Err(t!("Cloudflare refused the request."))
    }
}

// MARK: - The upload body

/// The Worker's bindings: its database, the bucket (absent when every
/// origin is S3, O4) and the edge key.
pub struct Bindings<'a> {
    pub database_id: &'a str,
    pub bucket: Option<&'a str>,
    pub edge_key: &'a str,
}

/// `metadata`, with its keys in the order every app writes them.
pub fn metadata_json(bindings: &Bindings<'_>) -> String {
    let text = |value: &str| Value::String(value.to_string()).to_string();
    let mut entries = vec![format!(r#"{{"type":"d1","name":"DB","id":{}}}"#, text(bindings.database_id))];
    if let Some(bucket) = bindings.bucket {
        entries.push(format!(r#"{{"type":"r2_bucket","name":"BUCKET","bucket_name":{}}}"#, text(bucket)));
    }
    entries.push(format!(r#"{{"type":"secret_text","name":"EDGE_KEY","text":{}}}"#, text(bindings.edge_key)));
    format!(r#"{{"main_module":{},"compatibility_date":{},"bindings":[{}]}}"#, text(MAIN_MODULE), text(COMPATIBILITY_DATE), entries.join(","))
}

/// The multipart body for `PUT .../workers/scripts/<worker>`, built by
/// hand so it's the same bytes on every platform.
pub fn upload_body(boundary: &str, bindings: &Bindings<'_>, script: &str) -> Vec<u8> {
    let mut body = String::with_capacity(script.len() + 1024);
    body.push_str(&format!("--{boundary}\r\n"));
    body.push_str("Content-Disposition: form-data; name=\"metadata\"\r\n");
    body.push_str("Content-Type: application/json\r\n\r\n");
    body.push_str(&metadata_json(bindings));
    body.push_str(&format!("\r\n--{boundary}\r\n"));
    body.push_str(&format!("Content-Disposition: form-data; name=\"{MAIN_MODULE}\"; filename=\"{MAIN_MODULE}\"\r\n"));
    body.push_str("Content-Type: application/javascript+module\r\n\r\n");
    body.push_str(script);
    body.push_str(&format!("\r\n--{boundary}--\r\n"));
    body.into_bytes()
}

/// `aktar-edge-` and 24 random hex characters.
pub fn new_boundary() -> String {
    use rand::Rng;
    let mut bytes = [0u8; 12];
    rand::rand_core::UnwrapErr(rand::rngs::SysRng).fill_bytes(&mut bytes);
    format!("aktar-edge-{}", crate::util::hex(&bytes))
}

// MARK: - Planning

/// Why the setup picked its mode, shown in Options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ModeReason {
    /// The public links are on a domain in this Cloudflare account.
    OwnDomain,
    /// The public links are on r2.dev.
    R2Dev,
    /// The public links' domain isn't on this Cloudflare account.
    NotOnCloudflare,
    /// The public base URL has a folder after the host.
    HasPath,
    /// No public base URL.
    NoPublicUrl,
}

/// What the setup will do, before it does it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub accounts: Vec<Account>,
    pub account_id: String,
    pub mode: EdgeMode,
    pub reason: ModeReason,
    /// The public links' host.
    pub host: Option<String>,
    pub zone: Option<Zone>,
    pub worker: String,
    /// A non-R2 destination (O4): no R2 binding, and its access keys go to
    /// the Worker, sealed with the edge key.
    pub sealed_keys: bool,
}

/// The public base URL's host and whether it has a path after it.
fn public_host(public_base_url: &str) -> Option<(String, bool)> {
    let trimmed = public_base_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") { trimmed.to_string() } else { format!("https://{trimmed}") };
    let url = url::Url::parse(&with_scheme).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let has_path = !url.path().trim_matches('/').is_empty();
    Some((host, has_path))
}

/// The zone `host` is in: the longest zone name that is the host or a
/// parent of it.
pub fn zone_for<'a>(host: &str, zones: &'a [Zone]) -> Option<&'a Zone> {
    zones.iter().filter(|zone| host == zone.name || host.ends_with(&format!(".{}", zone.name))).max_by_key(|zone| zone.name.len())
}

/// Route mode when the public links are on a domain of this account
/// (an R2 custom domain), else workers.dev.
pub fn choose_mode(public_base_url: &str, zones: &[Zone]) -> (EdgeMode, ModeReason, Option<String>, Option<Zone>) {
    let Some((host, has_path)) = public_host(public_base_url) else {
        return (EdgeMode::WorkersDev, ModeReason::NoPublicUrl, None, None);
    };
    if host.ends_with(".r2.dev") {
        return (EdgeMode::WorkersDev, ModeReason::R2Dev, Some(host), None);
    }
    if has_path {
        return (EdgeMode::WorkersDev, ModeReason::HasPath, Some(host), None);
    }
    match zone_for(&host, zones) {
        Some(zone) => (EdgeMode::Route, ModeReason::OwnDomain, Some(host), Some(zone.clone())),
        None => (EdgeMode::WorkersDev, ModeReason::NotOnCloudflare, Some(host), None),
    }
}

/// Checks the token and works out the account and mode.
pub async fn plan(cloudflare: &Cloudflare, destination: &DestinationConfig, account: Option<&str>) -> Result<Plan, String> {
    cloudflare.verify().await?;
    let accounts = cloudflare.accounts().await?;
    if accounts.is_empty() {
        return Err(t!("This token can’t see any Cloudflare account. Create it with the button above, for all accounts."));
    }
    // The one asked for, else the destination's own (R2), else the first.
    let account_id = account
        .filter(|id| accounts.iter().any(|account| account.id == *id))
        .map(str::to_string)
        .or_else(|| destination.account_id.clone().filter(|id| accounts.iter().any(|account| account.id == *id)))
        .unwrap_or_else(|| accounts[0].id.clone());
    let zones = cloudflare.zones(&account_id).await.unwrap_or_default();
    let (mode, reason, host, zone) = choose_mode(&destination.public_base_url, &zones);
    // Without an R2 binding the Worker reads the bucket through its S3
    // API, and only route mode keeps the destination's links (O4).
    let sealed_keys = destination.preset != crate::destinations::ProviderPreset::CloudflareR2;
    if sealed_keys && mode != EdgeMode::Route {
        return Err(super::moving::no_zone_message());
    }
    Ok(Plan { accounts, account_id, mode, reason, host, zone, worker: worker_name(&destination.bucket), sealed_keys })
}

// MARK: - Install, update, remove

/// What a finished setup made.
#[derive(Debug, Clone)]
pub struct Installed {
    pub edge: EdgeSettings,
    pub key: String,
    /// Turnstile was set up (else comments are only rate limited).
    pub turnstile: bool,
    /// The Worker's newest event, so the first events pull starts there.
    pub last_event: i64,
}

/// How long the check waits for a new route or workers.dev address.
#[derive(Clone)]
pub struct Polling {
    pub every: Duration,
    pub up_to: Duration,
}

impl Default for Polling {
    fn default() -> Self {
        Self { every: Duration::from_secs(2), up_to: Duration::from_secs(20) }
    }
}

impl Polling {
    /// Step 6's admin requests to a new Worker.
    pub fn settling() -> Self {
        Self { every: Duration::from_secs(2), up_to: Duration::from_secs(30) }
    }
}

/// Step 2: the destination's edge key when it has one, else a new one
/// handed to `store` (the secure store under the destination's id) right
/// away, before the upload. A setup that fails after the upload and is
/// run again then uses the key of the Worker already deployed: Cloudflare
/// can keep serving that upload for a while, and another key gets 401.
pub fn setup_key(stored: Option<String>, store: impl FnOnce(&str) -> Result<(), String>) -> Result<String, String> {
    if let Some(key) = stored.filter(|key| super::is_edge_key(key)) {
        return Ok(key);
    }
    let key = super::new_edge_key();
    store(&key)?;
    Ok(key)
}

pub struct Installer {
    pub cloudflare: Cloudflare,
    pub polling: Polling,
    /// How long the check's admin requests are tried again while a new
    /// Worker settles (401, 5xx or no answer): every 2 s, up to 30 s.
    pub settling: Polling,
    /// Tests: where the Worker answers instead of its own address.
    pub worker_base: Option<String>,
}

impl Installer {
    pub fn new(token: &str) -> Result<Self, String> {
        Ok(Self { cloudflare: Cloudflare::new(token)?, polling: Polling::default(), settling: Polling::settling(), worker_base: None })
    }

    fn base<'a>(&'a self, url: &'a str) -> &'a str {
        self.worker_base.as_deref().unwrap_or(url)
    }

    /// Steps 1 to 6; the caller saves the result (step 7). `key` is the
    /// destination's edge key when it has one already (kept, so links
    /// signed with it stay valid). `self_origin` is a non-R2 destination
    /// as the Worker's only origin (O4): the Worker is uploaded without
    /// the R2 binding, and gets it after the check.
    pub async fn install(&self, destination: &DestinationConfig, plan: &Plan, key: Option<String>, self_origin: Option<super::moving::OriginInput>, progress: Progress<'_>) -> Result<Installed, String> {
        let account = plan.account_id.as_str();
        let worker = worker_name(&destination.bucket);
        let previous = destination.edge.clone();
        let database_id = stage(progress, Stage::Database, self.cloudflare.database(account, &worker)).await?;
        let key = key.filter(|key| super::is_edge_key(key)).unwrap_or_else(super::new_edge_key);
        let bucket = self_origin.is_none().then_some(destination.bucket.as_str());
        let bindings = Bindings { database_id: &database_id, bucket, edge_key: &key };
        stage(progress, Stage::Worker, self.cloudflare.upload(account, &worker, &bindings)).await?;

        let (url, zone_id, route_id) = stage(progress, Stage::Reach, async {
            match (plan.mode, &plan.zone, &plan.host) {
                (EdgeMode::Route, Some(zone), Some(host)) => {
                    let route = self.cloudflare.route(&zone.id, host, &worker).await?;
                    Ok::<_, String>((format!("https://{host}"), Some(zone.id.clone()), Some(route)))
                }
                _ => Ok((self.cloudflare.workers_dev(account, &worker).await?, None, None)),
            }
        })
        .await?;
        let mode = if route_id.is_some() { EdgeMode::Route } else { EdgeMode::WorkersDev };
        let host = url::Url::parse(&url).ok().and_then(|url| url.host_str().map(str::to_string)).unwrap_or_default();

        // A widget made before is kept; its secret is in the Worker already.
        let kept_site_key = previous.as_ref().and_then(|edge| edge.turnstile_site_key.clone());
        let widget = if kept_site_key.is_some() {
            progress(Stage::Turnstile, StageState::Skipped);
            None
        } else {
            progress(Stage::Turnstile, StageState::Running);
            let widget = self.cloudflare.turnstile(account, &destination.bucket, &host).await;
            progress(Stage::Turnstile, if widget.is_some() { StageState::Done } else { StageState::Skipped });
            widget
        };

        let (version, last_event) = stage(progress, Stage::Check, async {
            let info = self.wait_for_worker(&url).await?;
            let admin = admin::Admin::new(self.base(&url), &key)?.settling(self.settling.clone());
            if let Some((site_key, secret)) = &widget {
                admin.put_config(json!({ "turnstileSiteKey": site_key, "turnstileSecret": secret })).await?;
            }
            let status = admin.status().await?;
            if let Some(origin) = &self_origin {
                admin.put_origins(std::slice::from_ref(origin)).await?;
            }
            Ok::<_, String>((info.version, status.counts.last_event))
        })
        .await?;

        let edge = EdgeSettings {
            url,
            mode,
            account_id: account.to_string(),
            worker,
            database_id,
            zone_id,
            route_id,
            turnstile_site_key: widget.as_ref().map(|(site_key, _)| site_key.clone()).or(kept_site_key),
            version: Some(version),
            notify: previous.as_ref().and_then(|edge| edge.notify.clone()),
            comments: previous.as_ref().and_then(|edge| edge.comments),
            link_days: previous.as_ref().and_then(|edge| edge.link_days),
            hosts: previous.as_ref().and_then(|edge| edge.hosts.clone()),
            other: previous.map(|edge| edge.other).unwrap_or_default(),
        };
        let turnstile = edge.turnstile_site_key.is_some();
        Ok(Installed { edge, key, turnstile, last_event })
    }

    /// Update Edge: the bundled Worker uploaded again with the same
    /// bindings and key, then checked. Never one older than what runs.
    /// `r2_bucket` is the bucket bound as `BUCKET`, none when every origin
    /// is S3 (`moving::r2_binding_bucket`).
    pub async fn update(&self, edge: &EdgeSettings, key: &str, r2_bucket: Option<&str>, progress: Progress<'_>) -> Result<String, String> {
        if let Ok(info) = admin::info(self.base(&edge.url)).await {
            if super::version_state(Some(&info.version)) == super::VersionState::NewerThanApp {
                return Err(t!("Edge is newer than this app. Update Aktar to manage it."));
            }
        }
        let bindings = Bindings { database_id: &edge.database_id, bucket: r2_bucket, edge_key: key };
        stage(progress, Stage::Worker, self.cloudflare.upload(&edge.account_id, &edge.worker, &bindings)).await?;
        stage(progress, Stage::Check, async {
            let info = self.wait_for_worker(&edge.url).await?;
            admin::Admin::new(self.base(&edge.url), key)?.settling(self.settling.clone()).status().await?;
            Ok::<_, String>(info.version)
        })
        .await
    }

    /// Remove Edge: the route (or workers.dev), the Worker, the Turnstile
    /// widget and, when asked, the database. What's already gone counts
    /// as done.
    pub async fn remove(&self, edge: &EdgeSettings, delete_data: bool, progress: Progress<'_>) -> Result<(), String> {
        let account = checked(&edge.account_id)?;
        let worker = checked(&edge.worker)?;
        stage(progress, Stage::Reach, async {
            match (edge.mode, &edge.zone_id, &edge.route_id) {
                (EdgeMode::Route, Some(zone), Some(route)) => self.cloudflare.delete(&format!("zones/{}/workers/routes/{}", checked(zone)?, checked(route)?)).await?,
                _ => match self.cloudflare.post(&format!("accounts/{account}/workers/scripts/{worker}/subdomain"), json!({ "enabled": false })).await {
                    Ok(_) | Err(CallError { status: Some(404), .. }) => {}
                    Err(error) => return Err(error.message),
                },
            }
            // Routes made by Add <old host> to Edge (N4) go with it.
            for host in edge.hosts.iter().flatten() {
                self.cloudflare.delete(&format!("zones/{}/workers/routes/{}", checked(&host.zone_id)?, checked(&host.route_id)?)).await?;
            }
            Ok(())
        })
        .await?;
        stage(progress, Stage::Worker, self.cloudflare.delete(&format!("accounts/{account}/workers/scripts/{worker}"))).await?;
        match &edge.turnstile_site_key {
            Some(site_key) => stage(progress, Stage::Turnstile, self.cloudflare.delete(&format!("accounts/{account}/challenges/widgets/{}", checked(site_key)?))).await?,
            None => progress(Stage::Turnstile, StageState::Skipped),
        }
        if delete_data {
            stage(progress, Stage::Database, self.cloudflare.delete(&format!("accounts/{account}/d1/database/{}", checked(&edge.database_id)?))).await?;
        } else {
            progress(Stage::Database, StageState::Skipped);
        }
        Ok(())
    }

    /// Add <old host> to Edge (N4, route mode): the route `<host>/*` for
    /// the destination's Worker on the account's zone for the host, so
    /// another service's old links reach the Worker's redirects. Gives back
    /// the route for `edge.hosts` (its id reused when it's already this
    /// Worker's); saving it is the caller's.
    pub async fn add_host(&self, edge: &EdgeSettings, host: &str, progress: Progress<'_>) -> Result<super::EdgeHost, String> {
        let host = host.trim().to_ascii_lowercase();
        stage(progress, Stage::Reach, async {
            if edge.mode != EdgeMode::Route {
                return Err(t!("Point {0} at Cloudflare and add it to Edge to keep the old links working.", host));
            }
            let zones = self.cloudflare.zones(&edge.account_id).await?;
            let zone = zone_for(&host, &zones).ok_or_else(|| t!("Point {0} at Cloudflare and add it to Edge to keep the old links working.", host))?;
            let route_id = self.cloudflare.route(&zone.id, &host, &edge.worker).await?;
            Ok(super::EdgeHost { host: host.clone(), zone_id: zone.id.clone(), route_id })
        })
        .await
    }

    /// Step 6: `info` until it answers as Aktar Edge (a new route or
    /// workers.dev address can take a moment).
    async fn wait_for_worker(&self, url: &str) -> Result<admin::Info, String> {
        let started = std::time::Instant::now();
        loop {
            match admin::info(self.base(url)).await {
                Ok(info) => return Ok(info),
                Err(error) if started.elapsed() + self.polling.every > self.polling.up_to => {
                    return Err(t!("Edge doesn’t answer: {0}", error));
                }
                Err(_) => tokio::time::sleep(self.polling.every).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::tests::vectors;
    use crate::storage::test_server::{requests, serve, Reply};
    use std::sync::{Arc, Mutex};

    #[test]
    fn token_url_asks_for_what_edge_needs() {
        let url = url::Url::parse(&token_url()).unwrap();
        let query: Vec<(String, String)> = url.query_pairs().map(|(key, value)| (key.into_owned(), value.into_owned())).collect();
        assert_eq!(query[0].0, "permissionGroupKeys");
        let keys: Vec<Value> = serde_json::from_str(&query[0].1).unwrap();
        let names: Vec<&str> = keys.iter().map(|key| key["key"].as_str().unwrap()).collect();
        assert_eq!(names, ["workers_scripts", "workers_routes", "d1", "workers_r2", "zone", "turnstile"]);
        assert_eq!(query[3], ("name".into(), "Aktar Edge".into()));
        // A superset of the R2 setup's.
        assert!(token_url().len() > crate::cloudflare_setup::token_url().len());
    }

    #[test]
    fn upload_body_matches_the_vectors() {
        use sha2::Digest;
        let vectors = vectors();
        let upload = &vectors["upload"];
        let metadata = &upload["metadata"]["bindings"];
        let bindings = Bindings {
            database_id: metadata[0]["id"].as_str().unwrap(),
            bucket: metadata[1]["bucket_name"].as_str(),
            edge_key: metadata[2]["text"].as_str().unwrap(),
        };
        assert_eq!(serde_json::from_str::<Value>(&metadata_json(&bindings)).unwrap(), upload["metadata"]);
        let body = upload_body(upload["boundary"].as_str().unwrap(), &bindings, upload["script"].as_str().unwrap());
        assert_eq!(crate::util::hex(&sha2::Sha256::digest(&body)), upload["bodySha256"].as_str().unwrap());
        // Without a bucket the R2 binding is left out.
        let s3_only = metadata_json(&Bindings { bucket: None, ..bindings });
        assert!(!s3_only.contains("r2_bucket") && s3_only.contains("EDGE_KEY"));
    }

    #[test]
    fn boundaries_are_random() {
        let boundary = new_boundary();
        assert_eq!(boundary.len(), "aktar-edge-".len() + 24);
        assert!(boundary.starts_with("aktar-edge-"));
        assert_ne!(boundary, new_boundary());
    }

    #[test]
    fn a_new_key_is_stored_before_anything_is_uploaded() {
        // A stored key is used as it is, nothing stored again.
        let kept = setup_key(Some("edge_kept-key-0000000000".into()), |_| panic!("stored again")).unwrap();
        assert_eq!(kept, "edge_kept-key-0000000000");
        // None, or one that isn't a key: a new one, stored first.
        for stored in [None, Some(String::new()), Some("not a key".to_string())] {
            let mut saved = None;
            let key = setup_key(stored, |key| {
                saved = Some(key.to_string());
                Ok(())
            })
            .unwrap();
            assert!(crate::edge::is_edge_key(&key));
            assert_eq!(saved.as_deref(), Some(key.as_str()));
        }
        // A store that fails stops the setup before the upload.
        assert_eq!(setup_key(None, |_| Err("no store".into())).unwrap_err(), "no store");
    }

    #[test]
    fn picks_the_mode() {
        let zones = vec![Zone { id: "z1".into(), name: "example.com".into() }, Zone { id: "z2".into(), name: "files.example.com".into() }];
        let (mode, reason, host, zone) = choose_mode("https://files.example.com", &zones);
        assert_eq!((mode, reason, host.as_deref(), zone.map(|zone| zone.id)), (EdgeMode::Route, ModeReason::OwnDomain, Some("files.example.com"), Some("z2".into())));
        assert_eq!(choose_mode("img.example.com/", &zones).0, EdgeMode::Route);
        assert_eq!(choose_mode("https://pub-1.r2.dev", &zones).1, ModeReason::R2Dev);
        assert_eq!(choose_mode("https://example.com/uploads", &zones).1, ModeReason::HasPath);
        assert_eq!(choose_mode("https://files.other.org", &zones).1, ModeReason::NotOnCloudflare);
        assert_eq!(choose_mode("", &zones).1, ModeReason::NoPublicUrl);
        assert!(zone_for("notexample.com", &zones).is_none());
    }

    fn destination() -> DestinationConfig {
        let mut destination = crate::cloudflare_setup::destination("R2", "acc1", "aktar", "https://files.example.com", true);
        destination.id = "DEST".into();
        destination
    }

    fn make_installer(base: &str) -> Installer {
        Installer {
            cloudflare: Cloudflare::with_api(base, "cf-token").unwrap(),
            polling: Polling { every: Duration::from_millis(10), up_to: Duration::from_millis(100) },
            settling: Polling { every: Duration::from_millis(10), up_to: Duration::from_millis(100) },
            worker_base: Some(base.to_string()),
        }
    }

    fn ok(result: &str) -> Reply {
        Reply::json(200, format!(r#"{{"success":true,"errors":[],"result":{result}}}"#))
    }

    /// A Cloudflare and a Worker in one, as the setup sees them.
    fn fake_cloudflare(existing_route_script: Option<&'static str>, subdomain: Option<&'static str>) -> impl Fn(&crate::storage::test_server::Request) -> Reply + Send + Sync + 'static {
        move |request| match (request.method.as_str(), request.path()) {
            ("GET", "/user/tokens/verify") => ok(r#"{"id":"t","status":"active"}"#),
            ("GET", "/accounts") => ok(r#"[{"id":"acc1","name":"Me"}]"#),
            ("GET", "/zones") => ok(r#"[{"id":"zone1","name":"example.com"}]"#),
            ("GET", "/accounts/acc1/d1/database") => ok("[]"),
            ("POST", "/accounts/acc1/d1/database") => ok(r#"{"uuid":"db-uuid-1","name":"aktar-edge-aktar"}"#),
            ("PUT", "/accounts/acc1/workers/scripts/aktar-edge-aktar") => ok("{}"),
            ("GET", "/zones/zone1/workers/routes") => match existing_route_script {
                Some(script) => ok(&format!(r#"[{{"id":"r0","pattern":"files.example.com/*","script":"{script}"}}]"#)),
                None => ok("[]"),
            },
            ("POST", "/zones/zone1/workers/routes") => ok(r#"{"id":"route1"}"#),
            ("GET", "/accounts/acc1/workers/subdomain") => match subdomain {
                Some(name) => ok(&format!(r#"{{"subdomain":"{name}"}}"#)),
                None => Reply::json(404, r#"{"success":false,"errors":[{"code":10007,"message":"not found"}]}"#),
            },
            ("POST", "/accounts/acc1/workers/scripts/aktar-edge-aktar/subdomain") => ok("{}"),
            ("POST", "/accounts/acc1/challenges/widgets") => ok(r#"{"sitekey":"0x4AAAAsite","secret":"0x4AAAAsecret"}"#),
            ("GET", "/_aktar/v1/info") => Reply::json(200, r#"{"app":"aktar-edge","version":"1.0.0","schema":1,"features":[]}"#),
            ("PUT", "/_aktar/v1/admin/config") => Reply::json(200, r#"{"notifyKinds":[],"hasTurnstileSecret":true}"#),
            ("GET", "/_aktar/v1/admin/status") => Reply::json(200, r#"{"version":"1.0.0","counts":{"lastEvent":7}}"#),
            ("PUT", "/_aktar/v1/admin/origins") => Reply::json(200, r#"{"origins":[{"id":"s3-b2dest","kind":"s3","hasSecret":true}],"r2":false}"#),
            (_, path) if path.starts_with("/zones/zone1/workers/routes/") || path.starts_with("/accounts/acc1/") => ok("null"),
            _ => Reply::json(404, r#"{"success":false,"errors":[{"message":"no such thing"}]}"#),
        }
    }

    type Seen = Arc<Mutex<Vec<(Stage, StageState)>>>;

    fn recorder() -> (Seen, impl Fn(Stage, StageState) + Send + Sync) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        (seen, move |stage, state| sink.lock().unwrap().push((stage, state)))
    }

    #[tokio::test]
    async fn sets_up_in_route_mode() {
        let (base, log) = serve(fake_cloudflare(None, None)).await;
        let installer = make_installer(&base);
        let plan = plan(&installer.cloudflare, &destination(), None).await.unwrap();
        assert_eq!((plan.mode, plan.account_id.as_str(), plan.worker.as_str()), (EdgeMode::Route, "acc1", "aktar-edge-aktar"));
        let (seen, progress) = recorder();
        let installed = installer.install(&destination(), &plan, None, None, &progress).await.unwrap();
        assert_eq!(installed.edge.url, "https://files.example.com");
        assert_eq!(installed.edge.mode, EdgeMode::Route);
        assert_eq!(installed.edge.database_id, "db-uuid-1");
        assert_eq!((installed.edge.zone_id.as_deref(), installed.edge.route_id.as_deref()), (Some("zone1"), Some("route1")));
        assert_eq!(installed.edge.turnstile_site_key.as_deref(), Some("0x4AAAAsite"));
        assert_eq!(installed.edge.version.as_deref(), Some("1.0.0"));
        assert_eq!(installed.last_event, 7);
        assert!(crate::edge::is_edge_key(&installed.key) && installed.turnstile);
        assert!(seen.lock().unwrap().iter().all(|(_, state)| *state != StageState::Failed));

        let sent = requests(&log);
        let upload = sent.iter().find(|request| request.method == "PUT" && request.path().ends_with("/scripts/aktar-edge-aktar")).unwrap();
        let content_type = upload.header("content-type").unwrap();
        let boundary = content_type.strip_prefix("multipart/form-data; boundary=").unwrap();
        let bindings = Bindings { database_id: "db-uuid-1", bucket: Some("aktar"), edge_key: &installed.key };
        assert_eq!(upload.body, upload_body(boundary, &bindings, WORKER_SCRIPT));
        let route = sent.iter().find(|request| request.method == "POST" && request.path() == "/zones/zone1/workers/routes").unwrap();
        assert_eq!(route.json(), json!({ "pattern": "files.example.com/*", "script": "aktar-edge-aktar" }));
        let config = sent.iter().find(|request| request.path() == "/_aktar/v1/admin/config").unwrap();
        assert_eq!(config.json(), json!({ "turnstileSiteKey": "0x4AAAAsite", "turnstileSecret": "0x4AAAAsecret" }));
        assert_eq!(config.header("authorization").unwrap(), format!("Bearer {}", installed.key));
        assert!(sent.iter().filter(|request| !request.path().starts_with("/_aktar")).all(|request| request.header("authorization") == Some("Bearer cf-token")));
        assert_eq!(sent.iter().find(|request| request.path() == "/accounts/acc1/d1/database" && request.method == "GET").unwrap().query("name").as_deref(), Some("aktar-edge-aktar"));
    }

    #[tokio::test]
    async fn keeps_an_existing_key_and_stops_at_another_workers_route() {
        let (base, _) = serve(fake_cloudflare(Some("someone-else"), None)).await;
        let installer = make_installer(&base);
        let plan = plan(&installer.cloudflare, &destination(), None).await.unwrap();
        let (seen, progress) = recorder();
        let error = installer.install(&destination(), &plan, Some("edge_kept-key-0000000000".into()), None, &progress).await.unwrap_err();
        assert_eq!(error, t!("Another Worker already answers on {0}.", "files.example.com"));
        assert!(seen.lock().unwrap().contains(&(Stage::Reach, StageState::Failed)));

        // Its own route is reused.
        let (base, log) = serve(fake_cloudflare(Some("aktar-edge-aktar"), None)).await;
        let installer = make_installer(&base);
        let installed = installer.install(&destination(), &plan, Some("edge_kept-key-0000000000".into()), None, &|_, _| {}).await.unwrap();
        assert_eq!(installed.key, "edge_kept-key-0000000000");
        assert_eq!(installed.edge.route_id.as_deref(), Some("r0"));
        assert!(!requests(&log).iter().any(|request| request.method == "POST" && request.path() == "/zones/zone1/workers/routes"));
    }

    #[tokio::test]
    async fn sets_up_on_workers_dev() {
        let mut r2dev = destination();
        r2dev.public_base_url = "https://pub-1.r2.dev".into();
        let (base, log) = serve(fake_cloudflare(None, Some("me"))).await;
        let installer = make_installer(&base);
        let plan = plan(&installer.cloudflare, &r2dev, None).await.unwrap();
        assert_eq!((plan.mode, plan.reason), (EdgeMode::WorkersDev, ModeReason::R2Dev));
        let installed = installer.install(&r2dev, &plan, None, None, &|_, _| {}).await.unwrap();
        assert_eq!(installed.edge.url, "https://aktar-edge-aktar.me.workers.dev");
        assert_eq!(installed.edge.mode, EdgeMode::WorkersDev);
        assert!(installed.edge.route_id.is_none());
        let enable = requests(&log).into_iter().find(|request| request.path() == "/accounts/acc1/workers/scripts/aktar-edge-aktar/subdomain").unwrap();
        assert_eq!(enable.json(), json!({ "enabled": true, "previews_enabled": false }));

        // No workers.dev subdomain yet: says where to turn it on.
        let (base, _) = serve(fake_cloudflare(None, None)).await;
        let error = make_installer(&base).install(&r2dev, &plan, None, None, &|_, _| {}).await.unwrap_err();
        assert!(error.contains("workers.dev"), "{error}");
    }

    /// A Worker that answers its admin requests with `first` for the
    /// first `times` of them, then as `fake_cloudflare`.
    fn settling_worker(first: u16, times: usize) -> impl Fn(&crate::storage::test_server::Request) -> Reply + Send + Sync + 'static {
        let fake = fake_cloudflare(None, None);
        let seen = std::sync::atomic::AtomicUsize::new(0);
        move |request| {
            if request.path().starts_with("/_aktar/v1/admin/") && seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < times {
                return Reply::json(first, "{}");
            }
            fake(request)
        }
    }

    #[tokio::test]
    async fn the_check_waits_for_a_new_worker_to_settle() {
        // 401 (the earlier upload still answering) and 5xx are tried again.
        for status in [401, 500, 503] {
            let (base, log) = serve(settling_worker(status, 3)).await;
            let installer = make_installer(&base);
            let plan = plan(&installer.cloudflare, &destination(), None).await.unwrap();
            let installed = installer.install(&destination(), &plan, None, None, &|_, _| {}).await.unwrap();
            assert_eq!(installed.last_event, 7, "{status}");
            let admin = requests(&log).into_iter().filter(|request| request.path().starts_with("/_aktar/v1/admin/")).count();
            assert_eq!(admin, 5, "{status}: config and status, three tried again");
        }

        // Other answers aren't.
        let (base, log) = serve(settling_worker(400, 1)).await;
        let installer = make_installer(&base);
        let plan = plan(&installer.cloudflare, &destination(), None).await.unwrap();
        let error = installer.install(&destination(), &plan, None, None, &|_, _| {}).await.unwrap_err();
        assert_eq!(error, format!("{} (HTTP 400)", admin::unreachable()));
        assert_eq!(requests(&log).iter().filter(|request| request.path().starts_with("/_aktar/v1/admin/")).count(), 1);

        // Up to `settling.up_to`, then the last answer is the step's error,
        // with its status.
        let (base, _) = serve(settling_worker(503, usize::MAX)).await;
        let installer = make_installer(&base);
        let (seen, progress) = recorder();
        let error = installer.install(&destination(), &plan, None, None, &progress).await.unwrap_err();
        assert_eq!(error, "Aktar Edge can’t be reached right now. (HTTP 503)");
        assert!(seen.lock().unwrap().contains(&(Stage::Check, StageState::Failed)));
        let (base, _) = serve(settling_worker(401, usize::MAX)).await;
        let error = make_installer(&base).install(&destination(), &plan, None, None, &|_, _| {}).await.unwrap_err();
        assert_eq!(error, t!("The edge key was refused. Set up Edge again to make a new one."));
    }

    #[tokio::test]
    async fn removes_what_it_made() {
        let (base, log) = serve(fake_cloudflare(None, None)).await;
        let mut edge = crate::edge::tests::sample();
        edge.account_id = "acc1".into();
        edge.zone_id = Some("zone1".into());
        edge.turnstile_site_key = Some("0x4AAAAsite".into());
        let (seen, progress) = recorder();
        make_installer(&base).remove(&edge, false, &progress).await.unwrap();
        let paths: Vec<String> = requests(&log).iter().map(|request| format!("{} {}", request.method, request.path())).collect();
        assert_eq!(
            paths,
            [
                "DELETE /zones/zone1/workers/routes/route1",
                "DELETE /accounts/acc1/workers/scripts/aktar-edge-aktar",
                "DELETE /accounts/acc1/challenges/widgets/0x4AAAAsite",
            ]
        );
        assert!(seen.lock().unwrap().contains(&(Stage::Database, StageState::Skipped)));

        // workers.dev, with the data: 404s count as done.
        let (base, log) = serve(|request| match request.method.as_str() {
            "DELETE" => Reply::json(404, r#"{"success":false,"errors":[{"message":"gone"}]}"#),
            _ => ok("{}"),
        })
        .await;
        let workers_dev = EdgeSettings { mode: EdgeMode::WorkersDev, zone_id: None, route_id: None, ..edge };
        make_installer(&base).remove(&workers_dev, true, &|_, _| {}).await.unwrap();
        let paths: Vec<String> = requests(&log).iter().map(|request| format!("{} {}", request.method, request.path())).collect();
        assert_eq!(paths[0], "POST /accounts/acc1/workers/scripts/aktar-edge-aktar/subdomain");
        assert_eq!(paths.last().unwrap(), "DELETE /accounts/acc1/d1/database/11111111-2222-3333-4444-555555555555");
    }

    #[tokio::test]
    async fn adds_an_old_host_and_removes_it_with_edge() {
        let mut edge = crate::edge::tests::sample();
        edge.account_id = "acc1".into();
        edge.zone_id = Some("zone1".into());
        let (base, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/zones") => ok(r#"[{"id":"zone1","name":"example.com"},{"id":"zone2","name":"zip.example.org"}]"#),
            ("GET", "/zones/zone2/workers/routes") => ok("[]"),
            ("POST", "/zones/zone2/workers/routes") => ok(r#"{"id":"route9"}"#),
            _ => Reply::json(404, r#"{"success":false,"errors":[{"message":"no such thing"}]}"#),
        })
        .await;
        let (seen, progress) = recorder();
        let added = make_installer(&base).add_host(&edge, "Zip.Example.org", &progress).await.unwrap();
        assert_eq!(added, crate::edge::EdgeHost { host: "zip.example.org".into(), zone_id: "zone2".into(), route_id: "route9".into() });
        assert_eq!(*seen.lock().unwrap(), [(Stage::Reach, StageState::Running), (Stage::Reach, StageState::Done)]);
        let route = requests(&log).into_iter().find(|request| request.method == "POST").unwrap();
        assert_eq!(route.json(), json!({ "pattern": "zip.example.org/*", "script": "aktar-edge-aktar" }));
        assert!(requests(&log).iter().find(|request| request.path() == "/zones").unwrap().target.contains("account.id=acc1"));

        // No zone for it: says to put it on Cloudflare.
        let error = make_installer(&base).add_host(&edge, "old.example.net", &|_, _| {}).await.unwrap_err();
        assert_eq!(error, t!("Point {0} at Cloudflare and add it to Edge to keep the old links working.", "old.example.net"));
        // workers.dev has no routes of its own to add to.
        let workers_dev = EdgeSettings { mode: EdgeMode::WorkersDev, ..edge.clone() };
        assert!(make_installer(&base).add_host(&workers_dev, "zip.example.org", &|_, _| {}).await.is_err());

        // Remove Edge deletes the extra routes too, in both modes.
        let (base, log) = serve(fake_cloudflare(None, None)).await;
        let with_hosts = EdgeSettings { hosts: Some(vec![added.clone()]), ..edge.clone() };
        make_installer(&base).remove(&with_hosts, false, &|_, _| {}).await.unwrap();
        let paths: Vec<String> = requests(&log).iter().map(|request| format!("{} {}", request.method, request.path())).collect();
        assert_eq!(&paths[..2], ["DELETE /zones/zone1/workers/routes/route1", "DELETE /zones/zone2/workers/routes/route9"]);
        let (base, log) = serve(|_| ok("{}")).await;
        let workers_dev = EdgeSettings { mode: EdgeMode::WorkersDev, zone_id: None, route_id: None, ..with_hosts };
        make_installer(&base).remove(&workers_dev, false, &|_, _| {}).await.unwrap();
        let paths: Vec<String> = requests(&log).iter().map(|request| format!("{} {}", request.method, request.path())).collect();
        assert_eq!(&paths[..2], ["POST /accounts/acc1/workers/scripts/aktar-edge-aktar/subdomain", "DELETE /zones/zone2/workers/routes/route9"]);
    }

    #[tokio::test]
    async fn updates_but_never_downgrades() {
        let (base, log) = serve(fake_cloudflare(None, None)).await;
        let mut edge = crate::edge::tests::sample();
        edge.account_id = "acc1".into();
        let version = make_installer(&base).update(&edge, "edge_kept-key-0000000000", Some("aktar"), &|_, _| {}).await.unwrap();
        assert_eq!(version, "1.0.0");
        let upload = requests(&log).into_iter().find(|request| request.method == "PUT" && request.path().ends_with("/scripts/aktar-edge-aktar")).unwrap();
        let text = upload.text();
        assert!(text.contains(r#""id":"11111111-2222-3333-4444-555555555555""#) && text.contains("edge_kept-key-0000000000"));

        let (base, log) = serve(|request| match request.path() {
            "/_aktar/v1/info" => Reply::json(200, r#"{"app":"aktar-edge","version":"9.0.0"}"#),
            _ => ok("{}"),
        })
        .await;
        let error = make_installer(&base).update(&edge, "edge_kept-key-0000000000", Some("aktar"), &|_, _| {}).await.unwrap_err();
        assert_eq!(error, t!("Edge is newer than this app. Update Aktar to manage it."));
        assert!(!requests(&log).iter().any(|request| request.method == "PUT"));
    }

    fn b2() -> DestinationConfig {
        serde_json::from_value(json!({
            "id": "B2DEST", "name": "B2", "preset": "backblazeB2", "endpoint": "https://s3.eu-central-003.backblazeb2.com", "region": "eu-central-003",
            "bucket": "aktar", "publicBaseURL": "https://files.example.com", "objectPathTemplate": "{filename}", "forcePathStyle": false, "isDefault": false
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn sets_up_on_a_non_r2_destination_without_the_r2_binding() {
        let (base, log) = serve(fake_cloudflare(None, None)).await;
        let installer = make_installer(&base);
        let plan = plan(&installer.cloudflare, &b2(), None).await.unwrap();
        assert!(plan.sealed_keys);
        assert_eq!(plan.mode, EdgeMode::Route);
        let credentials: crate::credentials::StorageCredentials = serde_json::from_value(json!({ "accessKeyId": "AKID", "secretAccessKey": "SECRET" })).unwrap();
        let origin = crate::edge::moving::origin_for(&b2(), &credentials).unwrap();
        let installed = installer.install(&b2(), &plan, None, Some(origin), &|_, _| {}).await.unwrap();
        assert_eq!(installed.edge.mode, EdgeMode::Route);
        let sent = requests(&log);
        let upload = sent.iter().find(|request| request.method == "PUT" && request.path().ends_with("/scripts/aktar-edge-aktar")).unwrap();
        let text = upload.text();
        assert!(!text.contains("r2_bucket") && text.contains("EDGE_KEY"), "{text}");
        // The destination as the only origin, with its keys, after the check.
        let origins = sent.iter().position(|request| request.method == "PUT" && request.path() == "/_aktar/v1/admin/origins").unwrap();
        let status = sent.iter().position(|request| request.path() == "/_aktar/v1/admin/status").unwrap();
        assert!(origins > status);
        let body = sent[origins].json();
        assert_eq!(body["origins"].as_array().unwrap().len(), 1);
        assert_eq!(body["origins"][0]["id"], "s3-b2dest");
        assert_eq!(body["origins"][0]["secretAccessKey"], "SECRET");
        // Update leaves the binding out too.
        let version = installer.update(&installed.edge, &installed.key, None, &|_, _| {}).await.unwrap();
        assert_eq!(version, "1.0.0");
        let uploads: Vec<String> = requests(&log).iter().filter(|request| request.method == "PUT" && request.path().ends_with("/scripts/aktar-edge-aktar")).map(|request| request.text()).collect();
        assert!(!uploads.last().unwrap().contains("r2_bucket"));

        // A domain that isn't on a zone of the account: no setup.
        let mut elsewhere = b2();
        elsewhere.public_base_url = "https://files.other.org".into();
        assert_eq!(plan_error(&installer, &elsewhere).await, crate::edge::moving::no_zone_message());
    }

    async fn plan_error(installer: &Installer, destination: &DestinationConfig) -> String {
        plan(&installer.cloudflare, destination, None).await.unwrap_err()
    }
}
