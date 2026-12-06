//! A custom uploader as a destination (the Mac repo's
//! docs/custom-uploaders.md, a port of its `HTTPUploaderBackend.swift`):
//! the file goes to the server in the request the destination describes
//! (multipart or the raw body), and the link is read from the answer with
//! its templates. The server picks the name, so nothing here can address a
//! file by key: those operations return `StorageError::Unsupported`, and
//! the controls asking for them are hidden (`Capabilities::keys`).
//!
//! Redirects are never followed for the upload or a delete, so the token
//! can't end up on another host. Only a PUT is sent again after a 429, a
//! 5xx or a dropped connection: a POST that failed late may have made the
//! file already.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aws_sdk_s3::primitives::ByteStream;
use aws_smithy_types::body::SdkBody;
use reqwest::header::{HeaderName, HeaderValue, CONTENT_LENGTH, CONTENT_TYPE, LOCATION};
use reqwest::Method;

use super::{innermost, probe, ConnectionResult, CountingBody, Progress, StorageError, UploadResult};
use crate::credentials::StorageCredentials;
use crate::custom_uploader::template::{self, Answer};
use crate::custom_uploader::{fill, is_local, Body, FileInfo, HttpUploader, DELETE_METHODS};
use crate::destinations::DestinationConfig;
use crate::t;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// A delete, reading the answer included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The waits before the second and third try of a PUT, as the S3 SDK's
/// standard retries.
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
/// The most of an answer that's read.
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;
/// A 1×1 transparent PNG (70 bytes), what Test Connection uploads.
pub const TEST_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
    0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0x64, 0x60, 0xF8, 0x5F,
    0x0F, 0x00, 0x02, 0x87, 0x01, 0x80, 0xEB, 0x47, 0xBA, 0x92, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// One shared client, so connections are pooled. It never follows a
