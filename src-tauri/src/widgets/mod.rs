//! Widgets on the Windows 11 Widgets Board (the Mac repo's
//! docs/checks-and-extras.md, part 6, AKT-107): Recent Uploads, Quick
//! Upload and Storage. Only in the Microsoft Store (MSIX) package: a widget
//! provider is a COM class the package declares, so the exe install has
//! none.
//!
//! The app writes a small JSON snapshot (`Snapshot`, the same fields as the
//! Mac and phone apps') and 96 px PNG thumbnails into the package's
//! LocalState folder 2 s after a change, then asks the Widgets Board to
//! redraw. The provider (`provider`, aktar.exe started by COM with
//! `--widget-provider`) draws the cards (`cards`) from that snapshot, never
//! from the network. A row's tap copies the link right in the provider; the
//! other buttons start a new aktar.exe with an `aktar://widget/...` link,
//! which goes to the running copy (or starts Aktar), like the Mac app's
//! widget links. Paste, Capture and Record carry the snapshot's random
//! token: a web page can open aktar:// links but can't read LocalState.

// Only the Windows build writes snapshots and draws cards; the rest is
// compiled everywhere for the tests.
#![cfg_attr(not(windows), allow(dead_code))]

pub mod cards;
#[cfg(windows)]
#[allow(clippy::all, clippy::pedantic)]
mod bindings;
#[cfg(windows)]
pub mod provider;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::destinations::DestinationConfig;
use crate::history::UploadRecord;
use crate::library::stats;

pub const SNAPSHOT_VERSION: u32 = 1;
pub const SNAPSHOT_FILE: &str = "snapshot.json";
pub const THUMBNAIL_FOLDER: &str = "thumbnails";
/// The large Recent Uploads widget's rows.
pub const MAX_RECENT: usize = 8;
/// The thumbnails' side. Smaller than the Mac's 128 px: the cards carry
/// them as data URIs, and the widget shows them at 32 to 48 px.
pub const THUMBNAIL_PIXELS: u32 = 96;

/// What the widgets show.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub version: u32,
    /// RFC 3339, UTC.
    pub updated_at: String,
    pub recent: Vec<Upload>,
    pub storage: Vec<StorageRow>,
    /// Proof that a widget sent an aktar://widget link.
    pub token: String,
    /// The widgets' words in the app's language (the provider is another
    /// process, which doesn't read the app's settings).
    #[serde(default)]
    pub strings: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Upload {
    pub id: String,
    pub name: String,
    /// What a tap copies: the share page (or its short link) when there is
    /// one, else the file's link, as the Library copies it.
    pub link: String,
    /// RFC 3339, UTC, whole seconds (what Adaptive Cards' DATE() reads).
    pub date: String,
    pub destination: String,
    /// "thumbnails/<id>.png" next to the snapshot, or none for a file icon.
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageRow {
    pub id: String,
    pub name: String,
    /// Uploaded this month.
    pub files: u64,
    pub bytes: u64,
    /// The estimated monthly cost (Statistics), formatted; none without a
    /// price.
    pub cost: Option<String>,
}

/// The words the widgets use, looked up in the app's language when the
/// snapshot is written.
pub const STRINGS: [&str; 15] = [
    "Recent Uploads",
    "No uploads yet",
    "Copy Link",
    "Copied",
    "Quick Upload",
    "Paste and Upload",
    "Capture",
    "Record Screen",
    "Storage",
    "This Month",
    "1 file",
    "{0} files",
    "No uploads this month",
    "Open Aktar to see your uploads here.",
    "Show in Aktar",
];

/// The Quick Upload widget's buttons, as `aktar://widget/<action>?token=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Paste,
    Capture,
    Record,
}

impl Action {
    pub const ALL: [Action; 3] = [Action::Paste, Action::Capture, Action::Record];

    pub fn name(self) -> &'static str {
        match self {
            Action::Paste => "paste",
            Action::Capture => "capture",
            Action::Record => "record",
        }
    }

    pub fn named(name: &str) -> Option<Action> {
        Action::ALL.into_iter().find(|action| action.name() == name)
    }
}

/// `aktar://widget/<action>?token=<token>`.
pub fn action_link(action: Action, token: &str) -> String {
    format!("aktar://widget/{}?token={}", action.name(), percent_encoding::utf8_percent_encode(token, percent_encoding::NON_ALPHANUMERIC))
}

/// `aktar://widget/show?id=<record>`: a recent upload's thumbnail.
pub fn show_link(id: &str) -> String {
    format!("aktar://widget/show?id={}", percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC))
}

