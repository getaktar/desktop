//! Reads other apps' uploader configurations into custom uploaders and
//! storage destinations (the Mac repo's docs/custom-uploaders.md,
//! "Imports", a port of its `CustomUploaderImport.swift`): ShareX `.sxcu`
//! (and the custom uploaders in its UploadersConfig.json), ishare `.iscu`,
//! PicGo / PicList `data.json` and uPic's exported `uPic_hosts.json`. Nothing is saved here: what's found
//! goes to the review (`sharex::commands`), which says for each uploader
//! which host gets the files and the token.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::template::{self, Node};
use super::{Body, Field, HttpUploader, Source, METHODS};
use crate::destinations::{DestinationConfig, ProviderPreset};
use crate::output::DEFAULT_OBJECT_PATH_TEMPLATE;
use crate::sharex::{Candidate, Parsed, Secret, ShortenerCandidate, Skipped, UploaderKind};
use crate::short_links::sharex::{SecretExtractor, SecretLocation, ShareXImportError};
use crate::t;

/// The largest file read.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;

/// A custom uploader found in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploaderCandidate {
    pub review_id: String,
    pub name: String,
    pub endpoint: String,
    pub uploader: HttpUploader,
    /// The secret taken out of the configuration; "" when none.
    pub token: String,
    pub secret_locations: Vec<SecretLocation>,
    /// What the review mentions (dropped settings and the like).
    pub notes: Vec<String>,
}

impl UploaderCandidate {
    /// The host that gets the files and the token.
    pub fn host(&self) -> String {
        let filled = super::fill(&self.endpoint, "", None, true);
        url::Url::parse(&filled).ok().and_then(|url| url.host_str().map(str::to_string)).unwrap_or_else(|| self.endpoint.clone())
    }

    /// As a new destination.
    pub fn config(&self) -> DestinationConfig {
        let mut config = crate::sharex::new_destination(self.name.clone(), ProviderPreset::CustomHttp);
        config.endpoint = self.endpoint.clone();
        config.object_path_template = "{filename}.{ext}".into();
        config.http_uploader = Some(self.uploader.clone());
        config
    }
}

fn unknown_file() -> String {
    t!("Aktar can’t read this file. It takes ShareX (.sxcu, UploadersConfig.json), ishare (.iscu), PicGo or PicList (data.json) and uPic (uPic_hosts.json) files.")
}

fn refused_method(method: &str) -> String {
    t!("Aktar sends files with POST, PUT or PATCH; this uploader uses {0}.", method)
}

fn refused_body() -> String {
    t!("This uploader doesn’t send the file as a form or as the raw body, so it can’t upload files.")
}

// MARK: - Any file

/// Reads any of the supported files, told apart by their content.
/// `unprotect` is DPAPI on Windows, for ShareX's UploadersConfig.json.
pub fn parse(data: &[u8], filename: &str, unprotect: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Result<Parsed, String> {
    let text = String::from_utf8_lossy(data);
    let text = text.trim_start_matches('\u{feff}');
    let root: Value = serde_json::from_str(text).or_else(|_| serde_json::from_str(&json5_to_json(text))).map_err(|_| unknown_file())?;
    // uPic: an array of JSON strings.
    if let Value::Array(hosts) = &root {
        let mut parsed = upic(hosts)?;
        for (index, uploader) in parsed.uploaders.iter_mut().enumerate() {
            uploader.review_id = format!("uploader-{index}");
        }
        return Ok(parsed);
    }
    let Value::Object(root) = root else { return Err(unknown_file()) };
    let has = |key: &str| value(&root, key).is_some();
    let lower_name = filename.to_lowercase();
    let mut parsed = if has("picBed") || (value(&root, "uploader").is_some_and(Value::is_object) && !has("requestURL")) {
        picgo(&root)
    } else if root.contains_key("CustomUploadersList") || root.contains_key("AmazonS3Settings") {
        crate::sharex::parse_uploaders_config(text, unprotect)?
    } else if has("DestinationType") || lower_name.ends_with(".sxcu") {
        sxcu(&root)
    } else if has("responseURL") || has("uploaderType") || lower_name.ends_with(".iscu") {
        iscu(&root)
    } else {
        return Err(unknown_file());
    };
    for (index, uploader) in parsed.uploaders.iter_mut().enumerate() {
        uploader.review_id = format!("uploader-{index}");
    }
    Ok(parsed)
}

/// JSON5 as JSON, for what ishare's and PicGo's files use: comments and
/// trailing commas. Strings are left as they are.
pub fn json5_to_json(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    let mut in_string: Option<char> = None;
    while index < chars.len() {
        let c = chars[index];
        if let Some(quote) = in_string {
            out.push(c);
            if c == '\\' && index + 1 < chars.len() {
                out.push(chars[index + 1]);
                index += 2;
                continue;
            }
            if c == quote {
                in_string = None;
            }
            index += 1;
            continue;
        }
        match c {
            '"' => {
                in_string = Some('"');
                out.push(c);
                index += 1;
            }
            '/' if chars.get(index + 1) == Some(&'/') => {
                while index < chars.len() && chars[index] != '\n' {
                    index += 1;
                }
            }
            '/' if chars.get(index + 1) == Some(&'*') => {
                index += 2;
                while index < chars.len() && !(chars[index] == '*' && chars.get(index + 1) == Some(&'/')) {
                    index += 1;
                }
                index += 2;
            }
            ',' => {
                // A comma followed only by white space (and comments) and
                // then a closing bracket is dropped.
                let mut next = index + 1;
                loop {
                    while next < chars.len() && chars[next].is_whitespace() {
                        next += 1;
                    }
                    if chars.get(next) == Some(&'/') && chars.get(next + 1) == Some(&'/') {
                        while next < chars.len() && chars[next] != '\n' {
                            next += 1;
                        }
                    } else if chars.get(next) == Some(&'/') && chars.get(next + 1) == Some(&'*') {
                        next += 2;
                        while next < chars.len() && !(chars[next] == '*' && chars.get(next + 1) == Some(&'/')) {
                            next += 1;
                        }
                        next += 2;
                    } else {
                        break;
                    }
                }
                if !matches!(chars.get(next), Some('}') | Some(']')) {
                    out.push(c);
                }
                index += 1;
            }
            _ => {
                out.push(c);
                index += 1;
            }
        }
    }
    out
}

/// A key of an object, without regard to case.
fn value<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    object.get(key).or_else(|| object.iter().find(|(name, _)| name.eq_ignore_ascii_case(key)).map(|(_, value)| value))
}

fn string<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    value(object, key).and_then(Value::as_str)
}

/// A string, or a number or boolean written out, else "".
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

fn non_empty(text: Option<&str>) -> Option<String> {
    text.map(str::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

// MARK: - ShareX

/// A `.sxcu`: a file uploader becomes a custom uploader, a shortener the
/// short link import as before; a file that's both gives both.
fn sxcu(object: &Map<String, Value>) -> Parsed {
    let mut parsed = Parsed::default();
    let name = sharex_name(object);
    let types = sharex_types(object);
    if types.iter().any(|kind| kind == "urlshortener") {
        let data = serde_json::to_vec(object).unwrap_or_default();
        match crate::short_links::sharex::parse(&data, false) {
            Ok(import) => parsed.shorteners.push(ShortenerCandidate { review_id: "shortener-0".into(), import }),
            Err(error) => parsed.skipped.push(Skipped { name: name.clone(), reason: error.to_string() }),
        }
    }
    if types.is_empty() || types.iter().any(|kind| matches!(kind.as_str(), "imageuploader" | "fileuploader" | "textuploader")) {
        match sharex(object) {
            Ok(uploader) => parsed.uploaders.push(uploader),
            Err(reason) => parsed.skipped.push(Skipped { name, reason }),
        }
    }
    parsed
}

fn sharex_types(object: &Map<String, Value>) -> Vec<String> {
    match value(object, "DestinationType") {
        Some(Value::String(raw)) => raw.split(',').map(|kind| kind.trim().to_lowercase()).filter(|kind| !kind.is_empty()).collect(),
        // Flags in some versions: 1 image, 2 text, 4 file, 8 shortener.
        Some(Value::Number(flags)) => {
            let flags = flags.as_u64().unwrap_or_default();
            [(1, "imageuploader"), (2, "textuploader"), (4, "fileuploader"), (8, "urlshortener")]
                .iter()
                .filter(|(flag, _)| flags & flag != 0)
                .map(|(_, name)| name.to_string())
                .collect()
        }
        _ => Vec::new(),
    }
}

fn sharex_name(object: &Map<String, Value>) -> String {
    if let Some(name) = non_empty(string(object, "Name")) {
        return name;
    }
    let url = string(object, "RequestURL").unwrap_or_default();
    url::Url::parse(url.trim()).ok().and_then(|url| url.host_str().map(str::to_string)).unwrap_or_else(|| t!("Custom uploader"))
}

/// One ShareX file uploader (docs/custom-uploaders.md, "ShareX .sxcu").
pub fn sharex(object: &Map<String, Value>) -> Result<UploaderCandidate, String> {
    let version = string(object, "Version").unwrap_or_default().trim().to_string();
    let response_type = string(object, "ResponseType").map(str::to_lowercase);
    if version.is_empty()
        || compare_versions(&version, "12.3.1") <= 0
        || value(object, "RegexList").is_some()
        || response_type.is_some_and(|kind| !kind.is_empty() && kind != "text")
    {
        return Err(t!("This uploader was made for an old ShareX version. Open it in ShareX 13 or later and export it again."));
    }
    let legacy = compare_versions(&version, "13.7.1") <= 0;
    let migrate = |raw: &str| if legacy { migrate_dollar_syntax(raw) } else { raw.to_string() };
    let field = |key: &str| string(object, key).map(migrate);
    let fields = |key: &str| -> Result<Vec<(String, String)>, String> {
        let Some(raw) = value(object, key) else { return Ok(Vec::new()) };
        if raw.is_null() {
            return Ok(Vec::new());
        }
        let Value::Object(map) = raw else { return Err(t!("This ShareX file can’t be read.")) };
        let mut pairs: Vec<(String, String)> = map.iter().map(|(key, value)| (key.clone(), migrate(&plain(value)))).collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(pairs)
    };

    let method = string(object, "RequestMethod").or_else(|| string(object, "RequestType")).unwrap_or("POST").to_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(refused_method(&method));
    }
    let body = match string(object, "Body").unwrap_or("MultipartFormData").to_lowercase().as_str() {
        "multipartformdata" => Body::Multipart,
        "binary" => Body::Binary,
        _ => return Err(refused_body()),
    };
    let Some(raw_endpoint) = field("RequestURL").map(|url| url.trim().to_string()).filter(|url| !url.is_empty()) else {
        return Err(ShareXImportError::MissingRequestUrl.to_string());
    };

    let mut extractor = SecretExtractor::default();
    let mut basic_token: Option<String> = None;
    let secret_error = |error: ShareXImportError| error.to_string();
    // Request values: {filename} is kept, {input} dropped, the rest refuse
    // the import.
    let mut request = |raw: &str, name: &str, location: Option<SecretLocation>, extractor: &mut SecretExtractor| -> Result<String, String> {
        if let Some(SecretLocation::Header(_)) = &location {
            if let Some(basic) = basic_auth(raw)? {
                if basic_token.as_ref().is_some_and(|token| *token != basic) {
                    return Err(secret_error(ShareXImportError::MultipleSecrets));
                }
                basic_token = Some(basic);
                return Ok("Basic {basic}".into());
            }
        }
        let text = request_text(raw)?;
        match location {
            None => Ok(text),
            Some(location) => extractor.take(&text, name, location).map_err(secret_error),
        }
    };

    // The query of the request URL becomes parameters, as ShareX does.
    let endpoint_text = request_text(&raw_endpoint)?;
    let (endpoint, query_text) = match endpoint_text.split_once('?') {
        Some((base, query)) => (base.to_string(), Some(query.to_string())),
        None => (endpoint_text.clone(), None),
    };
    let mut query = Vec::new();
    if let Some(query_text) = query_text {
        let query_text = query_text.split('#').next().unwrap_or_default();
        for (name, value) in url::form_urlencoded::parse(query_text.as_bytes()) {
            let value = extractor.take(&value, &name, SecretLocation::Query(name.to_string())).map_err(secret_error)?;
            query.push(Field::new(name.to_string(), value));
        }
    }
    for (name, raw) in fields("Parameters")? {
        let value = request(&raw, &name, Some(SecretLocation::Query(name.clone())), &mut extractor)?;
        query.push(Field::new(name, value));
    }
    let mut uploader = HttpUploader { source: Some(Source::Sharex), method, body, query, ..Default::default() };
    for (name, raw) in fields("Headers")? {
        let value = request(&raw, &name, Some(SecretLocation::Header(name.clone())), &mut extractor)?;
        uploader.headers.push(Field::new(name, value));
    }
    if body == Body::Multipart {
        for (name, raw) in fields("Arguments")? {
            let value = request(&raw, &name, Some(SecretLocation::Body(name.clone())), &mut extractor)?;
            uploader.form_fields.push(Field::new(name, value));
        }
        let Some(file) = field("FileFormName").filter(|file| !file.is_empty()) else {
            return Err(t!("This uploader has no file form field (FileFormName)."));
        };
        uploader.file_field = request_text(&file)?;
    }
    if basic_token.is_some() && extractor.token.is_some() {
        return Err(secret_error(ShareXImportError::MultipleSecrets));
    }
    uploader.url = field("URL").unwrap_or_default();
    uploader.thumbnail_url = field("ThumbnailURL").filter(|text| !text.is_empty());
    uploader.deletion_url = field("DeletionURL").filter(|text| !text.is_empty());
    uploader.error_message = field("ErrorMessage").filter(|text| !text.is_empty());
    // ShareX opens the deletion link in the browser.
    uploader.delete_method = "GET".into();
    if let Some(problem) = uploader.problem() {
        return Err(problem.to_string());
    }
    if let Some(problem) = uploader.endpoint_problem(&endpoint) {
        return Err(problem);
    }
    let secret_locations = if basic_token.is_some() {
        uploader.headers.iter().filter(|field| field.value == "Basic {basic}").map(|field| SecretLocation::Header(field.name.clone())).collect()
    } else {
        extractor.locations.clone()
    };
    Ok(UploaderCandidate {
        review_id: String::new(),
        name: format!("ShareX: {}", sharex_name(object)),
        endpoint,
        uploader,
        token: basic_token.or(extractor.token).unwrap_or_default(),
        secret_locations,
        notes: Vec::new(),
    })
}

/// A ShareX request value as Aktar's: ShareX's escapes resolved,
/// `{filename}` kept, `{input}` (text uploads) dropped, anything else
/// refused by name.
pub fn request_text(raw: &str) -> Result<String, String> {
    let nodes = match template::parse_with(raw, &["filename", "input"]) {
        Ok(nodes) => nodes,
        Err(template::ParseError::UnknownFunction(name)) => {
            return Err(t!("This uploader uses {{0}}, which asks or picks something on each upload. Aktar uploads without asking.", name));
        }
        Err(error) => return Err(error.to_string()),
    };
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(&text),
            Node::Call { name, .. } if name == "filename" => out.push_str("{filename}"),
            Node::Call { .. } => {}
        }
    }
    Ok(out)
}

