//! Custom uploaders (the Mac repo's docs/custom-uploaders.md): a
//! destination whose file goes to an HTTP endpoint in a request the user
//! (or an imported ShareX, ishare or PicGo file) describes, with the link
//! read from the answer. The definition is the destination's
//! `httpUploader`, with the same JSON as the Mac's `HTTPUploader`, so
//! destinations.json and QR transfers stay interchangeable; the token is
//! the credential's `secret_access_key`, and request values refer to it as
//! `{token}`.

pub mod commands;
pub mod import;
pub mod template;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::t;

/// How the file is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Body {
    /// `multipart/form-data`: the form fields, then the file.
    #[default]
    Multipart,
    /// The file as the whole body.
    Binary,
}

/// Where a definition came from, for the form's note only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Manual,
    Sharex,
    Ishare,
    Picgo,
    Upic,
}

pub const METHODS: [&str; 3] = ["POST", "PUT", "PATCH"];
pub const DELETE_METHODS: [&str; 3] = ["GET", "DELETE", "POST"];

/// A name and a value, in the order the user (or the imported file) gave
/// them: some servers read form fields in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub name: String,
    #[serde(default)]
    pub value: String,
}

impl Field {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { name: name.into(), value: value.into() }
    }
}

/// How a custom uploader sends a file and reads the link back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpUploader {
    pub method: String,
    pub query: Vec<Field>,
    pub headers: Vec<Field>,
    pub body: Body,
    pub file_field: String,
    pub form_fields: Vec<Field>,
    /// The link; empty means the whole answer, as in ShareX.
    pub url: String,
    #[serde(rename = "thumbnailURL", skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(rename = "deletionURL", skip_serializing_if = "Option::is_none")]
    pub deletion_url: Option<String>,
    pub delete_method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    /// `http://` to a host other than this computer, chosen with a warning.
    #[serde(rename = "insecureHTTP")]
    pub insecure_http: bool,
}

impl Default for HttpUploader {
    fn default() -> Self {
        Self {
            method: "POST".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Body::Multipart,
            file_field: "file".into(),
            form_fields: Vec::new(),
            url: String::new(),
            thumbnail_url: None,
            deletion_url: None,
            delete_method: "GET".into(),
            error_message: None,
            source: None,
            insecure_http: false,
        }
    }
}

/// Each field on its own, as the Mac reads it: one it can't read takes
/// its default rather than the whole definition with it.
impl<'de> Deserialize<'de> for HttpUploader {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let Value::Object(object) = value else { return Err(serde::de::Error::custom("httpUploader isn't an object")) };
        let text = |key: &str| object.get(key).and_then(Value::as_str).map(str::to_string);
        let fields = |key: &str| object.get(key).and_then(|value| serde_json::from_value::<Vec<Field>>(value.clone()).ok()).unwrap_or_default();
        let defaults = HttpUploader::default();
        Ok(HttpUploader {
            method: text("method").map(|method| method.to_uppercase()).unwrap_or(defaults.method),
            query: fields("query"),
            headers: fields("headers"),
            body: object.get("body").and_then(|value| serde_json::from_value(value.clone()).ok()).unwrap_or_default(),
            file_field: text("fileField").unwrap_or(defaults.file_field),
            form_fields: fields("formFields"),
            url: text("url").unwrap_or_default(),
            thumbnail_url: text("thumbnailURL"),
            deletion_url: text("deletionURL"),
            delete_method: text("deleteMethod").map(|method| method.to_uppercase()).unwrap_or(defaults.delete_method),
            error_message: text("errorMessage"),
            source: object.get("source").and_then(|value| serde_json::from_value(value.clone()).ok()),
            insecure_http: object.get("insecureHTTP").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

/// The file a request is made for.
#[derive(Debug, Clone)]
pub struct FileInfo {
    pub filename: String,
    pub mime: String,
}

/// The tokens a request value may hold; other braces are text.
pub const REQUEST_TOKENS: [&str; 6] = ["{token}", "{basic}", "{filename}", "{basename}", "{ext}", "{mime}"];

/// RFC 3986's unreserved characters stay; everything else is encoded.
const UNRESERVED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

/// A file name's extension (after the last dot, not a leading one) and
/// the name without it.
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => (&name[..dot], &name[dot + 1..]),
        _ => (name, ""),
    }
}

/// `value` with the request tokens filled in. `encode` percent-encodes the
/// file name parts (the endpoint and the query).
pub fn fill(value: &str, token: &str, file: Option<&FileInfo>, encode: bool) -> String {
    use base64::Engine as _;
    if !value.contains('{') {
        return value.to_string();
    }
    let name = file.map(|file| file.filename.as_str()).unwrap_or_default();
    let (base, ext) = split_name(name);
    let e = |text: &str| if encode { percent_encoding::utf8_percent_encode(text, UNRESERVED).to_string() } else { text.to_string() };
    let mut out = String::new();
    let mut rest = value;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let starts = |token: &&&str| tail.len() >= token.len() && tail.as_bytes()[..token.len()].eq_ignore_ascii_case(token.as_bytes());
        match REQUEST_TOKENS.iter().find(starts) {
            Some(found) => {
                match *found {
                    "{token}" => out.push_str(token),
                    "{basic}" => out.push_str(&base64::engine::general_purpose::STANDARD.encode(token)),
                    "{filename}" => out.push_str(&e(name)),
                    "{basename}" => out.push_str(&e(base)),
                    "{ext}" => out.push_str(&e(ext)),
                    "{mime}" => out.push_str(file.map(|file| file.mime.as_str()).unwrap_or_default()),
                    _ => {}
                }
                rest = &tail[found.len()..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether a URL is to this computer, where plain http is fine.
pub fn is_local(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

/// What's wrong with a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Method,
    FileField,
    Template { field: String, error: template::ParseError },
}

impl std::fmt::Display for Problem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::Method => formatter.write_str(&t!("The method must be POST, PUT or PATCH.")),
            Problem::FileField => formatter.write_str(&t!("Enter the file field’s name.")),
            Problem::Template { field, error } => write!(formatter, "{field}: {error}"),
        }
    }
}

impl HttpUploader {
    /// Why `endpoint` can't be used as the Request URL, or None.
    pub fn endpoint_problem(&self, endpoint: &str) -> Option<String> {
        let file = FileInfo { filename: "a.png".into(), mime: "image/png".into() };
        let filled = fill(endpoint.trim(), "", Some(&file), true);
        let parsed = url::Url::parse(&filled).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty()));
        let Some(url) = parsed else { return Some(t!("Enter the address uploads are sent to, starting with https://.")) };
        if url.scheme() == "http" && !self.insecure_http && !is_local(&url) {
            return Some(t!("This address isn’t https. Turn on Allow Insecure HTTP to use it anyway."));
        }
        None
    }

