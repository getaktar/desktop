//! The Worker's API (docs/aktar-edge.md, "Worker API"): the public
//! `/_aktar/v1/info`, and the admin requests under `/_aktar/v1/admin/`
//! with the edge key as the bearer token. The key only goes into the
//! Authorization header, never into a message or the log.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::t;

const TIMEOUT: Duration = Duration::from_secs(15);
const LONG_TIMEOUT: Duration = Duration::from_secs(60);

/// What `/_aktar/v1/info` says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub app: String,
    pub version: String,
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub features: Vec<String>,
}

/// The Worker's settings (`GET status`'s `config`, `PUT config`'s answer).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub notify_url: Option<String>,
    #[serde(default)]
    pub notify_format: Option<String>,
    #[serde(default)]
    pub notify_kinds: Vec<String>,
    #[serde(default)]
    pub turnstile_site_key: Option<String>,
    #[serde(default)]
    pub has_turnstile_secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    #[serde(default)]
    pub keys: u64,
    #[serde(default)]
    pub last_event: i64,
    #[serde(default)]
    pub open_limits: u64,
    #[serde(default)]
    pub comments: u64,
    #[serde(default)]
    pub redirects: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub version: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub r2: bool,
    #[serde(default)]
    pub config: Config,
    #[serde(default)]
    pub counts: Counts,
}

/// A key's counts (`POST stats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyStats {
    #[serde(default)]
    pub views: u64,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub bots: u64,
    #[serde(default)]
    pub first_at: Option<i64>,
    #[serde(default)]
    pub last_at: Option<i64>,
}

/// One of the Worker's events (`GET events`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: i64,
    pub kind: String,
    pub key: String,
    #[serde(default)]
    pub at: i64,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// A download limit (`PUT limits`, `GET limits`, E2). Times are Unix
/// seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    pub key: String,
    pub max: u32,
    #[serde(default)]
    pub used: u32,
    #[serde(default)]
    pub remaining: u32,
    #[serde(default)]
    pub delete_file: bool,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub done_at: Option<i64>,
}

/// A share page's comments and reactions (`GET pages`, `PUT pages`, E4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSettings {
    #[serde(default)]
    pub comments: bool,
    #[serde(default)]
    pub reactions: bool,
    /// Emoji to count; only from `GET pages`.
    #[serde(default)]
    pub reaction_counts: HashMap<String, u64>,
}

/// A visitor's comment on a share page (`GET comments`). `at` is Unix
/// seconds; `name` may be empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub at: i64,
}

/// The most keys one `POST stats` takes.
pub const STATS_BATCH: usize = 500;
/// The most keys one `POST forget` takes.
pub const FORGET_BATCH: usize = 100;
/// The most events one `GET events` answers.
pub const EVENTS_BATCH: usize = 500;

/// Talks to one Worker.
pub struct Admin {
    base: String,
    key: String,
    client: reqwest::Client,
    settling: Option<super::installer::Polling>,
}

impl Admin {
    pub fn new(base: &str, key: &str) -> Result<Self, String> {
        let client = crate::http::client_builder().timeout(TIMEOUT).build().map_err(|error| error.to_string())?;
        Ok(Self { base: base.trim_end_matches('/').to_string(), key: key.to_string(), client, settling: None })
    }

    /// For a Worker just uploaded (setup step 6): a 401, a 5xx or no
    /// answer is tried again `every` until `up_to` has gone by, while the
    /// upload and a new database still reach every location.
    pub fn settling(mut self, polling: super::installer::Polling) -> Self {
        self.settling = Some(polling);
        self
    }

    pub async fn status(&self) -> Result<Status, String> {
        decode(self.send(reqwest::Method::GET, "status", None).await?)
    }

    /// Partial update: fields left out stay as they are, null clears.
    pub async fn put_config(&self, fields: Value) -> Result<Config, String> {
        decode(self.send(reqwest::Method::PUT, "config", Some(fields)).await?)
    }