/// `Basic {base64:user:password}` (or the whole value as the base64 call):
/// the `user:password` inside, or None.
pub fn basic_auth(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    let rest = if trimmed.len() >= 6 && trimmed[..6].eq_ignore_ascii_case("basic ") { &trimmed[6..] } else { trimmed };
    if !(rest.to_lowercase().starts_with("{base64:") && rest.ends_with('}')) {
        return Ok(None);
    }
    let nodes = template::parse_with(rest, &["base64"]).map_err(|error| error.to_string())?;
    let [Node::Call { args, .. }] = nodes.as_slice() else { return Ok(None) };
    let [arg] = args.as_slice() else { return Ok(None) };
    let mut out = String::new();
    for node in arg {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Call { .. } => return Ok(None),
        }
    }
    Ok(Some(out))
}

/// ShareX's MigrateOldSyntax (files of 13.7.1 and older): each `$`
/// alternates `{` and `}`, braces that were text are escaped. `\x` keeps
/// `x` (ShareX drops it: a bug, see the spec).
pub fn migrate_dollar_syntax(raw: &str) -> String {
    if !raw.contains(['$', '{', '}']) {
        return raw.to_string();
    }
    let mut out = String::new();
    let mut open = false;
    let mut escaped = false;
    for character in raw.chars() {
        if escaped {
            if matches!(character, '{' | '}' | '|' | '\\') {
                out.push('\\');
            }
            out.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == '$' {
            out.push(if open { '}' } else { '{' });
            open = !open;
        } else if matches!(character, '{' | '}') || (character == '|' && !open) {
            out.push('\\');
            out.push(character);
        } else {
            out.push(character);
        }
    }
    out
}

/// -1, 0 or 1, comparing dotted numbers.
pub fn compare_versions(a: &str, b: &str) -> i32 {
    let numbers = |text: &str| text.split('.').map(|part| part.trim().parse::<i64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (numbers(a), numbers(b));
    for index in 0..x.len().max(y.len()) {
        let (left, right) = (x.get(index).copied().unwrap_or(0), y.get(index).copied().unwrap_or(0));
        if left != right {
            return if left < right { -1 } else { 1 };
        }
    }
    0
}

// MARK: - ishare

/// An `.iscu` (docs/custom-uploaders.md, "ishare .iscu").
fn iscu(root: &Map<String, Value>) -> Parsed {
    let mut parsed = Parsed::default();
    let name = non_empty(string(root, "name")).unwrap_or_else(|| t!("Custom uploader"));
    let kind = string(root, "uploaderType").map(str::to_lowercase).unwrap_or_else(|| {
        if value(root, "s3").is_some() {
            "s3".into()
        } else if value(root, "webdav").is_some() {
            "webdav".into()
        } else if value(root, "sftp").is_some() {
            "sftp".into()
        } else {
            "custom".into()
        }
    });
    match kind.as_str() {
        "custom" | "http" => match ishare_http(root, &name) {
            Ok(uploader) => parsed.uploaders.push(uploader),
            Err(reason) => parsed.skipped.push(Skipped { name, reason }),
        },
        "s3" => match value(root, "s3").and_then(Value::as_object).and_then(|s3| ishare_s3(s3, &name)) {
            Some(candidate) => parsed.destinations.push(candidate),
            None => parsed.skipped.push(Skipped { name, reason: t!("Its S3 settings are incomplete.") }),
        },
        "webdav" => match value(root, "webdav").and_then(Value::as_object).and_then(|webdav| ishare_webdav(webdav, &name)) {
            Some(candidate) => parsed.destinations.push(candidate),
            None => parsed.skipped.push(Skipped { name, reason: t!("Its WebDAV settings are incomplete.") }),
        },
        "sftp" => match value(root, "sftp").and_then(Value::as_object).and_then(|sftp| ishare_sftp(sftp, &name)) {
            Some(candidate) => parsed.destinations.push(candidate),
            None => parsed.skipped.push(Skipped { name, reason: t!("Its SFTP settings are incomplete.") }),
        },
        other => parsed.skipped.push(Skipped { name, reason: t!("Aktar can’t upload to {0}.", other) }),
    }
    parsed
}

fn sorted_pairs(value: Option<&Value>) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = match value {
        Some(Value::Object(map)) => map.iter().map(|(key, value)| (key.clone(), plain(value))).collect(),
        _ => Vec::new(),
    };
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs
}

fn ishare_http(root: &Map<String, Value>, name: &str) -> Result<UploaderCandidate, String> {
    let Some(endpoint) = non_empty(string(root, "requestURL")) else { return Err(ShareXImportError::MissingRequestUrl.to_string()) };
    let mut extractor = SecretExtractor::default();
    let secret_error = |error: ShareXImportError| error.to_string();
    let mut uploader = HttpUploader { source: Some(Source::Ishare), ..Default::default() };
    uploader.method = string(root, "requestMethod").unwrap_or("POST").to_uppercase();
    if !METHODS.contains(&uploader.method.as_str()) {
        return Err(refused_method(&uploader.method));
    }
    uploader.body = match string(root, "requestBodyType").unwrap_or("multipartformdata").to_lowercase().as_str() {
        "multipartformdata" | "multipart" | "multipart/form-data" | "formdata" => Body::Multipart,
        "binary" | "raw" => Body::Binary,
        _ => return Err(refused_body()),
    };
    // ishare sends header values as written, so braces in them are text.
    for (key, raw) in sorted_pairs(value(root, "headers")) {
        let value = extractor.take(&raw, &key, SecretLocation::Header(key.clone())).map_err(secret_error)?;
        uploader.headers.push(Field::new(key, value));
    }
    // ishare's servers see the name this way too.
    if !uploader.headers.iter().any(|field| field.name.eq_ignore_ascii_case("x-file-name")) {
        uploader.headers.push(Field::new("x-file-name", "{filename}"));
    }
    for (key, raw) in sorted_pairs(value(root, "formData")) {
        let value = extractor.take(&raw, &key, SecretLocation::Body(key.clone())).map_err(secret_error)?;
        uploader.form_fields.push(Field::new(key, value));
    }
    uploader.file_field = non_empty(string(root, "fileFormName")).unwrap_or_else(|| "file".into());
    uploader.url = ishare_template(string(root, "responseURL").unwrap_or_default());
    uploader.deletion_url = string(root, "deletionURL").filter(|text| !text.is_empty()).map(ishare_template);
    uploader.delete_method = if string(root, "deleteRequestType").unwrap_or("GET").eq_ignore_ascii_case("DELETE") { "DELETE".into() } else { "GET".into() };
    let mut notes = Vec::new();
    for key in ["linkRewrite", "autoDeleteAfterDays", "viewCount", "imageOptimization", "linkOptions"] {
        if value(root, key).is_some() {
            notes.push(t!("ishare’s {0} setting isn’t imported.", key));
        }
    }
    if let Some(problem) = uploader.problem() {
        return Err(problem.to_string());
    }
    if let Some(problem) = uploader.endpoint_problem(&endpoint) {
        return Err(problem);
    }
    Ok(UploaderCandidate {
        review_id: String::new(),
        name: format!("ishare: {name}"),
        endpoint,
        uploader,
        token: extractor.token.unwrap_or_default(),
        secret_locations: extractor.locations,
        notes,
    })
}

/// ishare's `{{a.b[0]}}` as `{json:a.b[0]}`, `{{response}}` and `{{body}}`
/// as `{response}`; the text around is escaped.
pub fn ishare_template(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(open) = rest.find("{{") {
        let Some(close) = rest[open + 2..].find("}}") else { break };
        out.push_str(&template::escape(&rest[..open]));
        let path = rest[open + 2..open + 2 + close].trim();
        if path.eq_ignore_ascii_case("response") || path.eq_ignore_ascii_case("body") {
            out.push_str("{response}");
        } else {
            out.push_str(&format!("{{json:{}}}", template::escape(path)));
        }
        rest = &rest[open + 2 + close + 2..];
    }
    out.push_str(&template::escape(rest));
    out
}

fn default_region(preset: ProviderPreset) -> String {
    if preset == ProviderPreset::CloudflareR2 {
        "auto".into()
    } else {
        "us-east-1".into()
    }
}

fn with_scheme(endpoint: &str) -> String {
    if endpoint.contains("://") {
        endpoint.to_string()
    } else {
        format!("https://{endpoint}")
    }
}

fn s3_candidate(review_id: String, name: String, preset: ProviderPreset, access_key_id: &str, secret: &str) -> Candidate {
    Candidate {
        review_id,
        kind: UploaderKind::AmazonS3,
        config: crate::sharex::new_destination(name, preset),
        access_key_id: access_key_id.to_string(),
        secret: if secret.is_empty() { Secret::Missing } else { Secret::Known(secret.to_string()) },
        sharex_base_url: None,
        notes: Vec::new(),
        key_passphrase: None,
        key_path: None,
    }
}

fn ishare_s3(s3: &Map<String, Value>, name: &str) -> Option<Candidate> {
    let endpoint = string(s3, "endpoint").unwrap_or_default().trim().to_string();
    let bucket = string(s3, "bucket").unwrap_or_default();
    let key_id = string(s3, "accessKeyId").unwrap_or_default();
    if endpoint.is_empty() || bucket.is_empty() || key_id.is_empty() {
        return None;
    }
    let endpoint = with_scheme(&endpoint);
    let preset = crate::sharex::preset_for(&crate::sharex::host_of(&endpoint));
    let mut candidate = s3_candidate("ishare-s3".into(), format!("ishare: {name}"), preset, key_id, string(s3, "secretAccessKey").unwrap_or_default());
    if let Some(base) = ishare_base(string(s3, "publicURL"), "key") {
        candidate.config.public_base_url = base;
    } else {
        candidate.notes.push(t!("Enter the web address files are served from."));
    }
    let (template, dropped) = pic_template(string(s3, "keyTemplate").unwrap_or_default(), TemplateStyle::Ishare);
    if let Some(dropped) = dropped {
        candidate.notes.push(t!("The file name template uses {0}, so Aktar’s default is used.", dropped));
    }
    candidate.config.endpoint = endpoint;
    candidate.config.region = non_empty(string(s3, "region")).unwrap_or_else(|| default_region(preset));
    candidate.config.bucket = bucket.to_string();
    candidate.config.object_path_template = template;
    candidate.config.force_path_style = value(s3, "pathStyle").and_then(Value::as_bool).unwrap_or(false);
    Some(candidate)
}

/// `https://files.example.com/{{key}}` as `https://files.example.com`;
/// None when the placeholder isn't at the end or there's another one.
fn ishare_base(raw: Option<&str>, placeholder: &str) -> Option<String> {
    let url = raw?.trim();
    let suffix = format!("{{{{{placeholder}}}}}");
    if url.len() < suffix.len() || !url.is_char_boundary(url.len() - suffix.len()) || !url[url.len() - suffix.len()..].eq_ignore_ascii_case(&suffix) {
        return None;
    }
    let base = url[..url.len() - suffix.len()].trim_end_matches('/');
    (!base.is_empty() && !base.contains("{{")).then(|| base.to_string())
}

/// The notes and template every ishare storage uploader shares: the
/// public address with `{{path}}`, and its path template.
fn ishare_storage(candidate: &mut Candidate, fields: &Map<String, Value>) {
    match ishare_base(string(fields, "publicURL"), "path") {
        Some(base) => candidate.config.public_base_url = base,
        None => candidate.notes.push(t!("Enter the web address files are served from.")),
    }
    let (template, dropped) = pic_template(string(fields, "pathTemplate").unwrap_or("{{date}}/{{filename}}"), TemplateStyle::Ishare);
    if let Some(dropped) = dropped {
        candidate.notes.push(t!("The file name template uses {0}, so Aktar’s default is used.", dropped));
    }
    candidate.config.object_path_template = template;
}

/// ishare's WebDAV uploader (its WebDAVConfiguration: url, username,
/// password, authentication, pathTemplate, publicURL with {{path}}).
fn ishare_webdav(webdav: &Map<String, Value>, name: &str) -> Option<Candidate> {
    let url = string(webdav, "url").unwrap_or_default().trim();
    if url.is_empty() {
        return None;
    }
    let password = string(webdav, "password").unwrap_or_default();
    let mut candidate = Candidate {
        review_id: "ishare-webdav".into(),
        kind: UploaderKind::Webdav,
        config: crate::sharex::new_destination(format!("ishare: {name}"), ProviderPreset::Webdav),
        access_key_id: string(webdav, "username").unwrap_or_default().to_string(),
        secret: if password.is_empty() { Secret::Missing } else { Secret::Known(password.to_string()) },
        sharex_base_url: None,
        notes: Vec::new(),
        key_passphrase: None,
        key_path: None,
    };
    if string(webdav, "authentication").is_some_and(|kind| kind.eq_ignore_ascii_case("digest")) {
        candidate.notes.push(t!("It uses digest authentication; Aktar signs in with basic authentication."));
    }
    candidate.config.endpoint = url.to_string();
    ishare_storage(&mut candidate, webdav);
    Some(candidate)
}

/// ishare's SFTP uploader (its SFTPConfiguration: host, which may be an
/// sftp:// URL, port, username, password or privateKey (the key itself),
/// passphrase, directory, pathTemplate, publicURL with {{path}}).
fn ishare_sftp(sftp: &Map<String, Value>, name: &str) -> Option<Candidate> {
    let mut host = string(sftp, "host").unwrap_or_default().trim().to_string();
    let mut port = value(sftp, "port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()).unwrap_or(crate::storage::sftp::DEFAULT_PORT);
    let mut user = string(sftp, "username").unwrap_or_default().to_string();
    let mut directory = string(sftp, "directory").unwrap_or_default().to_string();
    if host.to_ascii_lowercase().starts_with("sftp://") {
        if let Ok(url) = url::Url::parse(&host) {
            if let Some(url_port) = url.port() {
                port = url_port;
            }
            if user.is_empty() {
                user = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy().into_owned();
            }
            if directory.is_empty() && url.path().len() > 1 {
                directory = url.path().to_string();
            }
            host = url.host_str().unwrap_or_default().trim_start_matches('[').trim_end_matches(']').to_string();
        }
    }
    if host.is_empty() || user.is_empty() {
        return None;
    }
    let key = string(sftp, "privateKey").unwrap_or_default().trim();
    let password = string(sftp, "password").unwrap_or_default();
    let passphrase = string(sftp, "passphrase").unwrap_or_default();
    let secret = if !key.is_empty() {
        Secret::Known(format!("{key}\n"))
    } else if !password.is_empty() {
        Secret::Known(password.to_string())
    } else {
        Secret::Missing
    };
    let mut candidate = Candidate {
        review_id: "ishare-sftp".into(),
        kind: UploaderKind::Sftp,
        config: crate::sharex::new_destination(format!("ishare: {name}"), ProviderPreset::Sftp),
        access_key_id: user,
        secret,
        sharex_base_url: None,
        notes: Vec::new(),
        key_passphrase: (!key.is_empty() && !passphrase.is_empty()).then(|| passphrase.to_string()),
        key_path: None,
    };
    if value(sftp, "hostKeyFingerprint").is_some_and(Value::is_string) {
        candidate.notes.push(t!("The server’s key is checked the first time Aktar connects, not against the file’s fingerprint."));
    }
    candidate.config.endpoint = crate::sharex::sftp_endpoint(&host, port);
    candidate.config.bucket = directory;
    ishare_storage(&mut candidate, sftp);
    Some(candidate)
}

// MARK: - PicGo / PicList

/// Where PicGo and PicList keep their settings on this computer, the
/// first ones first.
pub fn picgo_locations() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(app_data) = std::env::var_os("APPDATA").map(PathBuf::from) {
        paths.push(app_data.join("PicGo").join("data.json"));
        paths.push(app_data.join("PicList").join("data.json"));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| home.as_ref().map(|home| home.join(".config")));
    if let Some(config) = config {
        paths.push(config.join("PicGo").join("data.json"));
        paths.push(config.join("PicList").join("data.json"));
    }
    if let Some(home) = home {
        paths.push(home.join(".picgo").join("config.json"));
        paths.push(home.join(".piclist").join("data.json"));
    }
    paths
}

/// A `configPath` inside a PicGo file names the real one, which is read
/// instead when it's there.
pub fn redirected(data: &[u8]) -> Option<PathBuf> {
    let root: Value = serde_json::from_slice(data).ok()?;
    let path = root.get("configPath")?.as_str()?.trim();
    let path = Path::new(path);
    (path.is_absolute() && path.is_file()).then(|| path.to_path_buf())
}

/// `data.json` of PicGo or PicList (docs/custom-uploaders.md, "PicGo /
/// PicList").
fn picgo(root: &Map<String, Value>) -> Parsed {
    let mut parsed = Parsed::default();
    let mut configs: Vec<(String, String, Map<String, Value>)> = Vec::new();
    if let Some(Value::Object(uploaders)) = root.get("uploader") {
        let mut types: Vec<&String> = uploaders.keys().collect();
        types.sort();
        for kind in types {
            for item in uploaders[kind].get("configList").and_then(Value::as_array).into_iter().flatten() {
                let Value::Object(fields) = item else { continue };
                let name = fields.get("_configName").and_then(Value::as_str).unwrap_or("Default").to_string();
                configs.push((kind.clone(), name, fields.clone()));
            }
        }
    }
    if configs.is_empty() {
        if let Some(Value::Object(pic_bed)) = root.get("picBed") {
            let current = pic_bed.get("uploader").or_else(|| pic_bed.get("current")).and_then(Value::as_str).unwrap_or_default();
            if let Some(Value::Object(fields)) = pic_bed.get(current) {
                configs.push((current.to_string(), "Default".into(), fields.clone()));
            }
        }
    }
    for (index, (kind, config_name, fields)) in configs.iter().enumerate() {
        let name = format!("{kind}: {config_name}");
        let new_name = format!("PicList: {config_name}");
        let review_id = format!("picgo-{index}");
        match kind.as_str() {
            "aws-s3-plist" | "aws-s3" => match pic_s3(fields, new_name, review_id) {
                Some(candidate) => parsed.destinations.push(candidate),
                None => parsed.skipped.push(Skipped { name, reason: t!("Its S3 settings are incomplete.") }),
            },
            "webdavplist" => match pic_webdav(fields, new_name, review_id) {
                Some(candidate) => parsed.destinations.push(candidate),
                None => parsed.skipped.push(Skipped { name, reason: t!("Its WebDAV settings are incomplete.") }),
            },
            "sftpplist" => match pic_sftp(fields, new_name, review_id) {
                Some(candidate) => parsed.destinations.push(candidate),
                None => parsed.skipped.push(Skipped { name, reason: t!("Its SFTP settings are incomplete.") }),
            },
            "advancedplist" => match pic_advanced(fields, new_name) {
                Ok(uploader) => parsed.uploaders.push(uploader),
                Err(reason) => parsed.skipped.push(Skipped { name, reason }),
            },
            "github" => match pic_github(fields, new_name, review_id) {
                Some(candidate) => parsed.destinations.push(candidate),
                None => parsed.skipped.push(Skipped { name, reason: t!("Its GitHub settings are incomplete.") }),
            },
            "imgur" => parsed.destinations.push(pic_imgur(fields, new_name, review_id)),
            "local" => match pic_local(fields, new_name, review_id) {
                Some(candidate) => parsed.destinations.push(candidate),
                None => parsed.skipped.push(Skipped { name, reason: t!("It has no folder.") }),
            },
            other => parsed.skipped.push(Skipped {
                name,
                reason: t!("Aktar can’t upload to {0}. For Tencent COS, Aliyun OSS or Qiniu, add it as Other S3-Compatible.", other),
            }),
        }
    }
    let rename = root.get("buildIn").and_then(|build_in| build_in.get("rename"));
    if let Some(format) = rename.filter(|rename| rename.get("enable").and_then(Value::as_bool) == Some(true)).and_then(|rename| rename.get("format")).and_then(Value::as_str) {
        let (template, dropped) = pic_template(format, TemplateStyle::Piclist);
        for candidate in &mut parsed.destinations {
            candidate.config.object_path_template = join_path_of(&candidate.config.object_path_template, &template);
            if let Some(dropped) = &dropped {
                candidate.notes.push(t!("The file name template uses {0}, so Aktar’s default is used.", dropped));
            }
        }
    }
    parsed
}

fn text<'a>(fields: &'a Map<String, Value>, key: &str) -> &'a str {
    fields.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn pic_s3(fields: &Map<String, Value>, name: String, review_id: String) -> Option<Candidate> {
    let endpoint = text(fields, "endpoint").trim();
    let bucket = text(fields, "bucketName");
    let key_id = text(fields, "accessKeyID");
    if bucket.is_empty() || key_id.is_empty() {
        return None;
    }
    let region = non_empty(Some(text(fields, "region"))).unwrap_or_else(|| "us-east-1".into());
    let endpoint = if endpoint.is_empty() { format!("https://s3.{region}.amazonaws.com") } else { with_scheme(endpoint) };
    let preset = crate::sharex::preset_for(&crate::sharex::host_of(&endpoint));
    let path_style = fields.get("pathStyleAccess").and_then(Value::as_bool).unwrap_or(false);
    let mut candidate = s3_candidate(review_id, name, preset, key_id, text(fields, "secretAccessKey"));
    let mut base = text(fields, "urlPrefix").trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        candidate.notes.push(t!("Enter the web address files are served from."));
    } else if path_style && fields.get("disableBucketPrefixToURL").and_then(Value::as_bool) != Some(true) {
        base = format!("{base}/{bucket}");
    }
    if preset == ProviderPreset::CloudflareR2 {
        candidate.config.account_id = crate::sharex::host_of(&endpoint).split('.').next().map(str::to_string).filter(|account| !account.is_empty());
    }
    candidate.config.endpoint = endpoint;
    candidate.config.region = if preset == ProviderPreset::CloudflareR2 { "auto".into() } else { region };
    candidate.config.bucket = bucket.to_string();
    candidate.config.public_base_url = base;
    candidate.config.object_path_template = join_path(text(fields, "uploadPath"), "{filename}.{ext}");
    candidate.config.force_path_style = path_style;
    Some(candidate)
}