/// redirect, keeps no cookies and sends no stored passwords.
fn client() -> reqwest::Client {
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

pub struct HttpUploaderProvider {
    config: DestinationConfig,
    token: String,
}

impl HttpUploaderProvider {
    pub fn new(config: DestinationConfig, credentials: StorageCredentials) -> Self {
        Self { config, token: credentials.secret_access_key }
    }

    pub fn config(&self) -> &DestinationConfig {
        &self.config
    }

    fn uploader(&self) -> HttpUploader {
        self.config.http_uploader.clone().unwrap_or_default()
    }

    // MARK: - Test Connection

    /// Uploads a tiny PNG named aktar-test.png, opens the link it gets back
    /// the way someone it's shared with would, and deletes it again when
    /// the server gave a deletion link.
    pub async fn test_connection(&self) -> Result<ConnectionResult, StorageError> {
        let folder = std::env::temp_dir().join(format!("aktar-uploader-test-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).map_err(|error| StorageError::Unknown(error.to_string()))?;
        let file = folder.join("aktar-test.png");
        let result = async {
            std::fs::write(&file, TEST_PNG).map_err(|error| StorageError::Unknown(error.to_string()))?;
            self.upload(&file, "aktar-test.png", "image/png", Arc::new(Progress::default()), false).await
        }
        .await;
        let _ = std::fs::remove_dir_all(&folder);
        let result = result?;
        let public_link = Some(probe(&result.public_url).await);
        let mut deleted = false;
        if let Some(deletion) = &result.deletion_url {
            deleted = self.delete_link(deletion).await.is_ok();
        }
        Ok(ConnectionResult {
            bucket_reachable: true,
            writable: true,
            public_link,
            uploaded_link: Some(result.public_url),
            test_file_stays: !deleted,
            ..Default::default()
        })
    }

    // MARK: - Uploading

    /// Sends the file in the definition's request. `object_key` is the
    /// rendered path template: its last part is the file name sent.
    pub async fn upload(
        &self,
        path: &Path,
        object_key: &str,
        content_type: &str,
        progress: Arc<Progress>,
        _only_if_new: bool,
    ) -> Result<UploadResult, StorageError> {
        let definition = self.uploader();
        if let Some(problem) = definition.problem() {
            return Err(StorageError::Unknown(problem.to_string()));
        }
        if let Some(problem) = definition.endpoint_problem(&self.config.endpoint) {
            return Err(StorageError::Unknown(problem));
        }
        // A service from the upload provider list takes only some types
        // (Imgur: images), checked before anything is sent.
        if let Some(provider) = self.config.upload_provider.as_deref().and_then(crate::upload_providers::find) {
            if !provider.accepts(content_type) {
                return Err(StorageError::Unknown(provider.refusal()));
            }
            let size = tokio::fs::metadata(path).await.map(|metadata| metadata.len()).unwrap_or_default();
            if provider.max_bytes.is_some_and(|max| size > max) {
                return Err(StorageError::Unknown(t!("The file is too big for this server (413).")));
            }
        }
        let byte_size = tokio::fs::metadata(path).await.map_err(|error| StorageError::Unknown(error.to_string()))?.len();
        let filename = crate::util::last_component(object_key).to_string();
        let file = FileInfo { filename: filename.clone(), mime: content_type.to_string() };
        let (url, headers) = request_parts(&self.config.endpoint, &definition, &self.token, Some(&file))?;

        // The body: the file itself, or a multipart body written next to
        // it first (streamed, a megabyte at a time), so its length is known
        // and every try can send it again.
        let mut made_body: Option<PathBuf> = None;
        let (body_path, body_type) = match definition.body {
            Body::Binary => (path.to_path_buf(), content_type.to_string()),
            Body::Multipart => {
                let boundary = format!("aktar-{}", uuid::Uuid::new_v4());
                let target = std::env::temp_dir().join(format!("aktar-multipart-{}", crate::util::new_id()));
                let fields: Vec<(String, String)> =
                    definition.form_fields.iter().map(|field| (field.name.clone(), fill(&field.value, &self.token, Some(&file), false))).collect();
                let file_field = fill(&definition.file_field, &self.token, Some(&file), false);
                let (source, written, filename, content_type) = (path.to_path_buf(), target.clone(), filename.clone(), content_type.to_string());
                made_body = Some(target.clone());
                let boundary_for_body = boundary.clone();
                let made = tauri::async_runtime::spawn_blocking(move || {
                    write_multipart(&written, &boundary_for_body, &fields, &file_field, &filename, &content_type, &source)
                })
                .await
                .map_err(|error| StorageError::Unknown(error.to_string()))
                .and_then(|result| result.map_err(|error| StorageError::Unknown(error.to_string())));
                if let Err(error) = made {
                    let _ = std::fs::remove_file(&target);
                    return Err(error);
                }
                (target, format!("multipart/form-data; boundary={boundary}"))
            }
        };
        let result = self.send_body(&definition, url, &headers, &body_path, &body_type, &filename, byte_size, progress).await;
        if let Some(made) = made_body {
            let _ = tokio::fs::remove_file(made).await;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_body(
        &self,
        definition: &HttpUploader,
        url: url::Url,
        headers: &[(HeaderName, HeaderValue)],
        body_path: &Path,
        body_type: &str,
        filename: &str,
        byte_size: u64,
        progress: Arc<Progress>,
    ) -> Result<UploadResult, StorageError> {
        let body_size = tokio::fs::metadata(body_path).await.map_err(|error| StorageError::Unknown(error.to_string()))?.len();
        progress.start(body_size, 0);
        let stream = ByteStream::from_path(body_path).await.map_err(|error| StorageError::Unknown(error.to_string()))?.into_inner();
        let method = Method::from_bytes(definition.method.as_bytes()).unwrap_or(Method::POST);
        // Only a PUT can be sent again safely: a POST that failed late may
        // have made the file already.
        let retries = if method == Method::PUT { RETRY_DELAYS.len() } else { 0 };
        let mut attempt = 0;
        loop {
            progress.sent.store(0, Ordering::Relaxed);
            let inner = stream.try_clone().unwrap_or_else(SdkBody::taken);
            let mut request = client().request(method.clone(), url.clone());
            for (name, value) in headers {
                request = request.header(name.clone(), value.clone());
            }
            // Content-Length always: some servers refuse chunked uploads.
            let request = request
                .header(CONTENT_TYPE, body_type)
                .header(CONTENT_LENGTH, body_size)
                .body(reqwest::Body::wrap(CountingBody { inner, progress: progress.clone(), attempt: None }));
            let outcome = match request.send().await {
                Err(error) => Err((is_retryable(&error), StorageError::Network(innermost(&error)))),
                Ok(response) => {
                    let answer = read_answer(response, filename).await;
                    match answer {
                        Err(error) => Err((true, error)),
                        Ok((status, answer)) => check(status, &answer, definition, &self.token)
                            .map(|()| answer)
                            .map_err(|error| (matches!(error, StorageError::Server(_)), error)),
                    }
                }
            };
            match outcome {
                Ok(answer) => {
                    progress.sent.store(body_size, Ordering::Relaxed);
                    return result(&answer, definition, byte_size as i64, &self.token);
                }
                Err((retryable, error)) => {
                    if retryable && attempt < retries {
                        tokio::time::sleep(RETRY_DELAYS[attempt]).await;
                        attempt += 1;
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }

    // MARK: - Deleting

    /// Sends the definition's delete method to an upload's deletion link.
    /// The request's headers go along only to the endpoint's own host. 2xx
    /// and 404 count as deleted.
    pub async fn delete_link(&self, deletion_url: &str) -> Result<(), StorageError> {
        let definition = self.uploader();
        let url = url::Url::parse(deletion_url.trim()).map_err(|_| StorageError::Unknown(t!("The deletion link isn’t https, so Aktar didn’t open it.")))?;
        let allowed = match url.scheme() {
            "https" => true,
            "http" => is_local(&url) || definition.insecure_http,
            _ => false,
        };
        if !allowed {
            return Err(StorageError::Unknown(t!("The deletion link isn’t https, so Aktar didn’t open it.")));
        }
        let method_name = if DELETE_METHODS.contains(&definition.delete_method.as_str()) { definition.delete_method.as_str() } else { "GET" };
        let method = Method::from_bytes(method_name.as_bytes()).unwrap_or(Method::GET);
        let mut request = client().request(method, url.clone()).timeout(REQUEST_TIMEOUT);
        let endpoint_host = url::Url::parse(&fill(self.config.endpoint.trim(), "", None, true)).ok().and_then(|endpoint| endpoint.host_str().map(str::to_ascii_lowercase));
        if endpoint_host.is_some() && endpoint_host == url.host_str().map(str::to_ascii_lowercase) {
            for (name, value) in header_pairs(&definition, &self.token, None)? {
                request = request.header(name, value);
            }
        }
        let response = request.send().await.map_err(|error| StorageError::Connection(innermost(&error)))?;
        let status = response.status().as_u16();
        if (200..300).contains(&status) || status == 404 {
            return Ok(());
        }
        let (_, answer) = read_answer(response, "").await?;
        Err(StorageError::Unknown(format!("{}{}", t!("The server didn’t delete the file ({0}).", status), preview(&answer.text(), &self.token))))
    }
}

/// The endpoint and query with the request tokens filled in (file name
/// parts percent-encoded), and the headers.
pub fn request_parts(
    endpoint: &str,
    definition: &HttpUploader,
    token: &str,
    file: Option<&FileInfo>,
) -> Result<(url::Url, Vec<(HeaderName, HeaderValue)>), StorageError> {
    let invalid = || StorageError::Unknown(t!("The Request URL isn’t a valid web address."));
    let filled = fill(endpoint.trim(), token, file, true);
    let mut url = url::Url::parse(&filled).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return Err(invalid());
    }
    if !definition.query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for field in &definition.query {
            pairs.append_pair(&field.name, &fill(&field.value, token, file, false));
        }
    }
    Ok((url, header_pairs(definition, token, file)?))
}

fn header_pairs(definition: &HttpUploader, token: &str, file: Option<&FileInfo>) -> Result<Vec<(HeaderName, HeaderValue)>, StorageError> {
    let mut headers = Vec::new();
    for field in definition.headers.iter().filter(|field| !field.name.trim().is_empty()) {
        let name = HeaderName::from_bytes(field.name.trim().as_bytes())
            .map_err(|_| StorageError::Unknown(t!("The header name {0} isn’t valid.", field.name.trim())))?;
        let value = HeaderValue::from_bytes(fill(&field.value, token, file, false).as_bytes())
            .map_err(|_| StorageError::Unknown(t!("The value of the header {0} isn’t valid.", field.name.trim())))?;
        headers.push((name, value));
    }
    Ok(headers)
}

/// `multipart/form-data`: the fields in order, then the file, streamed
/// into `target` a megabyte at a time.
pub fn write_multipart(
    target: &Path,
    boundary: &str,
    fields: &[(String, String)],
    file_field: &str,
    filename: &str,
    content_type: &str,
    source: &Path,
) -> std::io::Result<()> {
    let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"").replace(['\r', '\n'], "");
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(target)?);
    let mut head = String::new();
    for (name, value) in fields {
        head.push_str(&format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n", quoted(name)));
    }
    head.push_str(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {content_type}\r\n\r\n",
        quoted(file_field),
        quoted(filename)
    ));
    out.write_all(head.as_bytes())?;
    let mut input = std::fs::File::open(source)?;
    std::io::copy(&mut input, &mut out)?;
    out.write_all(format!("\r\n--{boundary}--\r\n").as_bytes())?;
    out.flush()
}

/// The status and the answer (its first `MAX_ANSWER_BYTES`).
async fn read_answer(mut response: reqwest::Response, filename: &str) -> Result<(u16, Answer), StorageError> {
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| value.to_str().ok().map(|value| (name.as_str().to_string(), value.to_string())))
        .collect();
    let url = Some(response.url().to_string());
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| StorageError::Network(innermost(&error)))? {
        body.extend_from_slice(&chunk);
        if body.len() >= MAX_ANSWER_BYTES {
            body.truncate(MAX_ANSWER_BYTES);
            break;
        }
    }
    Ok((status, Answer { body, headers, url, filename: filename.to_string() }))
}

/// A 2xx passes. A 3xx names where it pointed (not followed). Otherwise
/// the definition's error message, when it reads anything, or a message
/// for the status; 429 and 5xx as `Server`, which a PUT tries again.
fn check(status: u16, answer: &Answer, definition: &HttpUploader, token: &str) -> Result<(), StorageError> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    if (300..400).contains(&status) {
        let location = answer.header(LOCATION.as_str()).unwrap_or_default();
        return Err(StorageError::Unknown(t!("The server redirected the upload to {0}. Use that address as the Request URL.", masked(location, token))));
    }
    let custom = definition
        .error_message
        .as_deref()
        .and_then(|source| template::evaluate(source, answer).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());
    let message = match (custom, status) {
        (Some(custom), _) => t!("The server said: {0}", masked(&custom, token)),
        (None, 401 | 403) => t!("The server turned the upload down ({0}). Check the token.", status),
        (None, 404) => t!("The server has nothing at the Request URL (404)."),
        (None, 413) => t!("The file is too big for this server (413)."),
        (None, _) => format!("{}{}", t!("The server answered {0}.", status), preview(&answer.text(), token)),
    };
    if status == 429 || (500..600).contains(&status) {
        Err(StorageError::Server(message))
    } else {
        Err(StorageError::Unknown(message))
    }
}

/// The link, thumbnail and deletion link read from a 2xx answer.
pub fn result(answer: &Answer, definition: &HttpUploader, byte_size: i64, token: &str) -> Result<UploadResult, StorageError> {
    let source = if definition.url.trim().is_empty() { "{response}" } else { definition.url.as_str() };
    let text = template::evaluate(source, answer).map(|text| text.trim().to_string()).unwrap_or_default();
    let Some(link) = web_url(&text) else {
        return Err(StorageError::Unknown(format!("{}{}", t!("The server’s answer didn’t have a link."), preview(&answer.text(), token))));
    };
    let optional = |source: &Option<String>| -> Option<String> {
        let source = source.as_deref().filter(|source| !source.is_empty())?;
        let value = template::evaluate(source, answer).ok()?;
        web_url(value.trim()).map(|url| url.to_string())
    };
    let mut key = link.path().trim_start_matches('/').to_string();
    if key.is_empty() {
        key = answer.filename.clone();
    }
    Ok(UploadResult {
        object_key: percent_encoding::percent_decode_str(&key).decode_utf8_lossy().into_owned(),
        public_url: link.to_string(),
        byte_size,
        deletion_url: optional(&definition.deletion_url),
        thumbnail_url: optional(&definition.thumbnail_url),
        remote: None,
    })
}

/// An absolute http(s) address, or None.
pub fn web_url(text: &str) -> Option<url::Url> {
    let url = url::Url::parse(text).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty())).then_some(url)
}

