//! What the JSON API kinds (Nextcloud's share API, GitHub, Immich, pCloud)
//! share: one client that never follows a redirect (a token never goes to
//! another host), the S3-like retries of a request that failed on the
//! network or with a 5xx or 429, and reading the answer.

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::Value;

use super::{innermost, StorageError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Any request other than sending a file, reading the answer included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The waits before the second and third try, as the S3 SDK's standard
/// retries (three tries, backing off from a second).
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
/// The most of an answer that's read.
const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

pub fn client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            crate::http::client_builder()
                .connect_timeout(CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default()
        })
        .clone()
}

/// The answer: status, its JSON (null when it isn't JSON) and its text.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: StatusCode,
    pub json: Value,
    pub text: String,
    pub headers: reqwest::header::HeaderMap,
}

impl Answer {
    pub fn ok(&self) -> bool {
        self.status.is_success()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

fn is_retryable(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request() || error.is_body()
}

pub fn connection_error(error: reqwest::Error) -> StorageError {
    StorageError::Connection(innermost(&error))
}

/// During an upload, a connection failure is an interrupted upload.
pub fn as_upload_error(error: StorageError) -> StorageError {
    match error {
        StorageError::Connection(message) => StorageError::Network(message),
        other => other,
    }
}

/// Sends what `build` makes (made again for each try) and reads the
/// answer. A dropped connection, a 5xx or a 429 is tried again, three
/// tries in all; `retries` false sends it once.
pub async fn send(build: impl Fn() -> reqwest::RequestBuilder, retries: bool) -> Result<Answer, StorageError> {
    let mut attempt = 0;
    loop {
        let delay = RETRY_DELAYS.get(attempt).copied().filter(|_| retries);
        match build().send().await {
            Err(error) => match delay {
                Some(delay) if is_retryable(&error) => {
                    attempt += 1;
                    tokio::time::sleep(delay).await;
                }
                _ => return Err(connection_error(error)),
            },
            Ok(response) => {
                let status = response.status();
                match delay {
                    Some(delay) if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS => {
                        attempt += 1;
                        tokio::time::sleep(delay).await;
                    }
                    _ => return read(response).await,
                }
            }
        }
    }
}

/// Reads an answer (its first `MAX_ANSWER_BYTES`).
pub async fn read(mut response: reqwest::Response) -> Result<Answer, StorageError> {
    let status = response.status();
    let headers = response.headers().clone();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(connection_error)? {
        body.extend_from_slice(&chunk);
        if body.len() >= MAX_ANSWER_BYTES {
            body.truncate(MAX_ANSWER_BYTES);
            break;
        }
    }
    let text = String::from_utf8_lossy(&body).into_owned();
    let json = serde_json::from_str(&text).unwrap_or(Value::Null);
    Ok(Answer { status, json, text, headers })
}

/// "The server answered with HTTP 409.", as a server error for 5xx and
/// 429 (tried again later) and plain otherwise.
pub fn status_error(status: StatusCode) -> StorageError {
    let message = crate::t!("The server answered with HTTP {0}.", status.as_u16());
    if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        StorageError::Server(message)
    } else {
        StorageError::Unknown(message)
    }
}

/// A JSON value as text, whether the server sent a string or a number.
pub fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// The base of a server's URL: https (or http on this computer), no
/// trailing "/".
pub fn server_url(raw: &str) -> Result<url::Url, StorageError> {
    let invalid = || StorageError::Unknown(crate::t!("Enter the server’s address, such as https://cloud.example.com."));
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(invalid());
    }
    let with_scheme = if trimmed.contains("://") { trimmed.to_string() } else { format!("https://{trimmed}") };
    let url = url::Url::parse(&with_scheme).map_err(|_| invalid())?;
    let local = match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => return Err(invalid()),
    };
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        "http" => return Err(StorageError::InsecureServer),
        _ => return Err(invalid()),
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid());
    }
    Ok(url)
}