fn pic_webdav(fields: &Map<String, Value>, name: String, review_id: String) -> Option<Candidate> {
    let mut host = text(fields, "host").trim().to_string();
    let user = text(fields, "username");
    if host.is_empty() || user.is_empty() {
        return None;
    }
    if !host.contains("://") {
        let scheme = if fields.get("sslEnabled").and_then(Value::as_bool) == Some(false) { "http://" } else { "https://" };
        host = format!("{scheme}{host}");
    }
    let host = host.trim_end_matches('/');
    let path = text(fields, "path").trim_matches(['/', ' ']);
    let password = text(fields, "password");
    let mut config = crate::sharex::new_destination(name, ProviderPreset::Webdav);
    config.endpoint = if path.is_empty() { host.to_string() } else { format!("{host}/{path}") };
    config.public_base_url = text(fields, "customUrl").trim().to_string();
    config.object_path_template = "{filename}.{ext}".into();
    let mut notes = Vec::new();
    if config.public_base_url.is_empty() {
        notes.push(t!("Enter the web address files are served from."));
    }
    Some(Candidate {
        review_id,
        kind: UploaderKind::Webdav,
        config,
        access_key_id: user.to_string(),
        secret: if password.is_empty() { Secret::Missing } else { Secret::Known(password.to_string()) },
        sharex_base_url: None,
        notes,
        key_passphrase: None,
        key_path: None,
    })
}

