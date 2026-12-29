//! Link health (the Mac repo's docs/checks-and-extras.md, part 2): once a
//! day while Aktar runs (and from Check Links Now), every shared link of
//! the last 90 days gets one request; links that stopped working are
//! marked in the Library and announced once. Nothing is sent anywhere but
//! the links themselves. The rules are pure functions tested against
//! docs/link-health-vectors.json (a copy of the Mac repo's); the states
//! are kept in `link-health.json` next to the history.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::core::SharedCore;
use crate::history::UploadRecord;
use crate::t;

pub const MAX_AGE_DAYS: i64 = 90;
pub const MAX_PER_RUN: usize = 300;
pub const TIMEOUT: Duration = Duration::from_secs(10);
pub const PARALLEL: usize = 4;
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
pub const MAX_REDIRECTS: usize = 5;
pub const SERVER_ERROR_RUNS: u32 = 3;
pub const EXPIRING_DAYS: f64 = 14.0;
const DAY_MS: i64 = 86_400_000;

/// Payload: none. The Library reloads the states.
pub const CHANGED: &str = "link-health-changed";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Ok,
    NotFound,
    Forbidden,
    ServerError,
    Unreachable,
    Certificate,
    ShortLinkBroken,
    Expiring,
    /// This run says nothing new: the previous state stays.
    Unchanged,
}