/// `base` with `path` after it, `path` starting with "/".
pub fn join(base: &url::Url, path: &str) -> String {
    format!("{}{}", base.as_str().trim_end_matches('/'), path)
}

/// A multipart body written next to the file (fields, then the file),
/// streamed a megabyte at a time, so its length is known and each try can
/// send it again. Remove the returned file once sent.
pub async fn multipart_file(
    fields: Vec<(String, String)>,
    file_field: &str,
    filename: &str,
    content_type: &str,
    source: &std::path::Path,
) -> Result<(std::path::PathBuf, String), StorageError> {
    let boundary = format!("aktar-{}", uuid::Uuid::new_v4());
    let target = std::env::temp_dir().join(format!("aktar-multipart-{}", crate::util::new_id()));
    let (written, boundary_for_body, file_field, filename, content_type, source) =
        (target.clone(), boundary.clone(), file_field.to_string(), filename.to_string(), content_type.to_string(), source.to_path_buf());
    let made = tauri::async_runtime::spawn_blocking(move || {
        super::http::write_multipart(&written, &boundary_for_body, &fields, &file_field, &filename, &content_type, &source)
    })
    .await
    .map_err(|error| StorageError::Unknown(error.to_string()))
    .and_then(|result| result.map_err(|error| StorageError::Unknown(error.to_string())));
    if let Err(error) = made {
        let _ = std::fs::remove_file(&target);
        return Err(error);
    }
    Ok((target, format!("multipart/form-data; boundary={boundary}")))
}

/// A file as a request body that counts what's sent into `progress`
/// (from zero again on each try).
pub struct CountedFile {
    stream: aws_smithy_types::body::SdkBody,
    progress: std::sync::Arc<super::Progress>,
    pub size: u64,
}

impl CountedFile {
    pub async fn open(path: &std::path::Path, progress: std::sync::Arc<super::Progress>) -> Result<Self, StorageError> {
        let size = tokio::fs::metadata(path).await.map_err(|error| StorageError::Unknown(error.to_string()))?.len();
        let stream = aws_sdk_s3::primitives::ByteStream::from_path(path).await.map_err(|error| StorageError::Unknown(error.to_string()))?.into_inner();
        progress.start(size, 0);
        Ok(Self { stream, progress, size })
    }

    pub fn body(&self) -> reqwest::Body {
        self.progress.sent.store(0, std::sync::atomic::Ordering::Relaxed);
        let inner = self.stream.try_clone().unwrap_or_else(aws_smithy_types::body::SdkBody::taken);
        reqwest::Body::wrap(super::CountingBody { inner, progress: self.progress.clone(), attempt: None })
    }

    pub fn done(&self) {
        self.progress.sent.store(self.size, std::sync::atomic::Ordering::Relaxed);
    }
}

/// `query` and `form` for the app's reqwest build (which leaves those
/// features out).
pub trait RequestExt {
    fn query<K: AsRef<str>, V: AsRef<str>>(self, pairs: &[(K, V)]) -> Self;
    fn form<K: AsRef<str>, V: AsRef<str>>(self, pairs: &[(K, V)]) -> Self;
}

impl RequestExt for reqwest::RequestBuilder {
    fn query<K: AsRef<str>, V: AsRef<str>>(self, pairs: &[(K, V)]) -> Self {
        let (client, request) = self.build_split();
        match request {
            Ok(mut request) => {
                request.url_mut().query_pairs_mut().extend_pairs(pairs.iter().map(|(key, value)| (key.as_ref(), value.as_ref())));
                reqwest::RequestBuilder::from_parts(client, request)
            }
            // Fails again when sent, with its own error.
            Err(_) => client.get("aktar-invalid-url"),
        }
    }

    fn form<K: AsRef<str>, V: AsRef<str>>(self, pairs: &[(K, V)]) -> Self {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs.iter().map(|(key, value)| (key.as_ref(), value.as_ref()))).finish();
        self.header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(body)
    }
}