fn pic_sftp(fields: &Map<String, Value>, name: String, review_id: String) -> Option<Candidate> {
    let host = text(fields, "host").trim();
    let user = text(fields, "username");
    if host.is_empty() || user.is_empty() {
        return None;
    }
    let port = fields
        .get("port")
        .and_then(|port| port.as_u64().or_else(|| port.as_str().and_then(|text| text.trim().parse().ok())))
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .unwrap_or(crate::storage::sftp::DEFAULT_PORT);
    let mut config = crate::sharex::new_destination(name, ProviderPreset::Sftp);
    config.endpoint = crate::sharex::sftp_endpoint(host, port);
    config.bucket = text(fields, "uploadPath").trim().to_string();
    config.public_base_url = text(fields, "customUrl").trim().to_string();
    config.object_path_template = "{filename}.{ext}".into();
    let mut notes = Vec::new();
    if config.public_base_url.is_empty() {
        notes.push(t!("Enter the web address files are served from."));
    }
    let key_path = non_empty(Some(text(fields, "privateKey")));
    let password = text(fields, "password");
    let passphrase = non_empty(Some(text(fields, "passphrase")));
    Some(Candidate {
        review_id,
        kind: UploaderKind::Sftp,
        config,
        access_key_id: user.to_string(),
        secret: if key_path.is_none() && !password.is_empty() { Secret::Known(password.to_string()) } else { Secret::Missing },
        sharex_base_url: None,
        notes,
        key_passphrase: passphrase.filter(|_| key_path.is_some()),
        key_path,
    })
}

/// A destination without a user name: GitHub's token, Imgur's Client ID,
/// a local folder's nothing.
fn token_candidate(review_id: String, kind: UploaderKind, config: DestinationConfig, token: &str) -> Candidate {
    Candidate {
        review_id,
        kind,
        config,
        access_key_id: String::new(),
        secret: if token.is_empty() { Secret::Missing } else { Secret::Known(token.to_string()) },
        sharex_base_url: None,
        notes: Vec::new(),
        key_passphrase: None,
        key_path: None,
    }
}

/// PicGo's GitHub uploader (`repo` as owner/repo, `branch`, `token`,
/// `path` as the folder, `customUrl`): a GitHub destination, linked through
/// the custom URL or else jsDelivr.
fn pic_github(fields: &Map<String, Value>, name: String, review_id: String) -> Option<Candidate> {
    let repo = text(fields, "repo").trim().trim_matches('/');
    let (owner, repository) = repo.split_once('/')?;
    if owner.is_empty() || repository.is_empty() || repository.contains('/') {
        return None;
    }
    let branch = non_empty(Some(text(fields, "branch").trim())).unwrap_or_else(|| "main".into());
    let mut config = crate::sharex::new_destination(name, ProviderPreset::Github);
    config.endpoint = "https://api.github.com".into();
    config.bucket = format!("{owner}/{repository}");
    config.github_branch = Some(branch.clone());
    config.object_path_template = join_path(text(fields, "path"), "{filename}.{ext}");
    config.public_base_url = match non_empty(Some(text(fields, "customUrl").trim())) {
        Some(custom) => with_scheme(custom.trim_end_matches('/')),
        None => format!("https://cdn.jsdelivr.net/gh/{owner}/{repository}@{branch}"),
    };
    Some(token_candidate(review_id, UploaderKind::Github, config, text(fields, "token").trim()))
}

/// PicGo's Imgur uploader (`clientId`, `proxy`): the Imgur provider.
fn pic_imgur(fields: &Map<String, Value>, name: String, review_id: String) -> Candidate {
    let mut candidate = token_candidate(review_id, UploaderKind::Imgur, crate::sharex::imgur_destination(name), text(fields, "clientId").trim());
    if candidate.secret == Secret::Missing {
        candidate.notes.push(t!("Enter your Imgur Client ID."));
    }
    if !text(fields, "proxy").trim().is_empty() {
        candidate.notes.push(t!("Not imported: {0}.", "proxy"));
    }
    candidate
}

/// PicList's local uploader (`path`, the folder; `customUrl` or
/// `urlPrefix`, where it's served from): a local folder.
fn pic_local(fields: &Map<String, Value>, name: String, review_id: String) -> Option<Candidate> {
    let path = non_empty(Some(text(fields, "path").trim()))?;
    let mut config = crate::sharex::new_destination(name, ProviderPreset::LocalFolder);
    config.endpoint = path;
    config.object_path_template = "{filename}.{ext}".into();
    let base = non_empty(Some(text(fields, "customUrl").trim())).or_else(|| non_empty(Some(text(fields, "urlPrefix").trim())));
    config.public_base_url = base.map(|base| with_scheme(base.trim_end_matches('/'))).unwrap_or_default();
    Some(token_candidate(review_id, UploaderKind::LocalFolder, config, ""))
}

