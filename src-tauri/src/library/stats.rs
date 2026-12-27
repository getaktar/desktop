//! Library > Statistics (the Mac repo's docs/library.md, part 4): numbers
//! computed on demand from the history on this device, and an estimate of
//! what each destination's storage costs a month from the price data in
//! docs/s3-providers.json (`pricesAsOf`, each service's `price`,
//! `presetPrices`).

use std::collections::{BTreeMap, HashMap};

use chrono::Datelike;
use serde::{Deserialize, Serialize};

use crate::destinations::{DestinationConfig, ProviderPreset};
use crate::history::UploadRecord;

/// A kind of file, from its `mimeType`, as Statistics and `type:` see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Image,
    Video,
    Audio,
    Pdf,
    Text,
    Archive,
    Other,
}

impl FileKind {
    pub const ALL: [FileKind; 7] = [FileKind::Image, FileKind::Video, FileKind::Audio, FileKind::Pdf, FileKind::Text, FileKind::Archive, FileKind::Other];

    pub fn of(mime_type: &str, _filename: &str) -> FileKind {
        let mime = mime_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        if mime.starts_with("image/") {
            FileKind::Image
        } else if mime.starts_with("video/") {
            FileKind::Video
        } else if mime.starts_with("audio/") {
            FileKind::Audio
        } else if mime == "application/pdf" {
            FileKind::Pdf
        } else if crate::share_page::is_text_type(&mime) {
            FileKind::Text
        } else if ["application/zip", "application/x-7z-compressed", "application/x-tar", "application/gzip", "application/x-rar-compressed"].contains(&mime.as_str()) {
            FileKind::Archive
        } else {
            FileKind::Other
        }
    }

    /// The kind `type:` names (folded).
    pub fn named(name: &str) -> Option<FileKind> {
        Some(match name {
            "image" => FileKind::Image,
            "video" => FileKind::Video,
            "audio" => FileKind::Audio,
            "pdf" => FileKind::Pdf,
            "text" => FileKind::Text,
            "archive" => FileKind::Archive,
            "other" => FileKind::Other,
            _ => return None,
        })
    }
}

// MARK: - Prices

/// A provider's list price (docs/s3-providers.json, `price`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Price {
    /// "USD" or "EUR".
    pub currency: String,
    /// "GB" (10^9 bytes, the default) or "GiB" (2^30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(rename = "perGBMonth")]
    pub per_gb_month: f64,
    #[serde(default, rename = "freeGB", skip_serializing_if = "Option::is_none")]
    pub free_gb: Option<f64>,
    #[serde(default, rename = "freePlanGB", skip_serializing_if = "Option::is_none")]
    pub free_plan_gb: Option<f64>,
    #[serde(default, rename = "includedGB", skip_serializing_if = "Option::is_none")]
    pub included_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_monthly: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_monthly: Option<f64>,
    #[serde(default, rename = "minimumBilledGB", skip_serializing_if = "Option::is_none")]
    pub minimum_billed_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Price {
    fn gigabytes(&self, bytes: u64) -> f64 {
        let unit = if self.unit.as_deref() == Some("GiB") { 1_073_741_824.0 } else { 1_000_000_000.0 };
        bytes as f64 / unit
    }

    /// The monthly cost of `bytes` stored (docs/library.md, "Estimated
    /// monthly cost"):
    ///
    /// ```text
    /// billableGB = max(storedGB, minimumBilledGB ?? 0)
    /// cost = (baseMonthly ?? 0) + max(0, billableGB - (includedGB ?? 0) - (freeGB ?? 0)) * perGBMonth
    /// cost = max(cost, minimumMonthly ?? 0)
    /// cost = 0 when freePlanGB is set and storedGB <= freePlanGB
    /// ```
    pub fn monthly_cost(&self, bytes: u64) -> f64 {
        let stored = self.gigabytes(bytes);
        if self.free_plan_gb.is_some_and(|free_plan| stored <= free_plan) {
            return 0.0;
        }
        let billable = stored.max(self.minimum_billed_gb.unwrap_or(0.0));
        let paid = (billable - self.included_gb.unwrap_or(0.0) - self.free_gb.unwrap_or(0.0)).max(0.0);
        let cost = self.base_monthly.unwrap_or(0.0) + paid * self.per_gb_month;
        cost.max(self.minimum_monthly.unwrap_or(0.0))
    }
}