/// What an `aktar://widget/...` link asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkRequest {
    /// Open the Library on this upload. Harmless whoever asks.
    Show(String),
    /// Run a Quick Upload button, with the token it carried.
    Run(Action, String),
}

/// Reads an `aktar://widget/...` link; none for anything else.
pub fn parse_link(url: &url::Url) -> Option<LinkRequest> {
    if !url.host_str().is_some_and(|host| host.eq_ignore_ascii_case("widget")) {
        return None;
    }
    let query = |name: &str| url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned());
    let path = url.path().trim_matches('/').to_ascii_lowercase();
    if path == "show" {
        return query("id").filter(|id| !id.is_empty()).map(LinkRequest::Show);
    }
    Some(LinkRequest::Run(Action::named(&path)?, query("token")?))
}

/// Whether a link's token is the snapshot's: compared in constant time.
pub fn token_matches(given: &str, expected: &str) -> bool {
    if expected.len() != 32 || given.len() != expected.len() {
        return false;
    }
    given.bytes().zip(expected.bytes()).fold(0u8, |difference, (a, b)| difference | (a ^ b)) == 0
}

/// A kept token if it looks like one (32 hex digits), else a new random one.
pub fn token_or_new(kept: Option<&str>) -> String {
    if let Some(kept) = kept.filter(|kept| kept.len() == 32 && kept.bytes().all(|byte| byte.is_ascii_hexdigit())) {
        return kept.to_string();
    }
    use rand::Rng;
    let mut bytes = [0u8; 16];
    rand::rand_core::UnwrapErr(rand::rngs::SysRng).fill_bytes(&mut bytes);
    crate::util::hex(&bytes)
}

/// An upload's main link, as the Library's `recordLink` makes it: the share
/// page (an encrypted one's key after its short link) when there is one,
/// else the file.
pub fn record_link(record: &UploadRecord) -> String {
    let Some(share_url) = record.share_url.as_deref() else { return record.public_url.clone() };
    match record.short_url.as_deref() {
        Some(short) => {
            let fragment = share_url.find('#').map_or("", |at| &share_url[at..]);
            format!("{short}{fragment}")
        }
        None => share_url.to_string(),
    }
}

pub(crate) fn rfc3339(millis: i64) -> String {
    chrono::DateTime::from_timestamp_millis(millis)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// The newest uploads that have a web link, newest first.
pub fn recent_uploads(records: &[UploadRecord], has_thumbnail: impl Fn(&UploadRecord) -> bool) -> Vec<Upload> {
    let mut sorted: Vec<&UploadRecord> = records.iter().filter(|record| record.trashed_at.is_none()).collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    sorted
        .into_iter()
        .filter_map(|record| {
            let link = record_link(record);
            let lower = link.to_ascii_lowercase();
            (lower.starts_with("https://") || lower.starts_with("http://")).then(|| Upload {
                id: record.id.clone(),
                name: record.local_filename.clone(),
                link,
                date: rfc3339(record.created_at),
                destination: record.destination_name.clone(),
                thumbnail: has_thumbnail(record).then(|| format!("{THUMBNAIL_FOLDER}/{}.png", record.id)),
            })
        })
        .take(MAX_RECENT)
        .collect()
}

/// A monthly cost as the Mac widget shows it: two decimals, four below one
/// cent.
pub fn money(amount: f64, currency: &str) -> String {
    let digits = if amount > 0.0 && amount < 0.01 { 4 } else { 2 };
    let number = format!("{amount:.digits$}");
    match currency.to_ascii_uppercase().as_str() {
        "USD" => format!("${number}"),
        "EUR" => format!("€{number}"),
        "GBP" => format!("£{number}"),
        other => format!("{number} {other}"),
    }
}

/// What Storage needs besides the history.
pub struct StorageInputs<'a> {
    pub destinations: &'a [DestinationConfig],
    pub overrides: &'a HashMap<String, stats::PriceOverride>,
    pub counts: &'a HashMap<String, stats::BucketCount>,
    pub prices: &'a stats::PriceData,
    pub now: i64,
    pub month_of: &'a dyn Fn(i64) -> (i32, u32),
}