    /// Counts for `keys`; keys without any are left out. Sent in batches
    /// of `STATS_BATCH`.
    pub async fn stats(&self, keys: &[String]) -> Result<HashMap<String, KeyStats>, String> {
        let mut all = HashMap::new();
        for chunk in keys.chunks(STATS_BATCH) {
            let mut answer = self.send(reqwest::Method::POST, "stats", Some(json!({ "keys": chunk }))).await?;
            let stats: HashMap<String, KeyStats> = serde_json::from_value(answer.get_mut("stats").map(Value::take).unwrap_or_default()).unwrap_or_default();
            all.extend(stats);
        }
        Ok(all)
    }

    /// Events after `since`, oldest first, and the last id.
    pub async fn events(&self, since: i64, limit: usize) -> Result<(Vec<Event>, i64), String> {
        let path = format!("events?since={}&limit={}", since.max(0), limit.clamp(1, EVENTS_BATCH));
        let answer = self.send(reqwest::Method::GET, &path, None).await?;
        let events: Vec<Event> = answer["events"].as_array().into_iter().flatten().filter_map(|event| serde_json::from_value(event.clone()).ok()).collect();
        let last = answer["last"].as_i64().unwrap_or_else(|| events.last().map_or(since, |event| event.id));
        Ok((events, last))
    }

    /// Registers a download limit for a limited key (E2).
    pub async fn put_limit(&self, key: &str, max: u32, delete_file: bool) -> Result<Limit, String> {
        decode(self.send(reqwest::Method::PUT, "limits", Some(json!({ "key": key, "max": max, "deleteFile": delete_file }))).await?)
    }

    /// The key's limit, or none when it has none (404).
    pub async fn limit(&self, key: &str) -> Result<Option<Limit>, String> {
        let route = format!("limits?key={}", super::encode_component(key));
        match self.send_with_status(reqwest::Method::GET, &route, None).await? {
            (404, _) => Ok(None),
            (_, value) => decode(value).map(Some),
        }
    }

    /// Takes the limit away: the key answers 404 from then on.
    pub async fn delete_limit(&self, key: &str) -> Result<(), String> {
        let route = format!("limits?key={}", super::encode_component(key));
        self.send(reqwest::Method::DELETE, &route, None).await.map(|_| ())
    }

    /// Drops what the Worker keeps about deleted files (`POST forget`): their
    /// counts, events, limits, share page settings, comments and reactions.
    /// Sent in batches of `FORGET_BATCH`. A Worker older than `forget`
    /// answers 404, an error like any other.
    pub async fn forget(&self, keys: &[String]) -> Result<(), String> {
        let keys: Vec<&String> = keys.iter().filter(|key| !key.is_empty()).collect();
        for chunk in keys.chunks(FORGET_BATCH) {
            self.send(reqwest::Method::POST, "forget", Some(json!({ "keys": chunk }))).await?;
        }
        Ok(())
    }

    /// `DELETE limits` as a step of a pending clean-up (docs/aktar-edge.md,
    /// "Pending clean-ups"): whether it's done, see `cleanup_step`.
    pub async fn delete_limit_step(&self, key: &str) -> bool {
        let route = format!("limits?key={}", super::encode_component(key));
        self.cleanup_step(reqwest::Method::DELETE, &route, None).await
    }

    /// `POST forget` as a step of a pending clean-up, every batch tried:
    /// whether all of them are done. No keys, no request.
    pub async fn forget_step(&self, keys: &[String]) -> bool {
        let keys: Vec<&String> = keys.iter().filter(|key| !key.is_empty()).collect();
        let mut done = true;
        for chunk in keys.chunks(FORGET_BATCH) {
            done &= self.cleanup_step(reqwest::Method::POST, "forget", Some(json!({ "keys": chunk }))).await;
        }
        done
    }