/// `text` with the token masked.
fn masked(text: &str, token: &str) -> String {
    if token.chars().count() < 4 {
        text.to_string()
    } else {
        text.replace(token, "••••")
    }
}

/// " The answer began: …" with the first 200 characters (the token
/// masked), or nothing.
pub fn preview(text: &str, token: &str) -> String {
    let trimmed = masked(text.trim(), token);
    if trimmed.is_empty() {
        return String::new();
    }
    let start: String = if trimmed.chars().count() > 200 { format!("{}…", trimmed.chars().take(200).collect::<String>()) } else { trimmed };
    format!(" {}", t!("The answer began: {0}", start))
}

fn is_retryable(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request() || error.is_body()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_uploader::Field;

    fn answer(body: &str) -> Answer {
        Answer { body: body.as_bytes().to_vec(), headers: vec![("Location".into(), "https://other.example.com/x".into())], url: None, filename: "a b.png".into() }
    }

    #[test]
    fn builds_the_request() {
        let definition = HttpUploader {
            query: vec![Field::new("name", "{basename}"), Field::new("key", "{token}")],
            headers: vec![Field::new("Authorization", "Bearer {token}"), Field::new("X-File-Name", "{filename}"), Field::new(" ", "dropped")],
            ..Default::default()
        };
        let file = FileInfo { filename: "a b.png".into(), mime: "image/png".into() };
        let (url, headers) = request_parts("https://u.example.com/up/{filename}?x=1", &definition, "t0k", Some(&file)).unwrap();
        assert_eq!(url.as_str(), "https://u.example.com/up/a%20b.png?x=1&name=a+b&key=t0k");
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].1, "Bearer t0k");
        assert_eq!(headers[1].1, "a b.png");
        assert!(request_parts("not a url", &definition, "", None).is_err());
        let bad = HttpUploader { headers: vec![Field::new("Bad Name", "v")], ..Default::default() };
        assert!(request_parts("https://u.example.com", &bad, "", None).is_err());
    }

    #[test]
    fn writes_multipart() {
        let folder = std::env::temp_dir().join(format!("aktar-multipart-test-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("in.bin");
        std::fs::write(&source, b"DATA").unwrap();
        let target = folder.join("body");
        write_multipart(&target, "B", &[("album".into(), "x".into())], "file", "a\"b.png", "image/png", &source).unwrap();
        let body = std::fs::read_to_string(&target).unwrap();
        assert_eq!(
            body,
            "--B\r\nContent-Disposition: form-data; name=\"album\"\r\n\r\nx\r\n--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a\\\"b.png\"\r\nContent-Type: image/png\r\n\r\nDATA\r\n--B--\r\n"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn reads_the_link() {
        let definition = HttpUploader { url: "{json:url}".into(), deletion_url: Some("{json:del}".into()), thumbnail_url: Some("{json:nope}".into()), ..Default::default() };
        let found = result(&answer(r#"{"url":"https://f.example.com/x/a%20b.png","del":"https://f.example.com/d/1"}"#), &definition, 5, "").unwrap();
        assert_eq!(found.public_url, "https://f.example.com/x/a%20b.png");
        assert_eq!(found.object_key, "x/a b.png");
        assert_eq!(found.deletion_url.as_deref(), Some("https://f.example.com/d/1"));
        assert_eq!(found.thumbnail_url, None);
        // The whole answer, as in ShareX.
        let whole = result(&answer(" https://catbox.example.com/q.png \n"), &HttpUploader::default(), 1, "").unwrap();
        assert_eq!(whole.public_url, "https://catbox.example.com/q.png");
        // A link without a path names the file.
        assert_eq!(result(&answer("https://h.example.com"), &HttpUploader::default(), 1, "").unwrap().object_key, "a b.png");
        // No link: the answer's start, the token masked.
        let error = result(&answer("error: secret-token-1 is wrong"), &definition, 1, "secret-token-1").unwrap_err().to_string();
        assert!(error.contains("error: •••• is wrong") && !error.contains("secret-token-1"), "{error}");
        assert!(result(&answer("javascript:alert(1)"), &HttpUploader::default(), 1, "").is_err());
    }

    #[test]
    fn checks_the_status() {
        let definition = HttpUploader { error_message: Some("{json:error}".into()), ..Default::default() };
        assert!(check(201, &answer(""), &definition, "").is_ok());
        assert!(check(302, &answer(""), &definition, "").unwrap_err().to_string().contains("https://other.example.com/x"));
        assert!(check(400, &answer(r#"{"error":"quota exceeded"}"#), &definition, "").unwrap_err().to_string().contains("quota exceeded"));
        assert!(matches!(check(503, &answer("busy"), &HttpUploader::default(), ""), Err(StorageError::Server(_))));
        assert!(matches!(check(429, &answer(""), &HttpUploader::default(), ""), Err(StorageError::Server(_))));
        assert!(check(401, &answer(""), &HttpUploader::default(), "").unwrap_err().to_string().contains("401"));
        assert!(matches!(check(400, &answer("x"), &HttpUploader::default(), ""), Err(StorageError::Unknown(_))));
    }

    #[test]
    fn test_png_is_a_png() {
        assert_eq!(TEST_PNG.len(), 70);
        assert!(image::load_from_memory(TEST_PNG).is_ok());
    }
}

#[cfg(test)]
mod live_tests;