fn pic_advanced(fields: &Map<String, Value>, name: String) -> Result<UploaderCandidate, String> {
    let Some(endpoint) = non_empty(Some(text(fields, "endpoint"))) else { return Err(ShareXImportError::MissingRequestUrl.to_string()) };
    let mut extractor = SecretExtractor::default();
    let secret_error = |error: ShareXImportError| error.to_string();
    let mut uploader = HttpUploader { source: Some(Source::Picgo), ..Default::default() };
    uploader.method = non_empty(Some(text(fields, "method"))).unwrap_or_else(|| "POST".into()).to_uppercase();
    if !METHODS.contains(&uploader.method.as_str()) {
        return Err(refused_method(&uploader.method));
    }
    uploader.file_field = non_empty(Some(text(fields, "formDataKey"))).unwrap_or_else(|| "file".into());
    // An object, or JSON (JSON5 in practice) in a string.
    let pairs = |raw: Option<&Value>| -> Vec<(String, String)> {
        match raw {
            Some(Value::String(text)) => {
                let parsed: Option<Value> = serde_json::from_str(text).ok().or_else(|| serde_json::from_str(&json5_to_json(text)).ok());
                sorted_pairs(parsed.as_ref())
            }
            other => sorted_pairs(other),
        }
    };
    for (key, raw) in pairs(fields.get("headers")) {
        let value = extractor.take(&raw, &key, SecretLocation::Header(key.clone())).map_err(secret_error)?;
        uploader.headers.push(Field::new(key, value));
    }
    for (key, raw) in pairs(fields.get("body")) {
        let value = extractor.take(&raw, &key, SecretLocation::Body(key.clone())).map_err(secret_error)?;
        uploader.form_fields.push(Field::new(key, value));
    }
    let path = text(fields, "resDataPath").trim();
    let prefix = template::escape(text(fields, "customPrefix").trim());
    uploader.url = if path.is_empty() { format!("{prefix}{{response}}") } else { format!("{prefix}{{json:{}}}", template::escape(path)) };
    if let Some(problem) = uploader.problem() {
        return Err(problem.to_string());
    }
    if let Some(problem) = uploader.endpoint_problem(&endpoint) {
        return Err(problem);
    }
    Ok(UploaderCandidate {
        review_id: String::new(),
        name,
        endpoint,
        uploader,
        token: extractor.token.unwrap_or_default(),
        secret_locations: extractor.locations,
        notes: Vec::new(),
    })
}

// MARK: - uPic

/// `uPic_hosts.json` (uPic's Preferences > Hosts > Export): an array of
/// strings, each a host `{"id","name","type","data"}` whose `data` is a
/// JSON string again. Old exports have numeric types: -1 custom, 9 s3.
/// No file is looked for: uPic is a Mac app, so the export is picked.
fn upic(hosts: &[Value]) -> Result<Parsed, String> {
    let mut parsed = Parsed::default();
    let mut read_any = false;
    for (index, raw) in hosts.iter().enumerate() {
        let host: Option<Map<String, Value>> = match raw {
            Value::String(text) => serde_json::from_str(text).ok(),
            Value::Object(object) => Some(object.clone()),
            _ => None,
        };
        let Some(host) = host else { continue };
        read_any = true;
        let name = non_empty(string(&host, "name")).unwrap_or_else(|| "uPic".into());
        let kind = match host.get("type") {
            Some(Value::Number(number)) => match number.as_i64() {
                Some(-1) => "custom".to_string(),
                Some(9) => "s3".to_string(),
                _ => format!("#{number}"),
            },
            Some(Value::String(text)) => text.to_lowercase(),
            _ => String::new(),
        };
        let data: Map<String, Value> = match host.get("data") {
            Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_default(),
            Some(Value::Object(object)) => object.clone(),
            _ => Map::new(),
        };
        let new_name = format!("uPic: {name}");
        let review_id = format!("upic-{index}");
        match kind.as_str() {
            "custom" => match upic_custom(&data, new_name) {
                Ok(uploader) => parsed.uploaders.push(uploader),
                Err(reason) => parsed.skipped.push(Skipped { name, reason }),
            },
            "s3" => match upic_s3(&data, new_name, review_id) {
                Some(candidate) => parsed.destinations.push(candidate),
                None => parsed.skipped.push(Skipped { name, reason: t!("Its S3 settings are incomplete.") }),
            },
            "github" => match upic_github(&data, new_name, review_id) {
                Some(candidate) => parsed.destinations.push(candidate),
                None => parsed.skipped.push(Skipped { name, reason: t!("Its GitHub settings are incomplete.") }),
            },
            "imgur" => {
                let client_id = non_empty(string(&data, "clientId").or_else(|| string(&data, "clientID")).map(str::trim)).unwrap_or_default();
                let mut candidate = token_candidate(review_id, UploaderKind::Imgur, crate::sharex::imgur_destination(new_name), &client_id);
                if client_id.is_empty() {
                    candidate.notes.push(t!("Enter your Imgur Client ID."));
                }
                parsed.destinations.push(candidate);
            }
            other => parsed.skipped.push(Skipped { name, reason: t!("Aktar can’t upload to {0}.", other) }),
        }
    }
    if !read_any {
        return Err(unknown_file());
    }
    Ok(parsed)
}

/// uPic's `headers` and `bodys`: JSON arrays of `{key, value}` in a string.
fn upic_pairs(raw: Option<&Value>) -> Vec<(String, String)> {
    let items: Vec<Value> = match raw {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_default(),
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    items
        .iter()
        .filter_map(|item| {
            let key = item.get("key").and_then(Value::as_str).filter(|key| !key.is_empty())?;
            Some((key.to_string(), item.get("value").map(plain).unwrap_or_default()))
        })
        .collect()
}

/// uPic's `{.suffix}` and `{suffix}` in request values.
fn upic_tokens(raw: &str) -> String {
    raw.replace("{.suffix}", ".{ext}").replace("{suffix}", "{ext}")
}

/// uPic's custom host: `url`, `method`, `field`, `headers`, `bodys`,
/// `resultPath` (`["data","url"]`), `domain` and `suffix` around the link.
/// uPic sends a form only when a Content-Type header says so; anything
/// else is its JSON body with the file as base64, which is refused.
fn upic_custom(data: &Map<String, Value>, name: String) -> Result<UploaderCandidate, String> {
    let Some(endpoint) = non_empty(Some(text(data, "url").trim())) else { return Err(ShareXImportError::MissingRequestUrl.to_string()) };
    let mut headers = upic_pairs(data.get("headers"));
    let content_type = headers.iter().find(|(key, _)| key.eq_ignore_ascii_case("content-type")).map(|(_, value)| value.to_lowercase()).unwrap_or_default();
    if !content_type.contains("form-data") && !content_type.contains("x-www-form-urlencoded") {
        return Err(t!("This uploader sends the file as base64 inside JSON, which Aktar doesn’t do."));
    }
    headers.retain(|(key, _)| !key.eq_ignore_ascii_case("content-type"));
    let mut extractor = SecretExtractor::default();
    let secret_error = |error: ShareXImportError| error.to_string();
    let mut uploader = HttpUploader { source: Some(Source::Upic), ..Default::default() };
    uploader.method = non_empty(Some(text(data, "method"))).unwrap_or_else(|| "POST".into()).to_uppercase();
    if !METHODS.contains(&uploader.method.as_str()) {
        return Err(refused_method(&uploader.method));
    }
    uploader.file_field = non_empty(Some(text(data, "field"))).unwrap_or_else(|| "file".into());
    for (key, raw) in headers {
        let value = extractor.take(&upic_tokens(&raw), &key, SecretLocation::Header(key.clone())).map_err(secret_error)?;
        uploader.headers.push(Field::new(key, value));
    }
    for (key, raw) in upic_pairs(data.get("bodys")) {
        let value = extractor.take(&upic_tokens(&raw), &key, SecretLocation::Body(key.clone())).map_err(secret_error)?;
        uploader.form_fields.push(Field::new(key, value));
    }
    // resultPath: ["data","url"], single quotes allowed.
    let path: Vec<String> = serde_json::from_str::<Vec<Value>>(&text(data, "resultPath").replace('\'', "\""))
        .unwrap_or_default()
        .iter()
        .map(plain)
        .collect();
    let json_path = path
        .iter()
        .map(|part| if part.parse::<i64>().is_ok() { format!("[{part}]") } else { format!(".{part}") })
        .collect::<String>()
        .trim_matches('.')
        .to_string();
    let value = if json_path.is_empty() { "{response}".to_string() } else { format!("{{json:{}}}", template::escape(&json_path)) };
    let domain = text(data, "domain").trim();
    let domain = if domain.is_empty() {
        String::new()
    } else {
        template::escape(&if domain.ends_with('/') { domain.to_string() } else { format!("{domain}/") })
    };
    uploader.url = format!("{domain}{value}{}", template::escape(text(data, "suffix")));
    if let Some(problem) = uploader.problem() {
        return Err(problem.to_string());
    }
    if let Some(problem) = uploader.endpoint_problem(&endpoint) {
        return Err(problem);
    }
    Ok(UploaderCandidate {
        review_id: String::new(),
        name,
        endpoint,
        uploader,
        token: extractor.token.unwrap_or_default(),
        secret_locations: extractor.locations,
        notes: Vec::new(),
    })
}

/// uPic's S3 host: `endpoint` (or Amazon's for `region`), `bucket`,
/// `region`, `accessKey`, `secretKey`; links from `domain`, or the
/// endpoint and bucket when `customize`; the path from `saveKeyPath`.
fn upic_s3(data: &Map<String, Value>, name: String, review_id: String) -> Option<Candidate> {
    let bucket = text(data, "bucket");
    let key_id = text(data, "accessKey");
    if bucket.is_empty() || key_id.is_empty() {
        return None;
    }
    let region = non_empty(Some(text(data, "region"))).unwrap_or_else(|| "us-east-1".into());
    let endpoint = text(data, "endpoint").trim();
    let endpoint = if endpoint.is_empty() { format!("https://s3.{region}.amazonaws.com") } else { with_scheme(endpoint) };
    let endpoint = endpoint.trim_end_matches('/').to_string();
    let preset = crate::sharex::preset_for(&crate::sharex::host_of(&endpoint));
    let customize = data.get("customize").and_then(Value::as_bool) == Some(true);
    let mut candidate = s3_candidate(review_id, name, preset, key_id, text(data, "secretKey"));
    let mut base = text(data, "domain").trim().to_string();
    if base.is_empty() && customize {
        base = format!("{endpoint}/{bucket}");
    }
    if base.is_empty() {
        candidate.notes.push(t!("Enter the web address files are served from."));
    } else {
        base = with_scheme(&base);
    }
    let (template, dropped) = pic_template(text(data, "saveKeyPath"), TemplateStyle::Upic);
    if let Some(dropped) = dropped {
        candidate.notes.push(t!("The file name template uses {0}, so Aktar’s default is used.", dropped));
    }
    if preset == ProviderPreset::CloudflareR2 {
        candidate.config.account_id = crate::sharex::host_of(&endpoint).split('.').next().map(str::to_string).filter(|account| !account.is_empty());
    }
    candidate.config.endpoint = endpoint;
    candidate.config.region = if preset == ProviderPreset::CloudflareR2 { "auto".into() } else { region };
    candidate.config.bucket = bucket.to_string();
    candidate.config.public_base_url = base;
    candidate.config.object_path_template = template;
    candidate.config.force_path_style = customize;
    Some(candidate)
}

/// uPic's GitHub host: `owner`, `repo`, `branch`, `token`, `saveKeyPath`
/// as for S3, and its domain choice (CDN, raw or a custom `domain`) as the
/// link style.
fn upic_github(data: &Map<String, Value>, name: String, review_id: String) -> Option<Candidate> {
    let owner = text(data, "owner").trim();
    let repo_name = text(data, "repo").trim();
    let repository = if repo_name.contains('/') { repo_name.to_string() } else { format!("{owner}/{repo_name}") };
    let (owner, repo) = crate::storage::github::parse_repository(&repository)?;
    let branch = non_empty(Some(text(data, "branch").trim())).unwrap_or_else(|| "main".into());
    let mut domain = text(data, "domain").trim().trim_end_matches('/').to_string();
    if !domain.is_empty() {
        domain = with_scheme(&domain);
    }
    #[derive(PartialEq)]
    enum Style {
        Cdn,
        Raw,
        Custom,
    }
    let style = match data.get("domainType") {
        Some(Value::String(text)) => match text.to_lowercase().as_str() {
            "raw" => Style::Raw,
            "custom" | "domain" => Style::Custom,
            _ => Style::Cdn,
        },
        Some(Value::Number(number)) => match number.as_i64() {
            Some(1) => Style::Raw,
            Some(2) => Style::Custom,
            _ => Style::Cdn,
        },
        _ if domain.is_empty() => Style::Cdn,
        _ => Style::Custom,
    };
    let base = match style {
        Style::Cdn => format!("https://cdn.jsdelivr.net/gh/{owner}/{repo}@{branch}"),
        Style::Raw => format!("https://raw.githubusercontent.com/{owner}/{repo}/{branch}"),
        Style::Custom => domain,
    };
    let mut config = crate::sharex::new_destination(name, ProviderPreset::Github);
    config.endpoint = "https://api.github.com".into();
    config.bucket = format!("{owner}/{repo}");
    config.github_branch = Some(branch);
    config.public_base_url = base;
    let (template, dropped) = pic_template(text(data, "saveKeyPath"), TemplateStyle::Upic);
    config.object_path_template = template;
    let mut candidate = token_candidate(review_id, UploaderKind::Github, config, text(data, "token").trim());
    if candidate.config.public_base_url.is_empty() {
        candidate.notes.push(t!("Enter the web address files are served from."));
    }
    if let Some(dropped) = dropped {
        candidate.notes.push(t!("The file name template uses {0}, so Aktar’s default is used.", dropped));
    }
    Some(candidate)
}

// MARK: - Path templates

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemplateStyle {
    Ishare,
    Piclist,
    Upic,
}

/// Another app's file name template in Aktar's tokens, and the first token
/// Aktar has no match for (then the default is used).
fn pic_template(raw: &str, style: TemplateStyle) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ("{filename}.{ext}".into(), None);
    }
    let pattern = match style {
        TemplateStyle::Ishare => r"\{\{\s*([A-Za-z]+)\s*\}\}",
        TemplateStyle::Piclist => r"\{([A-Za-z0-9-]+)\}",
        TemplateStyle::Upic => r"\{(\.?[A-Za-z_]+)\}",
    };
    let map = |key: &str| -> Option<&'static str> {
        match style {
            TemplateStyle::Ishare => match key {
                "uuid" => Some("{uuid}"),
                "ext" => Some("{ext}"),
                "filename" | "name" => Some("{filename}"),
                _ => None,
            },
            TemplateStyle::Piclist => match key {
                "y" | "Y" => Some("{year}"),
                "m" => Some("{month}"),
                "d" => Some("{day}"),
                "filename" => Some("{filename}"),
                "uuid" => Some("{uuid}"),
                "sha256" => Some("{sha256}"),
                "md5" => Some("{md5}"),
                "random" => Some("{random}"),
                key if key.starts_with("str-") => Some("{random}"),
                _ => None,
            },
            // uPic writes the extension itself ({.suffix}).
            TemplateStyle::Upic => match key {
                "year" => Some("{year}"),
                "month" => Some("{month}"),
                "day" => Some("{day}"),
                "filename" => Some("{filename}"),
                "random" => Some("{random}"),
                ".suffix" => Some(".{ext}"),
                "suffix" => Some("{ext}"),
                _ => None,
            },
        }
    };
    let Ok(regex) = regex::Regex::new(pattern) else { return (DEFAULT_OBJECT_PATH_TEMPLATE.into(), Some(raw.to_string())) };
    let mut out = String::new();
    let mut last = 0;
    for captures in regex.captures_iter(trimmed) {
        let (Some(whole), Some(name)) = (captures.get(0), captures.get(1)) else { continue };
        out.push_str(&trimmed[last..whole.start()]);
        let Some(replacement) = map(name.as_str()) else { return (DEFAULT_OBJECT_PATH_TEMPLATE.into(), Some(whole.as_str().to_string())) };
        out.push_str(replacement);
        last = whole.end();
    }
    out.push_str(&trimmed[last..]);
    let mut out = out.trim_start_matches('/').to_string();
    // PicList adds the extension itself; ishare writes it.
    if style == TemplateStyle::Piclist && !out.contains("{ext}") {
        out.push_str(".{ext}");
    }
    if !out.contains('{') {
        return (DEFAULT_OBJECT_PATH_TEMPLATE.into(), Some(trimmed.to_string()));
    }
    (out, None)
}