    /// One clean-up request. Undone (false, tried again at the next launch)
    /// when the Worker can't be reached: no answer, an answer that isn't
    /// the Worker's JSON, or a 5xx. A 4xx (a refused key, the 404 of a
    /// Worker made before `forget`) is final, since trying again can't
    /// change it, so it counts as done like a 2xx.
    async fn cleanup_step(&self, method: reqwest::Method, route: &str, body: Option<Value>) -> bool {
        let name = route.split('?').next().unwrap_or(route).to_string();
        let mut request = self.client.request(method, format!("{}/_aktar/v1/admin/{route}", self.base)).bearer_auth(&self.key);
        if let Some(body) = body {
            request = request.header("Content-Type", "application/json").body(body.to_string());
        }
        let answer = match request.send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                response.bytes().await.ok().map(|bytes| (status, bytes))
            }
            Err(_) => None,
        };
        let Some((status, bytes)) = answer else {
            log::info!("Edge clean-up: no answer to {name}, tried again at the next launch");
            return false;
        };
        let from_edge = serde_json::from_slice::<Value>(&bytes).is_ok_and(|value| value.is_object());
        if !from_edge || status >= 500 {
            log::info!("Edge clean-up: {name} answered {status}, tried again at the next launch");
            return false;
        }
        if status >= 400 {
            log::info!("Edge clean-up: {name} answered {status}, not tried again");
        }
        true
    }

    /// Closes a long private link (E3): it answers 410 from then on.
    pub async fn revoke(&self, token: &str) -> Result<(), String> {
        self.send(reqwest::Method::POST, "links/revoke", Some(json!({ "token": token }))).await.map(|_| ())
    }

    /// Turns a share page's comments and reactions on or off (E4).
    pub async fn put_page(&self, page: &str, comments: bool, reactions: bool) -> Result<(), String> {
        self.send(reqwest::Method::PUT, "pages", Some(json!({ "page": page, "comments": comments, "reactions": reactions }))).await.map(|_| ())
    }

    /// A share page's settings and its reaction counts.
    pub async fn page(&self, page: &str) -> Result<PageSettings, String> {
        decode(self.send(reqwest::Method::GET, &format!("pages?page={}", super::encode_component(page)), None).await?)
    }

    /// A share page's comments, oldest first.
    pub async fn comments(&self, page: &str) -> Result<Vec<Comment>, String> {
        let answer = self.send(reqwest::Method::GET, &format!("comments?page={}", super::encode_component(page)), None).await?;
        Ok(answer["comments"].as_array().into_iter().flatten().filter_map(|comment| serde_json::from_value(comment.clone()).ok()).collect())
    }

    /// Deletes one comment.
    pub async fn delete_comment(&self, id: i64) -> Result<(), String> {
        self.send(reqwest::Method::DELETE, &format!("comments?id={id}"), None).await.map(|_| ())
    }

    /// The origins the Worker reads from (O4), without their secrets, and
    /// whether it has the R2 binding.
    pub async fn origins(&self) -> Result<super::moving::Origins, String> {
        decode(self.send(reqwest::Method::GET, "origins", None).await?)
    }

    /// Replaces the origins (1 to 4); secrets left out are kept by id.
    pub async fn put_origins(&self, origins: &[super::moving::OriginInput]) -> Result<super::moving::Origins, String> {
        decode(self.send(reqwest::Method::PUT, "origins", Some(json!({ "origins": origins }))).await?)
    }

    /// `PUT redirects` (N4): old paths on an old host to new links, up to
    /// 5000 at a time (they replace by host and path). How many were saved.
    pub async fn put_redirects(&self, items: &[super::service_import::EdgeRedirect]) -> Result<usize, String> {
        let answer = self.send_long(reqwest::Method::PUT, "redirects", json!({ "items": items })).await?;
        Ok(answer["saved"].as_u64().map_or(items.len(), |saved| saved as usize))
    }

    /// `POST stats/import` (N4): views from another service, added to each
    /// key's counts, up to 5000 at a time.
    pub async fn import_stats(&self, items: &[super::service_import::EdgeStat]) -> Result<usize, String> {
        let answer = self.send_long(reqwest::Method::POST, "stats/import", json!({ "items": items })).await?;
        Ok(answer["imported"].as_u64().map_or(items.len(), |imported| imported as usize))
    }

    async fn send(&self, method: reqwest::Method, route: &str, body: Option<Value>) -> Result<Value, String> {
        match self.send_with_status(method, route, body).await? {
            (404, value) => Err(error_message(404, &value)),
            (_, value) => Ok(value),
        }
    }

    /// The answer of a successful request, or a 404's status and body;
    /// other errors as messages.
    async fn send_with_status(&self, method: reqwest::Method, route: &str, body: Option<Value>) -> Result<(u16, Value), String> {
        self.send_timed(method, route, body, None).await
    }

    /// A big batch, which the Worker writes in many statements: given a
    /// minute.
    async fn send_long(&self, method: reqwest::Method, route: &str, body: Value) -> Result<Value, String> {
        match self.send_timed(method, route, Some(body), Some(LONG_TIMEOUT)).await? {
            (404, value) => Err(error_message(404, &value)),
            (_, value) => Ok(value),
        }
    }

    async fn send_timed(&self, method: reqwest::Method, route: &str, body: Option<Value>, timeout: Option<Duration>) -> Result<(u16, Value), String> {
        let started = std::time::Instant::now();
        loop {
            match self.attempt(method.clone(), route, body.as_ref(), timeout).await {
                Ok(answer) => return Ok(answer),
                Err((status, message)) => {
                    let settling = self.settling.as_ref().filter(|polling| started.elapsed() + polling.every <= polling.up_to);
                    match settling {
                        Some(polling) if is_settling(status) => tokio::time::sleep(polling.every).await,
                        _ => return Err(message),
                    }
                }
            }
        }
    }

    /// One request: the answer, or the status (none: no answer) and the
    /// message.
    async fn attempt(&self, method: reqwest::Method, route: &str, body: Option<&Value>, timeout: Option<Duration>) -> Result<(u16, Value), (Option<u16>, String)> {
        let mut request = self.client.request(method, format!("{}/_aktar/v1/admin/{route}", self.base)).bearer_auth(&self.key);
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        if let Some(body) = body {
            request = request.header("Content-Type", "application/json").body(body.to_string());
        }
        let no_answer = |error: reqwest::Error| (None, unreachable_because(&system_error(&error.without_url())));
        let response = request.send().await.map_err(no_answer)?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(no_answer)?;
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if status.is_success() || status.as_u16() == 404 {
            return Ok((status.as_u16(), value));
        }
        Err((Some(status.as_u16()), error_message(status.as_u16(), &value)))
    }
}

