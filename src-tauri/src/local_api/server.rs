//! A deliberately tiny HTTP/1.1 server for the local API: loopback only,
//! one request per connection, `Content-Length` bodies only (no chunked
//! encoding), and every request must carry a bearer token, the Default
//! one or a named one (`super::tokens`; read-only ones may only GET), (except
//! `GET /v1/hello`, which proves to a client that it's talking to the
//! Aktar holding the token without sending it). Callers are
//! local tools like the Raycast extension, never browsers, so any request
//! with an `Origin` header is refused outright.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::access_log;
use super::tokens::{Client, Tokens};
use crate::core::SharedCore;

const MAX_HEADER_SIZE: usize = 64 * 1024;
const MAX_IN_MEMORY_BODY: usize = 1024 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// The biggest body taken: 5 GiB. More is refused (413) before any of it
/// is read.
const MAX_BODY: u64 = 5 * 1024 * 1024 * 1024;
/// A body that stops arriving for this long is given up on.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// The most connections open at once, as on the Mac: more are closed at
/// once without an answer, so a misbehaving client can't use up the app's
/// file handles or memory.
const MAX_CONNECTIONS: usize = 32;

/// Hands out the `MAX_CONNECTIONS` slots; each connection holds one until
/// it's done.
struct ConnectionLimit(Arc<Semaphore>);

impl ConnectionLimit {
    fn new(slots: usize) -> Self {
        Self(Arc::new(Semaphore::new(slots)))
    }

    /// A free slot, or None when every one is taken.
    fn admit(&self) -> Option<OwnedSemaphorePermit> {
        self.0.clone().try_acquire_owned().ok()
    }
}

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    /// Every query parameter in order, for repeated ones (`tag=a&tag=b`).
    pub query_list: Vec<(String, String)>,
    /// Small bodies are kept in memory; larger ones are streamed to
    /// `body_file` instead and `body` is left empty.
    pub body: Vec<u8>,
    pub body_file: Option<PathBuf>,
    /// The token the request came with (`GET /v1/tokens` is for full
    /// access only). None only in tests.
    pub client: Option<Client>,
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: &'static str,
}

impl Response {
    pub fn json(status: u16, value: impl Serialize) -> Self {
        Self { status, body: serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec()), content_type: "application/json; charset=utf-8" }
    }

    pub fn png(body: Vec<u8>) -> Self {
        Self { status: 200, body, content_type: "image/png" }
    }

    pub fn no_content() -> Self {
        Self { status: 204, body: Vec::new(), content_type: "application/json; charset=utf-8" }
    }

    pub fn error(status: u16, message: impl Into<String>) -> Self {
        Self::json(status, serde_json::json!({ "error": message.into() }))
    }
}

struct Head {
    method: String,
    path: String,
    query: HashMap<String, String>,
    query_list: Vec<(String, String)>,
    headers: HashMap<String, String>,
    content_length: Option<usize>,
}

/// What the access log needs to know about a request, gathered as it's
/// read.
struct LogContext {
    method: String,
    path: String,
    client: Option<Client>,
    bytes: u64,
}

pub async fn serve(listener: TcpListener, port: u16, core: SharedCore) {
    let limit = ConnectionLimit::new(MAX_CONNECTIONS);
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                // Out of file handles and the like: back off instead of spinning.
                log::warn!("Local API accept failed: {error}");
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                continue;
            }
        };
        // Dropping the stream closes it, unanswered.
        let Some(permit) = limit.admit() else {
            log::debug!("Local API: {MAX_CONNECTIONS} connections open already; closing a new one.");
            continue;
        };
        let core = core.clone();
        tauri::async_runtime::spawn(async move {
            handle_connection(stream, port, &core).await;
            drop(permit);
        });
    }
}

