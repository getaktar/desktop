//! A file request's notify URL (docs/share-pages.md, part 4, "Notify
//! URL"): after a check that collected files, one POST from this app.
//! ntfy, Slack and Discord get a message in the shape they expect; any
//! other address gets JSON. Failures are logged and dropped, never retried.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::json;

use crate::file_requests::FileRequest;
use crate::t;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ntfy,
    Slack,
    Discord,
    Json,
}

/// One collected file, as the notify URL hears of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub size: i64,
    /// Its link; none for a destination that copies temporary links (the
    /// public URL wouldn't open).
    pub url: Option<String>,
    pub note: Option<String>,
}

pub const TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_LENGTH: usize = 2000;
/// Discord stops at 2000 characters.
const DISCORD_MAX_CHARS: usize = 2000;

/// A notify URL as kept: trimmed, https only, with a host, at most 2000
/// characters. Empty text is none; anything else that doesn't pass is an
/// error, with the message to show.
pub fn normalized(text: &str) -> Result<Option<String>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let invalid = || t!("The notify URL must start with https://.");
    // Like URLComponents on the Mac: no spaces or control characters inside.
    if trimmed.chars().count() > MAX_LENGTH || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid());
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| invalid())?;
    if parsed.scheme() != "https" || parsed.host_str().is_none_or(str::is_empty) {
        return Err(invalid());
    }
    Ok(Some(trimmed.to_string()))
}

/// Which shape the URL gets, from its address alone.
pub fn kind(url: &str) -> Kind {
    let Ok(parsed) = url::Url::parse(url) else { return Kind::Json };
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else { return Kind::Json };
    if host == "hooks.slack.com" {
        return Kind::Slack;
    }
    if (host == "discord.com" || host == "discordapp.com" || host.ends_with(".discord.com")) && parsed.path().starts_with("/api/webhooks/") {
        return Kind::Discord;
    }
    if host == "ntfy.sh" || host.starts_with("ntfy.") {
        return Kind::Ntfy;
    }
    Kind::Json
}

/// "Request: Logs", or "Request" for one without a title.
pub fn source_label(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        t!("Request")
    } else {
        t!("Request: {0}", title)
    }
}

/// "Received 2 files" and "Request: Logs", the notification's lines.
pub fn headline(count: usize, title: &str) -> (String, String) {
    let head = if count == 1 { t!("Received 1 file") } else { t!("Received {0} files", count) };
    (head, source_label(title))
}

/// A sender's message as quoted under a file: in curly quotes.
pub fn quoted(note: &str) -> String {
    format!("\u{201C}{note}\u{201D}")
}

/// The message text: the headline, then a line per file (name, link) and
/// its sender's message, quoted.
pub fn text(count: usize, title: &str, files: &[File]) -> String {
    let (head, source) = headline(count, title);
    let mut lines = vec![format!("{head} - {source}")];
    for file in files {
        lines.push(match &file.url {
            Some(url) => format!("{}: {url}", file.name),
            None => file.name.clone(),
        });
        if let Some(note) = &file.note {
            lines.push(quoted(note));
        }
    }
    lines.join("\n")
}

/// The POST to send: its headers (Content-Type first) and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

#[cfg(test)]
impl Prepared {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }
}

