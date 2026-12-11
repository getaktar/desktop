//! Check Bucket (the Mac repo's docs/checks-and-extras.md, part 3): read
//! only requests with the destination's own keys plus one anonymous
//! listing, turned into a list of OK / note / warning / problem / couldn't
//! check, each with a one-line fix. The rules are pure functions of what
//! the bucket answered, tested against docs/bucket-check-vectors.json (a
//! copy of the Mac repo's); `run` makes the requests. The same list is the
//! local API's `GET /v1/destinations/{id}/check`.

use serde::Serialize;

use crate::core::SharedCore;
use crate::destinations::{DestinationConfig, ProviderPreset};
use crate::expiry::{blocks, unescape, value, XmlRule};
use crate::storage::S3Provider;
use crate::t;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Info,
    Warning,
    Problem,
    Unknown,
}

/// Why a check couldn't be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Forbidden,
    Unsupported,
    Failed,
}

/// A keyed GET's reply, before the check's own rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Read(String),
    None,
    Unknown(Reason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    /// Add Rule: Aktar's abort rule for unfinished multipart uploads.
    AddAbortRule,
    /// Set Up Rules: the Delete after rules (the existing flow).
    SetUpExpiryRules,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub id: &'static str,
    pub level: Level,
    pub title: String,
    pub detail: Option<String>,
    pub fix: Option<String>,
    pub action: Option<Action>,
}

/// The local API's answer (the vectors' `apiShape`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub destination_id: String,
    pub destination_name: String,
    pub checked_at: String,
    pub results: Vec<CheckResult>,
}

pub const ABORT_RULE_ID: &str = "aktar-abort-multipart";
pub const ABORT_RULE_DAYS: u32 = 7;

const NONE_CODES: [&str; 5] = [
    "NoSuchBucketPolicy",
    "NoSuchCORSConfiguration",
    "NoSuchLifecycleConfiguration",
    "ServerSideEncryptionConfigurationNotFoundError",
    "ObjectLockConfigurationNotFoundError",
];
const UNSUPPORTED_CODES: [&str; 3] = ["NotImplemented", "MethodNotAllowed", "InvalidRequest"];

// MARK: - Rules

/// None status: the request got no answer.
pub fn reply(status: Option<u16>, body: &str) -> Reply {
    let Some(status) = status else { return Reply::Unknown(Reason::Failed) };
    if (200..300).contains(&status) {
        return Reply::Read(body.to_string());
    }
    let code = value("Code", body);
    let code = code.as_deref();
    if status == 404 && code.is_some_and(|code| NONE_CODES.contains(&code)) {
        return Reply::None;
    }
    if status == 403 {
        return Reply::Unknown(Reason::Forbidden);
    }
    if status == 501 || ((status == 400 || status == 405) && code.is_some_and(|code| UNSUPPORTED_CODES.contains(&code))) {
        return Reply::Unknown(Reason::Unsupported);
    }
    Reply::Unknown(Reason::Failed)
}

/// An anonymous listing's answer; None status is a network error.
pub fn public_listing(status: Option<u16>, body: &str) -> Level {
    match status {
        None => Level::Unknown,
        Some(200) if body.contains("<ListBucketResult") => Level::Problem,
        Some(_) => Level::Ok,
    }
}