/// The innermost cause ("Connection refused (os error 61)"), not
/// reqwest's "error sending request" around it.
fn system_error(error: &reqwest::Error) -> String {
    let mut source: &dyn std::error::Error = error;
    while let Some(next) = source.source() {
        source = next;
    }
    source.to_string()
}

/// What a new Worker answers while it settles: a refused key (the earlier
/// upload still answering), a server error or nothing.
fn is_settling(status: Option<u16>) -> bool {
    status.is_none_or(|status| status == 401 || status >= 500)
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|_| t!("Aktar Edge answered: {0}", "?"))
}

/// The apps' own text for the common answers (docs/aktar-edge.md, "Worker
/// API"): a refused key, else the Worker's English message.
pub fn error_message(status: u16, body: &Value) -> String {
    if status == 401 {
        return t!("The edge key was refused. Set up Edge again to make a new one.");
    }
    match body["error"].as_str().filter(|message| !message.is_empty()) {
        Some(message) => t!("Aktar Edge answered: {0}", without_raw_json(message)),
        None => unreachable_because(&format!("HTTP {status}")),
    }
}

/// The Worker's message without the JSON it quotes ("Bad redirect:
/// {...}" says "Bad redirect"); the whole message goes to the log.
fn without_raw_json(message: &str) -> String {
    match message.find(": {").or_else(|| message.find(": [")) {
        Some(cut) => {
            log::warn!("Aktar Edge answered: {message}");
            message[..cut].trim_end().to_string()
        }
        None => message.to_string(),
    }
}