async fn handle_connection(mut stream: TcpStream, port: u16, core: &SharedCore) {
    let mut body_file: Option<PathBuf> = None;
    let mut context: Option<LogContext> = None;
    let response = match read_request(&mut stream, port, core, &mut body_file, &mut context).await {
        Ok(request) => super::router::handle(core, request).await,
        Err(response) => response,
    };
    if let Some(context) = context.filter(|context| logged(context, response.status)) {
        let entry = access_log::Entry::new(
            crate::util::now_millis(),
            context.client.as_ref(),
            &context.method,
            &context.path,
            response.status,
            context.bytes,
        );
        super::log_access(core, entry);
    }
    let _ = write_response(&mut stream, &response).await;
    let _ = stream.shutdown().await;
    if let Some(file) = body_file {
        let _ = tokio::fs::remove_file(file).await;
    }
}

/// Whether a request goes in the access log: everything that got past the
/// token check, and every refusal (401, 403), but never `/v1/hello`.
fn logged(context: &LogContext, status: u16) -> bool {
    context.path != "/v1/hello" && (context.client.is_some() || matches!(status, 401 | 403))
}

/// The routes whose body is a file being uploaded: the access log's
/// `bytes` is its size for these, 0 for everything else.
fn is_upload(method: &str, path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    matches!(
        (method, parts.as_slice()),
        ("POST", ["v1", "uploads"]) | ("POST", ["v1", "uploads", _, "replace"]) | ("PUT", ["v1", "destinations", _, "objects"])
    )
}

async fn read_request(
    stream: &mut TcpStream,
    port: u16,
    core: &SharedCore,
    body_file: &mut Option<PathBuf>,
    context: &mut Option<LogContext>,
) -> Result<Request, Response> {
    let mut buffer = Vec::with_capacity(4096);
    let header_end = tokio::time::timeout(HEADER_TIMEOUT, async {
        let mut chunk = [0u8; 8192];
        loop {
            if let Some(index) = find(&buffer, b"\r\n\r\n") {
                return Ok(index);
            }
            if buffer.len() > MAX_HEADER_SIZE {
                return Err(Response::error(431, "Request headers are too large."));
            }
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return Err(Response::error(400, "Malformed request.")),
                Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            }
        }
    })
    .await
    .map_err(|_| Response::error(408, "Timed out waiting for the request."))??;

    let head = parse_head(&buffer[..header_end]).ok_or_else(|| Response::error(400, "Malformed request."))?;
    let bytes = if is_upload(&head.method, &head.path) { head.content_length.unwrap_or(0) as u64 } else { 0 };
    *context = Some(LogContext { method: head.method.clone(), path: head.path.clone(), client: None, bytes });
    // Checked as soon as the headers arrive, before any body is read, so an
    // unauthorized upload is refused without buffering it first. The
    // tokens are looked up for every request, so a revoked one stops
    // working at once.
    let checked = {
        let tokens = core.local_api.tokens.lock().unwrap();
        early_response(&head, port, &tokens)
    };
    let client = match checked {
        Ok(client) => client,
        Err((response, client)) => {
            if let Some(context) = context.as_mut() {
                context.client = client;
            }
            return Err(response);
        }
    };
    super::touch(core, &client);
    if let Some(context) = context.as_mut() {
        context.client = Some(client.clone());
    }
    let content_length = head.content_length.ok_or_else(|| Response::error(400, "Malformed request."))?;
    if content_length as u64 > MAX_BODY {
        return Err(Response::error(413, "The request body is larger than 5 GB."));
    }

    let mut rest = buffer[header_end + 4..].to_vec();
    rest.truncate(content_length);
    let mut body = Vec::new();
    if content_length > MAX_IN_MEMORY_BODY {
        let path = std::env::temp_dir().join("AktarLocalAPI").join(crate::util::new_id());
        *body_file = Some(path.clone());
        stream_to_file(stream, &path, rest, content_length).await.map_err(|error| match error.kind() {
            std::io::ErrorKind::TimedOut => Response::error(408, "Timed out waiting for the request body."),
            std::io::ErrorKind::UnexpectedEof => Response::error(400, "The request body ended early."),
            _ => Response::error(500, "Could not buffer the request body."),
        })?;
    } else {
        body = rest;
        let mut chunk = [0u8; 64 * 1024];
        while body.len() < content_length {
            match read_some(stream, &mut chunk).await {
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                    return Err(Response::error(408, "Timed out waiting for the request body."));
                }
                Ok(0) | Err(_) => return Err(Response::error(400, "The request body ended early.")),
                Ok(read) => {
                    let wanted = (content_length - body.len()).min(read);
                    body.extend_from_slice(&chunk[..wanted]);
                }
            }
        }
    }

    Ok(Request {
        method: head.method,
        path: head.path,
        query: head.query,
        query_list: head.query_list,
        body,
        body_file: body_file.clone(),
        client: Some(client),
    })
}