/// Files and bytes uploaded this month per destination, most bytes first,
/// with Statistics' estimate of what each costs a month. Each destination
/// counts as its own account, as on the Mac: the keys aren't read from
/// Credential Manager for a widget.
pub fn storage_rows(records: &[UploadRecord], inputs: &StorageInputs) -> Vec<StorageRow> {
    let month = (inputs.month_of)(inputs.now);
    let mut totals: HashMap<&str, (u64, u64)> = HashMap::new();
    for record in records.iter().filter(|record| record.trashed_at.is_none() && (inputs.month_of)(record.created_at) == month) {
        let total = totals.entry(record.destination_id.as_str()).or_default();
        total.0 += 1;
        total.1 += record.byte_size.max(0) as u64;
    }
    let destination_inputs: Vec<stats::DestinationInput> = inputs
        .destinations
        .iter()
        .filter(|destination| totals.contains_key(destination.id.as_str()))
        .map(|destination| stats::DestinationInput { config: destination, account: destination.id.clone() })
        .collect();
    let statistics = stats::compute(&stats::Inputs {
        records,
        destinations: &destination_inputs,
        now: inputs.now,
        range: stats::Range::AllTime,
        prices: inputs.prices,
        overrides: inputs.overrides,
        counts: inputs.counts,
        month_of: inputs.month_of,
    });
    let mut rows: Vec<StorageRow> = inputs
        .destinations
        .iter()
        .filter_map(|destination| {
            let (files, bytes) = *totals.get(destination.id.as_str())?;
            let cost = statistics
                .destinations
                .iter()
                .find(|row| row.destination_id == destination.id)
                .and_then(|row| row.cost.as_ref())
                .map(|cost| money(cost.monthly, &cost.currency));
            Some(StorageRow { id: destination.id.clone(), name: destination.name.clone(), files, bytes, cost })
        })
        .collect();
    rows.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    rows
}

/// The widgets' words in the current language.
pub fn strings() -> BTreeMap<String, String> {
    STRINGS.iter().map(|key| (key.to_string(), crate::i18n::tr(key, &[]))).collect()
}

/// The snapshot as written, without its time, to tell whether anything
/// changed.
pub fn comparable(snapshot: &Snapshot) -> String {
    let mut copy = snapshot.clone();
    copy.updated_at = String::new();
    serde_json::to_string(&copy).unwrap_or_default()
}

/// The widgets' folder: LocalState\widgets in the package. None outside a
/// package.
pub fn folder() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if !crate::package::is_packaged() {
            return None;
        }
        // %LOCALAPPDATA%\Packages\<family name>\LocalState, the package's
        // own folder (ApplicationData.LocalFolder), the same for the app and
        // the provider.
        use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
        let mut length = 0u32;
        unsafe { GetCurrentPackageFamilyName(&mut length, std::ptr::null_mut()) };
        let mut name = vec![0u16; length as usize];
        if length == 0 || unsafe { GetCurrentPackageFamilyName(&mut length, name.as_mut_ptr()) } != 0 {
            return None;
        }
        let family = String::from_utf16_lossy(&name[..(length as usize).saturating_sub(1)]);
        let local = std::env::var_os("LOCALAPPDATA")?;
        Some(PathBuf::from(local).join("Packages").join(family).join("LocalState").join("widgets"))
    }
    #[cfg(not(windows))]
    None
}

pub fn read(folder: &Path) -> Option<Snapshot> {
    serde_json::from_slice(&std::fs::read(folder.join(SNAPSHOT_FILE)).ok()?).ok()
}

/// A thumbnail named in the snapshot, only as a plain file in the
/// thumbnail folder.
pub fn thumbnail_path(folder: &Path, name: &str) -> Option<PathBuf> {
    let file = name.strip_prefix(&format!("{THUMBNAIL_FOLDER}/"))?;
    if file.is_empty() || file.contains(['/', '\\', ':']) || file.starts_with('.') {
        return None;
    }
    Some(folder.join(THUMBNAIL_FOLDER).join(file))
}

/// A square PNG of the middle of the picture, `THUMBNAIL_PIXELS` a side.
pub fn thumbnail_png(source: &Path) -> Option<Vec<u8>> {
    let image = image::open(source).ok()?;
    let side = image.width().min(image.height());
    if side == 0 {
        return None;
    }
    let square = image.crop_imm((image.width() - side) / 2, (image.height() - side) / 2, side, side);
    let small = square.resize_exact(THUMBNAIL_PIXELS.min(side), THUMBNAIL_PIXELS.min(side), image::imageops::FilterType::Triangle);
    let mut png = Vec::new();
    small.to_rgba8().write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    Some(png)
}

#[cfg(windows)]
mod writer;
#[cfg(windows)]
pub use writer::{changed, start, token};

/// Not in a package: no widgets, nothing to write.
#[cfg(not(windows))]
pub fn changed() {}

#[cfg(not(windows))]
pub fn start(_core: &crate::core::SharedCore) {}

#[cfg(not(windows))]
pub fn token() -> Option<String> {
    None
}

#[cfg(test)]
mod tests;