/// `*` any run, `?` one character, case-insensitive.
fn glob(pattern: &str, text: &str) -> bool {
    let (pattern, text): (Vec<char>, Vec<char>) = (pattern.to_lowercase().chars().collect(), text.to_lowercase().chars().collect());
    let (mut p, mut t, mut star, mut mark) = (0, 0, None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(at) = star {
            p = at + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

fn is_everyone(principal: Option<&serde_json::Value>) -> bool {
    use serde_json::Value;
    match principal {
        Some(Value::String(text)) => text == "*",
        Some(Value::Object(map)) => match map.get("AWS") {
            Some(Value::String(aws)) => aws == "*",
            Some(Value::Array(list)) => list.iter().any(|item| item.as_str() == Some("*")),
            _ => false,
        },
        _ => false,
    }
}

fn allows_put(action: Option<&serde_json::Value>) -> bool {
    let actions: Vec<&str> = match action {
        Some(serde_json::Value::String(one)) => vec![one.as_str()],
        Some(serde_json::Value::Array(list)) => list.iter().filter_map(serde_json::Value::as_str).collect(),
        _ => Vec::new(),
    };
    actions.iter().any(|action| glob(action, "s3:PutObject"))
}

/// Whether a bucket policy lets anyone write: problem without a Condition,
/// warning with one, unknown when it isn't JSON.
pub fn public_write(policy: Option<&str>) -> Level {
    let Some(policy) = policy else { return Level::Ok };
    let Ok(serde_json::Value::Object(object)) = serde_json::from_str::<serde_json::Value>(policy) else { return Level::Unknown };
    let statements: Vec<&serde_json::Value> = match object.get("Statement") {
        Some(serde_json::Value::Array(list)) => list.iter().collect(),
        Some(one @ serde_json::Value::Object(_)) => vec![one],
        _ => Vec::new(),
    };
    let mut level = Level::Ok;
    for statement in statements {
        let allowed = statement.get("Effect").and_then(serde_json::Value::as_str) == Some("Allow")
            && statement.get("NotPrincipal").is_none()
            && is_everyone(statement.get("Principal"))
            && allows_put(statement.get("Action"));
        if !allowed {
            continue;
        }
        if statement.get("Condition").is_none() {
            return Level::Problem;
        }
        level = Level::Warning;
    }
    level
}

/// Any website may PUT or DELETE.
pub fn cors(xml: &str) -> Level {
    for rule in blocks("CORSRule", xml) {
        let origins: Vec<String> = blocks("AllowedOrigin", rule).into_iter().map(|origin| unescape(origin).trim().to_string()).collect();
        let methods: Vec<String> = blocks("AllowedMethod", rule).into_iter().map(|method| method.trim().to_ascii_uppercase()).collect();
        if origins.iter().any(|origin| origin == "*") && methods.iter().any(|method| method == "PUT" || method == "DELETE") {
            return Level::Warning;
        }
    }
    Level::Ok
}

fn is_enabled(rule: &XmlRule) -> bool {
    rule.status.as_deref().map(str::trim) == Some("Enabled")
}

/// Whether an enabled rule aborts unfinished multipart uploads under the
/// destination's folder.
pub fn aborts_multipart(rules: &[XmlRule], destination_prefix: &str) -> bool {
    rules.iter().any(|rule| {
        if !is_enabled(rule) || blocks("AbortIncompleteMultipartUpload", &rule.raw).is_empty() || value("DaysAfterInitiation", &rule.raw).is_none() {
            return false;
        }
        let prefix = rule.prefix.as_deref().unwrap_or("").trim();
        prefix.is_empty() || (!destination_prefix.is_empty() && destination_prefix.starts_with(prefix))
    })
}

/// The configuration Add Rule writes: every other rule as it came, then
/// Aktar's abort rule.
pub fn merged_with_abort_rule(rules: &[XmlRule]) -> String {
    let kept = rules.iter().filter(|rule| rule.id.as_deref() != Some(ABORT_RULE_ID)).map(|rule| rule.raw.clone());
    let ours = format!(
        "<ID>{ABORT_RULE_ID}</ID><Filter><Prefix></Prefix></Filter><Status>Enabled</Status><AbortIncompleteMultipartUpload><DaysAfterInitiation>{ABORT_RULE_DAYS}</DaysAfterInitiation></AbortIncompleteMultipartUpload>"
    );
    crate::expiry::document(kept.chain(std::iter::once(ours)))
}

/// Delete after in use without all of Aktar's rules: problem. None when
/// Delete after isn't used (the check isn't listed).
pub fn expiry(uses_delete_after: bool, rules: &[XmlRule]) -> Option<Level> {
    uses_delete_after.then(|| if crate::expiry::rules_in_place(rules) { Level::Ok } else { Level::Problem })
}

fn versioning_on(xml: &str) -> bool {
    value("Status", xml).as_deref() == Some("Enabled")
}

/// Versioning on without a rule that expires old versions. `lifecycle`
/// None when it couldn't be read.
pub fn versioning(xml: Option<&str>, lifecycle: Option<&[XmlRule]>) -> Level {
    if !xml.is_some_and(versioning_on) {
        return Level::Ok;
    }
    let Some(lifecycle) = lifecycle else { return Level::Warning };
    if lifecycle.iter().any(|rule| is_enabled(rule) && !blocks("NoncurrentVersionExpiration", &rule.raw).is_empty()) {
        Level::Ok
    } else {
        Level::Warning
    }
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url.trim()).ok()?.host_str().map(str::to_ascii_lowercase)
}

pub fn is_r2_dev(public_url: Option<&str>) -> bool {
    public_url.and_then(host_of).is_some_and(|host| host == "r2.dev" || host.ends_with(".r2.dev"))
}

/// Amazon S3 without a CDN in front.
pub fn shows_egress(preset: &str, endpoint_host: Option<&str>, public_url: Option<&str>) -> bool {
    let endpoint = endpoint_host.unwrap_or("").to_ascii_lowercase();
    let amazon = preset == "amazonS3" || endpoint.ends_with(".amazonaws.com") || endpoint == "amazonaws.com";
    if !amazon {
        return false;
    }
    match public_url.filter(|url| !url.trim().is_empty()) {
        None => true,
        Some(url) => host_of(url).is_some_and(|host| host.ends_with(".amazonaws.com")),
    }
}

/// "AES256", "aws:kms", or "none".
pub fn encryption(xml: Option<&str>) -> String {
    xml.and_then(|xml| value("SSEAlgorithm", xml)).filter(|algorithm| !algorithm.is_empty()).unwrap_or_else(|| "none".into())
}

/// "Enabled GOVERNANCE 30 days", "Enabled", or "off".
pub fn object_lock(xml: Option<&str>) -> String {
    let Some(xml) = xml.filter(|xml| value("ObjectLockEnabled", xml).as_deref() == Some("Enabled")) else { return "off".into() };
    let mut parts = vec!["Enabled".to_string()];
    if let Some(mode) = value("Mode", xml) {
        parts.push(mode);
    }
    if let Some(days) = value("Days", xml) {
        parts.push(format!("{days} days"));
    }
    if let Some(years) = value("Years", xml) {
        parts.push(format!("{years} years"));
    }
    parts.join(" ")
}

/// The static part of a path template, as a folder: "shots/{year}/x" gives
/// "shots/".
pub fn destination_prefix(template: &str) -> String {
    let fixed = template.split('{').next().unwrap_or("");
    match fixed.rfind('/') {
        Some(slash) => fixed[..=slash].trim_start_matches('/').to_string(),
        None => String::new(),
    }
}

// MARK: - The list

/// What the requests brought back, for `results`.
pub struct Inputs {
    pub preset: ProviderPreset,
    pub endpoint_host: Option<String>,
    pub public_url: Option<String>,
    pub destination_prefix: String,
    pub uses_delete_after: bool,
    pub listing: (Option<u16>, String),
    pub policy: Reply,
    pub cors: Reply,
    pub lifecycle: Reply,
    pub versioning: Reply,
    pub encryption: Reply,
    pub object_lock: Reply,
    /// presetPrices.amazonS3.egress of s3-providers.json.
    pub egress_note: Option<String>,
}

/// "Couldn't check: the key can't read <thing>."
fn unknown_detail(reason: Reason, thing: &str) -> String {
    match reason {
        Reason::Forbidden => t!("Couldn’t check: the key can’t read {0}.", thing),
        Reason::Unsupported => t!("Couldn’t check: this service doesn’t offer {0}.", thing),
        Reason::Failed => t!("Couldn’t check {0} right now.", thing),
    }
}

/// Where a provider's public access setting is.
fn public_access_fix(preset: ProviderPreset) -> String {
    match preset {
        ProviderPreset::CloudflareR2 => t!("In Cloudflare, open R2, the bucket, Settings, and turn off public access for the S3 API; keep only r2.dev or a custom domain public."),
        ProviderPreset::BackblazeB2 => t!("In Backblaze, open Buckets, Bucket Settings, and set Files in Bucket to Private (links can still be public through a custom domain or Cloudflare)."),
        ProviderPreset::AmazonS3 => t!("In AWS, open S3, the bucket, Permissions: remove s3:ListBucket for everyone from the bucket policy and turn on Block public access for ACLs."),
        _ => t!("Remove the bucket policy or ACL that lets everyone list the bucket; reading single files can stay public."),
    }
}

fn result(id: &'static str, level: Level, title: String, detail: impl Into<Option<String>>, fix: Option<String>, action: Option<Action>) -> CheckResult {
    CheckResult { id, level, title, detail: detail.into(), fix, action }
}

pub fn results(inputs: &Inputs) -> Vec<CheckResult> {
    let mut results = Vec::new();

    // Public listing.
    let listing = public_listing(inputs.listing.0, &inputs.listing.1);
    let listing_detail = match listing {
        Level::Problem => t!("Anyone can list every file in this bucket."),
        Level::Unknown => unknown_detail(Reason::Failed, &t!("anonymous listing")),
        _ => t!("Anonymous listing is refused."),
    };
    results.push(result("public-listing", listing, t!("Public listing"), listing_detail, (listing == Level::Problem).then(|| public_access_fix(inputs.preset)), None));

    // Public write.
    let (write, write_detail) = match &inputs.policy {
        Reply::Read(json) => {
            let level = public_write(Some(json));
            let detail = match level {
                Level::Problem => t!("The bucket policy lets anyone upload or overwrite files."),
                Level::Warning => t!("The bucket policy lets anyone upload under some conditions."),
                Level::Unknown => t!("The bucket policy couldn’t be read."),
                _ => t!("The bucket policy doesn’t let anyone else upload."),
            };
            (level, detail)
        }
        Reply::None => (Level::Ok, t!("No bucket policy, so nobody else can upload.")),
        Reply::Unknown(reason) => (Level::Unknown, unknown_detail(*reason, &t!("the bucket policy"))),
    };
    let write_fix = matches!(write, Level::Problem | Level::Warning).then(|| t!("Remove s3:PutObject for everyone (Principal *) from the bucket policy."));
    results.push(result("public-write", write, t!("Public write"), write_detail, write_fix, None));

    // CORS.
    results.push(match &inputs.cors {
        Reply::Read(xml) => {
            let level = cors(xml);
            let warning = level == Level::Warning;
            result(
                "cors",
                level,
                t!("CORS"),
                if warning { t!("A CORS rule lets any website send PUT or DELETE requests to the bucket.") } else { t!("No CORS rule lets any website write.") },
                warning.then(|| t!("Limit that rule to your own sites, or to GET and HEAD. File requests only need Aktar’s own rule.")),
                None,
            )
        }
        Reply::None => result("cors", Level::Ok, t!("CORS"), t!("No CORS rules."), None, None),
        Reply::Unknown(reason) => result("cors", Level::Unknown, t!("CORS"), unknown_detail(*reason, &t!("the CORS rules")), None, None),
    });

    // Lifecycle.
    let rules: Option<Vec<XmlRule>> = match &inputs.lifecycle {
        Reply::Read(xml) => crate::expiry::parse_configuration(xml),
        Reply::None => Some(Vec::new()),
        Reply::Unknown(_) => None,
    };
    match (&rules, &inputs.lifecycle) {
        (Some(rules), _) => {
            let covered = aborts_multipart(rules, &inputs.destination_prefix);
            results.push(result(
                "lifecycle-multipart",
                if covered { Level::Ok } else { Level::Warning },
                t!("Unfinished uploads"),
                if covered { t!("A rule removes unfinished multipart uploads.") } else { t!("No rule removes unfinished multipart uploads, so their parts are kept and billed.") },
                (!covered).then(|| t!("Add a rule that removes them after 7 days. Other rules stay as they are.")),
                (!covered).then_some(Action::AddAbortRule),
            ));
            if let Some(level) = expiry(inputs.uses_delete_after, rules) {
                let ok = level == Level::Ok;
                results.push(result(
                    "lifecycle-expiry",
                    level,
                    t!("Delete after rules"),
                    if ok { t!("Aktar’s rules for Delete after are in place.") } else { t!("Delete after is used, but some of Aktar’s rules are missing, so those files won’t be deleted.") },
                    (!ok).then(|| t!("Set the rules up again.")),
                    (!ok).then_some(Action::SetUpExpiryRules),
                ));
            }
        }
        (None, Reply::Unknown(reason)) => results.push(result("lifecycle-multipart", Level::Unknown, t!("Unfinished uploads"), unknown_detail(*reason, &t!("the lifecycle rules")), None, None)),
        (None, _) => results.push(result("lifecycle-multipart", Level::Unknown, t!("Unfinished uploads"), t!("The lifecycle rules couldn’t be read."), None, None)),
    }

    // Versioning.
    results.push(match &inputs.versioning {
        Reply::Read(xml) => {
            let level = versioning(Some(xml), rules.as_deref());
            let detail = if !versioning_on(xml) {
                t!("Versioning is off.")
            } else if level == Level::Ok {
                t!("Versioning is on, and old versions expire.")
            } else if rules.is_none() {
                t!("Versioning is on, and the lifecycle rules couldn’t be read to see whether old versions expire.")
            } else {
                t!("Versioning is on without a rule that expires old versions, so deleted and replaced files keep costing.")
            };
            result("versioning", level, t!("Versioning"), detail, (level == Level::Warning).then(|| t!("Add a lifecycle rule that expires noncurrent versions, or turn versioning off.")), None)
        }
        Reply::None => result("versioning", Level::Ok, t!("Versioning"), t!("Versioning is off."), None, None),
        Reply::Unknown(reason) => result("versioning", Level::Unknown, t!("Versioning"), unknown_detail(*reason, &t!("the versioning setting")), None, None),
    });

    // r2.dev.
    if is_r2_dev(inputs.public_url.as_deref()) {
        results.push(result(
            "r2-dev",
            Level::Warning,
            t!("r2.dev link"),
            t!("Links use r2.dev, which is rate limited and meant for testing."),
            Some(t!("Connect a custom domain to the bucket (Set Up Cloudflare R2 can do it) and use it as the public URL.")),
            None,
        ));
    }

    // Egress.
    if shows_egress(preset_id(inputs.preset), inputs.endpoint_host.as_deref(), inputs.public_url.as_deref()) {
        let mut detail = t!("Links go straight to Amazon S3, which charges for every download.");
        if let Some(note) = &inputs.egress_note {
            detail = format!("{detail} {note}");
        }
        results.push(result("egress", Level::Info, t!("Download costs"), detail, Some(t!("A CDN such as CloudFront in front of the bucket lowers the cost.")), None));
    }

    // Encryption and object lock: notes.
    results.push(match &inputs.encryption {
        Reply::Read(xml) => {
            let value = encryption(Some(xml));
            result("encryption", Level::Info, t!("Default encryption"), if value == "none" { t!("None set.") } else { value }, None, None)
        }
        Reply::None => result("encryption", Level::Info, t!("Default encryption"), t!("None set."), None, None),
        Reply::Unknown(reason) => result("encryption", Level::Unknown, t!("Default encryption"), unknown_detail(*reason, &t!("the encryption setting")), None, None),
    });
    results.push(match &inputs.object_lock {
        Reply::Read(xml) => {
            let value = object_lock(Some(xml));
            result("object-lock", Level::Info, t!("Object lock"), if value == "off" { t!("Off.") } else { value }, None, None)
        }
        Reply::None => result("object-lock", Level::Info, t!("Object lock"), t!("Off."), None, None),
        Reply::Unknown(reason) => result("object-lock", Level::Unknown, t!("Object lock"), unknown_detail(*reason, &t!("the object lock setting")), None, None),
    });
    results
}

fn preset_id(preset: ProviderPreset) -> &'static str {
    match preset {
        ProviderPreset::AmazonS3 => "amazonS3",
        ProviderPreset::CloudflareR2 => "cloudflareR2",
        _ => "other",
    }
}

// MARK: - Running

fn egress_note() -> Option<String> {
    let providers: serde_json::Value = serde_json::from_str(crate::s3_providers::PROVIDERS_JSON).ok()?;
    providers["presetPrices"]["amazonS3"]["egress"].as_str().map(str::to_string)
}

/// Whether the destination uses Delete after: a default, or its rules
/// set up for choosing per upload.
fn uses_delete_after(core: &SharedCore, destination: &DestinationConfig) -> bool {
    destination.expiry_days.is_some_and(|days| days > 0) || crate::expiry::is_active(core, &destination.id)
}

/// Runs the checks against a destination's bucket (S3-compatible only).
pub async fn run(core: &SharedCore, destination: &DestinationConfig) -> Result<Report, String> {
    if destination.kind() != crate::destinations::StorageKind::S3 {
        return Err("not-s3".into());
    }
    let keys = crate::credentials::load(&destination.id).map_err(|error| error.to_string())?;
    run_with(core, destination, keys).await
}

/// `run` with keys given: the form's, before the destination is saved.
pub async fn run_with(core: &SharedCore, destination: &DestinationConfig, keys: crate::credentials::StorageCredentials) -> Result<Report, String> {
    if destination.kind() != crate::destinations::StorageKind::S3 {
        return Err("not-s3".into());
    }
    let provider = S3Provider::new(destination.clone(), keys);
    let answer = |result: Result<(u16, String), crate::storage::StorageError>| match result {
        Ok((status, body)) => reply(Some(status), &body),
        Err(_) => reply(None, ""),
    };
    let (listing, policy, cors, lifecycle, versioning, encryption, object_lock) = tokio::join!(
        provider.anonymous_listing(),
        provider.bucket_get("policy"),
        provider.bucket_get("cors"),
        provider.bucket_get("lifecycle"),
        provider.bucket_get("versioning"),
        provider.bucket_get("encryption"),
        provider.bucket_get("object-lock"),
    );
    let endpoint = if destination.endpoint.contains("://") { destination.endpoint.clone() } else { format!("https://{}", destination.endpoint) };
    let public_url = Some(destination.public_base_url.trim().to_string()).filter(|url| !url.is_empty());
    let inputs = Inputs {
        preset: destination.preset,
        endpoint_host: url::Url::parse(&endpoint).ok().and_then(|url| url.host_str().map(|host| match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        })),
        public_url,
        destination_prefix: destination_prefix(&destination.object_path_template),
        uses_delete_after: uses_delete_after(core, destination),
        listing: match listing {
            Ok((status, body)) => (Some(status), body),
            Err(_) => (None, String::new()),
        },
        policy: answer(policy),
        cors: answer(cors),
        lifecycle: answer(lifecycle),
        versioning: answer(versioning),
        encryption: answer(encryption),
        object_lock: answer(object_lock),
        egress_note: egress_note(),
    };
    Ok(Report {
        destination_id: destination.id.clone(),
        destination_name: destination.name.clone(),
        checked_at: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        results: results(&inputs),
    })
}