async fn stream_to_file(stream: &mut TcpStream, path: &PathBuf, already: Vec<u8>, length: usize) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut file = tokio::fs::File::create(path).await?;
    file.write_all(&already).await?;
    let mut received = already.len();
    let mut chunk = vec![0u8; 256 * 1024];
    while received < length {
        let read = read_some(stream, &mut chunk).await?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let wanted = (length - received).min(read);
        file.write_all(&chunk[..wanted]).await?;
        received += wanted;
    }
    file.flush().await
}

/// One read from the connection, which fails with `TimedOut` when nothing
/// arrives for `IDLE_TIMEOUT`: a client that stops sending mid-body
/// doesn't hold the connection (and its file) forever.
async fn read_some(stream: &mut TcpStream, buffer: &mut [u8]) -> std::io::Result<usize> {
    tokio::time::timeout(IDLE_TIMEOUT, stream.read(buffer))
        .await
        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
}

/// The answer to a request that's settled by its headers alone: refused
/// (a browser, a foreign Host, no valid token, a read-only token asking to
/// change something), or `GET /v1/hello`, with the client when the token
/// was known. Ok lets it through to the router, with who sent it.
fn early_response(head: &Head, port: u16, tokens: &Tokens) -> Result<Client, (Response, Option<Client>)> {
    if head.headers.contains_key("origin") {
        return Err((Response::error(403, "Browser requests are not allowed."), None));
    }
    let allowed_hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let host = head.headers.get("host").map(|host| host.to_ascii_lowercase());
    if !host.is_some_and(|host| allowed_hosts.contains(&host)) {
        return Err((Response::error(403, "Unexpected Host header."), None));
    }
    if head.method == "GET" && head.path == "/v1/hello" {
        let key = tokens.hello_key(head.query.get("client").map(String::as_str));
        return Err((hello(head.query.get("nonce").map(String::as_str), key), None));
    }
    let client = head
        .headers
        .get("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .and_then(|candidate| tokens.authenticate(candidate));
    let Some(client) = client else {
        return Err((Response::error(401, "Missing or invalid API token."), None));
    };
    if !client.access.allows(&head.method) && !reads_only(&head.method, &head.path) {
        return Err((Response::error(403, "This token can only read."), Some(client)));
    }
    if head.headers.contains_key("transfer-encoding") {
        return Err((Response::error(411, "Send a Content-Length instead of a chunked body."), Some(client)));
    }
    Ok(client)
}

/// A POST that changes nothing, so a read-only token may send it: reading
/// the text in an image (`POST /v1/text-recognition`).
fn reads_only(method: &str, path: &str) -> bool {
    method == "POST" && path.trim_end_matches('/') == "/v1/text-recognition"
}

/// `GET /v1/hello?nonce=&client=`, the one request without the token: the
/// HMAC-SHA256 of "aktar-hello-v1:<nonce>" keyed with the token `client`
/// names (the Default token when it's left out or unknown), as lowercase
/// hex. A client checks it before it sends the token to this port, so
/// another program listening there can't collect it. Says nothing else
/// about the app, not even whether `client` matched.
fn hello(nonce: Option<&str>, token: &str) -> Response {
    use hmac::{KeyInit, Mac};
    let Some(nonce) = nonce.filter(|nonce| {
        (16..=128).contains(&nonce.len()) && nonce.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    }) else {
        return Response::error(400, "nonce must be 16 to 128 letters, digits, \"-\" or \"_\".");
    };
    let Ok(mut mac) = hmac::Hmac::<sha2::Sha256>::new_from_slice(token.as_bytes()) else {
        return Response::error(500, "Could not answer.");
    };
    mac.update(format!("aktar-hello-v1:{nonce}").as_bytes());
    let proof = crate::util::hex(&mac.finalize().into_bytes());
    Response::json(200, serde_json::json!({ "app": "Aktar", "proof": proof }))
}

fn parse_head(data: &[u8]) -> Option<Head> {
    let text = std::str::from_utf8(data).ok()?;
    let mut lines = text.split("\r\n");
    let request_line: Vec<&str> = lines.next()?.split(' ').collect();
    if request_line.len() != 3 {
        return None;
    }
    let method = request_line[0].to_ascii_uppercase();
    let target = url::Url::parse(&format!("http://localhost{}", request_line[1])).ok()?;
    let path = percent_encoding::percent_decode_str(target.path()).decode_utf8().ok()?.into_owned();
    let query_list: Vec<(String, String)> = target.query_pairs().map(|(name, value)| (name.into_owned(), value.into_owned())).collect();
    let query = query_list.iter().cloned().collect();

    let mut headers = HashMap::new();
    // A line that isn't a header is skipped, as the Mac app does, rather
    // than failing the whole request.
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    let content_length = match headers.get("content-length") {
        None => Some(0),
        Some(value) => value.parse().ok(),
    };
    Some(Head { method, path, query, query_list, headers, content_length })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

async fn write_response(stream: &mut TcpStream, response: &Response) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        response.status,
        reason(response.status),
        response.content_type,
        response.body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&response.body).await?;
    stream.flush().await
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        422 => "Unprocessable Content",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_api::tokens::{Access, ApiToken};

    fn head(raw: &str) -> Head {
        parse_head(raw.as_bytes()).unwrap()
    }

    #[test]
    fn parses_requests() {
        let parsed = head("POST /v1/uploads?filename=a%20b.png&prefix= HTTP/1.1\r\nHost: 127.0.0.1:47913\r\nContent-Length: 12\r\nAuthorization: Bearer t");
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.path, "/v1/uploads");
        assert_eq!(parsed.query["filename"], "a b.png");
        assert_eq!(parsed.query["prefix"], "");
        assert_eq!(parsed.content_length, Some(12));
    }

    #[test]
    fn keeps_repeated_query_parameters() {
        // GET /v1/uploads?tag=a&tag=b (docs/library.md, "Local API").
        let parsed = head("GET /v1/uploads?tag=Bug&tag=Bug%20Report&starred=1 HTTP/1.1\r\nHost: 127.0.0.1:47913");
        let tags: Vec<&str> = parsed.query_list.iter().filter(|(name, _)| name == "tag").map(|(_, value)| value.as_str()).collect();
        assert_eq!(tags, ["Bug", "Bug Report"]);
        assert_eq!(parsed.query["starred"], "1");
    }

    fn secret() -> Tokens {
        Tokens::new("secret".into(), Vec::new(), None)
    }

    /// The refusal's status, or 0 when the request goes through.
    fn refused(head: &Head, tokens: &Tokens) -> u16 {
        early_response(head, 47913, tokens).err().map_or(0, |(response, _)| response.status)
    }

    #[test]
    fn rejects_browsers_foreign_hosts_and_bad_tokens() {
        let ok = head("GET /v1/status HTTP/1.1\r\nHost: localhost:47913\r\nAuthorization: Bearer secret");
        assert!(early_response(&ok, 47913, &secret()).is_ok());
        let origin = head("GET / HTTP/1.1\r\nHost: localhost:47913\r\nOrigin: https://evil.example\r\nAuthorization: Bearer secret");
        assert_eq!(refused(&origin, &secret()), 403);
        let rebinding = head("GET / HTTP/1.1\r\nHost: evil.example:47913\r\nAuthorization: Bearer secret");
        assert_eq!(refused(&rebinding, &secret()), 403);
        let wrong = head("GET / HTTP/1.1\r\nHost: localhost:47913\r\nAuthorization: Bearer nope");
        assert_eq!(refused(&wrong, &secret()), 401);
    }

    fn named(name: &str, access: Access) -> ApiToken {
        let token = super::super::tokens::new_token();
        ApiToken { id: super::super::tokens::token_id(&token), name: name.into(), token, access, created_at: "2026-12-08T10:00:00Z".into(), last_used_at: None }
    }

    #[test]
    fn read_only_tokens_only_read_and_are_logged() {
        let read = named("Script", Access::Read);
        let tokens = Tokens::new("secret".into(), vec![read.clone()], None);
        let request = |method: &str, path: &str| head(&format!("{method} {path} HTTP/1.1\r\nHost: localhost:47913\r\nAuthorization: Bearer {}", read.token));
        let client = early_response(&request("GET", "/v1/uploads"), 47913, &tokens).unwrap();
        assert_eq!(client.name, "Script");
        assert!(early_response(&request("HEAD", "/v1/uploads"), 47913, &tokens).is_ok());
        // Reading an image's text changes nothing.
        assert!(early_response(&request("POST", "/v1/text-recognition"), 47913, &tokens).is_ok());
        for (method, path) in [("POST", "/v1/uploads"), ("DELETE", "/v1/uploads/A"), ("PATCH", "/v1/uploads/A"), ("PUT", "/v1/destinations/D/objects"), ("POST", "/v1/captures"), ("POST", "/v1/recordings"), ("DELETE", "/v1/text-recognition"), ("POST", "/v1/text-recognition/x")] {
            let (response, client) = early_response(&request(method, path), 47913, &tokens).unwrap_err();
            assert_eq!(response.status, 403, "{method}");
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(), serde_json::json!({ "error": "This token can only read." }));
            // Logged with the token it came with.
            let context = LogContext { method: method.into(), path: path.into(), client: client.clone(), bytes: 0 };
            assert!(logged(&context, 403));
            assert_eq!(client.unwrap().id, read.id);
        }
    }

    #[test]
    fn revoked_tokens_get_401() {
        let cli = named("CLI", Access::Full);
        let mut tokens = Tokens::new("secret".into(), vec![cli.clone()], None);
        let request = head(&format!("DELETE /v1/uploads/A HTTP/1.1\r\nHost: localhost:47913\r\nAuthorization: Bearer {}", cli.token));
        assert!(early_response(&request, 47913, &tokens).is_ok());
        tokens.named.clear();
        let (response, client) = early_response(&request, 47913, &tokens).unwrap_err();
        assert_eq!(response.status, 401);
        assert!(client.is_none());
        // Logged, without a token id.
        let context = LogContext { method: "DELETE".into(), path: "/v1/uploads/A".into(), client, bytes: 0 };
        assert!(logged(&context, 401));
        // The Default token still works.
        let default = head("GET /v1/status HTTP/1.1\r\nHost: localhost:47913\r\nAuthorization: Bearer secret");
        assert!(early_response(&default, 47913, &tokens).unwrap().is_default);
    }

    #[test]
    fn logs_what_the_spec_says() {
        let client = Client { id: "0123456789abcdef".into(), name: "CLI".into(), access: Access::Full, is_default: false };
        let context = |path: &str, client: Option<Client>| LogContext { method: "GET".into(), path: path.into(), client, bytes: 0 };
        assert!(logged(&context("/v1/uploads", Some(client.clone())), 200));
        assert!(logged(&context("/v1/uploads", Some(client.clone())), 404));
        assert!(!logged(&context("/v1/hello", None), 200));
        assert!(!logged(&context("/v1/hello", Some(client)), 401));
        assert!(!logged(&context("/v1/status", None), 400), "malformed requests before the token check aren't");
        assert!(logged(&context("/v1/status", None), 403));
        assert!(is_upload("POST", "/v1/uploads"));
        assert!(is_upload("POST", "/v1/uploads/A/replace"));
        assert!(is_upload("PUT", "/v1/destinations/D/objects"));
        assert!(!is_upload("POST", "/v1/uploads/clipboard"));
        assert!(!is_upload("PATCH", "/v1/uploads/A"));
        // The query string never reaches the log: the parsed path has none.
        let parsed = head("GET /v1/uploads?query=secret HTTP/1.1\r\nHost: localhost:47913");
        assert_eq!(parsed.path, "/v1/uploads");
    }

    #[test]
    fn caps_open_connections() {
        let limit = ConnectionLimit::new(MAX_CONNECTIONS);
        let mut open: Vec<_> = (0..MAX_CONNECTIONS).map(|_| limit.admit().expect("a free slot")).collect();
        assert_eq!(open.len(), 32);
        assert!(limit.admit().is_none(), "the 33rd is refused");
        open.pop();
        let next = limit.admit();
        assert!(next.is_some(), "a closed connection frees its slot");
        assert!(limit.admit().is_none());
    }

    #[test]
    fn says_hello_without_the_token() {
        let body = |response: Response| serde_json::from_slice::<serde_json::Value>(&response.body).unwrap();
        let answer = |head: &Head, tokens: &Tokens| early_response(head, 47913, tokens).unwrap_err().0;
        let hello = head("GET /v1/hello?nonce=abcdefghijklmnop_- HTTP/1.1\r\nHost: 127.0.0.1:47913");
        let response = answer(&hello, &secret());
        assert_eq!(response.status, 200);
        assert_eq!(
            body(response),
            serde_json::json!({ "app": "Aktar", "proof": "0196a98ac049d2601a52a155072b5aa781ea8c83993ed250b18daf2d522ffd26" })
        );
        for target in ["/v1/hello", "/v1/hello?nonce=short", "/v1/hello?nonce=abcdefghijklmnop%2F", &format!("/v1/hello?nonce={}", "a".repeat(129))] {
            let request = head(&format!("GET {target} HTTP/1.1\r\nHost: localhost:47913"));
            assert_eq!(refused(&request, &secret()), 400, "{target}");
        }
        // The browser and Host checks still come first.
        let origin = head("GET /v1/hello?nonce=abcdefghijklmnop HTTP/1.1\r\nHost: localhost:47913\r\nOrigin: https://evil.example");
        assert_eq!(refused(&origin, &secret()), 403);
        let rebinding = head("GET /v1/hello?nonce=abcdefghijklmnop HTTP/1.1\r\nHost: evil.example:47913");
        assert_eq!(refused(&rebinding, &secret()), 403);
        // Anything else still needs the token.
        let other = head("POST /v1/hello?nonce=abcdefghijklmnop HTTP/1.1\r\nHost: localhost:47913");
        assert_eq!(refused(&other, &secret()), 401);
    }

    #[test]
    fn says_hello_with_the_client_token() {
        let body = |response: Response| serde_json::from_slice::<serde_json::Value>(&response.body).unwrap();
        let obsidian = named("Obsidian", Access::Read);
        let tokens = Tokens::new("secret".into(), vec![obsidian.clone()], None);
        let proof = |client: &str| {
            let request = head(&format!("GET /v1/hello?nonce=abcdefghijklmnop_-{client} HTTP/1.1\r\nHost: 127.0.0.1:47913"));
            body(early_response(&request, 47913, &tokens).unwrap_err().0)["proof"].as_str().unwrap().to_string()
        };
        let expected = |key: &str| body(hello(Some("abcdefghijklmnop_-"), key))["proof"].as_str().unwrap().to_string();
        // No client: the Default token, as every client does today.
        assert_eq!(proof(""), "0196a98ac049d2601a52a155072b5aa781ea8c83993ed250b18daf2d522ffd26");
        // A known client: its own token.
        assert_eq!(proof(&format!("&client={}", obsidian.id)), expected(&obsidian.token));
        assert_ne!(proof(&format!("&client={}", obsidian.id)), proof(""));
        // An unknown client: the Default token again, the same answer shape.
        assert_eq!(proof("&client=0123456789abcdef"), proof(""));
    }
}