impl State {
    pub fn is_broken(self) -> bool {
        matches!(self, State::NotFound | State::Forbidden | State::ServerError | State::Unreachable | State::Certificate | State::ShortLinkBroken)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TlsKind {
    Expired,
    WrongName,
    Untrusted,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Timeout,
    Dns,
    Connection,
    TooManyRedirects,
    Tls(TlsKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub state: State,
    pub reason: Option<TlsKind>,
}

impl Outcome {
    fn of(state: State) -> Self {
        Outcome { state, reason: None }
    }
}

// MARK: - Rules

/// HEAD answered this: a ranged GET instead.
pub fn uses_fallback(head_status: u16) -> bool {
    head_status == 405 || head_status == 501
}

/// Whether the answer counts toward the 3-run rule (5xx, network, redirect
/// loops).
pub fn is_transient(status: Option<u16>, failure: Option<Failure>) -> bool {
    match failure {
        Some(Failure::Tls(_)) => false,
        Some(_) => true,
        None => status.unwrap_or(0) >= 500,
    }
}

/// One link's state from its final answer. `consecutive` counts transient
/// failures in a row, this run included.
pub fn outcome(status: Option<u16>, failure: Option<Failure>, consecutive: u32) -> Outcome {
    let enough = consecutive >= SERVER_ERROR_RUNS;
    if let Some(failure) = failure {
        return match failure {
            Failure::Tls(kind) => Outcome { state: State::Certificate, reason: Some(kind) },
            Failure::Timeout | Failure::Dns | Failure::Connection => Outcome::of(if enough { State::Unreachable } else { State::Unchanged }),
            Failure::TooManyRedirects => Outcome::of(if enough { State::ServerError } else { State::Unchanged }),
        };
    }
    let Some(status) = status else { return Outcome::of(State::Unchanged) };
    Outcome::of(match status {
        200..=299 | 304 => State::Ok,
        401 | 403 => State::Forbidden,
        429 => State::Unchanged,
        400..=499 => State::NotFound,
        500.. if enough => State::ServerError,
        _ => State::Unchanged,
    })
}

/// An OK link whose certificate ends within 14 days.
pub fn applying_expiry(outcome: Outcome, days_left: Option<f64>) -> Outcome {
    match days_left {
        Some(days) if outcome.state == State::Ok && days > 0.0 && days < EXPIRING_DAYS => Outcome::of(State::Expiring),
        _ => outcome,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortLinkVerdict {
    /// It redirects to the file: the file is checked.
    CheckTarget,
    Broken,
    /// No verdict from the short link itself (5xx, network).
    Transient(Option<u16>),
}

/// The short link's own answer, redirects not followed.
pub fn short_link(status: Option<u16>, location: Option<&str>, short: &str, target: &str) -> ShortLinkVerdict {
    let Some(status) = status else { return ShortLinkVerdict::Transient(None) };
    if status >= 500 {
        return ShortLinkVerdict::Transient(Some(status));
    }
    if ![301, 302, 303, 307, 308].contains(&status) {
        return ShortLinkVerdict::Broken;
    }
    let resolved = location.and_then(|location| url::Url::parse(short).ok()?.join(location).ok());
    match (resolved, url::Url::parse(target).ok()) {
        (Some(resolved), Some(target)) if same_target(&resolved, &target) => ShortLinkVerdict::CheckTarget,
        _ => ShortLinkVerdict::Broken,
    }
}

/// Scheme and host case-insensitive, the default port dropped, path exact,
/// query and fragment ignored. (`url` lowercases scheme and host and drops
/// default ports already.)
pub fn same_target(a: &url::Url, b: &url::Url) -> bool {
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port() == b.port() && a.path() == b.path()
}

/// Within the last 90 days (inclusive), not deleted, an http(s) link, and
/// not a temporary link that already expired. Times in Unix milliseconds.
pub fn is_checked(uploaded_at: i64, deleted: bool, link: Option<&str>, link_expires_at: Option<i64>, now: i64) -> bool {
    let Some(link) = link.filter(|_| !deleted) else { return false };
    let Ok(url) = url::Url::parse(link) else { return false };
    if url.scheme() != "http" && url.scheme() != "https" {
        return false;
    }
    if link_expires_at.is_some_and(|expires| expires <= now) {
        return false;
    }
    uploaded_at >= now - MAX_AGE_DAYS * DAY_MS
}

/// The state to keep: `Unchanged` keeps the previous one.
pub fn resolved(previous: Option<State>, current: State) -> Option<State> {
    if current == State::Unchanged {
        previous
    } else {
        Some(current)
    }
}

/// Links that became broken in this run (`run` counts them as it goes;
/// this is the vectors' rule).
#[cfg(test)]
pub fn newly_broken(previous: &[Option<State>], current: &[State]) -> usize {
    previous
        .iter()
        .zip(current)
        .filter(|(old, new)| resolved(**old, **new).is_some_and(State::is_broken) && !old.is_some_and(State::is_broken))
        .count()
}

/// "Not found", "Certificate expired", ...
pub fn label(state: State, reason: Option<TlsKind>) -> String {
    match state {
        State::Ok => t!("Working"),
        State::NotFound => t!("Not found"),
        State::Forbidden => t!("Forbidden"),
        State::ServerError => t!("Server error"),
        State::Unreachable => t!("Can’t be reached"),
        State::Certificate => match reason.unwrap_or(TlsKind::Other) {
            TlsKind::Expired => t!("Certificate expired"),
            TlsKind::WrongName => t!("Certificate for another name"),
            TlsKind::Untrusted => t!("Certificate not trusted"),
            TlsKind::Other => t!("Certificate problem"),
        },
        State::ShortLinkBroken => t!("Short link broken"),
        State::Expiring => t!("Certificate ends soon"),
        State::Unchanged => t!("Not checked"),
    }
}

// MARK: - The kept states

/// One link's last known state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<TlsKind>,
    /// Transient failures in a row (5xx, network): reported from 3.
    #[serde(default)]
    pub consecutive: u32,
    /// Unix milliseconds.
    pub checked_at: i64,
    /// When it was first seen broken in a row of broken runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broken_since: Option<i64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    #[serde(default)]
    last_run: Option<i64>,
    #[serde(default)]
    entries: HashMap<String, Entry>,
    /// Broken links set aside with Ignore, with when (Unix milliseconds).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    ignored: HashMap<String, i64>,
}

/// What the Library shows: every upload's state with its label, whether a
/// run is going and how far it got.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub entries: HashMap<String, EntryDto>,
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub last_run: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryDto {
    pub state: State,
    /// Broken and not ignored: what the Library counts and marks.
    pub broken: bool,
    pub label: String,
    pub checked_at: i64,
    pub broken_since: Option<i64>,
    /// Set aside with Ignore, and when.
    pub ignored_at: Option<i64>,
}

pub struct LinkHealth {
    path: PathBuf,
    saved: Mutex<Saved>,
    running: AtomicBool,
    progress: Mutex<(usize, usize)>,
}

impl LinkHealth {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("link-health.json");
        let saved = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        LinkHealth { path, saved: Mutex::new(saved), running: AtomicBool::new(false), progress: Mutex::new((0, 0)) }
    }

    fn save(&self, saved: &Saved) {
        crate::util::write_json_atomically(&self.path, saved);
    }

    pub fn overview(&self) -> Overview {
        let saved = self.saved.lock().unwrap();
        let (done, total) = *self.progress.lock().unwrap();
        Overview {
            entries: saved
                .entries
                .iter()
                .map(|(id, entry)| {
                    let ignored_at = saved.ignored.get(id).copied();
                    (id.clone(), EntryDto {
                        state: entry.state,
                        broken: entry.state.is_broken() && ignored_at.is_none(),
                        label: label(entry.state, entry.reason),
                        checked_at: entry.checked_at,
                        broken_since: entry.broken_since,
                        ignored_at,
                    })
                })
                .collect(),
            running: self.running.load(Ordering::SeqCst),
            done,
            total,
            last_run: saved.last_run,
        }
    }

    /// Ignore / Stop Ignoring on the Broken Links page.
    pub fn set_ignored(&self, ids: &[String], ignored: bool) {
        let mut saved = self.saved.lock().unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        for id in ids {
            if ignored {
                saved.ignored.insert(id.clone(), now);
            } else {
                saved.ignored.remove(id);
            }
        }
        self.save(&saved);
    }

    /// A link the user fixed or removed: its mark goes.
    pub fn forget(&self, ids: &[String]) -> bool {
        let mut saved = self.saved.lock().unwrap();
        let before = saved.entries.len();
        saved.entries.retain(|id, _| !ids.contains(id));
        saved.ignored.retain(|id, _| !ids.contains(id));
        let changed = saved.entries.len() != before;
        if changed {
            self.save(&saved);
        }
        changed
    }
}

// MARK: - Runs

/// Checks every hour whether a day has passed since the last run, starting
/// a while after launch.
pub fn schedule(core: &SharedCore) {
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            run_if_due(&core).await;
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}

async fn run_if_due(core: &SharedCore) {
    if !core.settings.get().check_links_daily {
        return;
    }
    let last = core.link_health.saved.lock().unwrap().last_run;
    if last.is_some_and(|last| crate::util::now_millis() - last < DAY_MS) {
        return;
    }
    run(core).await;
}

struct Target {
    id: String,
    name: String,
    link: String,
    /// A short link and what it should redirect to.
    short: Option<(String, String)>,
    /// On a destination with Aktar Edge: HEAD only, never the ranged GET,
    /// which the Worker would count as a view or a download (or take from
    /// a download limit). The Worker answers HEAD itself.
    head_only: bool,
}

/// The uploads to check, newest first, at most 300.
fn targets(core: &SharedCore, records: &[UploadRecord], now: i64) -> Vec<Target> {
    let destinations = core.destinations.all();
    let mut records: Vec<&UploadRecord> = records.iter().filter(|record| record.trashed_at.is_none()).collect();
    records.sort_by_key(|record| std::cmp::Reverse(record.created_at));
    let mut result = Vec::new();
    for record in records {
        let Some(destination) = destinations.iter().find(|destination| destination.id == record.destination_id) else { continue };
        // A temporary link was copied: it isn't kept, and it's expected to
        // stop. Deleted by Delete after or closed: expected too.
        if destination.temporary_link.is_some() || record.expires_at.is_some_and(|expires| expires <= now) || record.share_page_closed {
            continue;
        }
        if destination.kind() == crate::destinations::StorageKind::Local {
            continue;
        }
        let page = record.share_page_key.as_ref().and(record.share_url.clone());
        let link = page.unwrap_or_else(|| record.public_url.clone());
        if !is_checked(record.created_at, false, Some(&link), None, now) {
            continue;
        }
        let short = crate::short_links::active(core, &record.id).map(|short| (short.short_url, short.target_url));
        result.push(Target { id: record.id.clone(), name: record.local_filename.clone(), link, short, head_only: destination.edge.is_some() });
        if result.len() == MAX_PER_RUN {
            break;
        }
    }
    result
}

/// What one link's requests found.
struct Checked {
    outcome: Outcome,
    /// Counts toward the 3-run rule.
    transient: bool,
    /// A timeout, DNS or connection failure.
    network: bool,
}

/// Checks the links now. Returns how many stopped working in this run, or
/// None when a run is going already.
pub async fn run(core: &SharedCore) -> Option<usize> {
    let health = &core.link_health;
    if health.running.swap(true, Ordering::SeqCst) {
        return None;
    }
    let now = crate::util::now_millis();
    let records = {
        let core = core.clone();
        tauri::async_runtime::spawn_blocking(move || core.history.all()).await.unwrap_or_default()
    };
    let targets = targets(core, &records, now);
    *health.progress.lock().unwrap() = (0, targets.len());
    core.emit(CHANGED, ());
    let previous = health.saved.lock().unwrap().entries.clone();

    let mut answers: Vec<(std::sync::Arc<Target>, Option<Checked>)> = Vec::new();
    match (probe_client(true), probe_client(false)) {
        (Ok(client), Ok(no_redirects)) => {
            // 4 at a time.
            let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(PARALLEL));
            let mut tasks = tokio::task::JoinSet::new();
            for target in targets {
                let target = std::sync::Arc::new(target);
                let consecutive = previous.get(&target.id).map_or(0, |entry| entry.consecutive);
                let (client, no_redirects, permits) = (client.clone(), no_redirects.clone(), permits.clone());
                tasks.spawn(async move {
                    let _permit = permits.acquire_owned().await;
                    let checked = check(&client, &no_redirects, &target, consecutive).await;
                    (target, Some(checked))
                });
            }
            let mut told = std::time::Instant::now();
            while let Some(joined) = tasks.join_next().await {
                health.progress.lock().unwrap().0 += 1;
                // Windows load every entry again each time they're told.
                if told.elapsed() >= PROGRESS_EVERY {
                    told = std::time::Instant::now();
                    core.emit(CHANGED, ());
                }
                if let Ok(answer) = joined {
                    answers.push(answer);
                }
            }
        }
        (Err(error), _) | (_, Err(error)) => log::warn!("Could not check the links: {error}"),
    }

    // Every link failed on the network: this computer is offline, which
    // says nothing about the links.
    let offline = !answers.is_empty() && answers.iter().all(|(_, checked)| checked.as_ref().is_none_or(|checked| checked.network));

    let mut newly: Vec<String> = Vec::new();
    {
        let mut saved = health.saved.lock().unwrap();
        if !offline {
            for (target, checked) in &answers {
                let Some(checked) = checked else { continue };
                let old = previous.get(&target.id);
                let consecutive = if checked.transient { old.map_or(0, |entry| entry.consecutive) + 1 } else { 0 };
                match resolved(old.map(|entry| entry.state), checked.outcome.state) {
                    Some(state) => {
                        let reason = if checked.outcome.state == State::Unchanged { old.and_then(|entry| entry.reason) } else { checked.outcome.reason };
                        let broken = state.is_broken();
                        if broken && !old.is_some_and(|entry| entry.state.is_broken()) {
                            newly.push(target.name.clone());
                        }
                        let broken_since = broken.then(|| old.and_then(|entry| entry.broken_since).unwrap_or(now));
                        saved.entries.insert(target.id.clone(), Entry { state, reason, consecutive, checked_at: now, broken_since });
                    }
                    // Never checked before and no verdict yet: the count is kept.
                    None if checked.transient => {
                        saved.entries.insert(target.id.clone(), Entry { state: State::Ok, reason: None, consecutive, checked_at: now, broken_since: None });
                    }
                    None => {}
                }
            }
        }
        // Uploads no longer in history lose their entries.
        let known: std::collections::HashSet<&str> = records.iter().map(|record| record.id.as_str()).collect();
        saved.entries.retain(|id, _| known.contains(id.as_str()));
        saved.last_run = Some(now);
        health.save(&saved);
    }
    *health.progress.lock().unwrap() = (0, 0);
    health.running.store(false, Ordering::SeqCst);
    core.emit(CHANGED, ());
    if let Some(first) = newly.first() {
        let (title, body) = if newly.len() == 1 {
            (t!("A shared link stopped working"), t!("The link to {0} doesn’t work anymore. See Broken Links in the Library.", first))
        } else {
            (t!("{0} shared links stopped working", newly.len()), t!("See Broken Links in the Library for what happened and how to fix it."))
        };
        crate::uploads::show_notification(core, &title, &body);
    }
    Some(newly.len())
}

// MARK: - Requests

fn probe_client(follow_redirects: bool) -> Result<reqwest::Client, reqwest::Error> {
    crate::http::client_builder()
        .timeout(TIMEOUT)
        .connect_timeout(TIMEOUT)
        .tls_info(true)
        .user_agent("Aktar link check")
        .redirect(if follow_redirects { reqwest::redirect::Policy::limited(MAX_REDIRECTS) } else { reqwest::redirect::Policy::none() })
        .build()
}

struct Answer {
    status: Option<u16>,
    location: Option<String>,
    failure: Option<Failure>,
    /// The leaf certificate's end, Unix seconds.
    certificate_end: Option<i64>,
}

async fn request(client: &reqwest::Client, url: &str, method: reqwest::Method) -> Answer {
    let mut request = client.request(method.clone(), url);
    if method == reqwest::Method::GET {
        request = request.header(reqwest::header::RANGE, "bytes=0-0");
    }
    match request.send().await {
        Ok(response) => {
            let certificate_end = response.extensions().get::<reqwest::tls::TlsInfo>().and_then(|info| info.peer_certificate()).and_then(not_after);
            let location = response.headers().get(reqwest::header::LOCATION).and_then(|value| value.to_str().ok()).map(str::to_string);
            Answer { status: Some(response.status().as_u16()), location, failure: None, certificate_end }
        }
        Err(error) => Answer { status: None, location: None, failure: Some(failure(&error)), certificate_end: None },
    }
}

async fn check(client: &reqwest::Client, no_redirects: &reqwest::Client, target: &Target, consecutive: u32) -> Checked {
    let mut url = target.link.as_str();
    if let Some((short, short_target)) = &target.short {
        let answer = request(no_redirects, short, reqwest::Method::GET).await;
        if let Some(failure) = answer.failure {
            return Checked { outcome: outcome(None, Some(failure), consecutive + 1), transient: is_transient(None, Some(failure)), network: is_network(Some(failure)) };
        }
        match short_link(answer.status, answer.location.as_deref(), short, short_target) {
            ShortLinkVerdict::Broken => return Checked { outcome: Outcome::of(State::ShortLinkBroken), transient: false, network: false },
            ShortLinkVerdict::Transient(status) => return Checked { outcome: outcome(status, None, consecutive + 1), transient: true, network: false },
            ShortLinkVerdict::CheckTarget => url = short_target,
        }
    }
    let mut answer = request(client, url, reqwest::Method::HEAD).await;
    if !target.head_only && answer.status.is_some_and(uses_fallback) {
        answer = request(client, url, reqwest::Method::GET).await;
    }
    let transient = is_transient(answer.status, answer.failure);
    let found = outcome(answer.status, answer.failure, if transient { consecutive + 1 } else { 0 });
    let days_left = answer.certificate_end.map(|end| (end * 1000 - crate::util::now_millis()) as f64 / DAY_MS as f64);
    Checked { outcome: applying_expiry(found, days_left), transient, network: is_network(answer.failure) }
}

fn is_network(failure: Option<Failure>) -> bool {
    matches!(failure, Some(Failure::Timeout | Failure::Dns | Failure::Connection))
}

/// The kind of a failed request, from the errors it wraps.
fn failure(error: &reqwest::Error) -> Failure {
    if error.is_redirect() {
        return Failure::TooManyRedirects;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    let mut text = String::new();
    while let Some(current) = source {
        if let Some(tls) = current.downcast_ref::<rustls::Error>() {
            return Failure::Tls(tls_kind(tls));
        }
        if let Some(io) = current.downcast_ref::<std::io::Error>() {
            if let Some(tls) = io.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
                return Failure::Tls(tls_kind(tls));
            }
        }
        text.push_str(&current.to_string().to_ascii_lowercase());
        text.push(' ');
        source = current.source();
    }
    if error.is_timeout() || text.contains("timed out") {
        Failure::Timeout
    } else if text.contains("dns error") || text.contains("failed to lookup address") || text.contains("no such host") || text.contains("name or service not known") {
        Failure::Dns
    } else if text.contains("certificate") || text.contains("tls") || text.contains("handshake") {
        Failure::Tls(TlsKind::Other)
    } else {
        Failure::Connection
    }
}

/// Expired or not yet valid; another name; an unknown root, self-signed,
/// revoked or a bad chain; anything else.
fn tls_kind(error: &rustls::Error) -> TlsKind {
    use rustls::CertificateError as C;
    match error {
        rustls::Error::InvalidCertificate(certificate) => match certificate {
            C::Expired | C::NotValidYet | C::ExpiredContext { .. } | C::NotValidYetContext { .. } => TlsKind::Expired,
            C::NotValidForName | C::NotValidForNameContext { .. } => TlsKind::WrongName,
            C::UnknownIssuer | C::BadSignature | C::Revoked | C::BadEncoding | C::InvalidPurpose | C::InvalidPurposeContext { .. } => TlsKind::Untrusted,
            _ => TlsKind::Other,
        },
        _ => TlsKind::Other,
    }
}

/// A DER certificate's notAfter, as Unix seconds: Certificate > TBS >
/// (version) serial, signature, issuer, validity > notAfter.
pub fn not_after(der: &[u8]) -> Option<i64> {
    fn element(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let (&tag, rest) = bytes.split_first()?;
        let (&first, rest) = rest.split_first()?;
        let (length, rest) = if first < 0x80 {
            (first as usize, rest)
        } else {
            let count = (first & 0x7f) as usize;
            if count == 0 || count > 4 || rest.len() < count {
                return None;
            }
            (rest[..count].iter().fold(0usize, |total, byte| (total << 8) | *byte as usize), &rest[count..])
        };
        (rest.len() >= length).then(|| (tag, &rest[..length], &rest[length..]))
    }
    let (_, certificate, _) = element(der)?;
    let (_, mut tbs, _) = element(certificate)?;
    // The optional [0] version.
    if tbs.first() == Some(&0xa0) {
        tbs = element(tbs)?.2;
    }
    // Serial, signature, issuer.
    for _ in 0..3 {
        tbs = element(tbs)?.2;
    }
    let (_, validity, _) = element(tbs)?;
    let (_, _, rest) = element(validity)?;
    let (tag, time, _) = element(rest)?;
    let text = std::str::from_utf8(time).ok()?;
    let parsed = match tag {
        // UTCTime: YYMMDDHHMMSSZ, years 50-99 are 19xx.
        0x17 => {
            let year: i32 = text.get(0..2)?.parse().ok()?;
            let full = if year >= 50 { 1900 + year } else { 2000 + year };
            chrono::NaiveDateTime::parse_from_str(&format!("{full}{}", text.get(2..12)?), "%Y%m%d%H%M%S").ok()?
        }
        // GeneralizedTime: YYYYMMDDHHMMSSZ.
        0x18 => chrono::NaiveDateTime::parse_from_str(text.get(0..14)?, "%Y%m%d%H%M%S").ok()?,
        _ => return None,
    };
    Some(parsed.and_utc().timestamp())
}

// MARK: - Commands

#[tauri::command]
pub fn link_health_overview(core: tauri::State<'_, SharedCore>) -> Overview {
    core.link_health.overview()
}

/// Check Links Now.
#[tauri::command]
pub async fn check_links_now(core: tauri::State<'_, SharedCore>) -> Result<usize, String> {
    let core = core.inner().clone();
    Ok(run(&core).await.unwrap_or(0))
}

#[tauri::command]
pub fn link_health_forget(core: tauri::State<'_, SharedCore>, ids: Vec<String>) {
    if core.link_health.forget(&ids) {
        core.emit(CHANGED, ());
    }
}

#[tauri::command]
pub fn link_health_ignore(core: tauri::State<'_, SharedCore>, ids: Vec<String>, ignored: bool) {
    core.link_health.set_ignored(&ids, ignored);
    core.emit(CHANGED, ());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS_JSON: &str = include_str!("../../docs/link-health-vectors.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS_JSON).unwrap()
    }

    fn cases(section: &str) -> Vec<Value> {
        vectors()[section]["cases"].as_array().unwrap().clone()
    }

    fn state_name(state: State) -> String {
        serde_json::to_value(state).unwrap().as_str().unwrap().to_string()
    }

    fn state(name: &str) -> State {
        serde_json::from_value(Value::String(name.into())).unwrap()
    }

    fn millis(text: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(text).unwrap().timestamp_millis()
    }

    fn failure_of(case: &Value) -> Option<Failure> {
        Some(match case["error"].as_str()? {
            "timeout" => Failure::Timeout,
            "dns" => Failure::Dns,
            "connection" => Failure::Connection,
            "too-many-redirects" => Failure::TooManyRedirects,
            _ => Failure::Tls(serde_json::from_value(case["tls"].clone()).unwrap()),
        })
    }

    #[test]
    fn the_copy_matches_the_mac_repo() {
        let mac = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/link-health-vectors.json");
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, VECTORS_JSON, "copy mac/docs/link-health-vectors.json to docs/");
        }
    }