/// Set Price...: the user's own price for a destination, on this device
/// only (`statsPriceOverrides`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceOverride {
    #[serde(rename = "perGBMonth")]
    pub per_gb_month: f64,
    pub currency: String,
    #[serde(default)]
    pub base_monthly: Option<f64>,
}

impl PriceOverride {
    fn price(&self) -> Price {
        Price {
            currency: self.currency.clone(),
            unit: None,
            per_gb_month: self.per_gb_month,
            free_gb: None,
            free_plan_gb: None,
            included_gb: None,
            base_monthly: self.base_monthly,
            minimum_monthly: None,
            minimum_billed_gb: None,
            minimum_days: None,
            egress: None,
            note: None,
            source: None,
        }
    }
}

/// The price data of docs/s3-providers.json.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceData {
    #[serde(default)]
    pub prices_as_of: Option<String>,
    #[serde(default)]
    providers: Vec<ProviderPrice>,
    #[serde(default)]
    preset_prices: HashMap<String, Option<Price>>,
}

#[derive(Debug, Clone, Deserialize)]
struct ProviderPrice {
    id: String,
    #[serde(default)]
    price: Option<Price>,
}

impl PriceData {
    pub fn load() -> PriceData {
        serde_json::from_str(crate::s3_providers::PROVIDERS_JSON).unwrap_or_default()
    }

    /// The list price for a destination: its S3 service's, or its preset's.
    /// None for WebDAV, SFTP, custom uploaders and a plain custom S3.
    pub fn price_for(&self, destination: &DestinationConfig) -> Option<Price> {
        if let Some(service) = destination.s3_provider.as_deref().filter(|_| destination.preset == ProviderPreset::CustomS3) {
            return self.providers.iter().find(|provider| provider.id == service).and_then(|provider| provider.price.clone());
        }
        let raw = serde_json::to_value(destination.preset).ok()?.as_str()?.to_string();
        self.preset_prices.get(&raw).cloned().flatten()
    }
}

/// Destinations on one account share its free tier and base fee: the same
/// preset (and S3 service) and, for R2, the same account id from the
/// endpoint's host; for the others, the same endpoint and access key id.
/// A guess: two keys of one account look like two accounts.
pub fn account_key(destination: &DestinationConfig, access_key_id: Option<&str>) -> String {
    let preset = serde_json::to_value(destination.preset).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default();
    let service = destination.s3_provider.clone().unwrap_or_default();
    if destination.preset == ProviderPreset::CloudflareR2 {
        let host = url::Url::parse(destination.endpoint.trim()).ok().and_then(|url| url.host_str().map(str::to_ascii_lowercase));
        let account = host
            .as_deref()
            .and_then(|host| host.strip_suffix(".r2.cloudflarestorage.com"))
            .and_then(|rest| rest.split('.').next())
            .map(str::to_string)
            .or_else(|| destination.account_id.clone())
            .unwrap_or_default();
        return format!("{preset}|{account}");
    }
    format!("{preset}|{service}|{}|{}", destination.endpoint.trim().trim_end_matches('/').to_ascii_lowercase(), access_key_id.unwrap_or_default())
}

// MARK: - Statistics

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Range {
    #[default]
    AllTime,
    Last12Months,
    Last30Days,
}

/// Count Everything in the Bucket's result, kept with its date.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BucketCount {
    pub objects: u64,
    pub bytes: u64,
    /// Aktar's own: thumbnail folders, `.aktar-trash/`, `.aktar/`, share pages.
    pub aktar_objects: u64,
    pub aktar_bytes: u64,
    pub counted_at: i64,
    /// Stopped at 1,000,000 objects.
    #[serde(default)]
    pub truncated: bool,
}