fn join_path(prefix: &str, template: &str) -> String {
    let clean = prefix.trim_matches(['/', ' ']);
    if clean.is_empty() {
        template.to_string()
    } else {
        format!("{clean}/{template}")
    }
}

/// The folder part of a template joined with another file part.
fn join_path_of(template: &str, file: &str) -> String {
    let folder = template.rsplit_once('/').map(|(folder, _)| folder).unwrap_or_default();
    join_path(folder, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATBOX: &str = r#"{"Version":"12.4.1","DestinationType":"ImageUploader, TextUploader, FileUploader","RequestMethod":"POST","RequestURL":"https://catbox.moe/user/api.php","Body":"MultipartFormData","Arguments":{"reqtype":"fileupload"},"FileFormName":"fileToUpload"}"#;
    const CHIBISAFE: &str = r#"{"name":"chibisafe","requestURL":"https://chibisafe.moe/api/upload","headers":{"x-api-key":"API_KEY"},"fileFormName":"file[]","responseURL":"{{url}}","deletionURL":"{{deleteUrl}}","deleteRequestType":"DELETE"}"#;

    fn parse_json(json: &str, filename: &str) -> Result<Parsed, String> {
        parse(json.as_bytes(), filename, &|_| None)
    }

    #[test]
    fn catbox_sxcu() {
        let parsed = parse_json(CATBOX, "catbox.moe.sxcu").unwrap();
        let uploader = &parsed.uploaders[0];
        // 12.4.1: the $ syntax, converted; this file has no answer templates.
        assert_eq!(uploader.uploader.file_field, "fileToUpload");
        assert_eq!(uploader.name, "ShareX: catbox.moe");
        assert_eq!(uploader.uploader.form_fields, vec![Field::new("reqtype", "fileupload")]);
        assert_eq!(uploader.review_id, "uploader-0");
        // 12.3.1 and older is refused.
        let old = parse_json(r#"{"Version":"12.3.1","DestinationType":"FileUploader","RequestURL":"https://catbox.moe/user/api.php","FileFormName":"f"}"#, "").unwrap();
        assert!(old.uploaders.is_empty());
        assert_eq!(old.skipped.len(), 1);

        let modern = parse_json(r#"{"Version":"16.1.0","Name":"catbox","DestinationType":"ImageUploader, FileUploader","RequestMethod":"POST","RequestURL":"https://catbox.moe/user/api.php","Body":"MultipartFormData","Arguments":{"reqtype":"fileupload","userhash":"abc123"},"FileFormName":"fileToUpload"}"#, "").unwrap();
        let uploader = &modern.uploaders[0];
        assert_eq!(uploader.endpoint, "https://catbox.moe/user/api.php");
        assert_eq!(uploader.uploader.file_field, "fileToUpload");
        assert_eq!(uploader.uploader.form_fields.iter().map(|field| field.value.as_str()).collect::<Vec<_>>(), ["fileupload", "abc123"]);
        assert_eq!(uploader.uploader.url, "");
        assert_eq!(uploader.token, "");
        assert_eq!(uploader.uploader.source, Some(Source::Sharex));
        assert_eq!(uploader.host(), "catbox.moe");
    }

    #[test]
    fn sharex_secrets_and_answer() {
        let parsed = parse_json(r#"{"Version":"15.0.0","Name":"Zipline","DestinationType":"ImageUploader","RequestURL":"https://z.example.com/api/upload?key=s3cr3t","Headers":{"Authorization":"Bearer s3cr3t","Format":"random"},"Body":"MultipartFormData","FileFormName":"file","URL":"{json:files[0]}","DeletionURL":"{json:delete}","ErrorMessage":"{json:error}"}"#, "").unwrap();
        let uploader = &parsed.uploaders[0];
        assert_eq!(uploader.token, "s3cr3t");
        assert_eq!(uploader.endpoint, "https://z.example.com/api/upload");
        assert_eq!(uploader.uploader.query[0].value, "{token}");
        assert_eq!(uploader.uploader.headers.iter().find(|field| field.name == "Authorization").unwrap().value, "Bearer {token}");
        assert_eq!(uploader.uploader.headers.iter().find(|field| field.name == "Format").unwrap().value, "random");
        assert_eq!(uploader.uploader.url, "{json:files[0]}");
        assert_eq!(uploader.uploader.deletion_url.as_deref(), Some("{json:delete}"));
        assert_eq!(uploader.uploader.answer_functions(), vec!["json"]);
        let mut locations = uploader.secret_locations.clone();
        locations.sort_by_key(|location| format!("{location:?}"));
        assert_eq!(locations, vec![SecretLocation::Header("Authorization".into()), SecretLocation::Query("key".into())]);
        // Two different secrets.
        let two = parse_json(r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/u","Headers":{"Authorization":"Bearer one","X-Api-Key":"two"},"FileFormName":"f"}"#, "").unwrap();
        assert!(two.uploaders.is_empty());
        assert_eq!(two.skipped.len(), 1);
    }

    #[test]
    fn sharex_basic_auth_and_refusals() {
        let basic = parse_json(r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/u","Headers":{"Authorization":"Basic {base64:me:pw}"},"FileFormName":"f"}"#, "").unwrap();
        let uploader = &basic.uploaders[0];
        assert_eq!(uploader.token, "me:pw");
        assert_eq!(uploader.uploader.headers[0].value, "Basic {basic}");
        assert_eq!(uploader.secret_locations, vec![SecretLocation::Header("Authorization".into())]);
        for json in [
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/{prompt:Name}","FileFormName":"f"}"#,
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestMethod":"GET","RequestURL":"https://a.example.com/u","FileFormName":"f"}"#,
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"http://a.example.com/u","FileFormName":"f"}"#,
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","Body":"JSON","RequestURL":"https://a.example.com/u"}"#,
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/u"}"#,
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/u","FileFormName":"f","Headers":{"X":"{random:a|b}"}}"#,
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/u","FileFormName":"f","URL":"{inputbox}"}"#,
            r#"{"DestinationType":"FileUploader","RequestURL":"https://a.example.com/u","FileFormName":"f"}"#,
            r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/u","FileFormName":"f","ResponseType":"RedirectionURL"}"#,
        ] {
            let parsed = parse_json(json, "").unwrap();
            assert!(parsed.uploaders.is_empty(), "{json}");
            assert_eq!(parsed.skipped.len(), 1, "{json}");
        }
        assert!(parse_json(r#"{"Version":"15.0.0","DestinationType":"FileUploader","RequestURL":"https://a.example.com/{prompt}","FileFormName":"f"}"#, "").unwrap().skipped[0].reason.contains("{prompt}"));
    }

    #[test]
    fn sharex_dollar_syntax() {
        assert_eq!(migrate_dollar_syntax("$json:data.link$"), "{json:data.link}");
        assert_eq!(migrate_dollar_syntax("a{b}$regex:x|1$"), "a\\{b\\}{regex:x|1}");
        assert_eq!(migrate_dollar_syntax("a|b"), "a|b");
        let parsed = parse_json(r#"{"Version":"13.5.0","DestinationType":"ImageUploader","RequestURL":"https://i.example.com/up","FileFormName":"image","URL":"$json:data.link$"}"#, "").unwrap();
        assert_eq!(parsed.uploaders[0].uploader.url, "{json:data.link}");
        assert_eq!(compare_versions("12.4.1", "12.3.1"), 1);
        assert_eq!(compare_versions("13.7", "13.7.0"), 0);
    }

    #[test]
    fn sharex_file_that_is_also_a_shortener() {
        let parsed = parse_json(r#"{"Version":"15.0.0","Name":"Both","DestinationType":"ImageUploader, URLShortener","RequestURL":"https://a.example.com/u","FileFormName":"f","Arguments":{"url":"{input}"},"URL":"{json:link}"}"#, "").unwrap();
        assert_eq!(parsed.uploaders.len(), 1);
        assert_eq!(parsed.uploaders[0].uploader.form_fields[0].value, "");
    }

    #[test]
    fn ishare_chibisafe_and_zipline() {
        let parsed = parse_json(CHIBISAFE, "chibisafe.iscu").unwrap();
        let uploader = &parsed.uploaders[0];
        assert_eq!(uploader.name, "ishare: chibisafe");
        assert_eq!(uploader.token, "API_KEY");
        assert_eq!(uploader.uploader.headers.iter().find(|field| field.name == "x-api-key").unwrap().value, "{token}");
        assert!(uploader.uploader.headers.iter().any(|field| field.name == "x-file-name" && field.value == "{filename}"));
        assert_eq!(uploader.uploader.file_field, "file[]");
        assert_eq!(uploader.uploader.url, "{json:url}");
        assert_eq!(uploader.uploader.deletion_url.as_deref(), Some("{json:deleteUrl}"));
        assert_eq!(uploader.uploader.delete_method, "DELETE");
        assert_eq!(uploader.uploader.source, Some(Source::Ishare));
        assert_eq!(uploader.secret_locations, vec![SecretLocation::Header("x-api-key".into())]);

        // JSON5: a trailing comma and a comment.
        let zipline = parse_json(
            r#"{
                "name": "zipline", // the server
                "requestURL": "https://your-zipline-host.com/api/upload",
                "headers": { "Authorization": "API_KEY", },
                "responseURL": "{{files[0].url}}",
                "fileFormName": "file",
                /* views */
                "viewCount": { "url": "https://your-zipline-host.com/api/user/files/{{files[0].id}}", "path": "views" },
            }"#,
            "zipline.iscu",
        )
        .unwrap();
        let z = &zipline.uploaders[0];
        assert_eq!(z.uploader.url, "{json:files[0].url}");
        assert_eq!(z.token, "API_KEY");
        assert_eq!(z.notes.len(), 1);
        assert_eq!(ishare_template("https://x/{{ id }}.png?{a}"), "https://x/{json:id}.png?\\{a\\}");
        assert_eq!(ishare_template("{{Body}}"), "{response}");
    }

    #[test]
    fn ishare_s3_and_other_kinds() {
        let s3 = parse_json(r#"{"name":"s3","uploaderType":"s3","s3":{"endpoint":"https://s3.us-east-1.amazonaws.com","region":"us-east-1","bucket":"pics","accessKeyId":"AKIA","secretAccessKey":"SECRET","pathStyle":false,"keyTemplate":"{{date}}/{{uuid}}.{{ext}}","publicURL":"https://pics.s3.us-east-1.amazonaws.com/{{key}}"}}"#, "").unwrap();
        let destination = &s3.destinations[0];
        assert_eq!(destination.config.bucket, "pics");
        assert_eq!(destination.config.public_base_url, "https://pics.s3.us-east-1.amazonaws.com");
        assert_eq!(destination.secret, Secret::Known("SECRET".into()));
        assert_eq!(destination.config.preset, ProviderPreset::AmazonS3);
        // {{date}} has no match.
        assert_eq!(destination.config.object_path_template, DEFAULT_OBJECT_PATH_TEMPLATE);
        assert_eq!(destination.notes.len(), 1);
        let dropbox = parse_json(r#"{"name":"box","uploaderType":"dropbox"}"#, "box.iscu").unwrap();
        assert_eq!(dropbox.skipped.len(), 1);
        let webdav = parse_json(r#"{"name":"dav","uploaderType":"webdav","webdav":{}}"#, "").unwrap();
        assert_eq!(webdav.skipped.len(), 1);
    }

    /// The Mac's ishare WebDAV and SFTP imports, as destinations.
    #[test]
    fn ishare_webdav_and_sftp() {
        let dav = parse_json(r#"{"name":"Nas","uploaderType":"webdav","webdav":{"url":"https://dav.example.com/up","username":"me","password":"pw","authentication":"digest","pathTemplate":"{{uuid}}.{{ext}}","publicURL":"https://files.example.com/{{path}}"}}"#, "nas.iscu").unwrap();
        let candidate = &dav.destinations[0];
        assert_eq!(candidate.kind, UploaderKind::Webdav);
        assert_eq!(candidate.config.name, "ishare: Nas");
        assert_eq!(candidate.config.endpoint, "https://dav.example.com/up");
        assert_eq!(candidate.config.public_base_url, "https://files.example.com");
        assert_eq!(candidate.config.object_path_template, "{uuid}.{ext}");
        assert_eq!(candidate.secret, Secret::Known("pw".into()));
        assert_eq!(candidate.notes.len(), 1);

        let box_ = parse_json(r#"{"name":"Box","sftp":{"host":"sftp://me@box.example.com:2222/srv/www","privateKey":"-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----","passphrase":"pp","hostKeyFingerprint":"SHA256:x"}}"#, "box.iscu").unwrap();
        let candidate = &box_.destinations[0];
        assert_eq!(candidate.kind, UploaderKind::Sftp);
        assert_eq!(candidate.config.endpoint, "box.example.com:2222");
        assert_eq!(candidate.config.bucket, "/srv/www");
        assert_eq!(candidate.access_key_id, "me");
        assert!(matches!(&candidate.secret, Secret::Known(key) if key.starts_with("-----BEGIN") && key.ends_with('\n')));
        assert_eq!(candidate.key_passphrase.as_deref(), Some("pp"));
        // The fingerprint, no public address, and ishare's default template
        // ({{date}} has no match).
        assert_eq!(candidate.notes.len(), 3);

        let incomplete = parse_json(r#"{"name":"x","uploaderType":"sftp","sftp":{"host":"h"}}"#, "").unwrap();
        assert_eq!(incomplete.skipped.len(), 1);
    }

    #[test]
    fn piclist_data_json() {
        let json = r#"
        {
          "picBed": {"uploader": "aws-s3-plist", "current": "aws-s3-plist"},
          "uploader": {
            "aws-s3-plist": {"configList": [{"_configName": "R2", "accessKeyID": "k", "secretAccessKey": "s", "bucketName": "img", "uploadPath": "pics/", "region": "auto", "endpoint": "https://abc.r2.cloudflarestorage.com", "urlPrefix": "https://img.example.com/", "pathStyleAccess": true, "disableBucketPrefixToURL": true}]},
            "advancedplist": {"configList": [{"_configName": "Lsky", "endpoint": "https://lsky.example.com/api/v1/upload", "method": "POST", "formDataKey": "file", "headers": "{\"Authorization\": \"Bearer t0k\"}", "body": "{}", "resDataPath": "data.links.url", "customPrefix": ""}]},
            "smms": {"configList": [{"_configName": "Default", "token": "x"}]},
            "webdavplist": {"configList": [{"_configName": "Nas", "host": "dav.example.com", "username": "me", "password": "pw", "path": "/up", "customUrl": "https://files.example.com"}]},
            "sftpplist": {"configList": [{"_configName": "Box", "host": "sftp.example.com", "port": "2222", "username": "me", "privateKey": "/home/me/.ssh/id_ed25519", "passphrase": "pp", "uploadPath": "/srv/files"}]}
          },
          "buildIn": {"rename": {"enable": true, "format": "{y}/{m}/{uuid}"}}
        }
        "#;
        let parsed = parse_json(json, "data.json").unwrap();
        assert_eq!(parsed.destinations.len(), 3);
        let r2 = parsed.destinations.iter().find(|candidate| candidate.kind == UploaderKind::AmazonS3).unwrap();
        assert_eq!(r2.config.preset, ProviderPreset::CloudflareR2);
        assert_eq!(r2.config.public_base_url, "https://img.example.com");
        assert_eq!(r2.config.object_path_template, "pics/{year}/{month}/{uuid}.{ext}");
        assert_eq!(r2.config.region, "auto");
        assert_eq!(r2.config.account_id.as_deref(), Some("abc"));
        let dav = parsed.destinations.iter().find(|candidate| candidate.kind == UploaderKind::Webdav).unwrap();
        assert_eq!(dav.config.endpoint, "https://dav.example.com/up");
        assert_eq!(dav.config.object_path_template, "{year}/{month}/{uuid}.{ext}");
        let sftp = parsed.destinations.iter().find(|candidate| candidate.kind == UploaderKind::Sftp).unwrap();
        assert_eq!(sftp.config.endpoint, "sftp.example.com:2222");
        assert_eq!(sftp.config.bucket, "/srv/files");
        assert_eq!(sftp.key_path.as_deref(), Some("/home/me/.ssh/id_ed25519"));
        assert_eq!(sftp.key_passphrase.as_deref(), Some("pp"));
        assert_eq!(sftp.secret, Secret::Missing);
        let lsky = &parsed.uploaders[0];
        assert_eq!(lsky.token, "t0k");
        assert_eq!(lsky.uploader.url, "{json:data.links.url}");
        assert_eq!(lsky.uploader.source, Some(Source::Picgo));
        assert_eq!(parsed.skipped.iter().map(|skipped| skipped.name.as_str()).collect::<Vec<_>>(), ["smms: Default"]);
        // Review IDs are unique.
        let mut ids: Vec<&str> = parsed.destinations.iter().map(|candidate| candidate.review_id.as_str()).collect();
        ids.dedup();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn picgo_github_imgur_and_piclist_local() {
        let json = r#"
        {
          "uploader": {
            "github": {"configList": [
              {"_configName": "Docs", "repo": "me/images", "branch": "gh-pages", "token": "ghp_x", "path": "img/", "customUrl": "https://me.github.io/images/"},
              {"_configName": "CDN", "repo": "me/cdn", "branch": "", "token": "", "path": ""},
              {"_configName": "Broken", "repo": "me", "token": "t"}
            ]},
            "imgur": {"configList": [{"_configName": "Default", "clientId": "abc123", "proxy": "http://127.0.0.1:7890"}]},
            "local": {"configList": [{"_configName": "Site", "path": "/var/www/img", "customUrl": "img.example.com/"}, {"_configName": "Empty", "path": ""}]}
          }
        }
        "#;
        let parsed = parse_json(json, "data.json").unwrap();
        let names: Vec<&str> = parsed.skipped.iter().map(|skipped| skipped.name.as_str()).collect();
        assert_eq!(names, ["github: Broken", "local: Empty"]);
        let docs = parsed.destinations.iter().find(|candidate| candidate.config.name == "PicList: Docs").unwrap();
        assert_eq!((docs.kind, docs.config.preset), (UploaderKind::Github, ProviderPreset::Github));
        assert_eq!((docs.config.endpoint.as_str(), docs.config.bucket.as_str()), ("https://api.github.com", "me/images"));
        assert_eq!(docs.config.github_branch.as_deref(), Some("gh-pages"));
        assert_eq!(docs.config.object_path_template, "img/{filename}.{ext}");
        assert_eq!(docs.config.public_base_url, "https://me.github.io/images");
        assert_eq!(docs.secret, Secret::Known("ghp_x".into()));
        assert_eq!(docs.access_key_id, "");
        // jsDelivr without a custom URL, the token asked for in the review.
        let cdn = parsed.destinations.iter().find(|candidate| candidate.config.name == "PicList: CDN").unwrap();
        assert_eq!(cdn.config.public_base_url, "https://cdn.jsdelivr.net/gh/me/cdn@main");
        assert!(cdn.needs_secret());
        let imgur = parsed.destinations.iter().find(|candidate| candidate.kind == UploaderKind::Imgur).unwrap();
        assert_eq!(imgur.config.upload_provider.as_deref(), Some("imgur"));
        assert_eq!(imgur.secret, Secret::Known("abc123".into()));
        assert_eq!(imgur.notes, ["Not imported: proxy."]);
        let local = parsed.destinations.iter().find(|candidate| candidate.kind == UploaderKind::LocalFolder).unwrap();
        assert_eq!((local.config.endpoint.as_str(), local.config.public_base_url.as_str()), ("/var/www/img", "https://img.example.com"));
        assert!(!local.needs_secret());
        // PicGo's old single config.
        let old = parse_json(r#"{"picBed":{"current":"github","github":{"repo":"a/b","branch":"main","token":"t","path":"x"}}}"#, "config.json").unwrap();
        assert_eq!(old.destinations[0].config.object_path_template, "x/{filename}.{ext}");
    }

    /// A uPic export: an array of host strings, each with `data` as a
    /// JSON string (the Mac's CustomUploaderImportTests and MoreImportsTests).
    fn upic_file(hosts: &[(&str, serde_json::Value, serde_json::Value)]) -> String {
        let strings: Vec<String> = hosts
            .iter()
            .map(|(name, kind, data)| serde_json::json!({"id": name, "name": name, "type": kind, "data": data.to_string()}).to_string())
            .collect();
        serde_json::to_string(&strings).unwrap()
    }

    #[test]
    fn upic_hosts() {
        let custom = serde_json::json!({
            "url": "https://u.example.com/upload", "method": "POST", "field": "file",
            "headers": r#"[{"key":"Content-Type","value":"multipart/form-data"},{"key":"token","value":"abc"}]"#,
            "bodys": r#"[{"key":"name","value":"{filename}{.suffix}"}]"#,
            "resultPath": "['data','url']", "domain": "", "suffix": "",
        });
        let s3 = serde_json::json!({"bucket": "b", "accessKey": "k", "secretKey": "s", "region": "eu-west-1", "domain": "https://cdn.example.com", "saveKeyPath": "{year}/{filename}{.suffix}"});
        let base64 = serde_json::json!({"url": "https://b.example.com/upload", "method": "POST", "field": "file", "headers": "[]"});
        let file = upic_file(&[
            ("Mine", "custom".into(), custom),
            ("S3", "s3".into(), s3),
            ("Base64", "custom".into(), base64),
            ("Weibo", "weibo".into(), serde_json::json!({})),
            ("Old", 9.into(), serde_json::json!({"bucket": "o", "accessKey": "k2", "customize": true, "endpoint": "s3.example.com", "saveKeyPath": "{since_second}{.suffix}"})),
        ]);
        let parsed = parse_json(&file, "uPic_hosts.json").unwrap();
        let uploader = &parsed.uploaders[0];
        assert_eq!((uploader.name.as_str(), uploader.review_id.as_str()), ("uPic: Mine", "uploader-0"));
        assert_eq!(uploader.token, "abc");
        assert_eq!(uploader.uploader.headers.iter().map(|field| field.name.as_str()).collect::<Vec<_>>(), ["token"]);
        assert_eq!(uploader.uploader.form_fields[0].value, "{filename}.{ext}");
        assert_eq!(uploader.uploader.url, "{json:data.url}");
        assert_eq!(uploader.uploader.source, Some(Source::Upic));
        let s3 = &parsed.destinations[0];
        assert_eq!(s3.config.object_path_template, "{year}/{filename}.{ext}");
        assert_eq!(s3.config.public_base_url, "https://cdn.example.com");
        assert_eq!((s3.config.endpoint.as_str(), s3.config.region.as_str()), ("https://s3.eu-west-1.amazonaws.com", "eu-west-1"));
        assert_eq!((s3.access_key_id.as_str(), &s3.secret), ("k", &Secret::Known("s".into())));
        // A numeric type (9: s3) from an old export; customize links
        // through the endpoint, an unknown token keeps the default path.
        let old = &parsed.destinations[1];
        assert_eq!(old.config.public_base_url, "https://s3.example.com/o");
        assert!(old.config.force_path_style);
        assert_eq!(old.config.object_path_template, DEFAULT_OBJECT_PATH_TEMPLATE);
        assert!(old.notes.iter().any(|note| note.contains("{since_second}")));
        assert_eq!(parsed.skipped.iter().map(|skipped| skipped.name.as_str()).collect::<Vec<_>>(), ["Base64", "Weibo"]);
        assert!(parsed.skipped[0].reason.contains("base64"));
        assert!(parsed.skipped[1].reason.contains("weibo"));
    }

    #[test]
    fn upic_github_and_imgur() {
        let file = upic_file(&[
            ("CDN", "github".into(), serde_json::json!({"owner": "octo", "repo": "pics", "branch": "main", "token": "t1", "domainType": "cdn", "saveKeyPath": "{year}/{month}/{filename}{.suffix}"})),
            ("Raw", "github".into(), serde_json::json!({"owner": "octo", "repo": "pics", "branch": "dev", "token": "t2", "domainType": "raw"})),
            ("Mine", "github".into(), serde_json::json!({"owner": "octo", "repo": "pics", "branch": "main", "token": "t3", "domainType": "custom", "domain": "pics.example.com"})),
            ("Imgur", "imgur".into(), serde_json::json!({"clientId": "cid"})),
        ]);
        let parsed = parse_json(&file, "uPic_hosts.json").unwrap();
        assert!(parsed.skipped.is_empty());
        let github: Vec<&Candidate> = parsed.destinations.iter().filter(|candidate| candidate.kind == UploaderKind::Github).collect();
        assert_eq!(
            github.iter().map(|candidate| candidate.config.public_base_url.as_str()).collect::<Vec<_>>(),
            ["https://cdn.jsdelivr.net/gh/octo/pics@main", "https://raw.githubusercontent.com/octo/pics/dev", "https://pics.example.com"]
        );
        assert_eq!(github[0].config.object_path_template, "{year}/{month}/{filename}.{ext}");
        assert_eq!((github[1].config.bucket.as_str(), github[1].config.github_branch.as_deref()), ("octo/pics", Some("dev")));
        assert_eq!(github.iter().map(|candidate| candidate.secret.clone()).collect::<Vec<_>>(), [Secret::Known("t1".into()), Secret::Known("t2".into()), Secret::Known("t3".into())]);
        let imgur = parsed.destinations.iter().find(|candidate| candidate.kind == UploaderKind::Imgur).unwrap();
        assert_eq!((imgur.config.upload_provider.as_deref(), &imgur.secret), (Some("imgur"), &Secret::Known("cid".into())));
        // Not a uPic export.
        assert!(parse_json("[1, 2]", "x.json").is_err());
    }

    #[test]
    fn picgo_old_pic_bed_and_redirect() {
        let parsed = parse_json(r#"{"picBed":{"current":"aws-s3","aws-s3":{"accessKeyID":"k","secretAccessKey":"s","bucketName":"b","region":"eu-west-1","urlPrefix":"https://cdn.example.com"}}}"#, "config.json").unwrap();
        let candidate = &parsed.destinations[0];
        assert_eq!(candidate.config.endpoint, "https://s3.eu-west-1.amazonaws.com");
        assert_eq!(candidate.config.region, "eu-west-1");
        assert_eq!(candidate.config.object_path_template, "{filename}.{ext}");
        assert!(redirected(br#"{"configPath":"relative/data.json"}"#).is_none());
        let folder = std::env::temp_dir().join(format!("aktar-picgo-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let real = folder.join("real.json");
        std::fs::write(&real, "{}").unwrap();
        let pointer = serde_json::json!({ "configPath": real.to_string_lossy() }).to_string();
        assert_eq!(redirected(pointer.as_bytes()), Some(real.clone()));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn sharex_config_list_imports_file_uploaders() {
        let json = r#"{"CustomUploadersList":[{"Version":"15.0.0","Name":"Mine","DestinationType":"ImageUploader","RequestURL":"https://m.example.com/up","FileFormName":"f","URL":"{json:url}"},{"Version":"15.0.0","Name":"Old","DestinationType":4,"RequestURL":"https://o.example.com/up","FileFormName":"f","RegexList":["x"]}]}"#;
        let parsed = parse_json(json, "UploadersConfig.json").unwrap();
        assert_eq!(parsed.uploaders.len(), 1);
        assert_eq!(parsed.uploaders[0].name, "ShareX: Mine");
        assert_eq!(parsed.skipped.iter().map(|skipped| skipped.name.as_str()).collect::<Vec<_>>(), ["Old"]);
        // And through the ShareX import's own reader.
        let direct = crate::sharex::parse_uploaders_config(json, &|_| None).unwrap();
        assert_eq!(direct.uploaders.len(), 1);
    }

    #[test]
    fn uploader_config() {
        let parsed = parse_json(r#"{"Version":"15.0.0","Name":"X","DestinationType":"FileUploader","RequestURL":"https://x.example.com/u","FileFormName":"f"}"#, "").unwrap();
        let config = parsed.uploaders[0].config();
        assert_eq!(config.kind(), crate::destinations::StorageKind::Http);
        assert_eq!(config.preset, ProviderPreset::CustomHttp);
        assert_eq!(parsed.uploaders[0].host(), "x.example.com");
        assert!(config.http_uploader.is_some());
    }

    #[test]
    fn unknown_file() {
        assert!(parse_json(r#"{"hello":"world"}"#, "").is_err());
        assert!(parse_json("not json", "").is_err());
        assert!(parse_json(r#"["a"]"#, "").is_err());
    }

    #[test]
    fn json5() {
        assert_eq!(json5_to_json(r#"{"a": "x // y, }", // c
        "b": [1, 2,], /* z */ }"#).replace(char::is_whitespace, ""), r#"{"a":"x//y,}","b":[1,2]}"#);
    }
}