    #[test]
    fn fallbacks() {
        for case in vectors()["request"]["fallbackCases"].as_array().unwrap() {
            assert_eq!(uses_fallback(case["headStatus"].as_u64().unwrap() as u16), case["fallback"].as_bool().unwrap(), "{case}");
        }
    }

    #[test]
    fn statuses() {
        for case in cases("status") {
            let status = case["status"].as_u64().map(|status| status as u16);
            let consecutive = case["consecutive"].as_u64().unwrap_or(1) as u32;
            let found = outcome(status, failure_of(&case), consecutive);
            assert_eq!(state_name(found.state), case["state"].as_str().unwrap(), "{case}");
            if let Some(reason) = case["reason"].as_str() {
                assert_eq!(found.reason, Some(serde_json::from_value(Value::String(reason.into())).unwrap()), "{case}");
            }
        }
    }

    #[test]
    fn expiring() {
        for case in cases("expiring") {
            let found = applying_expiry(Outcome::of(state(case["state"].as_str().unwrap())), case["daysLeft"].as_f64());
            assert_eq!(state_name(found.state), case["result"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn short_links() {
        for case in cases("shortLinks") {
            let short = case["shortLink"].as_str().unwrap_or("https://sho.rt/x1");
            let status = case["status"].as_u64().map(|status| status as u16);
            let verdict = short_link(status, case["location"].as_str(), short, case["target"].as_str().unwrap());
            let name = match verdict {
                ShortLinkVerdict::CheckTarget => "check-target".to_string(),
                ShortLinkVerdict::Broken => "short-link-broken".to_string(),
                ShortLinkVerdict::Transient(status) => state_name(outcome(status, None, case["consecutive"].as_u64().unwrap_or(1) as u32).state),
            };
            assert_eq!(name, case["state"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn selection() {
        let now = millis("2026-12-10T12:00:00Z");
        for case in cases("selection") {
            let checked = is_checked(
                millis(case["uploadedAt"].as_str().unwrap()),
                case["deleted"].as_bool().unwrap(),
                case["link"].as_str(),
                case["linkExpiresAt"].as_str().map(millis),
                now,
            );
            assert_eq!(checked, case["checked"].as_bool().unwrap(), "{case}");
        }
    }

    #[test]
    fn notifications() {
        for case in cases("notification") {
            let previous: Vec<Option<State>> = case["previous"].as_array().unwrap().iter().map(|name| name.as_str().map(state)).collect();
            let current: Vec<State> = case["current"].as_array().unwrap().iter().map(|name| state(name.as_str().unwrap())).collect();
            assert_eq!(newly_broken(&previous, &current), case["newlyBroken"].as_u64().unwrap() as usize, "{case}");
        }
    }

    #[test]
    fn certificate_end_dates() {
        // A self-signed certificate made with openssl, valid until
        // 2027-01-09 12:00:00 UTC (UTCTime).
        let der = include_bytes!("../../docs/fixtures/link-health-cert.der");
        assert_eq!(not_after(der), Some(chrono::DateTime::parse_from_rfc3339("2027-01-09T12:00:00Z").unwrap().timestamp()));
        assert_eq!(not_after(b"\x30\x03\x02\x01\x01"), None);
        assert_eq!(not_after(&[]), None);
    }

    /// A tiny HTTP server: HEAD answers 405, a ranged GET 206, /gone 404,
    /// /s/ok redirects to /file, /s/bad to /elsewhere, /loop to itself.
    async fn server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut buffer = vec![0u8; 4096];
                    let read = socket.read(&mut buffer).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                    let line = request.lines().next().unwrap_or("").to_string();
                    let ranged = request.to_ascii_lowercase().contains("range: bytes=0-0");
                    let answer = if line.starts_with("HEAD /file") {
                        "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n".to_string()
                    } else if line.starts_with("GET /file") && ranged {
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: 1\r\n\r\nx".to_string()
                    } else if line.starts_with("GET /s/ok") {
                        "HTTP/1.1 302 Found\r\nLocation: /file\r\nContent-Length: 0\r\n\r\n".to_string()
                    } else if line.starts_with("GET /s/bad") {
                        "HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n".to_string()
                    } else if line.contains("/loop") {
                        "HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n".to_string()
                    } else {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_string()
                    };
                    let _ = socket.write_all(answer.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn requests() {
        let base = server().await;
        let (client, no_redirects) = (probe_client(true).unwrap(), probe_client(false).unwrap());
        let target = |link: String, short: Option<(String, String)>| Target { id: "x".into(), name: "x".into(), link, short, head_only: false };
        // HEAD 405, then the ranged GET's 206.
        let checked = check(&client, &no_redirects, &target(format!("{base}/file"), None), 0).await;
        assert_eq!(checked.outcome.state, State::Ok);
        // Behind Aktar Edge no GET follows, so nothing is counted.
        let edge = Target { head_only: true, ..target(format!("{base}/file"), None) };
        let checked = check(&client, &no_redirects, &edge, 0).await;
        assert_ne!(checked.outcome.state, State::Ok);
        let checked = check(&client, &no_redirects, &target(format!("{base}/gone"), None), 0).await;
        assert_eq!(checked.outcome.state, State::NotFound);
        // A short link that redirects to the file, and one that doesn't.
        let file = format!("{base}/file");
        let checked = check(&client, &no_redirects, &target(file.clone(), Some((format!("{base}/s/ok"), file.clone()))), 0).await;
        assert_eq!(checked.outcome.state, State::Ok);
        let checked = check(&client, &no_redirects, &target(file.clone(), Some((format!("{base}/s/bad"), file.clone()))), 0).await;
        assert_eq!(checked.outcome.state, State::ShortLinkBroken);
        // A redirect loop: the 3-run rule.
        let checked = check(&client, &no_redirects, &target(format!("{base}/loop"), None), 0).await;
        assert!(checked.transient && !checked.network);
        assert_eq!(checked.outcome.state, State::Unchanged);
        let checked = check(&client, &no_redirects, &target(format!("{base}/loop"), None), 2).await;
        assert_eq!(checked.outcome.state, State::ServerError);
        // Nothing listening: a network failure.
        let checked = check(&client, &no_redirects, &target("http://127.0.0.1:9/x".into(), None), 0).await;
        assert!(checked.network);
    }

    #[test]
    fn states_are_kept() {
        let folder = std::env::temp_dir().join(format!("aktar-link-health-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let directory = &folder;
        let health = LinkHealth::load(directory);
        {
            let mut saved = health.saved.lock().unwrap();
            saved.entries.insert("a".into(), Entry { state: State::NotFound, reason: None, consecutive: 0, checked_at: 1, broken_since: Some(1) });
            saved.last_run = Some(1);
            health.save(&saved);
        }
        let again = LinkHealth::load(directory);
        let overview = again.overview();
        assert!(overview.entries["a"].broken);
        assert_eq!(overview.entries["a"].label, "Not found");
        assert_eq!(overview.last_run, Some(1));
        assert!(again.forget(&["a".into()]));
        assert!(LinkHealth::load(directory).overview().entries.is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