    /// What's wrong with the definition, checked when it's saved or
    /// imported so nothing fails for the first time on an upload.
    pub fn problem(&self) -> Option<Problem> {
        if !METHODS.contains(&self.method.as_str()) {
            return Some(Problem::Method);
        }
        if self.body == Body::Multipart && self.file_field.trim().is_empty() {
            return Some(Problem::FileField);
        }
        let templates = [
            (t!("Link"), Some(&self.url)),
            (t!("Thumbnail Link"), self.thumbnail_url.as_ref()),
            (t!("Deletion Link"), self.deletion_url.as_ref()),
            (t!("Error Message"), self.error_message.as_ref()),
        ];
        for (field, source) in templates {
            let Some(source) = source.filter(|source| !source.is_empty()) else { continue };
            if let Err(error) = template::validate(source) {
                return Some(Problem::Template { field, error });
            }
        }
        None
    }

    /// Stored the one way: methods uppercase and known, empty templates
    /// none, fields without a name dropped.
    pub fn sanitize(&mut self) {
        self.method = self.method.trim().to_uppercase();
        self.delete_method = self.delete_method.trim().to_uppercase();
        if !DELETE_METHODS.contains(&self.delete_method.as_str()) {
            self.delete_method = "GET".into();
        }
        self.file_field = self.file_field.trim().to_string();
        for fields in [&mut self.query, &mut self.headers, &mut self.form_fields] {
            fields.retain(|field| !field.name.trim().is_empty());
            for field in fields.iter_mut() {
                field.name = field.name.trim().to_string();
            }
        }
        for template in [&mut self.thumbnail_url, &mut self.deletion_url, &mut self.error_message] {
            if template.as_deref().is_some_and(|text| text.trim().is_empty()) {
                *template = None;
            }
        }
    }