/// A count is used for the cost while it's less than 30 days old.
const COUNT_VALID_MILLIS: i64 = 30 * 86_400_000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cost {
    pub currency: String,
    pub monthly: f64,
    /// The user's own price (Set Price...).
    pub yours: bool,
    /// How many destinations share this account's free tier and base fee.
    pub account_size: usize,
    /// For the row's help: what isn't counted, and where the price is from.
    pub egress: Option<String>,
    pub minimum_days: Option<u32>,
    pub note: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DestinationStats {
    pub destination_id: String,
    pub name: String,
    /// False for a destination that was removed: shown greyed, no cost.
    pub exists: bool,
    pub uploads: u64,
    pub uploaded_bytes: u64,
    pub stored_count: u64,
    pub stored_bytes: u64,
    /// Count Everything in the Bucket, when it's less than 30 days old.
    pub counted: Option<BucketCount>,
    pub cost: Option<Cost>,
    /// Whether the bucket can be counted (it can be listed).
    pub can_count: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bar {
    /// "2026-11".
    pub month: String,
    pub uploads: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Share<K> {
    pub key: K,
    pub count: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LargestFile {
    pub id: String,
    pub filename: String,
    pub destination_name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Total {
    pub currency: String,
    pub monthly: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Statistics {
    pub range: Range,
    pub uploads: u64,
    pub uploaded_bytes: u64,
    pub stored_count: u64,
    pub stored_bytes: u64,
    pub destinations: Vec<DestinationStats>,
    pub months: Vec<Bar>,
    pub kinds: Vec<Share<FileKind>>,
    /// "hand", "watched", "request", "imported".
    pub sources: Vec<Share<String>>,
    pub largest: Vec<LargestFile>,
    pub totals: Vec<Total>,
    pub prices_as_of: Option<String>,
}

/// A destination as Statistics sees it.
pub struct DestinationInput<'a> {
    pub config: &'a DestinationConfig,
    /// See `account_key`.
    pub account: String,
}

pub struct Inputs<'a> {
    pub records: &'a [UploadRecord],
    pub destinations: &'a [DestinationInput<'a>],
    pub now: i64,
    pub range: Range,
    pub prices: &'a PriceData,
    pub overrides: &'a HashMap<String, PriceOverride>,
    pub counts: &'a HashMap<String, BucketCount>,
    /// The local (year, month) of a Unix millisecond time.
    pub month_of: &'a dyn Fn(i64) -> (i32, u32),
}

fn source_of(record: &UploadRecord) -> &'static str {
    match record.source.as_deref() {
        Some(source) if source.starts_with("watchedFolder:") => "watched",
        Some(source) if source.starts_with("request:") => "request",
        Some("sharex") => "imported",
        Some(source) if crate::edge::service_import::source_name(source).is_some() => "imported",
        _ => "hand",
    }
}

/// The records stored now: not deleted, not expired, not superseded by a
/// later upload to the same key. (The history on this PC has no deleted
/// records: a delete removes them.)
fn stored_now(records: &[UploadRecord], now: i64) -> Vec<&UploadRecord> {
    let mut newest: HashMap<(&str, &str), &UploadRecord> = HashMap::new();
    for record in records {
        if record.trashed_at.is_some() || record.expires_at.is_some_and(|expires_at| expires_at <= now) {
            continue;
        }
        let key = (record.destination_id.as_str(), record.object_key.as_str());
        match newest.get(&key) {
            Some(existing) if existing.created_at >= record.created_at => {}
            _ => {
                newest.insert(key, record);
            }
        }
    }
    newest.into_values().collect()
}

pub fn compute(inputs: &Inputs) -> Statistics {
    let start = match inputs.range {
        Range::AllTime => i64::MIN,
        Range::Last12Months => inputs.now - 365 * 86_400_000,
        Range::Last30Days => inputs.now - 30 * 86_400_000,
    };
    let in_range: Vec<&UploadRecord> = inputs.records.iter().filter(|record| record.trashed_at.is_none() && record.created_at >= start).collect();
    let stored = stored_now(inputs.records, inputs.now);
    let size = |record: &&UploadRecord| record.byte_size.max(0) as u64;

    // Per destination, in the order destinations are listed, then the
    // ones that are gone.
    let mut rows: Vec<DestinationStats> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for input in inputs.destinations {
        index.insert(input.config.id.clone(), rows.len());
        rows.push(DestinationStats {
            destination_id: input.config.id.clone(),
            name: input.config.name.clone(),
            exists: true,
            uploads: 0,
            uploaded_bytes: 0,
            stored_count: 0,
            stored_bytes: 0,
            counted: inputs.counts.get(&input.config.id).filter(|count| inputs.now - count.counted_at < COUNT_VALID_MILLIS).cloned(),
            cost: None,
            can_count: input.config.capabilities().list,
        });
    }
    let mut row_for = |record: &UploadRecord, rows: &mut Vec<DestinationStats>| -> usize {
        *index.entry(record.destination_id.clone()).or_insert_with(|| {
            rows.push(DestinationStats {
                destination_id: record.destination_id.clone(),
                name: record.destination_name.clone(),
                exists: false,
                uploads: 0,
                uploaded_bytes: 0,
                stored_count: 0,
                stored_bytes: 0,
                counted: None,
                cost: None,
                can_count: false,
            });
            rows.len() - 1
        })
    };
    for record in &in_range {
        let row = row_for(record, &mut rows);
        rows[row].uploads += 1;
        rows[row].uploaded_bytes += size(record);
    }
    for record in &stored {
        let row = row_for(record, &mut rows);
        rows[row].stored_count += 1;
        rows[row].stored_bytes += size(record);
    }
    rows.retain(|row| row.exists || row.uploads > 0 || row.stored_count > 0);

    // Costs: a list price is applied to each account's stored total once,
    // then split by stored size; the user's own price per destination.
    let billed = |row: &DestinationStats| row.counted.as_ref().map_or(row.stored_bytes, |count| count.bytes);
    let mut accounts: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (position, row) in rows.iter().enumerate() {
        let Some(input) = inputs.destinations.iter().find(|input| input.config.id == row.destination_id) else { continue };
        if inputs.overrides.contains_key(&row.destination_id) || inputs.prices.price_for(input.config).is_none() {
            continue;
        }
        accounts.entry(input.account.clone()).or_default().push(position);
    }
    for positions in accounts.values() {
        let Some(input) = inputs.destinations.iter().find(|input| input.config.id == rows[positions[0]].destination_id) else { continue };
        let Some(price) = inputs.prices.price_for(input.config) else { continue };
        let total_bytes: u64 = positions.iter().map(|position| billed(&rows[*position])).sum();
        let total = price.monthly_cost(total_bytes);
        for position in positions {
            let share = if total_bytes == 0 { 1.0 / positions.len() as f64 } else { billed(&rows[*position]) as f64 / total_bytes as f64 };
            rows[*position].cost = Some(Cost {
                currency: price.currency.clone(),
                monthly: total * share,
                yours: false,
                account_size: positions.len(),
                egress: price.egress.clone(),
                minimum_days: price.minimum_days,
                note: price.note.clone(),
                source: price.source.clone(),
            });
        }
    }
    for row in rows.iter_mut().filter(|row| row.exists) {
        if let Some(own) = inputs.overrides.get(&row.destination_id) {
            let price = own.price();
            row.cost = Some(Cost {
                currency: price.currency.clone(),
                monthly: price.monthly_cost(row.counted.as_ref().map_or(row.stored_bytes, |count| count.bytes)),
                yours: true,
                account_size: 1,
                egress: None,
                minimum_days: None,
                note: None,
                source: None,
            });
        }
    }
    let mut totals: BTreeMap<String, f64> = BTreeMap::new();
    for cost in rows.iter().filter_map(|row| row.cost.as_ref()) {
        *totals.entry(cost.currency.clone()).or_default() += cost.monthly;
    }

    // By month: the last 12 months, or the months in the range.
    let (year, month) = (inputs.month_of)(inputs.now);
    let months_back = match inputs.range {
        Range::Last30Days => {
            let (first_year, first_month) = (inputs.month_of)(start);
            ((year - first_year) * 12 + month as i32 - first_month as i32).clamp(0, 11)
        }
        _ => 11,
    };
    let mut months: Vec<Bar> = (0..=months_back)
        .rev()
        .map(|back| {
            let total = year * 12 + month as i32 - 1 - back;
            Bar { month: format!("{:04}-{:02}", total.div_euclid(12), total.rem_euclid(12) + 1), uploads: 0, bytes: 0 }
        })
        .collect();
    for record in &in_range {
        let (record_year, record_month) = (inputs.month_of)(record.created_at);
        let label = format!("{record_year:04}-{record_month:02}");
        if let Some(bar) = months.iter_mut().find(|bar| bar.month == label) {
            bar.uploads += 1;
            bar.bytes += size(record);
        }
    }

    let mut kinds: BTreeMap<FileKind, (u64, u64)> = BTreeMap::new();
    let mut sources: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for record in &in_range {
        let kind = kinds.entry(FileKind::of(&record.mime_type, &record.local_filename)).or_default();
        kind.0 += 1;
        kind.1 += size(record);
        let source = sources.entry(source_of(record)).or_default();
        source.0 += 1;
        source.1 += size(record);
    }
    let mut largest: Vec<&&UploadRecord> = stored.iter().collect();
    largest.sort_by(|a, b| b.byte_size.cmp(&a.byte_size).then(b.created_at.cmp(&a.created_at)));

    Statistics {
        range: inputs.range,
        uploads: in_range.len() as u64,
        uploaded_bytes: in_range.iter().map(size).sum(),
        stored_count: stored.len() as u64,
        stored_bytes: stored.iter().map(size).sum(),
        destinations: rows,
        months,
        kinds: FileKind::ALL
            .iter()
            .filter_map(|kind| kinds.get(kind).map(|(count, bytes)| Share { key: *kind, count: *count, bytes: *bytes }))
            .collect(),
        sources: ["hand", "watched", "request", "imported"]
            .iter()
            .filter_map(|source| sources.get(source).map(|(count, bytes)| Share { key: source.to_string(), count: *count, bytes: *bytes }))
            .collect(),
        largest: largest
            .into_iter()
            .take(10)
            .map(|record| LargestFile {
                id: record.id.clone(),
                filename: record.local_filename.clone(),
                destination_name: record.destination_name.clone(),
                bytes: record.byte_size.max(0) as u64,
            })
            .collect(),
        totals: totals.into_iter().map(|(currency, monthly)| Total { currency, monthly }).collect(),
        prices_as_of: inputs.prices.prices_as_of.clone(),
    }
}

/// The local (year, month) of a time, for the month bars.
pub fn local_month(millis: i64) -> (i32, u32) {
    let local = chrono::DateTime::from_timestamp_millis(millis).unwrap_or_default().with_timezone(&chrono::Local);
    (local.year(), local.month())
}

// MARK: - Counting the bucket

/// Whether a key is Aktar's own: thumbnails, the trash, `.aktar/`, share
/// and gallery pages.
pub fn is_aktar_key(key: &str, thumbnail_prefixes: &[String]) -> bool {
    if crate::thumbnails::is_thumbnail(key, thumbnail_prefixes) || crate::trash::is_trash_key(key) || key.starts_with(".aktar/") {
        return true;
    }
    let path = crate::expiry::days_in_key(key).map_or(key, |days| key.strip_prefix(&crate::expiry::prefix(days)).unwrap_or(key));
    if path.starts_with("galleries/") || key.ends_with(".gallery.html") || key.ends_with(".html.closed") {
        return true;
    }
    // A file's page sits next to it: "a.png.html"; an encrypted file's at
    // "e/<code>.html".
    if let Some(base) = key.strip_suffix(".html") {
        let (_, extension) = crate::util::split_extension(base.rsplit('/').next().unwrap_or(base));
        return path.starts_with("e/") || (!extension.is_empty() && !extension.eq_ignore_ascii_case("html") && !extension.eq_ignore_ascii_case("htm"));
    }
    false
}

/// At most this many objects are counted.
pub const MAX_COUNTED_OBJECTS: u64 = 1_000_000;

#[cfg(test)]
mod tests {
    use super::*;

    fn price(json: &str) -> Price {
        serde_json::from_str(json).unwrap()
    }

    const GB: u64 = 1_000_000_000;

    #[test]
    fn applies_the_cost_formula() {
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} != {b}");
        // R2: 10 GB free.
        let r2 = price(r#"{"currency":"USD","perGBMonth":0.015,"freeGB":10}"#);
        close(r2.monthly_cost(5 * GB), 0.0);
        close(r2.monthly_cost(110 * GB), 1.5);
        // DigitalOcean: base fee with 250 GiB included.
        let spaces = price(r#"{"currency":"USD","unit":"GiB","perGBMonth":0.02,"baseMonthly":5,"includedGB":250}"#);
        close(spaces.monthly_cost(0), 5.0);
        close(spaces.monthly_cost(300 * 1_073_741_824), 6.0);
        // Wasabi: billed for at least 1 TB.
        let wasabi = price(r#"{"currency":"USD","perGBMonth":0.00799,"minimumBilledGB":1000}"#);
        close(wasabi.monthly_cost(GB), 7.99);
        close(wasabi.monthly_cost(2_000 * GB), 15.98);
        // Storj: at least 5 a month.
        let storj = price(r#"{"currency":"USD","perGBMonth":0.007,"minimumMonthly":5}"#);
        close(storj.monthly_cost(GB), 5.0);
        close(storj.monthly_cost(1_000 * GB), 7.0);
        // Filebase: free up to 5 GB, then the Pro plan.
        let filebase = price(r#"{"currency":"USD","perGBMonth":0.015,"freePlanGB":5,"baseMonthly":7.5,"includedGB":500}"#);
        close(filebase.monthly_cost(5 * GB), 0.0);
        close(filebase.monthly_cost(6 * GB), 7.5);
        close(filebase.monthly_cost(600 * GB), 9.0);
    }

    fn destination(id: &str, preset: &str, endpoint: &str, service: Option<&str>) -> DestinationConfig {
        let mut value = serde_json::json!({
            "id": id, "name": id, "preset": preset, "endpoint": endpoint, "region": "auto", "bucket": "b",
            "publicBaseURL": "https://x", "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": false, "isDefault": false
        });
        if let Some(service) = service {
            value["s3Provider"] = serde_json::json!(service);
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn groups_destinations_into_accounts() {
        let a = destination("A", "cloudflareR2", "https://abc123.r2.cloudflarestorage.com", None);
        let b = destination("B", "cloudflareR2", "https://ABC123.eu.r2.cloudflarestorage.com/", None);
        let c = destination("C", "cloudflareR2", "https://other.r2.cloudflarestorage.com", None);
        assert_eq!(account_key(&a, Some("k1")), account_key(&b, Some("k2")));
        assert_ne!(account_key(&a, None), account_key(&c, None));
        let s3 = destination("D", "amazonS3", "https://s3.amazonaws.com", None);
        assert_eq!(account_key(&s3, Some("AK")), account_key(&destination("E", "amazonS3", "https://s3.amazonaws.com/", None), Some("AK")));
        assert_ne!(account_key(&s3, Some("AK")), account_key(&s3, Some("OTHER")));
    }

    #[test]
    fn finds_prices() {
        let prices = PriceData::load();
        assert_eq!(prices.prices_as_of.as_deref(), Some("2026-12-06"));
        assert_eq!(prices.price_for(&destination("A", "cloudflareR2", "", None)).unwrap().per_gb_month, 0.0185);
        assert_eq!(prices.price_for(&destination("A", "customS3", "", Some("wasabi"))).unwrap().minimum_billed_gb, Some(1000.0));
        assert_eq!(prices.price_for(&destination("A", "customS3", "", Some("synology-c2"))), None);
        assert_eq!(prices.price_for(&destination("A", "customS3", "", None)), None);
        assert_eq!(prices.price_for(&destination("A", "minIO", "", None)).unwrap().monthly_cost(10 * GB), 0.0);
    }

    fn record(id: &str, destination: &str, key: &str, bytes: i64, created_at: i64) -> UploadRecord {
        let mut record = crate::history::test_record(key, "image/png");
        record.id = id.into();
        record.destination_id = destination.into();
        record.destination_name = format!("{destination} name");
        record.byte_size = bytes;
        record.created_at = created_at;
        record
    }

    #[test]
    fn computes_statistics() {
        const DAY: i64 = 86_400_000;
        let now = 400 * DAY;
        let a = destination("A", "cloudflareR2", "https://acct.r2.cloudflarestorage.com", None);
        let b = destination("B", "cloudflareR2", "https://acct.r2.cloudflarestorage.com", None);
        let w = destination("W", "webdav", "https://dav.example.com", None);
        let inputs = [
            DestinationInput { config: &a, account: account_key(&a, None) },
            DestinationInput { config: &b, account: account_key(&b, None) },
            DestinationInput { config: &w, account: account_key(&w, None) },
        ];
        let mut records = vec![
            record("1", "A", "a.png", 15 * GB as i64, now - DAY),
            // Superseded by "1" (same key, older).
            record("2", "A", "a.png", 3 * GB as i64, now - 2 * DAY),
            record("3", "B", "b.png", 5 * GB as i64, now - 100 * DAY),
            record("4", "W", "w.png", GB as i64, now - 10 * DAY),
            // Expired: uploaded, not stored.
            record("5", "A", "tmp/1d/c.png", GB as i64, now - 3 * DAY),
            // A destination that's gone.
            record("6", "GONE", "g.png", 2 * GB as i64, now - 380 * DAY),
        ];
        records[4].expires_at = Some(now - DAY);
        records[3].source = Some("watchedFolder:F".into());
        records[5].source = Some("sharex".into());
        records[2].mime_type = "application/pdf".into();
        let overrides = HashMap::from([("W".to_string(), PriceOverride { per_gb_month: 1.0, currency: "EUR".into(), base_monthly: Some(2.0) })]);
        let prices = PriceData::load();
        let counts = HashMap::new();
        // Months: day / 30 (no calendar needed here).
        let month_of = |millis: i64| (2026, (millis / DAY / 31).clamp(0, 11) as u32 + 1);
        let statistics = compute(&Inputs {
            records: &records,
            destinations: &inputs,
            now,
            range: Range::AllTime,
            prices: &prices,
            overrides: &overrides,
            counts: &counts,
            month_of: &month_of,
        });
        assert_eq!(statistics.uploads, 6);
        assert_eq!(statistics.stored_count, 4);
        assert_eq!(statistics.stored_bytes, 23 * GB);
        let row = |id: &str| statistics.destinations.iter().find(|row| row.destination_id == id).unwrap();
        assert_eq!((row("A").uploads, row("A").stored_count, row("A").stored_bytes), (3, 1, 15 * GB));
        // One R2 account: 20 GB stored, 10 GB free once = 0.185, split 15:5.
        let (cost_a, cost_b) = (row("A").cost.clone().unwrap(), row("B").cost.clone().unwrap());
        assert!((cost_a.monthly - 0.13875).abs() < 1e-9 && (cost_b.monthly - 0.04625).abs() < 1e-9);
        assert_eq!(cost_a.account_size, 2);
        // Your price: 2 + 1 GB * 1.
        let cost_w = row("W").cost.clone().unwrap();
        assert!(cost_w.yours && (cost_w.monthly - 3.0).abs() < 1e-9 && cost_w.currency == "EUR");
        // Gone: greyed, no cost.
        assert!(!row("GONE").exists && row("GONE").cost.is_none());
        assert_eq!(statistics.totals.len(), 2);
        assert_eq!(statistics.kinds.iter().find(|share| share.key == FileKind::Pdf).unwrap().count, 1);
        let source = |name: &str| statistics.sources.iter().find(|share| share.key == name).map(|share| share.count);
        assert_eq!((source("hand"), source("watched"), source("imported")), (Some(4), Some(1), Some(1)));
        assert_eq!(statistics.largest[0].id, "1");
        assert_eq!(statistics.largest.len(), 4);
        assert_eq!(statistics.months.len(), 12);

        // Last 30 days: only the recent ones.
        let recent = compute(&Inputs { range: Range::Last30Days, ..Inputs {
            records: &records,
            destinations: &inputs,
            now,
            range: Range::AllTime,
            prices: &prices,
            overrides: &overrides,
            counts: &counts,
            month_of: &month_of,
        } });
        assert_eq!(recent.uploads, 4);
        // A bucket count under 30 days old is used for the cost.
        let counts = HashMap::from([("B".to_string(), BucketCount { bytes: 25 * GB, counted_at: now - DAY, ..Default::default() })]);
        let counted = compute(&Inputs { records: &records, destinations: &inputs, now, range: Range::AllTime, prices: &prices, overrides: &overrides, counts: &counts, month_of: &month_of });
        let row_b = counted.destinations.iter().find(|row| row.destination_id == "B").unwrap();
        assert!(row_b.counted.is_some());
        // 40 GB on the account: 30 GB paid = 0.555, B's share 25/40.
        assert!((row_b.cost.as_ref().unwrap().monthly - 0.555 * 25.0 / 40.0).abs() < 1e-9);
    }

    #[test]
    fn knows_aktars_own_keys() {
        let prefixes = vec![".thumbnails/".to_string()];
        assert!(is_aktar_key(".thumbnails/a.png.webp", &prefixes));
        assert!(is_aktar_key(".aktar-trash/2026-12-01/a.png", &prefixes));
        assert!(is_aktar_key(".aktar/settings.json", &prefixes));
        assert!(is_aktar_key("galleries/abc.gallery.html", &prefixes));
        assert!(is_aktar_key("tmp/7d/galleries/abc.gallery.html", &prefixes));
        assert!(is_aktar_key("2026/a.png.html", &prefixes));
        assert!(is_aktar_key("e/x7Kp2.html", &prefixes));
        assert!(is_aktar_key("a.png.html.closed", &prefixes));
        assert!(!is_aktar_key("site/index.html", &prefixes));
        assert!(!is_aktar_key("2026/a.png", &prefixes));
    }

    #[test]
    fn kinds_from_the_type() {
        assert_eq!(FileKind::of("image/png", ""), FileKind::Image);
        assert_eq!(FileKind::of("video/mp4", ""), FileKind::Video);
        assert_eq!(FileKind::of("audio/mpeg", ""), FileKind::Audio);
        assert_eq!(FileKind::of("application/pdf", ""), FileKind::Pdf);
        assert_eq!(FileKind::of("text/plain; charset=utf-8", ""), FileKind::Text);
        assert_eq!(FileKind::of("application/zip", ""), FileKind::Archive);
        assert_eq!(FileKind::of("application/octet-stream", ""), FileKind::Other);
    }
}
