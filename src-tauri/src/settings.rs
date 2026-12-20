//! App preferences, kept as JSON next to the other app data. Nothing secret
//! goes here: storage credentials and the local API token live in Windows
//! Credential Manager (see `credentials`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::expiry::RulesCheck;
use crate::output::OutputMode;

pub const DEFAULT_SHORTCUT: &str = "Ctrl+Shift+Alt+KeyU";
pub const DEFAULT_LOCAL_API_PORT: u16 = 47913;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub output_mode: OutputMode,
    pub custom_template: String,
    pub show_notification: bool,
    pub close_panel_after_upload: bool,
    /// A language code from `i18n::SUPPORTED`, or none to follow Windows.
    pub language: Option<String>,
    /// Global "paste & upload" shortcut as an accelerator string, or none
    /// when the user cleared it.
    pub shortcut: Option<String>,
    /// Global "rename and upload clipboard" shortcut, which asks for the
    /// upload's name first. None (the default) when it isn't set.
    pub rename_shortcut: Option<String>,
    /// "Upload clipboard and paste the link": uploads the clipboard and
    /// pastes the link where the user is typing. Unset by default, like the
    /// three below (docs/capture-and-instant-links.md in the Mac app).
    pub paste_shortcut: Option<String>,
    /// "Capture and upload": Windows' snipping bar, then the upload.
    pub capture_shortcut: Option<String>,
    /// "Capture, upload and paste the link".
    pub capture_paste_shortcut: Option<String>,
    /// "Capture with": the screenshot tool Capture runs (the Mac app's
    /// docs/capture-tools.md and docs/capture-editor.md). Aktar's own for
    /// a new install; settings written before it was offered have no value
    /// and keep the system's tool (`legacy_capture_tool`).
    #[serde(default = "legacy_capture_tool", deserialize_with = "crate::capture_tools::deserialize_lenient")]
    pub capture_tool: crate::capture_tools::CaptureTool,
    /// "After a capture" (docs/capture-editor.md, "Settings"): what Enter
    /// in Aktar's overlay does.
    #[serde(deserialize_with = "crate::captures::lenient_after_capture")]
    pub after_capture: crate::captures::AfterCapture,
    /// "Capture delay" in seconds: 0, 3, 5 or 10.
    pub capture_delay: u32,
    /// "Keep captures for" in days: 7, 30 or 90, or 0 to keep them.
    pub keep_captures_days: u32,
    /// "Check for sensitive info before uploading" (docs/capture-editor.md,
    /// "Sensitive info"): on unless turned off.
    pub check_sensitive_info: bool,
    /// "Check shared links daily" (link health, docs/checks-and-extras.md
    /// part 2): on unless turned off.
    pub check_links_daily: bool,
    /// Settings > General > Keep the Panel Ready (docs/memory-usage.md):
    /// the panel is made at launch and never released, so it opens at
    /// once, for its webview's memory the whole time. Off by default.
    pub keep_panel_ready: bool,
    /// The folder a tool Aktar waits for saves to (Spectacle), when it's
    /// not the tool's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_folder: Option<String>,
    /// "Undo the last upload", for 10 seconds after it.
    pub undo_shortcut: Option<String>,
    /// "Read QR code" (`qr_reader`). None (the default) when it isn't set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_qr_shortcut: Option<String>,
    /// "Copy text from screen" (`text_reader`). None when it isn't set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_text_shortcut: Option<String>,
    /// "Start or finish steps" (`captures::steps`). None when it isn't set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps_shortcut: Option<String>,
    /// "Record screen" (`recording`): starts a recording, and stops it
    /// when one runs. None (the default) when it isn't set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record_shortcut: Option<String>,
    /// Settings > Recording (the Mac repo's docs/screen-recording.md).
    #[serde(deserialize_with = "lenient_recording")]
    pub recording: crate::recording::RecordingSettings,
    /// Step capture's Finish: "Copy as Markdown", as it was last left.
    pub steps_copy_markdown: bool,
    /// "Transcribe videos on this device" (the Mac repo's
    /// docs/local-transcripts.md): off unless turned on, which downloads
    /// the speech model first (`transcripts::model`).
    pub transcribe_videos: bool,
    /// The transcripts' language (a whisper language code); none is
    /// Automatic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_language: Option<String>,
    /// What Copy Text from Screen copies: plain text, Markdown or JSON
    /// (`text_format`). An unknown value reads as plain text.
    #[serde(deserialize_with = "crate::text_format::lenient")]
    pub text_format: crate::text_format::TextFormat,
    /// Library > Default view: the layout a new Library window opens in
    /// (`LIBRARY_VIEWS`); none is the standard one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_view: Option<String>,
    /// Each destination's own "Upload clipboard to this destination"
    /// shortcut, by destination ID. Kept here rather than with the
    /// destination, so it never goes along to another device.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub destination_shortcuts: BTreeMap<String, String>,
    /// Copies the link of an earlier upload of the same bytes to the same
    /// destination instead of uploading them again.
    pub reuse_duplicate_links: bool,
    /// Copies the link as soon as Aktar knows where the file goes, before
    /// its bytes are sent; offline, the upload waits for the network.
    pub copy_link_right_away: bool,
    /// What holding Shift while uploading copies; none is the file's own
    /// link, `Best` turns Shift off (`copied_link::shift_choice`).
    #[serde(default, deserialize_with = "crate::copied_link::lenient", skip_serializing_if = "Option::is_none")]
    pub shift_copied_link: Option<crate::copied_link::CopiedLink>,
    pub local_api_enabled: bool,
    pub local_api_port: u16,
    /// Settings > Integrations > Keep an Access Log (docs/api-tokens.md in
    /// the Mac repo). On by default.
    pub keep_access_log: bool,
    /// When the Default API token was last used (ISO 8601); the named
    /// tokens keep theirs with them in the credential store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_default_token_last_used: Option<String>,
    pub auto_check_updates: bool,
    pub auto_install_updates: bool,
    /// Unix milliseconds of the last automatic update check.
    pub last_update_check: Option<i64>,
    /// "Delete after" for uploads from the panel, the shortcut, and
    /// everything else that uses the destination's path template: one of
    /// `expiry::DURATIONS`, or 0 to keep them.
    pub delete_after_days: u32,
    /// Whether each destination's lifecycle rules are set up, by ID.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub expiry_rules: HashMap<String, RulesCheck>,
    /// The destinations whose bucket has the trash rule (`trash`), by ID,
    /// so the app doesn't empty their trash itself.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub trash_rules: BTreeSet<String>,
    /// Set before an update installs on its own, so the relaunch it ends
    /// with stays in the tray instead of opening the panel.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quiet_next_launch: bool,
    /// The panel's one-time "Import your ShareX uploaders?" was answered
    /// (or the import was opened another way).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sharex_offer_answered: bool,
    /// Settings > General > Search Text in Images (docs/library.md, part 5).
    pub search_text_in_images: bool,
    /// Settings > Requests > Check Received Files with VirusTotal: the
    /// SHA-256 of each file a request collects is looked up (the API key
    /// is in the credential store, `credentials::load_virus_total_key`).
    pub check_received_with_virus_total: bool,
    /// Statistics' Count Everything in the Bucket results, by destination
    /// ID (`library::stats`).
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub stats_bucket_counts: HashMap<String, crate::library::stats::BucketCount>,
    /// Statistics' Set Price, by destination ID; on this device only, never
    /// in a transfer.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub stats_price_overrides: HashMap<String, crate::library::stats::PriceOverride>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output_mode: OutputMode::Url,
            custom_template: "![{filename}]({url})".into(),
            show_notification: true,
            close_panel_after_upload: true,
            language: None,
            shortcut: Some(DEFAULT_SHORTCUT.into()),
            rename_shortcut: None,
            paste_shortcut: None,
            capture_shortcut: None,
            capture_paste_shortcut: None,
            capture_tool: crate::capture_tools::CaptureTool::Aktar,
            after_capture: crate::captures::AfterCapture::Upload,
            capture_delay: 0,
            keep_captures_days: crate::captures::DEFAULT_KEEP_DAYS,
            check_sensitive_info: true,
            check_links_daily: true,
            keep_panel_ready: false,
            capture_folder: None,
            undo_shortcut: None,
            read_qr_shortcut: None,
            copy_text_shortcut: None,
            steps_shortcut: None,
            record_shortcut: None,
            recording: crate::recording::RecordingSettings::default(),
            steps_copy_markdown: false,
            transcribe_videos: false,
            transcript_language: None,
            text_format: crate::text_format::TextFormat::Plain,
            library_view: None,
            destination_shortcuts: BTreeMap::new(),
            reuse_duplicate_links: true,
            copy_link_right_away: true,
            shift_copied_link: None,
            local_api_enabled: false,
            local_api_port: DEFAULT_LOCAL_API_PORT,
            keep_access_log: true,
            api_default_token_last_used: None,
            auto_check_updates: true,
            auto_install_updates: false,
            last_update_check: None,
            delete_after_days: 0,
            expiry_rules: HashMap::new(),
            trash_rules: BTreeSet::new(),
            quiet_next_launch: false,
            sharex_offer_answered: false,
            search_text_in_images: true,
            check_received_with_virus_total: false,
            stats_bucket_counts: HashMap::new(),
            stats_price_overrides: HashMap::new(),
        }
    }
}