/// Check Bucket from the destination form: the config and keys being
/// entered, or the saved keys when none are.
#[tauri::command]
pub async fn check_bucket(core: tauri::State<'_, SharedCore>, config: DestinationConfig, credentials: Option<crate::credentials::StorageCredentials>) -> Result<Report, String> {
    let keys = crate::commands::credentials_for(&config, credentials)?;
    run_with(&core, &config, keys).await.map_err(|error| if error == "not-s3" { t!("Check Bucket is for S3-compatible destinations.") } else { error })
}

/// Add Rule.
#[tauri::command]
pub async fn bucket_add_abort_rule(config: DestinationConfig, credentials: Option<crate::credentials::StorageCredentials>) -> Result<(), String> {
    let keys = crate::commands::credentials_for(&config, credentials)?;
    S3Provider::new(config, keys).add_abort_rule().await.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS_JSON: &str = include_str!("../../docs/bucket-check-vectors.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS_JSON).unwrap()
    }

    fn cases(section: &str) -> Vec<Value> {
        vectors()[section]["cases"].as_array().unwrap().clone()
    }

    fn level_name(level: Level) -> &'static str {
        match level {
            Level::Ok => "ok",
            Level::Info => "info",
            Level::Warning => "warning",
            Level::Problem => "problem",
            Level::Unknown => "unknown",
        }
    }

    fn rules(xml: Option<&str>) -> Vec<XmlRule> {
        xml.map(|xml| crate::expiry::parse_configuration(xml).expect(xml)).unwrap_or_default()
    }

    #[test]
    fn the_copy_matches_the_mac_repo() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/bucket-check-vectors.json");
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, VECTORS_JSON, "copy mac/docs/bucket-check-vectors.json to docs/");
        }
    }

    #[test]
    fn replies() {
        for case in cases("responses") {
            let code = case["code"].as_str();
            let body = code.map(|code| format!("<Error><Code>{code}</Code></Error>")).unwrap_or_default();
            let got = reply(case["status"].as_u64().map(|status| status as u16), &body);
            let expected = match case["result"].as_str().unwrap() {
                "read" => Reply::Read(body.clone()),
                "none" => Reply::None,
                _ => Reply::Unknown(match case["reason"].as_str().unwrap() {
                    "forbidden" => Reason::Forbidden,
                    "unsupported" => Reason::Unsupported,
                    _ => Reason::Failed,
                }),
            };
            assert_eq!(got, expected, "{case}");
        }
    }

    #[test]
    fn public_listing_cases() {
        for case in cases("publicListing") {
            let level = public_listing(case["status"].as_u64().map(|status| status as u16), case["body"].as_str().unwrap_or(""));
            assert_eq!(level_name(level), case["level"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn public_write_cases() {
        for case in cases("publicWrite") {
            assert_eq!(level_name(public_write(case["policy"].as_str())), case["level"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn cors_cases() {
        for case in cases("cors") {
            let level = case["xml"].as_str().map_or(Level::Ok, cors);
            assert_eq!(level_name(level), case["level"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn lifecycle_multipart_cases() {
        for case in cases("lifecycleMultipart") {
            let parsed = rules(case["xml"].as_str());
            let covered = aborts_multipart(&parsed, case["destinationPrefix"].as_str().unwrap());
            assert_eq!(if covered { "ok" } else { "warning" }, case["level"].as_str().unwrap(), "{case}");
            if let Some(merged) = case.get("merged") {
                assert_eq!(case["action"], "add-abort-rule");
                let written = crate::expiry::parse_configuration(&merged_with_abort_rule(&parsed)).unwrap();
                let ids: Vec<String> = written.iter().map(|rule| rule.id.clone().unwrap_or_default()).collect();
                let expected: Vec<String> = merged.as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect();
                assert_eq!(ids, expected, "{case}");
                // And then it's covered.
                assert!(aborts_multipart(&written, case["destinationPrefix"].as_str().unwrap()));
            }
        }
    }

    #[test]
    fn lifecycle_expiry_cases() {
        let all = crate::expiry::merged_rules(&[]).unwrap();
        for case in cases("lifecycleExpiry") {
            let xml = case["xml"].as_str().map(|xml| if xml == "ALL_AKTAR_RULES" { all.clone() } else { xml.to_string() });
            let level = expiry(case["usesDeleteAfter"].as_bool().unwrap(), &rules(xml.as_deref()));
            assert_eq!(level.map_or("absent", level_name), case["level"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn versioning_cases() {
        for case in cases("versioning") {
            let parsed = rules(case["lifecycle"].as_str());
            let level = versioning(case["versioning"].as_str(), Some(&parsed));
            assert_eq!(level_name(level), case["level"].as_str().unwrap(), "{case}");
        }
        // Lifecycle unreadable while versioning is on.
        assert_eq!(versioning(Some("<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>"), None), Level::Warning);
    }

    #[test]
    fn r2dev_cases() {
        for case in cases("r2dev") {
            let shown = is_r2_dev(case["publicURL"].as_str());
            assert_eq!(if shown { "warning" } else { "absent" }, case["level"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn egress_cases() {
        for case in cases("egress") {
            let shown = shows_egress(case["preset"].as_str().unwrap(), case["endpointHost"].as_str(), case["publicURL"].as_str());
            assert_eq!(if shown { "info" } else { "absent" }, case["level"].as_str().unwrap(), "{case}");
        }
        assert!(egress_note().is_some_and(|note| note.contains("GB")));
    }

    #[test]
    fn encryption_and_object_lock_cases() {
        for case in cases("encryption") {
            assert_eq!(encryption(case["xml"].as_str()), case["value"].as_str().unwrap(), "{case}");
        }
        for case in cases("objectLock") {
            assert_eq!(object_lock(case["xml"].as_str()), case["value"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn prefixes_and_the_list() {
        assert_eq!(destination_prefix("shots/{year}/x"), "shots/");
        assert_eq!(destination_prefix("{year}/{filename}"), "");
        assert_eq!(destination_prefix("/a/b/{x}"), "a/b/");
        let inputs = Inputs {
            preset: ProviderPreset::CloudflareR2,
            endpoint_host: Some("x.r2.cloudflarestorage.com".into()),
            public_url: Some("https://pub-1.r2.dev".into()),
            destination_prefix: String::new(),
            uses_delete_after: false,
            listing: (Some(403), String::new()),
            policy: Reply::None,
            cors: Reply::Unknown(Reason::Unsupported),
            lifecycle: Reply::None,
            versioning: Reply::Unknown(Reason::Forbidden),
            encryption: Reply::None,
            object_lock: Reply::None,
            egress_note: None,
        };
        let list = results(&inputs);
        let ids: Vec<&str> = list.iter().map(|result| result.id).collect();
        assert_eq!(ids, vec!["public-listing", "public-write", "cors", "lifecycle-multipart", "versioning", "r2-dev", "encryption", "object-lock"]);
        assert_eq!(list[3].action, Some(Action::AddAbortRule));
        assert_eq!(list[4].detail.as_deref(), Some("Couldn’t check: the key can’t read the versioning setting."));
        // The local API's shape.
        let report = Report { destination_id: "D".into(), destination_name: "N".into(), checked_at: "2026-12-10T12:00:00Z".into(), results: list };
        let json = serde_json::to_value(&report).unwrap();
        let example = &vectors()["apiShape"]["example"];
        let keys = |value: &Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&json), keys(example));
        assert_eq!(keys(&json["results"][0]), keys(&example["results"][0]));
        assert_eq!(json["results"][3]["action"], "add-abort-rule");
    }
}