    /// Every function the answer templates use, for a consent screen.
    pub fn answer_functions(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for source in [Some(&self.url), self.thumbnail_url.as_ref(), self.deletion_url.as_ref(), self.error_message.as_ref()].into_iter().flatten() {
            for name in template::functions(source) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if self.url.trim().is_empty() && !names.iter().any(|name| name == "response") {
            names.insert(0, "response".into());
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> FileInfo {
        FileInfo { filename: "my shot.png".into(), mime: "image/png".into() }
    }

    #[test]
    fn fills_request_tokens() {
        let file = png();
        assert_eq!(fill("Bearer {token}", "s3cret", Some(&file), false), "Bearer s3cret");
        assert_eq!(fill("Basic {basic}", "user:pass", None, false), "Basic dXNlcjpwYXNz");
        assert_eq!(fill("{filename}|{basename}|{ext}|{mime}", "", Some(&file), false), "my shot.png|my shot|png|image/png");
        assert_eq!(fill("https://u.example.com/{FileName}?n={basename}", "", Some(&file), true), "https://u.example.com/my%20shot.png?n=my%20shot");
        // Other braces are text, and nothing else is evaluated.
        assert_eq!(fill("{json:url} {random} {", "t", Some(&file), false), "{json:url} {random} {");
        assert_eq!(fill("no braces", "t", None, false), "no braces");
        // Without a file the file tokens are empty.
        assert_eq!(fill("x{filename}y{ext}", "t", None, false), "xy");
        // A leading dot isn't an extension.
        let dotfile = FileInfo { filename: ".env".into(), mime: "text/plain".into() };
        assert_eq!(fill("{basename}/{ext}", "", Some(&dotfile), false), ".env/");
        let unicode = FileInfo { filename: "ç ö.txt".into(), mime: "text/plain".into() };
        assert_eq!(fill("{filename}", "", Some(&unicode), true), "%C3%A7%20%C3%B6.txt");
        assert_eq!(fill("{EXT}çççç", "", Some(&unicode), false), "txtçççç");
    }

    #[test]
    fn checks_the_endpoint() {
        let mut uploader = HttpUploader::default();
        assert!(uploader.endpoint_problem("https://files.example.com/api/upload").is_none());
        assert!(uploader.endpoint_problem("https://files.example.com/u/{filename}?k={token}").is_none());
        assert!(uploader.endpoint_problem("http://127.0.0.1:8080/upload").is_none());
        assert!(uploader.endpoint_problem("http://localhost/upload").is_none());
        assert!(uploader.endpoint_problem("http://[::1]:9/upload").is_none());
        assert!(uploader.endpoint_problem("http://files.example.com/upload").is_some());
        assert!(uploader.endpoint_problem("files.example.com").is_some());
        assert!(uploader.endpoint_problem("ftp://files.example.com").is_some());
        assert!(uploader.endpoint_problem("").is_some());
        uploader.insecure_http = true;
        assert!(uploader.endpoint_problem("http://files.example.com/upload").is_none());
    }

    #[test]
    fn finds_problems() {
        let mut uploader = HttpUploader { url: "{json:url}".into(), ..Default::default() };
        assert_eq!(uploader.problem(), None);
        uploader.method = "GET".into();
        assert_eq!(uploader.problem(), Some(Problem::Method));
        uploader.method = "PUT".into();
        uploader.file_field = " ".into();
        assert_eq!(uploader.problem(), Some(Problem::FileField));
        uploader.body = Body::Binary;
        assert_eq!(uploader.problem(), None);
        uploader.deletion_url = Some("{random}".into());
        assert!(matches!(uploader.problem(), Some(Problem::Template { error: template::ParseError::UnknownFunction(_), .. })));
    }

    #[test]
    fn reads_and_writes_the_macs_json() {
        let json = serde_json::json!({
            "method": "put", "query": [{"name": "a", "value": "1"}], "headers": [{"name": "Authorization", "value": "Bearer {token}"}],
            "body": "binary", "fileField": "f", "formFields": [{"name": "x"}], "url": "{json:url}",
            "thumbnailURL": "{json:thumb}", "deletionURL": "{json:del}", "deleteMethod": "delete",
            "errorMessage": "{json:error}", "source": "sharex", "insecureHTTP": true, "unknown": 1
        });
        let uploader: HttpUploader = serde_json::from_value(json).unwrap();
        assert_eq!(uploader.method, "PUT");
        assert_eq!(uploader.body, Body::Binary);
        assert_eq!(uploader.form_fields, vec![Field::new("x", "")]);
        assert_eq!(uploader.delete_method, "DELETE");
        assert_eq!(uploader.source, Some(Source::Sharex));
        assert!(uploader.insecure_http);
        let written = serde_json::to_value(&uploader).unwrap();
        assert_eq!(written["thumbnailURL"], "{json:thumb}");
        assert_eq!(written["deletionURL"], "{json:del}");
        assert_eq!(written["insecureHTTP"], true);
        assert_eq!(written["fileField"], "f");
        assert_eq!(written["formFields"][0]["value"], "");
        // Lenient: an unreadable field takes its default.
        let odd: HttpUploader = serde_json::from_value(serde_json::json!({"method": 5, "body": "xml", "headers": "no", "url": "{response}"})).unwrap();
        assert_eq!((odd.method.as_str(), odd.body, odd.headers.len(), odd.url.as_str()), ("POST", Body::Multipart, 0, "{response}"));
        // Defaults, and none of the optional fields written.
        let empty: HttpUploader = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(empty, HttpUploader::default());
        let written = serde_json::to_value(&empty).unwrap();
        assert!(written.get("deletionURL").is_none() && written.get("source").is_none());
    }

    #[test]
    fn lists_answer_functions() {
        let uploader = HttpUploader {
            headers: vec![Field::new("Authorization", "Bearer {token}"), Field::new("X-Other", "v")],
            query: vec![Field::new("key", "{TOKEN}")],
            form_fields: vec![Field::new("auth", "{basic}")],
            url: "{json:files[0].url}".into(),
            deletion_url: Some("{regex:a|1}".into()),
            ..Default::default()
        };
        assert_eq!(uploader.answer_functions(), vec!["json", "regex"]);
        assert_eq!(HttpUploader::default().answer_functions(), vec!["response"]);
    }
}