/// The fields the Settings window may change directly. Everything with side
/// effects beyond saving (shortcut, language, local API) has its own command.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub output_mode: Option<OutputMode>,
    pub custom_template: Option<String>,
    pub show_notification: Option<bool>,
    pub close_panel_after_upload: Option<bool>,
    pub reuse_duplicate_links: Option<bool>,
    pub copy_link_right_away: Option<bool>,
    pub shift_copied_link: Option<crate::copied_link::CopiedLink>,
    pub auto_check_updates: Option<bool>,
    pub auto_install_updates: Option<bool>,
    pub delete_after_days: Option<u32>,
    pub search_text_in_images: Option<bool>,
    pub check_received_with_virus_total: Option<bool>,
    pub text_format: Option<crate::text_format::TextFormat>,
    pub capture_tool: Option<crate::capture_tools::CaptureTool>,
    /// An empty string goes back to the tool's own folder.
    pub capture_folder: Option<String>,
    pub after_capture: Option<crate::captures::AfterCapture>,
    pub capture_delay: Option<u32>,
    pub keep_captures_days: Option<u32>,
    pub check_sensitive_info: Option<bool>,
    pub check_links_daily: Option<bool>,
    pub keep_panel_ready: Option<bool>,
    /// An empty string is Automatic.
    pub transcript_language: Option<String>,
    pub recording: Option<crate::recording::RecordingSettings>,
    /// An empty string (or "standard") is the standard view.
    pub library_view: Option<String>,
}