/// The request to send. `now` (Unix milliseconds) is the generic
/// payload's `at`.
pub fn prepare(url: &str, request: &FileRequest, files: &[File], now: i64) -> Prepared {
    let message = text(files.len(), &request.title, files);
    let json_type = ("Content-Type", "application/json".to_string());
    let (headers, body) = match kind(url) {
        Kind::Ntfy => (
            vec![
                ("Content-Type", "text/plain; charset=utf-8".to_string()),
                // Header values must be Latin-1; ntfy reads RFC 2047 words.
                ("Title", encoded_header(&headline(files.len(), &request.title).0)),
                ("Tags", "inbox_tray".to_string()),
            ],
            message.into_bytes(),
        ),
        Kind::Slack => (vec![json_type], json!({ "text": message }).to_string().into_bytes()),
        Kind::Discord => {
            let content: String = message.chars().take(DISCORD_MAX_CHARS).collect();
            (vec![json_type], json!({ "content": content }).to_string().into_bytes())
        }
        Kind::Json => {
            // Keys sorted, as the Mac writes them (inserted in order, so
            // it holds with or without serde_json's preserve_order).
            let files: Vec<serde_json::Value> = files
                .iter()
                .map(|file| {
                    let mut object = serde_json::Map::new();
                    object.insert("name".into(), json!(file.name));
                    if let Some(note) = &file.note {
                        object.insert("note".into(), json!(note));
                    }
                    object.insert("size".into(), json!(file.size));
                    if let Some(url) = &file.url {
                        object.insert("url".into(), json!(url));
                    }
                    serde_json::Value::Object(object)
                })
                .collect();
            let mut payload = serde_json::Map::new();
            payload.insert("at".into(), json!(crate::share_page::iso8601(now)));
            payload.insert("event".into(), json!("request.files"));
            payload.insert("files".into(), serde_json::Value::Array(files));
            let mut about = serde_json::Map::new();
            about.insert("id".into(), json!(request.id));
            about.insert("link".into(), json!(request.link));
            about.insert("title".into(), json!(request.title));
            payload.insert("request".into(), serde_json::Value::Object(about));
            payload.insert("text".into(), json!(message));
            (vec![json_type], serde_json::Value::Object(payload).to_string().into_bytes())
        }
    };
    Prepared { url: url.to_string(), headers, body }
}

/// ASCII as is, anything else as an RFC 2047 encoded word.
pub fn encoded_header(value: &str) -> String {
    use base64::Engine as _;
    if value.chars().all(|c| c.is_ascii() && c != '\n' && c != '\r') {
        return value.to_string();
    }
    format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(value.as_bytes()))
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    // No cookie store (reqwest keeps none without its cookies feature).
    CLIENT.get_or_init(|| crate::http::client_builder().timeout(TIMEOUT).connect_timeout(TIMEOUT).build().unwrap_or_default())
}