pub fn unreachable() -> String {
    t!("Aktar Edge can’t be reached right now.")
}

/// `unreachable` with what's underneath (an HTTP status or the system's
/// error), as the Edge section and the setup's result page show it:
/// "Aktar Edge can't be reached right now. (HTTP 503)".
pub fn unreachable_because(detail: &str) -> String {
    match detail.trim() {
        "" => unreachable(),
        detail => format!("{} ({detail})", unreachable()),
    }
}

/// `GET <base>/_aktar/v1/info`, which needs no key. Only an answer from
/// an Aktar Edge Worker counts.
pub async fn info(base: &str) -> Result<Info, String> {
    let client = crate::http::client_builder().timeout(TIMEOUT).build().map_err(|error| error.to_string())?;
    let response = client.get(format!("{}/_aktar/v1/info", base.trim_end_matches('/'))).send().await.map_err(|error| error.without_url().to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let bytes = response.bytes().await.map_err(|error| error.without_url().to_string())?;
    let info: Info = serde_json::from_slice(&bytes).map_err(|_| t!("This address doesn’t answer like Aktar Edge."))?;
    if info.app != super::APP_NAME {
        return Err(t!("This address doesn’t answer like Aktar Edge."));
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_settling_worker_answers() {
        assert!(is_settling(None) && is_settling(Some(401)) && is_settling(Some(500)) && is_settling(Some(503)));
        assert!(!is_settling(Some(400)) && !is_settling(Some(403)) && !is_settling(Some(404)) && !is_settling(Some(429)));
        assert_eq!(unreachable_because("HTTP 503"), "Aktar Edge can’t be reached right now. (HTTP 503)");
        assert_eq!(unreachable_because(" "), unreachable());
    }

    #[test]
    fn worker_messages_leave_out_the_json_they_quote() {
        let body = json!({ "error": "Bad redirect: {\"host\":\"old.example.com\",\"path\":\"/a\",\"target\":\"http://x\"}" });
        assert_eq!(error_message(400, &body), t!("Aktar Edge answered: {0}", "Bad redirect"));
        assert_eq!(error_message(400, &json!({ "error": "keys must be a list of up to 500 object keys." })), t!("Aktar Edge answered: {0}", "keys must be a list of up to 500 object keys."));
        // No message of its own: unreachable, with the status.
        assert_eq!(error_message(502, &Value::Null), format!("{} (HTTP 502)", unreachable()));
        assert_eq!(error_message(503, &json!({ "error": "" })), format!("{} (HTTP 503)", unreachable()));
    }
    use crate::storage::test_server::{requests, serve, Reply};

    #[tokio::test]
    async fn sends_the_key_and_reads_the_answers() {
        let (base, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/_aktar/v1/info") => Reply::json(200, r#"{"app":"aktar-edge","version":"1.0.0","schema":1,"features":["stats"]}"#),
            _ if request.header("authorization") != Some("Bearer edge_secret-key-for-tests") => Reply::json(401, r#"{"error":"Wrong or missing edge key."}"#),
            ("GET", "/_aktar/v1/admin/status") => Reply::json(
                200,
                r#"{"app":"aktar-edge","version":"1.0.0","schema":1,"features":[],"r2":true,"config":{"notifyUrl":null,"notifyFormat":"json","notifyKinds":["first_view"],"turnstileSiteKey":null,"hasTurnstileSecret":false},"counts":{"keys":3,"lastEvent":42,"openLimits":0,"comments":0,"redirects":0}}"#,
            ),
            ("POST", "/_aktar/v1/admin/stats") => Reply::json(200, r#"{"stats":{"a.png":{"views":5,"downloads":2,"bots":1,"firstAt":1700000000,"lastAt":1700000100}}}"#),
            ("GET", "/_aktar/v1/admin/events") => Reply::json(200, r#"{"events":[{"id":43,"kind":"first_view","key":"a.png","at":1,"country":"TR","detail":null},{"id":44,"kind":"weird"}],"last":44}"#),
            ("PUT", "/_aktar/v1/admin/config") => Reply::json(400, r#"{"error":"notifyUrl must be an https URL"}"#),
            _ => Reply::json(404, "{}"),
        })
        .await;
        assert_eq!(info(&base).await.unwrap().version, "1.0.0");
        let admin = Admin::new(&base, "edge_secret-key-for-tests").unwrap();
        let status = admin.status().await.unwrap();
        assert_eq!(status.counts.last_event, 42);
        assert_eq!(status.config.notify_kinds, ["first_view"]);
        let stats = admin.stats(&["a.png".into(), "b.png".into()]).await.unwrap();
        assert_eq!(stats["a.png"].views, 5);
        assert!(!stats.contains_key("b.png"));
        let (events, last) = admin.events(42, 500).await.unwrap();
        // One without its fields is left out.
        assert_eq!((events.len(), last), (1, 44));
        assert_eq!(events[0].country.as_deref(), Some("TR"));
        let refused = admin.put_config(json!({ "notifyUrl": "http://x" })).await.unwrap_err();
        assert!(refused.contains("notifyUrl must be an https URL"), "{refused}");
        let wrong = Admin::new(&base, "edge_other").unwrap().status().await.unwrap_err();
        assert_eq!(wrong, t!("The edge key was refused. Set up Edge again to make a new one."));
        let sent = requests(&log);
        let stats_request = sent.iter().find(|request| request.path().ends_with("/stats")).unwrap();
        assert_eq!(stats_request.json(), json!({ "keys": ["a.png", "b.png"] }));
        assert!(sent.iter().find(|request| request.path().ends_with("/events")).unwrap().target.ends_with("since=42&limit=500"));
        // The key is never in a URL.
        assert!(sent.iter().all(|request| !request.target.contains("secret")));
    }

    #[tokio::test]
    async fn pages_and_comments() {
        let (base, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("PUT", "/_aktar/v1/admin/pages") => Reply::json(200, r#"{"page":"p/a b.html","comments":true,"reactions":true}"#),
            ("GET", "/_aktar/v1/admin/pages") => Reply::json(200, r#"{"page":"p/a b.html","comments":true,"reactions":true,"reactionCounts":{"👍":3,"🎉":1}}"#),
            ("GET", "/_aktar/v1/admin/comments") => Reply::json(200, r#"{"comments":[{"id":7,"name":"","body":"Nice","at":1700000000},{"id":"bad"}]}"#),
            ("DELETE", "/_aktar/v1/admin/comments") => Reply::json(200, r#"{"ok":true}"#),
            _ => Reply::json(404, r#"{"error":"No such admin endpoint."}"#),
        })
        .await;
        let admin = Admin::new(&base, "edge_secret-key-for-tests").unwrap();
        admin.put_page("p/a b.html", true, true).await.unwrap();
        let page = admin.page("p/a b.html").await.unwrap();
        assert!(page.comments && page.reactions);
        assert_eq!(page.reaction_counts["👍"], 3);
        let comments = admin.comments("p/a b.html").await.unwrap();
        assert_eq!(comments, [Comment { id: 7, name: String::new(), body: "Nice".into(), at: 1_700_000_000 }]);
        admin.delete_comment(7).await.unwrap();
        let sent = requests(&log);
        assert_eq!(sent[0].json(), json!({ "page": "p/a b.html", "comments": true, "reactions": true }));
        assert_eq!(sent[1].query("page").as_deref(), Some("p/a b.html"));
        assert_eq!(sent[3].query("id").as_deref(), Some("7"));
    }

    #[tokio::test]
    async fn info_must_come_from_aktar_edge() {
        let (base, _) = serve(|_| Reply::json(200, r#"{"app":"something","version":"1"}"#)).await;
        assert!(info(&base).await.is_err());
    }
}