/// The Library's layouts other than the standard one.
pub const LIBRARY_VIEWS: [&str; 12] = [
    "grid", "table", "wall", "timeline", "calendar", "board", "viewer", "columns", "collections", "overview", "storage", "photos",
];

/// Settings > Recording; one this version can't read is the defaults.
fn lenient_recording<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<crate::recording::RecordingSettings, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value::<crate::recording::RecordingSettings>(value).unwrap_or_default().sanitized())
}

/// "Capture with" in settings from before Aktar's own capture: the system's
/// tool, as those installs had.
fn legacy_capture_tool() -> crate::capture_tools::CaptureTool {
    crate::capture_tools::CaptureTool::System
}

impl Settings {
    /// Settings when there's no settings file: a new install's, with
    /// Aktar's own capture. An install that has destinations but never
    /// wrote its settings is an existing one and keeps the system's tool.
    pub fn for_first_launch(directory: &Path) -> Self {
        let mut settings = Settings::default();
        if directory.join("destinations.json").exists() {
            settings.capture_tool = legacy_capture_tool();
        }
        settings
    }
}

pub struct SettingsStore {
    path: PathBuf,
    settings: Mutex<Settings>,
}

impl SettingsStore {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("settings.json");
        let mut settings: Settings = match std::fs::read(&path).ok().and_then(|data| serde_json::from_slice(&data).ok()) {
            Some(settings) => settings,
            None => Settings::for_first_launch(directory),
        };
        if settings.local_api_port < 1024 {
            settings.local_api_port = DEFAULT_LOCAL_API_PORT;
        }
        if !crate::expiry::is_valid(settings.delete_after_days) {
            settings.delete_after_days = 0;
        }
        Self { path, settings: Mutex::new(settings) }
    }

    pub fn get(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn update(&self, change: impl FnOnce(&mut Settings)) -> Settings {
        let mut settings = self.settings.lock().unwrap();
        change(&mut settings);
        // Written under the lock, so two quick updates can't land on disk
        // in the wrong order.
        crate::util::write_json_atomically(&self.path, &*settings);
        settings.clone()
    }

    pub fn apply_patch(&self, patch: SettingsPatch) -> Settings {
        self.update(|settings| {
            if let Some(value) = patch.output_mode {
                settings.output_mode = value;
            }
            if let Some(value) = patch.custom_template {
                settings.custom_template = value;
            }
            if let Some(value) = patch.show_notification {
                settings.show_notification = value;
            }
            if let Some(value) = patch.close_panel_after_upload {
                settings.close_panel_after_upload = value;
            }
            if let Some(value) = patch.reuse_duplicate_links {
                settings.reuse_duplicate_links = value;
            }
            if let Some(value) = patch.copy_link_right_away {
                settings.copy_link_right_away = value;
            }
            if let Some(value) = patch.shift_copied_link {
                settings.shift_copied_link = Some(value);
            }
            if let Some(value) = patch.auto_check_updates {
                settings.auto_check_updates = value;
            }
            if let Some(value) = patch.auto_install_updates {
                settings.auto_install_updates = value;
            }
            if let Some(value) = patch.capture_tool.filter(|tool| tool.is_on_this_platform()) {
                settings.capture_tool = value;
            }
            if let Some(value) = patch.after_capture {
                settings.after_capture = value;
            }
            if let Some(value) = patch.capture_delay.filter(|delay| crate::captures::DELAYS.contains(delay)) {
                settings.capture_delay = value;
            }
            if let Some(value) = patch.keep_captures_days.filter(|days| crate::captures::KEEP_DAYS.contains(days)) {
                settings.keep_captures_days = value;
            }
            if let Some(value) = patch.recording {
                settings.recording = value.sanitized();
            }
            if let Some(value) = patch.check_sensitive_info {
                settings.check_sensitive_info = value;
            }
            if let Some(value) = patch.check_links_daily {
                settings.check_links_daily = value;
            }
            if let Some(value) = patch.keep_panel_ready {
                settings.keep_panel_ready = value;
            }
            if let Some(value) = patch.transcript_language {
                settings.transcript_language = Some(value).filter(|code| crate::transcripts::languages::is_supported(code));
            }
            if let Some(value) = patch.capture_folder {
                settings.capture_folder = Some(value).filter(|folder| !folder.trim().is_empty());
            }
            if let Some(value) = patch.search_text_in_images {
                settings.search_text_in_images = value;
            }
            if let Some(value) = patch.check_received_with_virus_total {
                settings.check_received_with_virus_total = value;
            }
            if let Some(value) = patch.text_format {
                settings.text_format = value;
            }
            if let Some(value) = patch.library_view {
                settings.library_view = LIBRARY_VIEWS.contains(&value.as_str()).then_some(value);
            }
            if let Some(value) = patch.delete_after_days.filter(|days| *days == 0 || crate::expiry::is_valid(*days)) {
                settings.delete_after_days = value;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_settings_reuse_links_and_have_no_rename_shortcut() {
        let settings: Settings = serde_json::from_str(r#"{"outputMode":"url","shortcut":"Ctrl+Shift+Alt+KeyU"}"#).unwrap();
        assert!(settings.reuse_duplicate_links);
        assert_eq!(settings.rename_shortcut, None);
        assert_eq!(settings.shortcut.as_deref(), Some(DEFAULT_SHORTCUT));
        // Settings from before instant links copy them right away, and
        // have none of the newer shortcuts.
        assert!(settings.copy_link_right_away);
        assert_eq!(settings.paste_shortcut, None);
        assert_eq!(settings.capture_shortcut, None);
        assert_eq!(settings.undo_shortcut, None);
        // The access log is on for settings from before it.
        assert!(settings.keep_access_log);
        // Installs from before Aktar's own capture keep the system's tool.
        assert_eq!(settings.capture_tool, crate::capture_tools::CaptureTool::System);
        assert_eq!(settings.after_capture, crate::captures::AfterCapture::Upload);
        assert_eq!(settings.keep_captures_days, 30);
        assert!(settings.check_sensitive_info);
        assert!(settings.check_links_daily);
        // The panel is released when hidden unless the user keeps it.
        assert!(!settings.keep_panel_ready);
        assert_eq!(settings.capture_delay, 0);
        // Settings from before screen recording record as on the Mac.
        assert_eq!(settings.recording, crate::recording::RecordingSettings::default());
        assert_eq!(settings.record_shortcut, None);
        let odd: Settings = serde_json::from_str(r#"{"recording":"loud"}"#).unwrap();
        assert_eq!(odd.recording, crate::recording::RecordingSettings::default());
    }

    #[test]
    fn a_new_install_captures_with_aktar() {
        let directory = std::env::temp_dir().join(format!("aktar-settings-test-{}", crate::util::new_id()));
        std::fs::create_dir_all(&directory).unwrap();
        assert_eq!(SettingsStore::load(&directory).get().capture_tool, crate::capture_tools::CaptureTool::Aktar);
        // Destinations but no settings file: an existing install.
        std::fs::write(directory.join("destinations.json"), "[]").unwrap();
        assert_eq!(SettingsStore::load(&directory).get().capture_tool, crate::capture_tools::CaptureTool::System);
        // A value that was written stays.
        std::fs::write(directory.join("settings.json"), r#"{"captureTool":"aktar"}"#).unwrap();
        assert_eq!(SettingsStore::load(&directory).get().capture_tool, crate::capture_tools::CaptureTool::Aktar);
        let _ = std::fs::remove_dir_all(&directory);
    }
}