/// Sends it once; the outcome is only logged.
pub async fn send(url: &str, request: &FileRequest, files: &[File]) {
    if files.is_empty() {
        return;
    }
    let prepared = prepare(url, request, files, crate::util::now_millis());
    // Same as the Mac app and the mobile app, so a receiver can tell the posts apart.
    let mut builder = client().post(&prepared.url).header("User-Agent", format!("Aktar/{}", env!("CARGO_PKG_VERSION")));
    for (name, value) in &prepared.headers {
        builder = builder.header(*name, value);
    }
    match builder.body(prepared.body).send().await {
        Ok(response) if response.status().is_success() => {}
        Ok(response) => log::warn!("Notify URL answered {} for request {}", response.status().as_u16(), request.id),
        Err(error) => log::warn!("Notify URL failed for request {}: {error}", request.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_url_must_be_https() {
        assert_eq!(normalized("  "), Ok(None));
        assert_eq!(normalized(" https://ntfy.sh/my-topic "), Ok(Some("https://ntfy.sh/my-topic".into())));
        assert!(normalized("http://ntfy.sh/x").is_err());
        assert!(normalized("ntfy.sh/x").is_err());
        assert!(normalized("https://").is_err());
        assert!(normalized(&format!("https://example.com/{}", "a".repeat(MAX_LENGTH))).is_err());
        assert!(normalized(&format!("https://example.com/{}", "a".repeat(MAX_LENGTH - 20))).is_ok());
    }

    #[test]
    fn notify_url_kinds() {
        assert_eq!(kind("https://hooks.slack.com/services/T/B/x"), Kind::Slack);
        assert_eq!(kind("https://discord.com/api/webhooks/1/abc"), Kind::Discord);
        assert_eq!(kind("https://ptb.discord.com/api/webhooks/1/abc"), Kind::Discord);
        assert_eq!(kind("https://discordapp.com/api/webhooks/1/abc"), Kind::Discord);
        assert_eq!(kind("https://discord.com/channels/1"), Kind::Json);
        assert_eq!(kind("https://ntfy.sh/topic"), Kind::Ntfy);
        assert_eq!(kind("https://ntfy.example.com/topic"), Kind::Ntfy);
        assert_eq!(kind("https://example.com/hook"), Kind::Json);
    }

    fn request() -> FileRequest {
        FileRequest {
            id: "abc".into(),
            destination_id: "D".into(),
            title: "Logs".into(),
            note: String::new(),
            created_at: "2026-12-04T10:00:00Z".into(),
            expires_at: "2026-12-05T10:00:00Z".into(),
            slot_count: 5,
            max_bytes: 100,
            link: "https://cdn.example.com/.aktar/requests/abc/index.html".into(),
            received: 2,
            closed_at: None,
            accept: None,
            webhook: None,
        }
    }

    fn files() -> Vec<File> {
        vec![
            File { name: "a.log".into(), size: 12, url: Some("https://cdn.example.com/a.log".into()), note: Some("From the crash".into()) },
            File { name: "b.png".into(), size: 34, url: None, note: None },
        ]
    }

    #[test]
    fn generic_payload() {
        let prepared = prepare("https://example.com/hook", &request(), &files(), 0);
        assert_eq!(prepared.header("Content-Type"), Some("application/json"));
        let body = String::from_utf8(prepared.body.clone()).unwrap();
        // Keys sorted.
        assert!(body.starts_with(r#"{"at":"1970-01-01T00:00:00Z","event":"request.files","files":[{"name":"a.log","note":"From the crash","size":12,"url":"https://cdn.example.com/a.log"},{"name":"b.png","size":34}],"request":{"id":"abc","link":"https://cdn.example.com/.aktar/requests/abc/index.html","title":"Logs"},"text":"#), "{body}");
        let object: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(object["event"], "request.files");
        assert_eq!(object["at"], "1970-01-01T00:00:00Z");
        assert_eq!(object["request"]["id"], "abc");
        assert_eq!(object["files"][0]["note"], "From the crash");
        assert_eq!(object["files"][0]["url"], "https://cdn.example.com/a.log");
        assert!(object["files"][1].get("url").is_none());
        assert_eq!(object["files"][1]["size"], 34);
    }

    #[test]
    fn message_shapes() {
        let slack = prepare("https://hooks.slack.com/services/x", &request(), &files(), 0);
        let body: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&slack.body).unwrap();
        assert_eq!(body.keys().collect::<Vec<_>>(), ["text"]);
        assert!(body["text"].as_str().unwrap().contains("a.log: https://cdn.example.com/a.log\n\u{201C}From the crash\u{201D}\nb.png"));

        let discord = prepare("https://discord.com/api/webhooks/1/x", &request(), &files(), 0);
        let body: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&discord.body).unwrap();
        assert_eq!(body.keys().collect::<Vec<_>>(), ["content"]);
        let many: Vec<File> = (0..200).map(|index| File { name: format!("file-{index}.log"), size: 1, url: None, note: None }).collect();
        let long = prepare("https://discord.com/api/webhooks/1/x", &request(), &many, 0);
        let body: serde_json::Value = serde_json::from_slice(&long.body).unwrap();
        assert_eq!(body["content"].as_str().unwrap().chars().count(), 2000);

        let ntfy = prepare("https://ntfy.sh/topic", &request(), &files(), 0);
        assert_eq!(ntfy.header("Content-Type"), Some("text/plain; charset=utf-8"));
        assert!(ntfy.header("Title").is_some());
        assert_eq!(ntfy.header("Tags"), Some("inbox_tray"));
        assert!(String::from_utf8(ntfy.body).unwrap().ends_with("b.png"));
    }

    #[test]
    fn text_format() {
        assert_eq!(
            text(2, "Logs", &files()),
            "Received 2 files - Request: Logs\na.log: https://cdn.example.com/a.log\n\u{201C}From the crash\u{201D}\nb.png"
        );
        assert!(text(1, " ", &files()[1..]).starts_with("Received 1 file - Request\n"));
    }

    #[test]
    fn header_encoding() {
        assert_eq!(encoded_header("Received 2 files"), "Received 2 files");
        assert_eq!(encoded_header("2 dosya alındı"), "=?UTF-8?B?MiBkb3N5YSBhbMSxbmTEsQ==?=");
    }
}
