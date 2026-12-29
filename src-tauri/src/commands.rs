//! Everything the windows can ask of the app. Storage, credentials, and the
//! clipboard are only reachable through these, never through general
//! purpose plugin APIs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_opener::OpenerExt;

use crate::core::{events, SharedCore};
use crate::credentials::{self, StorageCredentials};
use crate::destinations::DestinationConfig;
use crate::expiry::{self, FormRules, RulesCheck};
use crate::history::UploadRecord;
use crate::library::gallery_keeper::LostFile;
use crate::local_api::{self, LocalApiState};
use crate::settings::{Settings, SettingsPatch};
use crate::storage::{Backend, BucketListing, BucketObject, ConnectionResult, StorageError};
use crate::transfer::{self, TransferError};
use crate::updater::{self, UpdateStatus};
use crate::uploads::{self, JobSnapshot, NameRequest, UploadInput};
use crate::watched::engine::Now;
use crate::watched::model::{Hook, WatchedFolder};
use crate::windows::AppWindow;
use crate::thumbnails::{self, ThumbnailMode};
use crate::{bucket, cloudflare_setup, i18n, panel, t};

type Core<'a> = State<'a, SharedCore>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    version: String,
    language: String,
    region_locale: Option<String>,
    /// Installed from the Microsoft Store, which handles updates.
    packaged: bool,
    /// Kept up to date by Aktar's own updater (see `package::updates_itself`).
    updates_itself: bool,
    language_override: Option<String>,
    languages: Vec<(String, String)>,
    /// A Wayland session, where an app can't have global shortcuts: the
    /// user binds system shortcuts to `launch_command --capture` instead.
    wayland: bool,
    /// The command that starts this copy, for those system shortcuts.
    launch_command: Option<String>,
}

/// Settings > General on Wayland: the desktop's own keyboard shortcut
/// settings, where the user binds `aktar --capture` and the like.
#[tauri::command]
pub fn open_shortcut_settings() -> Result<(), String> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_lowercase();
    let candidates: &[(&str, &[&str])] = if desktop.contains("kde") {
        &[("systemsettings", &["kcm_keys"]), ("kcmshell6", &["kcm_keys"]), ("kcmshell5", &["kcm_keys"])]
    } else {
        &[("gnome-control-center", &["keyboard"]), ("systemsettings", &["kcm_keys"])]
    };
    for (program, args) in candidates {
        if std::process::Command::new(program).args(*args).spawn().is_ok() {
            return Ok(());
        }
    }
    Err(t!("Couldn’t open the keyboard settings. Open your desktop’s settings and look for Keyboard Shortcuts.").to_string())
}

#[tauri::command]
pub fn app_info(core: Core) -> AppInfo {
    AppInfo {
        version: core.app.package_info().version.to_string(),
        language: i18n::current(),
        region_locale: crate::system::region_locale(),
        packaged: crate::package::is_packaged(),
        updates_itself: crate::package::updates_itself(),
        language_override: core.settings.get().language,
        languages: i18n::SUPPORTED.iter().map(|(code, name)| (code.to_string(), name.to_string())).collect(),
        #[cfg(target_os = "linux")]
        wayland: crate::linux::is_wayland(),
        #[cfg(not(target_os = "linux"))]
        wayland: false,
        #[cfg(target_os = "linux")]
        launch_command: crate::linux::launch_command().map(|path| path.to_string_lossy().into_owned()),
        #[cfg(not(target_os = "linux"))]
        launch_command: None,
    }
}

/// The screenshot tools Capture can use here, and which are installed.
/// Looking for them touches the disk (and, for ShareX, the registry).
#[tauri::command]
pub async fn capture_tools() -> Vec<crate::capture_tools::ToolStatus> {
    tauri::async_runtime::spawn_blocking(crate::capture_tools::statuses).await.unwrap_or_default()
}

// MARK: - Destinations

#[tauri::command]
pub fn list_destinations(core: Core) -> Vec<crate::destinations::DestinationView> {
    core.destinations.all().into_iter().map(Into::into).collect()
}

/// Every preset with its kind and what it can do, for the destination
/// form: it shows the fields and controls of the preset being picked.
#[tauri::command]
pub fn storage_presets() -> Vec<crate::destinations::PresetInfo> {
    crate::destinations::preset_infos()
}

/// Why a folder can't be a Folder destination, or None: it has to be an
/// absolute path, and neither inside a watched folder nor holding one
/// (Aktar would upload its own uploads again).
#[tauri::command]
pub fn local_folder_problem(core: Core, path: String, destination_id: Option<String>) -> Option<String> {
    let _ = destination_id;
    let folder = match crate::storage::local::folder_path(&path) {
        Ok(folder) => folder,
        Err(error) => return Some(error.to_string()),
    };
    let watched: Vec<std::path::PathBuf> = core.watched.engine.store.get().folders.into_iter().map(|folder| folder.path).collect();
    crate::storage::local::overlaps_watched_folder(&folder, &watched).then(|| t!("Aktar would upload its own uploads again."))
}

/// "Choose Folder…" for a Folder destination: its path, or None when the
/// dialog was cancelled.
#[tauri::command]
pub async fn choose_local_folder(app: tauri::AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |folder| {
        let _ = sender.send(folder);
    });
    let folder = receiver.await.ok().flatten()?;
    folder.into_path().ok().map(|path| path.to_string_lossy().into_owned())
}

/// Whether "Sign in with pCloud" can work in this build (Aktar's pCloud
/// app id is set).
#[tauri::command]
pub fn pcloud_configured() -> bool {
    crate::storage::pcloud::is_configured()
}

/// "Sign in with pCloud": opens pCloud's page in the browser. Its answer
/// comes back as aktar://pcloud (see `deeplink`), which hands the token to
/// the windows as the "pcloud-signed-in" event.
#[tauri::command]
pub fn pcloud_sign_in(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let state = crate::deeplink::start_pcloud_sign_in();
    let url = crate::storage::pcloud::authorize_url(&state).ok_or_else(|| t!("Not configured in this build"))?;
    app.opener().open_url(url, None::<&str>).map_err(|error| error.to_string())
}

/// The link of a file in the bucket view, for kinds whose links aren't
/// made from the key (a Nextcloud share, a pCloud link, a local file).
#[tauri::command]
pub async fn bucket_link(core: Core<'_>, destination_id: String, key: String) -> Result<String, String> {
    crate::bucket::check_existing_key(&key)?;
    let destination = core.destinations.find(Some(&destination_id)).filter(|destination| destination.id == destination_id).ok_or_else(|| t!("No destination to upload to. Add one in Settings."))?;
    let credentials = credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    storage.link(&key).await.map(|link| link.url).map_err(|error| error.to_string())
}

/// What to fill in when a new destination has no credentials yet.
fn missing_credentials(config: &DestinationConfig) -> String {
    use crate::destinations::StorageKind;
    match config.kind() {
        StorageKind::S3 => t!("Enter an Access Key ID and Secret Access Key."),
        StorageKind::Sftp | StorageKind::Scp => t!("Enter a user name and a password or private key."),
        StorageKind::Webdav | StorageKind::Ftp => t!("Enter a user name and password."),
        StorageKind::Pcloud => t!("Sign in with pCloud."),
        StorageKind::Immich => t!("Enter the API key."),
        // Never: a custom uploader may have no token, a folder has nothing.
        StorageKind::Http | StorageKind::Github | StorageKind::Local => t!("Enter the token."),
    }
}

/// `filled` for the destination's kind: a custom uploader, GitHub, Immich
/// and pCloud have only a token (the secret), and a folder nothing; a
/// required token that's empty is none. The windows send none to keep the
/// saved one.
fn filled_for(config: &DestinationConfig, credentials: Option<StorageCredentials>) -> Option<StorageCredentials> {
    use crate::destinations::CredentialStyle;
    match config.kind().credentials() {
        CredentialStyle::UserAndSecret => filled(credentials),
        CredentialStyle::Token { required } => credentials
            .map(|c| StorageCredentials { access_key_id: String::new(), secret_access_key: c.secret_access_key.trim().to_string(), ..Default::default() })
            .filter(|c| !required || !c.secret_access_key.is_empty()),
        CredentialStyle::None => Some(StorageCredentials::default()),
    }
}

/// The empty credentials a kind that may have none starts with: a custom
/// uploader without a token, a folder.
fn default_credentials(config: &DestinationConfig) -> Option<StorageCredentials> {
    use crate::destinations::CredentialStyle;
    matches!(config.kind().credentials(), CredentialStyle::Token { required: false } | CredentialStyle::None).then(StorageCredentials::default)
}

fn filled(credentials: Option<StorageCredentials>) -> Option<StorageCredentials> {
    credentials.filter(|c| !c.access_key_id.trim().is_empty() && !c.secret_access_key.is_empty()).map(|c| {
        StorageCredentials {
            access_key_id: c.access_key_id.trim().to_string(),
            secret_access_key: c.secret_access_key.trim().to_string(),
            session_token: c.session_token.filter(|token| !token.trim().is_empty()),
            cloudflare_token: None,
            short_link_token: None,
            // As typed: a passphrase may start or end with a space.
            key_passphrase: c.key_passphrase.filter(|passphrase| !passphrase.is_empty()),
        }
    })
}

/// "Choose Key File…" for an SFTP destination: the private key's text, or
/// None when the dialog was cancelled. The file itself isn't kept.
#[tauri::command]
pub async fn read_private_key_file(window: tauri::WebviewWindow) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window.dialog().file().set_parent(&window).set_title(t!("Choose a private key file")).pick_file(move |path| {
        let _ = sender.send(path);
    });
    let Some(path) = receiver.await.ok().flatten() else { return Ok(None) };
    let path = path.into_path().map_err(|error| error.to_string())?;
    let not_a_key = || t!("This file isn’t a private key. Pick the key itself (such as id_ed25519), not the .pub file.");
    let metadata = std::fs::metadata(&path).map_err(|error| error.to_string())?;
    if metadata.len() > 64 * 1024 {
        return Err(not_a_key());
    }
    let text = std::fs::read_to_string(&path).map_err(|_| not_a_key())?;
    if !crate::storage::sftp::is_private_key(&text) {
        return Err(not_a_key());
    }
    Ok(Some(text.trim().to_string()))
}

/// "Choose Image..." for a watermark logo: a PNG or JPEG, read and made
/// into the PNG that's kept (base64), or None when the dialog was
/// cancelled. Nothing is saved until the destination is.
#[tauri::command]
pub async fn pick_watermark_logo(window: tauri::WebviewWindow) -> Result<Option<String>, String> {
    use base64::Engine as _;
    use tauri_plugin_dialog::DialogExt;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window.dialog().file().set_parent(&window).add_filter("PNG, JPEG", &["png", "jpg", "jpeg"]).pick_file(move |path| {
        let _ = sender.send(path);
    });
    let Some(path) = receiver.await.ok().flatten() else { return Ok(None) };
    let unreadable = || t!("That image couldn't be read. Choose a PNG or JPEG.");
    let path = path.into_path().map_err(|_| unreadable())?;
    let png = tauri::async_runtime::spawn_blocking(move || {
        let too_big = std::fs::metadata(&path).map_or(true, |metadata| metadata.len() > crate::image_processing::MAX_SOURCE_BYTES);
        if too_big {
            return Err(unreadable());
        }
        let data = std::fs::read(&path).map_err(|_| unreadable())?;
        crate::watermark::normalized_logo(&data)
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(Some(base64::engine::general_purpose::STANDARD.encode(png)))
}

/// The watermark logo kept for a destination (base64 PNG), for the form.
#[tauri::command]
pub fn watermark_logo(core: Core, id: String) -> Option<String> {
    use base64::Engine as _;
    let folder = crate::watermark::data_dir(&core.app)?;
    let data = std::fs::read(crate::watermark::logo_path(&folder, &id)?).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(data))
}

/// Adds a destination (when `config.id` is empty) or updates one. Leaving
/// the credential fields empty while editing keeps the stored ones.
///
/// `rules` is what the form found out about the lifecycle rules while it
/// was open, recorded under the destination's ID. When nothing was checked
/// there, a status that was true of another bucket or key no longer
/// applies, so it's reset to not active.
///
/// `cloudflare_token`: none keeps the stored one, an empty one removes it.
/// A destination saved without a Cloudflare zone ID loses its token.
///
/// `short_link_token`: the one typed in Short Links; without one the saved
/// token stays while the provider does, and none is kept with short links
/// off.
///
/// `watermark_logo`: a logo from `pick_watermark_logo` (base64 PNG) to keep
/// for this destination, an empty one removes it, none leaves it as it is.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn save_destination(
    core: Core,
    mut config: DestinationConfig,
    credentials: Option<StorageCredentials>,
    rules: Option<FormRules>,
    delete_old_thumbnails: Option<bool>,
    cloudflare_token: Option<String>,
    short_link_token: Option<String>,
    watermark_logo: Option<String>,
) -> Result<DestinationConfig, String> {
    // Checked before anything is saved; it comes from the window.
    let watermark_logo = match watermark_logo {
        None => None,
        Some(logo) if logo.is_empty() => Some(None),
        Some(logo) => {
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD
                .decode(logo)
                .map_err(|_| t!("That image couldn't be read. Choose a PNG or JPEG."))?;
            Some(Some(crate::watermark::normalized_logo(&data)?))
        }
    };
    let is_new = config.id.is_empty();
    if is_new {
        config.id = crate::util::new_id();
    }
    check_destination_hooks(&core, &config)?;
    // Aktar Edge is set up, changed and removed by its own commands
    // (`edge::commands`), never by the form.
    config.edge = if is_new { None } else { core.destinations.find(Some(&config.id)).filter(|saved| saved.id == config.id).and_then(|saved| saved.edge) };
    config.sanitize();
    let saved_provider = (!is_new).then(|| short_link_provider_with_token(&core, &config.id)).flatten();
    // Read before saving replaces them: the old folder may be in another
    // bucket, with other keys.
    let cleanup = delete_old_thumbnails
        .unwrap_or(false)
        .then(|| old_thumbnail_prefix(&core, &config))
        .flatten()
        .and_then(|(saved, prefix)| credentials::load(&saved.id).ok().map(|keys| (saved, prefix, keys)));
    let saved = store_destination(&core, config, credentials, rules, is_new)?;
    if let Some(logo) = watermark_logo {
        let folder = crate::watermark::data_dir(&core.app).ok_or("No data folder")?;
        crate::watermark::store_logo(&folder, &saved.id, logo.as_deref())?;
    }
    // Without a zone ID the token has nothing to purge, so it goes too.
    let token = if saved.cloudflare_zone_id.is_none() { Some(String::new()) } else { cloudflare_token };
    if let Some(token) = token {
        let mut keys = credentials::load(&saved.id).map_err(|error| error.to_string())?;
        let token = Some(token.trim().to_string()).filter(|token| !token.is_empty());
        if keys.cloudflare_token != token {
            keys.cloudflare_token = token;
            credentials::save(&keys, &saved.id).map_err(|error| error.to_string())?;
        }
    }
    let typed = short_link_token.map(|token| token.trim().to_string()).filter(|token| !token.is_empty());
    let short_link_token = match &saved.short_links {
        None => None,
        Some(_) if typed.is_some() => typed,
        Some(settings) if saved_provider.as_deref() == Some(settings.provider_id.as_str()) => {
            credentials::load(&saved.id).ok().and_then(|keys| keys.short_link_token)
        }
        Some(_) => None,
    };
    match credentials::load(&saved.id) {
        Ok(mut keys) if keys.short_link_token != short_link_token => {
            keys.short_link_token = short_link_token;
            credentials::save(&keys, &saved.id).map_err(|error| error.to_string())?;
        }
        Ok(_) => {}
        // Nothing to keep it with; a token typed here has to be.
        Err(error) if short_link_token.is_some() => return Err(error.to_string()),
        Err(_) => {}
    }
    if let Some((old, prefix, keys)) = cleanup {
        let core = core.inner().clone();
        tauri::async_runtime::spawn(async move {
            let name = old.name.clone();
            let deleted = match crate::storage::backend(&old, &keys) {
                Ok(storage) => thumbnails::bucket::delete_all(&storage, &prefix).await,
                Err(error) => Err(error),
            };
            match deleted {
                Ok(()) => uploads::show_notification(&core, &t!("Deleted the thumbnails of {0} from the bucket", name), ""),
                Err(error) => uploads::show_notification(
                    &core,
                    &t!("Couldn't delete the thumbnails of {0} from the bucket", name),
                    &error.to_string(),
                ),
            }
        });
    }
    Ok(saved)
}

/// Adds `config` under its own ID when `is_new`, or updates the one with
/// that ID.
fn store_destination(
    core: &Core,
    config: DestinationConfig,
    credentials: Option<StorageCredentials>,
    rules: Option<FormRules>,
    is_new: bool,
) -> Result<DestinationConfig, String> {
    if config.kind() == crate::destinations::StorageKind::Http {
        let mut checked = config.clone();
        checked.sanitize();
        if let Some(problem) = crate::custom_uploader::commands::problem_of(&checked.endpoint, checked.http_uploader.as_ref()) {
            return Err(problem);
        }
    }
    if config.kind() == crate::destinations::StorageKind::Local {
        if let Some(problem) = local_folder_problem(core.clone(), config.endpoint.clone(), Some(config.id.clone())) {
            return Err(problem);
        }
    }
    let credentials = filled_for(&config, credentials);
    // A result about another bucket (the connection fields were edited
    // after the check) says nothing about this one.
    let rules = match rules.unwrap_or_default() {
        FormRules::Checked { connection: Some(connection), .. } if !connection.is_for(&config) => FormRules::NotChecked,
        rules => rules,
    };
    let reconnected = !is_new && !is_saved_connection(core, &config, credentials.as_ref());
    if is_new {
        // A new custom uploader without a token has an empty one.
        let credentials = credentials.or_else(|| default_credentials(&config));
        let Some(credentials) = credentials else {
            return Err(missing_credentials(&config));
        };
        credentials::save(&credentials, &config.id).map_err(|error| error.to_string())?;
        core.destinations.add(config.clone());
    } else {
        if let Some(mut credentials) = credentials {
            // New keys keep the tokens saved with the old ones.
            let saved = credentials::load(&config.id).ok();
            credentials.cloudflare_token = saved.as_ref().and_then(|keys| keys.cloudflare_token.clone());
            credentials.short_link_token = saved.and_then(|keys| keys.short_link_token);
            credentials::save(&credentials, &config.id).map_err(|error| error.to_string())?;
        }
        let old = core.destinations.find(Some(&config.id)).filter(|saved| saved.id == config.id);
        core.destinations.update(config.clone());
        if let (Some(old), Some(new)) = (old, core.destinations.find(Some(&config.id))) {
            destination_updated(core, &old, &new);
        }
    }
    match rules {
        FormRules::Checked { check, .. } => expiry::record(core, &config.id, check),
        // Rows from the old bucket shouldn't expire against the new one.
        FormRules::NotChecked if reconnected => expiry::record(core, &config.id, None),
        FormRules::NotChecked => {}
    }
    // The trash rule goes in next to the expiry rules (`trash`).
    if let Some(saved) = core.destinations.find(Some(&config.id)).filter(|saved| saved.id == config.id) {
        crate::trash::set_up_rule_in_background(core, &saved);
    }
    core.notify(events::DESTINATIONS_CHANGED);
    Ok(config)
}

/// Refuses "After Upload" hooks the windows made up: a script that wasn't
/// picked in Aktar's own dialog (or saved with this destination before,
/// exactly as it is), and a webhook that would send the upload's details
/// over plain http:// across the internet.
fn check_destination_hooks(core: &SharedCore, config: &DestinationConfig) -> Result<(), String> {
    let saved = core.destinations.find(Some(&config.id)).filter(|saved| saved.id == config.id).and_then(|saved| saved.hooks).unwrap_or_default();
    for hook in config.hooks.iter().flatten() {
        match hook.kind {
            crate::watched::model::HookKind::Webhook => crate::watched::check_webhook_url(&hook.target)?,
            crate::watched::model::HookKind::Script => {
                let known = saved.iter().any(|saved| saved.id == hook.id && saved.kind == hook.kind && saved.target == hook.target);
                if !known && !crate::watched::is_picked_script(core, hook) {
                    return Err(t!("Pick the script with “Add Script…”."));
                }
            }
        }
    }
    Ok(())
}

/// The provider whose short link token is saved with the destination's
/// keys, for the form (which never sees the token itself): a token typed
/// for another provider replaces it.
#[tauri::command]
pub fn saved_short_link_provider(core: Core, id: String) -> Option<String> {
    short_link_provider_with_token(&core, &id)
}

fn short_link_provider_with_token(core: &SharedCore, id: &str) -> Option<String> {
    let provider = core.destinations.find(Some(id)).filter(|saved| saved.id == id)?.short_links?.provider_id;
    credentials::load(id).ok()?.short_link_token.filter(|token| !token.is_empty())?;
    Some(provider)
}

/// Whether the destination has a Cloudflare token saved with its keys, for
/// the form (which never sees the token itself).
#[tauri::command]
pub fn has_cloudflare_token(id: String) -> bool {
    credentials::load(&id).is_ok_and(|keys| keys.cloudflare_token.is_some_and(|token| !token.is_empty()))
}

/// "Check" next to the Cloudflare token: the one typed, or the saved one.
#[tauri::command]
pub async fn check_cloudflare_token(destination_id: Option<String>, token: Option<String>) -> Result<(), String> {
    let token = token
        .filter(|token| !token.trim().is_empty())
        .or_else(|| destination_id.and_then(|id| credentials::load(&id).ok()).and_then(|keys| keys.cloudflare_token))
        .unwrap_or_default();
    crate::cloudflare::verify(&token).await
}

/// "Test" on a destination's hook: a made-up upload.
#[tauri::command]
pub async fn test_destination_hook(core: Core<'_>, destination: DestinationConfig, hook: Hook) -> Result<(), String> {
    let config = DestinationConfig { hooks: Some(vec![hook.clone()]), ..destination };
    check_destination_hooks(&core, &config)?;
    crate::destination_hooks::test(&core, &config, &hook).await
}

/// A destination's own "Upload clipboard to this destination" shortcut.
#[tauri::command]
pub fn set_destination_shortcut(app: AppHandle, core: Core, id: String, accelerator: Option<String>) -> Result<(), String> {
    crate::hotkey::set_destination(&app, &id, accelerator.as_deref())?;
    core.notify(events::SETTINGS_CHANGED);
    Ok(())
}

/// Under the panel's destination picker: where files go when a destination
/// other than the default claims them ("Images go to Screenshots").
#[tauri::command]
pub fn routing_hints(core: Core) -> Vec<String> {
    let default = core.destinations.default_destination().map(|destination| destination.id);
    crate::routing::hints(&core.destinations.all(), default.as_deref())
}

/// Thumbnails turned off: the ones made for this destination go, here and
/// in the bucket view's cache. Pointed at another bucket: what was made
/// from the old one's files no longer applies. (Thumbnails saved in the
/// bucket are left there; the form asks about those.)
fn destination_updated(core: &SharedCore, old: &DestinationConfig, new: &DestinationConfig) {
    let off = new.thumbnail_mode() == ThumbnailMode::Off;
    if off && old.thumbnail_mode() != ThumbnailMode::Off {
        core.history.remove_thumbnails(&new.id);
        core.notify(events::HISTORY_CHANGED);
    }
    if off
        || !thumbnails::same_bucket(old, new)
        || old.thumbnail_mode() != new.thumbnail_mode()
        || old.bucket_thumbnail_prefix() != new.bucket_thumbnail_prefix()
    {
        thumbnails::remote::forget_destination(core, &new.id);
    }
}

/// Whether `config` reaches the same bucket with the same keys as the
/// saved destination with its ID, so a lifecycle rules result obtained
/// with it is true of that destination.
fn is_saved_connection(core: &Core, config: &DestinationConfig, credentials: Option<&StorageCredentials>) -> bool {
    let Some(saved) = core.destinations.find(Some(&config.id)).filter(|saved| saved.id == config.id) else {
        return false;
    };
    let same_keys = match credentials {
        None => true,
        Some(entered) => credentials::load(&config.id).is_ok_and(|stored| {
            stored.access_key_id == entered.access_key_id && stored.secret_access_key == entered.secret_access_key
        }),
    };
    same_keys
        && saved.endpoint.trim() == config.endpoint.trim()
        && saved.bucket.trim() == config.bucket.trim()
        && saved.region.trim() == config.region.trim()
}

/// A copy under a new ID with the same keys, as a starting point for
/// another upload profile on the same bucket.
#[tauri::command]
pub fn duplicate_destination(core: Core, id: String) -> Result<DestinationConfig, String> {
    let original = core
        .destinations
        .find(Some(&id))
        .filter(|destination| destination.id == id)
        .ok_or_else(|| t!("No destination to upload to. Add one in Settings."))?;
    let credentials = credentials::load(&original.id).map_err(|error| error.to_string())?;
    let copy = DestinationConfig {
        id: crate::util::new_id(),
        name: t!("{0} Copy", original.name),
        is_default: false,
        // Its edge key is the original's; the copy sets up its own.
        edge: None,
        ..original.clone()
    };
    credentials::save(&credentials, &copy.id).map_err(|error| error.to_string())?;
    // Same bucket, same rules.
    if let Some(check) = expiry::cached(&core, &original.id) {
        expiry::record(&core, &copy.id, Some(check));
    }
    crate::trash::set_up_rule_in_background(&core, &copy);
    core.destinations.add(copy.clone());
    core.notify(events::DESTINATIONS_CHANGED);
    Ok(copy)
}

// MARK: - Transfer to another device

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferShare {
    link: String,
    /// "XXXX-XXXX-XXXX", shown next to the QR code and never part of the link.
    code: String,
}

/// "Share to Another Device": a fresh code and link for the destination,
/// with its keys from Credential Manager. Nothing is kept: closing the
/// window forgets the code.
#[tauri::command]
pub async fn create_transfer(core: Core<'_>, destination_id: String, include_sync: Option<bool>) -> Result<TransferShare, String> {
    let destination = core
        .destinations
        .find(Some(&destination_id))
        .filter(|destination| destination.id == destination_id)
        .ok_or_else(|| t!("No destination to upload to. Add one in Settings."))?;
    let custom_template = Some(core.settings.get().custom_template);
    // Include History Sync: the derived key, never the passphrase.
    let sync = include_sync.unwrap_or(false).then(|| crate::sync::grant_for(&core, &destination.id)).flatten();
    tauri::async_runtime::spawn_blocking(move || {
        let credentials = credentials::load(&destination.id).map_err(|error| error.to_string())?;
        let edge_key = destination.edge.as_ref().and_then(|_| credentials::load_edge_key(&destination.id));
        let payload = transfer::TransferPayload { destination, credentials, custom_template, sync, edge_key };
        let code = transfer::generate_code();
        let link = transfer::seal(&payload, &code)?;
        Ok(TransferShare { link, code: transfer::display_code(&code) })
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Whether a pasted or scanned link can be opened, before the code is
/// asked for.
#[tauri::command]
pub fn check_transfer_link(link: String) -> Result<(), TransferError> {
    transfer::envelope(&link).map(|_| ())
}

/// The destination and keys in a transfer link. Nothing is saved:
/// `import_destination` saves them once the code was right.
#[tauri::command]
pub async fn open_transfer(link: String, code: String) -> Result<transfer::TransferPayload, TransferError> {
    tauri::async_runtime::spawn_blocking(move || transfer::open(&link, &code))
        .await
        .map_err(|_| TransferError::NotTransfer)?
}

/// "Import from Another Device", once the code was right: adds the
/// destination under the ID it had on the other device, or updates the one
/// here with that ID ("Update Existing"), keys included. "Add as Copy"
/// sends a new ID. The app-level template comes along for a destination
/// that copies with it, unless this app's own was already changed.
/// Returns the destination as saved, default flag included.
#[tauri::command]
pub fn import_destination(
    core: Core,
    mut config: DestinationConfig,
    credentials: StorageCredentials,
    custom_template: Option<String>,
    edge_key: Option<String>,
) -> Result<DestinationConfig, String> {
    let Ok(id) = uuid::Uuid::parse_str(config.id.trim()) else {
        return Err(t!("This isn’t an Aktar transfer link."));
    };
    config.id = id.hyphenated().to_string().to_uppercase();
    let existing = core.destinations.find(Some(&config.id)).filter(|existing| existing.id.eq_ignore_ascii_case(&config.id));
    if let Some(existing) = &existing {
        config.id = existing.id.clone();
    }
    // A transfer never carries scripts (`transfer::hooks`), but this
    // command takes the destination from the window: the same check as a
    // save.
    check_destination_hooks(&core, &config)?;
    let custom = config.output_mode == Some(crate::output::OutputMode::Custom);
    config.sanitize();
    // The tokens come along with the keys: a short link token only with the
    // short link settings it's for.
    let cloudflare_token = credentials.cloudflare_token.clone().filter(|token| !token.trim().is_empty());
    let short_link_token = credentials.short_link_token.clone().filter(|token| !token.trim().is_empty() && config.short_links.is_some());
    let saved = store_destination(&core, config, Some(credentials), None, existing.is_none())?;
    let mut keys = credentials::load(&saved.id).map_err(|error| error.to_string())?;
    if keys.cloudflare_token != cloudflare_token || keys.short_link_token != short_link_token {
        keys.cloudflare_token = cloudflare_token;
        keys.short_link_token = short_link_token;
        credentials::save(&keys, &saved.id).map_err(|error| error.to_string())?;
    }
    // Aktar Edge's key comes with its Edge; without Edge none is kept.
    let edge = core.destinations.find(Some(&saved.id)).and_then(|stored| stored.edge);
    match edge_key.filter(|key| crate::edge::is_edge_key(key)) {
        Some(key) if edge.is_some() => credentials::save_edge_key(&saved.id, &key).map_err(|error| error.to_string())?,
        _ if edge.is_none() => {
            let _ = credentials::delete_edge_key(&saved.id);
        }
        _ => {}
    }
    if let Some(template) = custom_template.filter(|template| custom && !template.is_empty()) {
        if core.settings.get().custom_template == Settings::default().custom_template {
            core.settings.update(|settings| settings.custom_template = template);
            core.notify(events::SETTINGS_CHANGED);
        }
    }
    Ok(core.destinations.find(Some(&saved.id)).unwrap_or(saved))
}

// MARK: - Set Up Cloudflare R2

/// "Open Cloudflare": the token page with the permissions filled in.
#[tauri::command]
pub fn open_cloudflare_token_page(app: AppHandle, edge: Option<bool>) -> Result<(), String> {
    // "Also set up Aktar Edge": the Edge template, a superset of R2's.
    let url = if edge.unwrap_or(false) { crate::edge::installer::token_url() } else { cloudflare_setup::token_url() };
    app.opener().open_url(url, None::<&str>).map_err(|error| error.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareToken {
    /// Also the S3 access key ID.
    token_id: String,
    accounts: Vec<cloudflare_setup::Account>,
}

/// The pasted token's ID and the accounts it can see.
#[tauri::command]
pub async fn cloudflare_check_token(token: String) -> Result<CloudflareToken, String> {
    let token_id = cloudflare_setup::verify(&token).await?;
    let accounts = cloudflare_setup::accounts(&token).await?;
    if accounts.is_empty() {
        return Err(t!("This token can’t see any Cloudflare account. Create it with the button above, for all accounts."));
    }
    Ok(CloudflareToken { token_id, accounts })
}

#[derive(Serialize)]
pub struct CloudflareAccount {
    buckets: Vec<String>,
    zones: Vec<cloudflare_setup::Zone>,
}

/// An account's buckets and domains. Without its domains the r2.dev
/// address still works, so only the buckets can fail this.
#[tauri::command]
pub async fn cloudflare_account(token: String, account_id: String) -> Result<CloudflareAccount, String> {
    let (buckets, zones) = tokio::join!(
        cloudflare_setup::buckets(&account_id, &token),
        cloudflare_setup::zones(&account_id, &token),
    );
    Ok(CloudflareAccount { buckets: buckets?, zones: zones.unwrap_or_default() })
}

#[tauri::command]
pub async fn cloudflare_create_bucket(token: String, account_id: String, bucket: String) -> Result<(), String> {
    cloudflare_setup::create_bucket(&bucket, &account_id, &token).await
}

/// Turns on public links for the bucket: its r2.dev address, or `domain`
/// on `zone` (left as it is when it's already connected). Returns the
/// public base URL.
#[tauri::command]
pub async fn cloudflare_enable_public_links(
    token: String,
    account_id: String,
    bucket: String,
    zone: Option<cloudflare_setup::Zone>,
    domain: Option<String>,
) -> Result<String, String> {
    let (Some(zone), Some(domain)) = (zone, domain) else {
        return cloudflare_setup::enable_public_dev_url(&bucket, &account_id, &token).await;
    };
    let domain = domain.trim().to_ascii_lowercase();
    if !cloudflare_setup::is_valid_domain(&domain, &zone.name) {
        return Err(t!("Cloudflare refused the request."));
    }
    let connected = cloudflare_setup::custom_domains(&bucket, &account_id, &token).await?;
    if !connected.iter().any(|existing| existing.eq_ignore_ascii_case(&domain)) {
        cloudflare_setup::attach_domain(&domain, &zone, &bucket, &account_id, &token).await?;
    }
    Ok(format!("https://{domain}"))
}

/// Saves the set-up bucket as a normal R2 destination, with the keys made
/// from the token (the token itself isn't kept). Its auto-delete rules
/// aren't checked yet. Returns it as saved, default flag included.
/// `own_domain` says the links are on a domain of the user's own.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn cloudflare_save_destination(
    core: Core,
    token: String,
    token_id: String,
    account_id: String,
    bucket: String,
    public_base_url: String,
    name: String,
    own_domain: bool,
) -> Result<DestinationConfig, String> {
    let name = Some(name.trim()).filter(|name| !name.is_empty()).unwrap_or("Cloudflare R2");
    let config = cloudflare_setup::destination(name, account_id.trim(), bucket.trim(), &public_base_url, own_domain);
    let credentials = cloudflare_setup::credentials(token_id.trim(), token.trim());
    let saved = store_destination(&core, config, Some(credentials), None, true)?;
    Ok(core.destinations.find(Some(&saved.id)).unwrap_or(saved))
}

/// The panel's "Delete after" choice, kept per destination.
#[tauri::command]
pub fn set_destination_expiry(core: Core, id: String, days: u32) {
    core.destinations.modify(&id, |destination| destination.expiry_days = Some(days));
    core.notify(events::DESTINATIONS_CHANGED);
}

/// The panel's "Link" choice: the public URL (none) or a temporary link
/// valid this many seconds.
#[tauri::command]
pub fn set_destination_link(core: Core, id: String, seconds: Option<u64>) {
    core.destinations.modify(&id, |destination| {
        destination.temporary_link = seconds;
        // Aktar Edge's 30 days or 1 year gives way to the choice.
        if let Some(edge) = &mut destination.edge {
            edge.link_days = None;
        }
    });
    core.notify(events::DESTINATIONS_CHANGED);
}

#[tauri::command]
pub fn remove_destination(core: Core, id: String) {
    // Only a saved destination, by the ID it was saved with: the ID names
    // folders that are deleted below.
    let Some(id) = core.destinations.all().into_iter().map(|destination| destination.id).find(|saved| *saved == id) else {
        return;
    };
    let _ = crate::hotkey::set_destination(&core.app, &id, None);
    if let Some(destination) = core.destinations.find(Some(&id)) {
        crate::file_requests::close_for_destination(&core, &destination);
    }
    core.destinations.remove(&id);
    thumbnails::remote::forget_destination(&core, &id);
    expiry::record(&core, &id, None);
    crate::trash::record_rule(&core, &id, false);
    // Its galleries are forgotten (docs/library.md, 3.4), and so are its
    // Statistics price and count.
    core.history.library().forget_galleries_of(&id, crate::util::now_millis());
    core.settings.update(|settings| {
        settings.stats_price_overrides.remove(&id);
        settings.stats_bucket_counts.remove(&id);
    });
    if let Some(folder) = crate::watermark::data_dir(&core.app) {
        let _ = crate::watermark::store_logo(&folder, &id, None);
    }
    core.notify(events::DESTINATIONS_CHANGED);
}

#[tauri::command]
pub fn set_default_destination(core: Core, id: String) {
    core.destinations.set_default(&id);
    core.notify(events::DESTINATIONS_CHANGED);
}

/// Settings > Destinations > Use For: `kind` goes to the destination `id`
/// (taken off every other one), or to none, so the default takes it.
#[tauri::command]
pub fn set_kind_destination(core: Core, kind: crate::routing::FileKind, id: Option<String>) {
    for destination in core.destinations.all() {
        let has = destination.use_for.as_ref().is_some_and(|routing| routing.kinds.contains(&kind));
        let wants = id.as_deref() == Some(destination.id.as_str());
        if has == wants {
            continue;
        }
        core.destinations.modify(&destination.id, |destination| {
            let mut routing = destination.use_for.take().unwrap_or_default();
            if wants {
                routing.kinds.push(kind);
            } else {
                routing.kinds.retain(|existing| *existing != kind);
            }
            // `modify` sanitizes: kinds in order, empty routing dropped.
            destination.use_for = Some(routing);
        });
    }
    core.notify(events::DESTINATIONS_CHANGED);
}

#[tauri::command]
pub async fn test_connection(
    config: DestinationConfig,
    credentials: Option<StorageCredentials>,
) -> Result<ConnectionResult, String> {
    let credentials = match filled_for(&config, credentials) {
        Some(credentials) => credentials,
        None if !config.id.is_empty() => credentials::load(&config.id).map_err(|error| error.to_string())?,
        None => match default_credentials(&config) {
            Some(credentials) => credentials,
            None => return Err(missing_credentials(&config)),
        },
    };
    // A custom uploader is checked the way saving it would be.
    let mut config = config;
    if config.kind() == crate::destinations::StorageKind::Http {
        config.sanitize();
    }
    let storage = crate::storage::backend(&config, &credentials).map_err(|error| error.to_string())?;
    storage.test_connection().await.map_err(|error| error.to_string())
}

/// Whether the destination's lifecycle rules for expiring uploads were set
/// up, as of the last check. None when they haven't been checked yet.
#[tauri::command]
pub fn expiry_rules_status(core: Core, destination_id: String) -> Option<RulesCheck> {
    expiry::cached(&core, &destination_id)
}

/// The entered credentials, or the saved destination's.
pub(crate) fn credentials_for(config: &DestinationConfig, credentials: Option<StorageCredentials>) -> Result<StorageCredentials, String> {
    match filled_for(config, credentials) {
        Some(credentials) => Ok(credentials),
        None if !config.id.is_empty() => credentials::load(&config.id).map_err(|error| error.to_string()),
        None => Err(missing_credentials(config)),
    }
}

/// Installs the lifecycle rules for expiring uploads ("Set Up" in the
/// destination form, "Set Up Auto-Delete" in the panel), with the
/// credentials being entered or the saved ones. Once they're active, "Delete
/// after" applies to the destination. The result is recorded right away
/// only when it's true of the saved destination; the form records its own
/// when it's saved.
#[tauri::command]
pub async fn set_up_expiry_rules(
    core: Core<'_>,
    config: DestinationConfig,
    credentials: Option<StorageCredentials>,
) -> Result<RulesCheck, String> {
    let record = is_saved_connection(&core, &config, filled(credentials.clone()).as_ref());
    let credentials = credentials_for(&config, credentials)?;
    expiry::set_up(&core, config, credentials, record).await
}

/// The `tmp/{N}d/` folders that already hold files while their rule isn't
/// in place: setting the rules up would have the bucket delete those too,
/// so the windows ask first.
#[tauri::command]
pub async fn expiry_prefixes_in_use(
    config: DestinationConfig,
    credentials: Option<StorageCredentials>,
) -> Result<Vec<String>, String> {
    let credentials = credentials_for(&config, credentials)?;
    let storage = crate::storage::backend(&config, &credentials).map_err(|error| error.to_string())?;
    // Lifecycle rules are S3's; no other kind has folders they'd empty.
    let Some(s3) = storage.s3_if(config.capabilities().expiry_rules) else { return Ok(Vec::new()) };
    s3.expiry_prefixes_in_use().await.map_err(|error| error.to_string())
}

/// "Turn Off and Remove Rules" in the destination form: takes Aktar's
/// lifecycle rules out of the bucket, keeping its other rules.
#[tauri::command]
pub async fn remove_expiry_rules(
    core: Core<'_>,
    config: DestinationConfig,
    credentials: Option<StorageCredentials>,
) -> Result<(), String> {
    let record = is_saved_connection(&core, &config, filled(credentials.clone()).as_ref());
    let credentials = credentials_for(&config, credentials)?;
    expiry::remove(&core, config, credentials, record).await
}

// MARK: - Uploads

/// The files and folders a window asked to upload. Anything inside
/// Aktar's own folders (settings, history, thumbnails, the files it stages
/// for uploads) is left out: a window never uploads those.
fn inputs_from(core: &SharedCore, paths: Vec<String>) -> Vec<UploadInput> {
    let own: Vec<PathBuf> = crate::watched::app_dirs(core)
        .into_iter()
        .chain([std::env::temp_dir().join("Aktar"), std::env::temp_dir().join("AktarLocalAPI")])
        .filter_map(|dir| canonical(&dir))
        .collect();
    paths
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| path.is_file() || path.is_dir())
        .filter(|path| {
            let inside = canonical(path).is_some_and(|path| own.iter().any(|dir| path.starts_with(dir)));
            if inside {
                log::warn!("Refused to upload {} from Aktar's own folders", path.display());
            }
            !inside
        })
        .map(UploadInput::from_path)
        .collect()
}

/// "Replace File…" on a history entry: `path` goes up to its key, so its
/// link keeps working.
#[tauri::command]
pub fn replace_upload(core: Core, id: String, path: String) -> Result<(), String> {
    let path = replacement(&core, path)?;
    uploads::replace_upload(&core, &id, path, None).map(|_| ())
}

/// "Replace File…" on a file in the bucket view.
#[tauri::command]
pub fn replace_object(core: Core, destination_id: String, key: String, path: String) -> Result<(), String> {
    let destination = core
        .destinations
        .find(Some(&destination_id))
        .filter(|destination| destination.id.eq_ignore_ascii_case(&destination_id))
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    bucket::check_key(&key)?;
    let path = replacement(&core, path)?;
    uploads::replace_object(&core, destination, key, path, None).map(|_| ())
}

/// The file a window picked to replace another with, unless it's a folder
/// or inside Aktar's own folders.
fn replacement(core: &SharedCore, path: String) -> Result<PathBuf, String> {
    inputs_from(core, vec![path])
        .into_iter()
        .map(|input| input.path)
        .find(|path| path.is_file())
        .ok_or_else(|| t!("Choose a file to replace it with."))
}

/// The path with every link resolved, or None when it doesn't exist.
fn canonical(path: &std::path::Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

/// Returns how many of `paths` are files or folders that could be queued.
/// With no destination set up, nothing is queued and the user is told why.
/// With `rename`, each file first waits for its name in the panel.
#[tauri::command]
pub fn upload_files(core: Core, paths: Vec<String>, destination_id: Option<String>, rename: Option<bool>, shift: Option<bool>) -> usize {
    let destination = destination_id.and_then(|id| core.destinations.find(Some(&id)));
    let mut inputs = inputs_from(&core, paths);
    let copied = shift_copied_link(&core, shift);
    for input in &mut inputs {
        input.copied_link = copied;
    }
    let count = inputs.len();
    if count > 0 && rename == Some(true) && core.destinations.default_destination().is_some() {
        uploads::ask_for_names(&core, inputs, destination);
    } else if count > 0 {
        uploads::enqueue(&core, inputs, destination);
    }
    count
}

#[tauri::command]
pub async fn upload_clipboard(core: Core<'_>, shift: Option<bool>) -> Result<bool, String> {
    let copied = shift_copied_link(&core, shift);
    Ok(uploads::upload_clipboard_copying(&core, false, None, copied).await)
}

/// The link holding Shift copies (Settings > General), when it was held.
fn shift_copied_link(core: &crate::core::SharedCore, shift: Option<bool>) -> Option<crate::copied_link::CopiedLink> {
    if shift != Some(true) {
        return None;
    }
    crate::copied_link::shift_choice(core.settings.get().shift_copied_link)
}

/// The panel's Capture: Windows' snipping bar, then the upload.
#[tauri::command]
pub fn capture_screen(core: Core) {
    crate::capture::start(&core, false);
}

/// The panel's Read QR Code: an area of the screen, then what its codes say.
#[tauri::command]
pub fn read_qr_code(core: Core) {
    crate::qr_reader::start(&core);
}

/// The panel's Copy Text from Screen: an area of the screen, its text on
/// the clipboard.
#[tauri::command]
pub fn copy_text_from_screen(core: Core) {
    crate::text_reader::start(&core);
}

/// The panel's Undo next to a recent upload.
#[tauri::command]
pub async fn undo_upload(core: Core<'_>, id: String) -> Result<(), String> {
    crate::quick_share::undo_record(&core, &id).await;
    Ok(())
}

/// The history entries Undo would take back right now.
#[tauri::command]
pub fn undoable_uploads(core: Core) -> Vec<String> {
    crate::quick_share::undoable_records(&core)
}

/// Sets one of the app's shortcuts: "uploadAndPaste", "capture",
/// "captureAndPaste" or "undo" (and "upload" or "rename", like
/// `set_shortcut` and `set_rename_shortcut`).
#[tauri::command]
pub fn set_action_shortcut(app: AppHandle, action: crate::hotkey::AppShortcut, accelerator: Option<String>) -> Result<(), String> {
    crate::hotkey::set_app_shortcut(&app, action, accelerator)
}

/// Files waiting for their name in the panel's "Name This Upload".
#[tauri::command]
pub fn pending_names(core: Core) -> Vec<NameRequest> {
    uploads::pending_names(&core)
}

/// Uploads a file waiting for its name, or drops it when `name` is none.
#[tauri::command]
pub fn resolve_name(core: Core, id: String, name: Option<String>) {
    uploads::resolve_name(&core, &id, name);
}

/// File requests made on this PC, newest first.
#[tauri::command]
pub fn list_requests(core: Core) -> Vec<crate::file_requests::FileRequest> {
    core.requests.all()
}

/// "Request Files": makes the link (see `file_requests::create`).
#[tauri::command]
pub async fn create_request(core: Core<'_>, request: crate::file_requests::NewRequest) -> Result<crate::file_requests::FileRequest, crate::file_requests::CreateError> {
    crate::file_requests::create(&core, request).await
}

/// Share Text Once: the link (see `share_once::create`), copied.
#[tauri::command]
pub async fn share_once(core: Core<'_>, request: crate::share_once::NewShareOnce) -> Result<crate::share_once::ShareOnceMade, crate::file_requests::CreateError> {
    crate::share_once::create(&core, request).await
}

/// New Note: Create Link, or Update once it's shared (`note::share`).
#[tauri::command]
pub async fn share_note(core: Core<'_>, note: crate::note::NewNote) -> Result<Option<crate::note::SharedNote>, String> {
    crate::note::share(&core, note).await
}

/// The upload a kept draft was shared as, if its link can still be updated.
#[tauri::command]
pub fn shared_note(core: Core, record_id: String) -> Option<crate::note::SharedNote> {
    crate::note::shared(&core, &record_id)
}

/// Whether the tray asked the panel to open Share Text Once.
#[tauri::command]
pub fn take_share_once_request() -> bool {
    crate::share_once::take_request()
}

/// The clipboard's text, to start Share Text Once with; none when it holds
/// no text.
#[tauri::command]
pub fn clipboard_text() -> Option<String> {
    crate::clipboard::text().filter(|text| !text.trim().is_empty())
}

/// Whether a VirusTotal API key is saved (the key itself never goes to the
/// windows).
#[tauri::command]
pub fn has_virus_total_key() -> bool {
    crate::credentials::load_virus_total_key().is_some()
}

/// Saves the VirusTotal API key; an empty one removes it.
#[tauri::command]
pub fn set_virus_total_key(key: String) -> Result<(), String> {
    crate::credentials::save_virus_total_key(&key).map_err(|error| error.to_string())
}

/// "Check Now".
#[tauri::command]
pub async fn check_requests(core: Core<'_>) -> Result<(), String> {
    crate::file_requests::check_all(&core).await;
    Ok(())
}

/// "Close Now": the link stops working at once.
#[tauri::command]
pub async fn close_request(core: Core<'_>, id: String) -> Result<(), String> {
    crate::file_requests::close(&core, &id).await
}

/// "Extend": valid for `seconds` from now (see `file_requests::extend`).
#[tauri::command]
pub async fn extend_request(core: Core<'_>, id: String, seconds: u64) -> Result<crate::file_requests::Extension, String> {
    crate::file_requests::extend(&core, &id, seconds).await
}

/// "Clone…": what the Request Files dialog starts with.
#[tauri::command]
pub fn clone_request(core: Core, id: String) -> Option<crate::file_requests::NewRequest> {
    crate::file_requests::clone_of(&core, &id)
}

/// "Close Link…" on an upload with a share page or a gallery.
#[tauri::command]
pub async fn close_page_link(core: Core<'_>, id: String) -> Result<(), String> {
    uploads::close_page_link(&core, &id).await
}

/// "Reopen Link".
#[tauri::command]
pub async fn reopen_page_link(core: Core<'_>, id: String) -> Result<(), String> {
    uploads::reopen_page_link(&core, &id).await
}

/// Removes a closed request from the list.
#[tauri::command]
pub fn forget_request(core: Core, id: String) {
    core.requests.remove(&id);
    core.notify(crate::core::events::REQUESTS_CHANGED);
}

/// Uploads waiting for a password ("Ask for a Password" destinations).
#[tauri::command]
pub fn pending_passwords(core: Core) -> Vec<uploads::PasswordRequest> {
    uploads::pending_passwords(&core)
}

/// Uploads what waited with `password`, or drops it when there's none.
#[tauri::command]
pub fn resolve_password(core: Core, id: String, password: Option<String>) {
    uploads::resolve_password(&core, &id, password);
}

/// Whether Alt is held right now: files dropped on the panel with Alt
/// held are named before they go up. Drops don't carry the keys pressed.
#[tauri::command]
pub fn shift_key_down() -> bool {
    crate::system::shift_key_down()
}

#[tauri::command]
pub fn alt_key_down() -> bool {
    crate::system::alt_key_down()
}

#[tauri::command]
pub fn list_jobs(core: Core) -> Vec<JobSnapshot> {
    core.uploads.snapshot()
}

#[tauri::command]
pub fn retry_job(core: Core, id: String) {
    uploads::retry(&core, &id);
}

#[tauri::command]
pub fn cancel_job(core: Core, id: String) {
    uploads::cancel(&core, &id);
}

#[tauri::command]
pub fn dismiss_job(core: Core, id: String) {
    uploads::dismiss(&core, &id);
}

// MARK: - History

#[tauri::command]
pub async fn list_history(core: Core<'_>) -> Result<Vec<UploadRecord>, ()> {
    in_background(&core, |core| core.history.all()).await
}

/// The newest uploads, for the panel.
#[tauri::command]
pub async fn recent_uploads(core: Core<'_>, limit: usize) -> Result<Vec<UploadRecord>, ()> {
    in_background(&core, move |core| core.history.recent(limit)).await
}

/// Runs `work` on a thread of its own. A command that isn't async runs on
/// the thread that draws the windows and answers the hotkeys, so one that
/// takes longer the more uploads there are goes through here.
pub(crate) async fn in_background<T: Send + 'static>(core: &SharedCore, work: impl FnOnce(&SharedCore) -> T + Send + 'static) -> Result<T, ()> {
    let core = core.clone();
    tauri::async_runtime::spawn_blocking(move || work(&core)).await.map_err(|_| ())
}

/// "Copy Temporary Link" for an upload in history: a fresh presigned link,
/// which works even when the bucket is private or the one copied at upload
/// time has run out.
#[tauri::command]
pub async fn record_temporary_link(core: Core<'_>, id: String, seconds: u64) -> Result<String, String> {
    let record = core.history.get(&id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    uploads::temporary_url(&core, &record, seconds.clamp(60, 604_800)).await
}

/// The link the Library itself reads an upload from on a destination with
/// Aktar Edge: presigned, straight to the bucket, so opening the details
/// counts nothing (docs/aktar-edge.md, E1).
#[tauri::command]
pub async fn record_preview_link(core: Core<'_>, id: String) -> Result<String, String> {
    let record = core.history.get(&id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    uploads::signed_read_url(&core, &record, 3600).await
}

/// The thumbnail of a file in the bucket view, as a data URL, or none (a
/// file icon). See `thumbnails::remote`.
#[tauri::command]
pub async fn bucket_thumbnail(core: Core<'_>, destination_id: String, object: BucketObject) -> Result<Option<String>, ()> {
    let Some(destination) = core.destinations.find(Some(&destination_id)) else { return Ok(None) };
    let prefixes = thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    let data = thumbnails::remote::for_object(&core, &destination, &object, &prefixes, true).await;
    Ok(data.map(|data| {
        use base64::Engine as _;
        let mime = if thumbnails::is_webp(&data) { "image/webp" } else { "image/png" };
        format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data))
    }))
}

/// Makes or fetches the thumbnail of a history entry that has none; true
/// when there's one now (History is told to refresh).
#[tauri::command]
pub async fn load_record_thumbnail(core: Core<'_>, id: String) -> Result<bool, ()> {
    let made = thumbnails::remote::for_record(&core, &id).await;
    if made {
        core.notify(events::HISTORY_CHANGED);
    }
    Ok(made)
}

/// Settings > General: the space thumbnails take on this PC, in bytes.
#[tauri::command]
pub async fn thumbnail_usage(core: Core<'_>) -> Result<u64, ()> {
    let folders = [core.history.thumbnails.directory().to_path_buf(), core.bucket_thumbnails.clone()];
    Ok(tauri::async_runtime::spawn_blocking(move || folders.iter().map(|folder| thumbnails::disk_usage(folder)).sum())
        .await
        .unwrap_or_default())
}

/// Settings > General > Clear: every thumbnail on this PC. They're made
/// again when shown; the ones in buckets stay.
#[tauri::command]
pub async fn clear_thumbnails(core: Core<'_>) -> Result<(), ()> {
    in_background(&core, |core| {
        core.history.thumbnails.remove_all();
        thumbnails::remote::forget_all(core);
        core.notify(events::THUMBNAILS_CLEARED);
        core.notify(events::HISTORY_CHANGED);
    })
    .await
}

/// The bucket folder a saved destination keeps thumbnails in, when saving
/// `config` would stop using it (thumbnails off the bucket, in another
/// folder, or in another bucket) and no other destination on that bucket
/// still uses it: the destination form then asks whether to delete them.
#[tauri::command]
pub fn thumbnail_cleanup_prefix(core: Core, config: DestinationConfig) -> Option<String> {
    old_thumbnail_prefix(&core, &config).map(|(_, prefix)| prefix)
}

fn old_thumbnail_prefix(core: &SharedCore, config: &DestinationConfig) -> Option<(DestinationConfig, String)> {
    let mut config = config.clone();
    config.sanitize();
    let saved = core.destinations.find(Some(&config.id)).filter(|saved| saved.id == config.id)?;
    let old = saved.bucket_thumbnail_prefix()?;
    if config.bucket_thumbnail_prefix().as_ref() == Some(&old) && thumbnails::same_bucket(&saved, &config) {
        return None;
    }
    let others_use_it = core.destinations.all().iter().any(|other| {
        other.id != saved.id && thumbnails::same_bucket(other, &saved) && other.bucket_thumbnail_prefix().as_ref() == Some(&old)
    });
    (!others_use_it).then_some((saved, old))
}

/// Deletes each record's remote file, then its history entry. Returns the
/// error for every record that couldn't be deleted.
#[tauri::command]
pub async fn delete_remote(core: Core<'_>, ids: Vec<String>, delete_copies: Option<bool>) -> Result<HashMap<String, String>, String> {
    let core = core.inner();
    let mut failures = HashMap::new();
    core.galleries
        .together(core, async {
            for id in ids {
                if let Err(message) = uploads::delete_remote_with_copies(core, &id, delete_copies.unwrap_or(true)).await {
                    failures.insert(id, message);
                }
            }
        })
        .await;
    Ok(failures)
}

/// Retry Copies: the upload's failed copies to its mirrors are tried
/// again (docs/mirror-destinations.md in the Mac repo).
#[tauri::command]
pub fn retry_mirror_copies(core: Core<'_>, id: String) -> Result<(), String> {
    crate::mirrors::retry(&core, &id)
}

// MARK: - Trash

/// The Trash view: per destination with Trash on, what's in its trash.
#[tauri::command]
pub async fn trash_list(core: Core<'_>) -> Result<Vec<crate::trash::TrashGroup>, String> {
    Ok(crate::trash::groups(&core).await)
}

/// Where a restore would put the file, and whether that's another name.
#[tauri::command]
pub async fn trash_restore_target(core: Core<'_>, destination_id: String, trash_key: String) -> Result<crate::trash::RestoreTarget, String> {
    crate::trash::restore_target(&core, &destination_id, &trash_key).await
}

#[tauri::command]
pub async fn trash_restore(core: Core<'_>, destination_id: String, trash_key: String, key: String) -> Result<(), String> {
    crate::trash::restore(&core, &destination_id, &trash_key, &key).await
}

/// Delete for Good and Empty Trash.
#[tauri::command]
pub async fn trash_delete(core: Core<'_>, destination_id: String, keys: Vec<String>) -> Result<(), String> {
    crate::trash::delete_for_good(&core, &destination_id, keys).await
}

#[tauri::command]
pub async fn remove_from_history(core: Core<'_>, ids: Vec<String>) -> Result<(), ()> {
    in_background(&core, move |core| {
        for id in ids {
            // The entry and its short link records go; the file and the
            // short links themselves stay where they are.
            crate::short_links::forget(core, &id);
            core.history.delete(&id);
        }
        core.notify(events::HISTORY_CHANGED);
    })
    .await
}

// MARK: - Short links

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortLinkProviders {
    /// The built-in shorteners, in the order the form lists them.
    providers: Vec<crate::short_links::definition::Definition>,
    /// What a new custom definition starts as.
    custom_template: crate::short_links::definition::Definition,
}

#[tauri::command]
pub fn short_link_providers() -> ShortLinkProviders {
    ShortLinkProviders {
        providers: crate::short_links::definition::built_in().to_vec(),
        custom_template: crate::short_links::definition::custom_template(),
    }
}

/// "Test" in Short Links: the shortener's read-only request, or for a
/// custom one, a link made (and deleted again when it can be). `token`: the
/// one typed; without one, the saved one while the provider is the same.
#[tauri::command]
pub async fn test_short_links(
    core: Core<'_>,
    destination_id: Option<String>,
    settings: crate::short_links::definition::ShortLinkSettings,
    token: Option<String>,
) -> Result<crate::short_links::engine::TestResult, String> {
    use crate::short_links::engine::{Engine, ShortLinkError};
    let definition = settings.definition().cloned().ok_or_else(|| ShortLinkError::NotConfigured.to_string())?;
    let token = token.map(|token| token.trim().to_string()).filter(|token| !token.is_empty()).or_else(|| {
        let id = destination_id?;
        (short_link_provider_with_token(&core, &id)? == settings.provider_id).then(|| credentials::load(&id).ok()?.short_link_token).flatten()
    });
    let engine = Engine::new(definition, settings, token);
    engine.test().await.map_err(|error| crate::short_links::message(&error, engine.token.as_deref()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareXFailure {
    message: String,
    /// Refused for http://: the form shows "Allow insecure HTTP".
    insecure: bool,
}

/// "Import ShareX Configuration (.sxcu)…": Rust opens the file dialog and
/// reads the file; nothing changes until the form's consent screen is
/// confirmed. None when the dialog was cancelled.
#[tauri::command]
pub async fn pick_sharex_configuration(
    window: tauri::WebviewWindow,
    allow_insecure_http: bool,
) -> Result<Option<crate::short_links::sharex::ShareXImport>, ShareXFailure> {
    use crate::short_links::sharex::{self, ShareXImportError};
    use tauri_plugin_dialog::DialogExt;
    let failure = |error: ShareXImportError| ShareXFailure { insecure: error == ShareXImportError::Insecure, message: error.to_string() };
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(t!("Choose a ShareX custom uploader for a URL shortener."))
        .add_filter("ShareX (.sxcu)", &["sxcu", "json"])
        .pick_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(path) = receiver.await.ok().flatten() else { return Ok(None) };
    let path = path.into_path().map_err(|_| failure(ShareXImportError::Invalid))?;
    let too_big = std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > sharex::MAX_FILE_SIZE as u64);
    let data = if too_big { Vec::new() } else { std::fs::read(&path).map_err(|_| failure(ShareXImportError::Invalid))? };
    sharex::parse(&data, allow_insecure_http).map(Some).map_err(failure)
}

/// An upload's short links for its details; `refresh` fetches the active
/// one's clicks first when they're more than a few minutes old.
#[tauri::command]
pub async fn short_link_info(core: Core<'_>, id: String, refresh: bool) -> Result<crate::short_links::ShortLinkInfo, String> {
    let record = core.history.get(&id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    Ok(crate::short_links::info(&core, &record, refresh).await)
}

/// "Create Short Link" in an upload's details: the reason when it couldn't.
#[tauri::command]
pub async fn create_short_link(core: Core<'_>, id: String) -> Result<(), String> {
    let record = core.history.get(&id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    crate::short_links::create_for_record(&core, &record).await.map(drop)
}

/// "Create Short Link" in a menu: makes one and copies it, or says why it
/// couldn't in a notification with Retry.
#[tauri::command]
pub fn retry_short_link(core: Core, id: String) {
    let core: SharedCore = core.inner().clone();
    tauri::async_runtime::spawn(async move { crate::short_links::retry(&core, &id).await });
}

/// "Delete Short Link": at the provider; nothing changes when it can't.
#[tauri::command]
pub async fn delete_short_link(core: Core<'_>, link_id: String) -> Result<(), String> {
    crate::short_links::delete(&core, &link_id).await
}

// MARK: - Bucket browser

fn storage_for(core: &SharedCore, destination_id: &str) -> Result<(DestinationConfig, Backend), String> {
    let destination = core
        .destinations
        .find(Some(destination_id))
        .ok_or_else(|| t!("No destination to upload to. Add one in Settings."))?;
    let credentials = credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &credentials).map_err(|error| error.to_string())?;
    Ok((destination, storage))
}

#[tauri::command]
pub async fn list_objects(
    core: Core<'_>,
    destination_id: String,
    prefix: String,
    continuation_token: Option<String>,
    recursive: bool,
) -> Result<BucketListing, String> {
    let (destination, storage) = storage_for(&core, &destination_id)?;
    let result = if recursive {
        storage.list_recursively(&prefix, continuation_token).await
    } else {
        storage.list(&prefix, continuation_token).await
    };
    let mut listing = result.map_err(|error| error.to_string())?;
    // Thumbnail folders are Aktar's own, hidden like in the Mac app.
    let hidden = thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    listing.folders.retain(|folder| !thumbnails::is_hidden_folder(folder, &hidden));
    listing.objects.retain(|object| !thumbnails::is_thumbnail(&object.key, &hidden));
    // The trash has a view of its own (`trash`).
    listing.folders.retain(|folder| !crate::trash::is_trash_key(folder));
    listing.objects.retain(|object| !crate::trash::is_trash_key(&object.key));
    // History sync's files, and `.aktar/` on the way to them.
    listing.folders.retain(|folder| !crate::sync::format::is_hidden_folder(folder));
    listing.objects.retain(|object| !crate::sync::format::is_sync_key(&object.key));
    Ok(listing)
}

#[tauri::command]
pub async fn bucket_delete(core: Core<'_>, destination_id: String, key: String) -> Result<(), String> {
    delete_bucket_object(&core, &destination_id, &key).await
}

/// The bucket browser's delete, which bucket cleanup uses too: to the
/// trash when the destination has it on, else for good, with the records
/// at the key marked deleted. A limited key is always deleted for good,
/// its limit closed (`trash::key_goes_to_trash`).
pub async fn delete_bucket_object(core: &SharedCore, destination_id: &str, key: &str) -> Result<(), String> {
    bucket::check_not_sync(key)?;
    let (destination, storage) = storage_for(core, destination_id)?;
    if crate::trash::key_goes_to_trash(&destination, key) {
        // To the trash, its history entries with it (`trash`).
        crate::trash::trash_object(core, key, &destination, &storage).await.map_err(|error| error.to_string())?;
        core.notify(events::HISTORY_CHANGED);
        return Ok(());
    }
    let mut lost = LostFile::at(&core.history, key, &destination);
    // Only this object goes, not a page it was the last file of.
    lost.takes_page = false;
    let prefixes = thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    bucket::delete_object(&storage, key, &prefixes).await.map_err(|error| error.to_string())?;
    // Its captions (docs/local-transcripts.md) go with it.
    let records = core.history.with_object(&destination.id, key);
    for record in &records {
        if let Some(transcript) = record.transcript_key.as_deref() {
            if let Err(error) = storage.delete(transcript).await {
                log::debug!("Could not delete the captions {transcript}: {error}");
            }
        }
    }
    thumbnails::remote::forget(core, &destination.id, key);
    crate::short_links::clean_up_object(core, &destination, key);
    core.history.object_deleted(key, &destination.id);
    crate::edge::links::object_deleted(core, &destination, key, &records);
    core.notify(events::HISTORY_CHANGED);
    core.galleries.lost(core, lost).await;
    Ok(())
}

// MARK: - Bucket cleanup (docs/bucket-cleanup.md in the Mac repo)

/// Scan: the whole bucket's sections; None when cancelled (with
/// `bulk_cancel` and the same operation id).
#[tauri::command]
pub async fn cleanup_scan(core: Core<'_>, operation_id: String, destination_id: String) -> Result<Option<crate::cleanup::ScanResult>, String> {
    crate::cleanup::scan(&core, &operation_id, &destination_id).await
}

/// Check: the keys of a "same size, not checked" group that turned out
/// equal, in groups.
#[tauri::command]
pub async fn cleanup_check(core: Core<'_>, destination_id: String, keys: Vec<String>) -> Result<crate::cleanup::Checked, String> {
    crate::cleanup::check(&core, &destination_id, keys).await
}

/// Delete Selected: the keys that couldn't be deleted, and why.
#[tauri::command]
pub async fn cleanup_delete(core: Core<'_>, destination_id: String, keys: Vec<String>) -> Result<Vec<crate::cleanup::DeleteFailure>, String> {
    Ok(crate::cleanup::delete(&core, &destination_id, keys).await)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BucketMoved {
    /// The cleaned-up key it ended up at.
    key: String,
    /// A short link to the file couldn't be pointed at the new key, so the
    /// original stays where it was (and the short link with it).
    kept_original: bool,
}

/// What moving the object at `key` would mean for short links to it:
/// "warn" when they can't follow it, which the bucket view asks about first.
#[tauri::command]
pub fn short_link_move_plan(core: Core, destination_id: String, key: String) -> crate::short_links::rules::MovePlan {
    match core.destinations.find(Some(&destination_id)) {
        Some(destination) => crate::short_links::move_plan(&core, &destination, &key),
        None => crate::short_links::rules::MovePlan::Nothing,
    }
}

/// Renames or moves an object; `new_key` is a full key, so changing the
/// folder part moves it. Short links to it follow when their provider can
/// update them, and are marked as possibly broken otherwise (the view
/// warned first).
#[tauri::command]
pub async fn bucket_move(core: Core<'_>, destination_id: String, from: String, to: String) -> Result<BucketMoved, String> {
    let new_key = to.trim().trim_end_matches('/').to_string();
    if new_key.is_empty() || new_key == from {
        return Ok(BucketMoved { key: from, kept_original: false });
    }
    bucket::check_key(&new_key)?;
    let (destination, storage) = storage_for(&core, &destination_id)?;
    let prefixes = thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    match crate::short_links::move_object(&core, &destination, &storage, &from, &new_key, &prefixes).await {
        Ok(status) => {
            let kept_original = status == crate::short_links::MoveStatus::NotUpdated;
            if !kept_original {
                thumbnails::remote::forget(&core, &destination.id, &from);
            }
            core.history.object_moved(&from, &new_key, &destination, expiry::is_active(&core, &destination.id));
            core.notify(events::HISTORY_CHANGED);
            Ok(BucketMoved { key: new_key, kept_original })
        }
        Err(bucket::MoveError::Exists) => Err(t!("An object named “{0}” already exists.", new_key)),
        Err(bucket::MoveError::Storage(error)) => Err(error.to_string()),
    }
}

#[tauri::command]
pub async fn bucket_create_folder(core: Core<'_>, destination_id: String, prefix: String, name: String) -> Result<String, String> {
    let name = name.trim().trim_end_matches('/');
    if name.is_empty() {
        return Err(t!("The folder name is required."));
    }
    bucket::check_key(name)?;
    let folder = format!("{}{name}/", bucket::checked_folder(&prefix)?);
    let (_, storage) = storage_for(&core, &destination_id)?;
    storage.create_folder(&folder).await.map_err(|error| error.to_string())?;
    Ok(folder)
}

#[tauri::command]
pub async fn bucket_presign(core: Core<'_>, destination_id: String, key: String, seconds: u64) -> Result<String, String> {
    let (destination, storage) = storage_for(&core, &destination_id)?;
    let s3 = storage.s3_if(destination.capabilities().temporary_links).ok_or_else(|| StorageError::Unsupported.to_string())?;
    s3.temporary_url(&key, seconds.clamp(60, 604_800)).await.map_err(|error| error.to_string())
}

/// Uploads into `prefix` under each file's own name, adding " 2", " 3"...
/// when a name is taken so nothing is overwritten. A folder keeps its
/// structure here, like copying it in File Explorer. Returns how many
/// files were queued.
#[tauri::command]
pub async fn bucket_upload(core: Core<'_>, destination_id: String, paths: Vec<String>, prefix: String) -> Result<usize, String> {
    let prefix = bucket::checked_folder(&prefix)?;
    let (destination, storage) = storage_for(&core, &destination_id)?;
    let mut inputs = Vec::new();
    // Each one's name and the folder it goes into.
    let mut names = Vec::new();
    for input in inputs_from(&core, paths) {
        if !input.path.is_dir() {
            names.push((input.original_filename.clone(), prefix.clone()));
            inputs.push(input);
            continue;
        }
        let root = format!("{prefix}{}/", crate::folder_upload::name(&input.path));
        let files = crate::folder_upload::files(&input.path, Some(crate::folder_upload::MAX_FILES)).map_err(|error| error.to_string())?;
        for entry in files {
            let folder = match entry.relative_path.rfind('/') {
                Some(slash) => format!("{root}{}", &entry.relative_path[..=slash]),
                None => root.clone(),
            };
            let file = UploadInput::from_path(entry.path);
            names.push((file.original_filename.clone(), folder));
            inputs.push(file);
        }
    }
    let keys = bucket::available_keys(&std::sync::Arc::new(storage), &names).await.map_err(|error| error.to_string())?;
    for (file, key) in inputs.iter_mut().zip(keys) {
        file.object_key = Some(key);
        // Taken by something else in the meantime: another free name.
        file.keep_existing = true;
    }
    let count = inputs.len();
    uploads::enqueue(&core, inputs, Some(destination));
    Ok(count)
}

/// A file's bytes for a preview read through the destination's own
/// storage rather than its public link: for WebDAV and SFTP folders whose
/// link doesn't load (no web server, or one that wants a password). In
/// memory only, at most 25 MB like `fetch_remote`; S3 destinations use
/// their links (public or presigned) instead.
#[tauri::command]
pub async fn fetch_object_preview(core: Core<'_>, destination_id: String, key: String) -> Result<tauri::ipc::Response, String> {
    const MAX_BYTES: u64 = 25 * 1024 * 1024;
    let destination = core.destinations.find(Some(&destination_id)).filter(|destination| destination.id == destination_id).ok_or_else(|| t!("Preview unavailable"))?;
    if destination.kind() == crate::destinations::StorageKind::S3 || key.ends_with('/') {
        return Err(t!("Preview unavailable"));
    }
    let keys = credentials::load(&destination.id).map_err(|error| error.to_string())?;
    let storage = crate::storage::backend(&destination, &keys).map_err(|error| error.to_string())?;
    match storage.get_small(&key, MAX_BYTES).await {
        Ok(Some((data, _))) => Ok(tauri::ipc::Response::new(data)),
        Ok(None) => Err(t!("Preview unavailable")),
        Err(error) => Err(error.to_string()),
    }
}

/// Downloads a file for an inline preview (PDF, text, Markdown). Going
/// through Rust avoids the CORS rules a fetch from the webview would hit.
/// Kept in memory only, and never more than 25 MB: a bigger file (by its
/// Content-Length, or as it arrives) is "Preview unavailable". Redirects
/// are only followed on the same host. Only from where files are uploaded
/// to (see `is_preview_source`).
#[tauri::command]
pub async fn fetch_remote(core: Core<'_>, url: String) -> Result<tauri::ipc::Response, String> {
    const MAX_BYTES: usize = 25 * 1024 * 1024;
    let Some(parsed) = url::Url::parse(&url).ok().filter(|parsed| matches!(parsed.scheme(), "https" | "http")) else {
        return Err("Unsupported URL".into());
    };
    if !is_preview_source(&core, &parsed) {
        return Err(t!("Preview unavailable"));
    }
    // One for all of them: the previews of files on one server share its
    // connections.
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        crate::http::client_builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let same_host = attempt.previous().first().is_some_and(|first| first.host_str() == attempt.url().host_str());
                if attempt.previous().len() > 5 || !same_host {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .unwrap_or_default()
    });
    let mut response = client.get(&url).send().await.map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(response.status().to_string());
    }
    if response.content_length().is_some_and(|length| length > MAX_BYTES as u64) {
        return Err(t!("Preview unavailable"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err(t!("Preview unavailable"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(tauri::ipc::Response::new(bytes))
}

/// Whether a preview may be downloaded from `url`: a destination's public
/// URL, endpoint or bucket (presigned links), or the host of a link in
/// History (a destination since changed or removed). Never a link-local
/// address, such as a cloud metadata service.
fn is_preview_source(core: &SharedCore, url: &url::Url) -> bool {
    let link_local = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast(),
        Some(url::Host::Ipv6(ip)) => ip.is_unspecified() || (ip.segments()[0] & 0xffc0) == 0xfe80,
        Some(url::Host::Domain(_)) => false,
        None => true,
    };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else { return false };
    let origin = (host.to_ascii_lowercase(), port);
    if link_local {
        return false;
    }
    core.destinations.all().iter().any(|destination| crate::storage::file_origins(destination).contains(&origin))
        || core.history.all().iter().any(|record| {
            url::Url::parse(&record.public_url).ok().is_some_and(|link| {
                link.host_str().is_some_and(|other| other.eq_ignore_ascii_case(host)) && link.port_or_known_default() == Some(port)
            })
        })
}

// MARK: - QR codes

#[tauri::command]
pub fn qr_code(text: String) -> Result<crate::qr::QrMatrix, String> {
    crate::qr::matrix(&text)
}

#[tauri::command]
pub fn copy_qr_image(text: String) -> Result<(), String> {
    crate::clipboard::copy_image(&crate::qr::image(&text)?)
}

/// Saves the QR code as a PNG where the user picks in a save dialog this
/// opens itself, so the window never says where to write: it only suggests
/// the file's name. False when the dialog was cancelled.
#[tauri::command]
pub async fn save_qr_image(window: tauri::WebviewWindow, text: String, file_name: String) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let data = crate::qr::png(&text)?;
    let file_name = std::path::Path::new(&file_name)
        .file_name()
        .map_or_else(|| "QR.png".to_string(), |name| name.to_string_lossy().into_owned());
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_file_name(file_name)
        .add_filter("PNG", &["png"])
        .save_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(path) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
    let path = path.into_path().map_err(|error| error.to_string())?;
    tokio::fs::write(path, data).await.map_err(|error| error.to_string())?;
    Ok(true)
}

// MARK: - Settings

#[tauri::command]
pub fn get_settings(core: Core) -> Settings {
    core.settings.get()
}

#[tauri::command]
pub fn update_settings(core: Core, patch: SettingsPatch) -> Settings {
    let keep_panel_ready = patch.keep_panel_ready;
    let settings = core.settings.apply_patch(patch);
    if keep_panel_ready.is_some() {
        panel::keep_ready_changed(&core.app);
    }
    core.notify(events::SETTINGS_CHANGED);
    settings
}

#[tauri::command]
pub fn set_shortcut_paused(app: AppHandle, paused: bool) {
    crate::hotkey::set_paused(&app, paused);
}

#[tauri::command]
pub fn set_shortcut(app: AppHandle, accelerator: Option<String>) -> Result<(), String> {
    crate::hotkey::set_app_shortcut(&app, crate::hotkey::AppShortcut::Upload, accelerator)
}

/// "Rename and upload clipboard", which asks for the upload's name first.
#[tauri::command]
pub fn set_rename_shortcut(app: AppHandle, accelerator: Option<String>) -> Result<(), String> {
    crate::hotkey::set_app_shortcut(&app, crate::hotkey::AppShortcut::Rename, accelerator)
}

/// Unlike the Mac app, the language switches right away, no restart needed.
#[tauri::command]
pub fn set_language(app: AppHandle, core: Core, code: Option<String>) -> String {
    core.settings.update(|settings| settings.language = code.clone());
    let applied = i18n::apply(code.as_deref());
    crate::tray::refresh_menu(&app);
    crate::windows::retitle_all(&app);
    crate::shell::register_context_menu();
    core.emit(events::LANGUAGE_CHANGED, applied.clone());
    core.notify(events::SETTINGS_CHANGED);
    applied
}

/// The Store package's startup task, or the NSIS install's login item.
#[tauri::command]
pub async fn get_launch_at_login(app: AppHandle) -> Result<bool, String> {
    if crate::package::is_packaged() {
        return tauri::async_runtime::spawn_blocking(crate::package::startup_enabled)
            .await
            .map_err(|error| error.to_string());
    }
    Ok(app.autolaunch().is_enabled().unwrap_or(false))
}

#[tauri::command]
pub async fn set_launch_at_login(app: AppHandle, enabled: bool) -> Result<bool, String> {
    if crate::package::is_packaged() {
        return tauri::async_runtime::spawn_blocking(move || crate::package::set_startup_enabled(enabled))
            .await
            .map_err(|error| error.to_string())?;
    }
    let manager = app.autolaunch();
    let result = if enabled { manager.enable() } else { manager.disable() };
    result.map_err(|error| error.to_string())?;
    Ok(manager.is_enabled().unwrap_or(enabled))
}

// MARK: - Local API

#[tauri::command]
pub fn local_api_state(core: Core) -> LocalApiState {
    local_api::state(&core)
}

#[tauri::command]
pub fn set_local_api_enabled(core: Core, enabled: bool) {
    local_api::set_enabled(&core, enabled);
}

#[tauri::command]
pub fn set_local_api_port(core: Core, port: u16) -> Result<(), String> {
    local_api::set_port(&core, port)
}

#[tauri::command]
pub fn regenerate_api_token(core: Core) {
    local_api::regenerate_token(&core);
}

/// Makes a named API token and returns its secret, shown once.
#[tauri::command]
pub async fn create_api_token(core: Core<'_>, name: String, access: local_api::Access) -> Result<String, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || local_api::create_token(&core, &name, access))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn revoke_api_token(core: Core<'_>, id: String) -> Result<(), String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || local_api::revoke_token(&core, &id))
        .await
        .map_err(|error| error.to_string())?
}

/// The newest 200 access log entries, newest first.
#[tauri::command]
pub fn api_access_log(core: Core) -> Vec<local_api::AccessLogEntry> {
    local_api::access_log(&core)
}

#[tauri::command]
pub fn clear_api_access_log(core: Core) {
    local_api::clear_access_log(&core);
}

#[tauri::command]
pub fn set_keep_api_access_log(core: Core, keep: bool) {
    local_api::set_keep_access_log(&core, keep);
}

/// Saves a copy of the access log (JSONL) where the user picks. False when
/// the dialog was cancelled.
#[tauri::command]
pub async fn export_api_access_log(window: tauri::WebviewWindow, core: Core<'_>) -> Result<bool, String> {
    use tauri_plugin_dialog::DialogExt;
    let source = local_api::access_log_path(&core);
    let data = tokio::fs::read(&source).await.unwrap_or_default();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_file_name("access-log.jsonl")
        .add_filter("JSON Lines", &["jsonl"])
        .save_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(path) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
    let path = path.into_path().map_err(|error| error.to_string())?;
    tokio::fs::write(path, data).await.map_err(|error| error.to_string())?;
    Ok(true)
}

// MARK: - Shell

#[tauri::command]
pub fn copy_text(text: String) {
    crate::clipboard::copy(&text);
}

/// Copies a transfer link or the API token, kept out of clipboard history.
#[tauri::command]
pub fn copy_secret(text: String) -> Result<(), String> {
    crate::clipboard::copy_concealed(&text)
}

/// Empties the clipboard if it still holds `text` (a transfer link the
/// closing window copied).
#[tauri::command]
pub fn clear_clipboard_if(text: String) {
    crate::clipboard::clear_if_holding(&text);
}

#[tauri::command]
pub fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Unsupported URL".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn open_window(app: AppHandle, name: String) {
    if let Some(which) = AppWindow::parse(&name) {
        crate::windows::open(&app, which);
    }
}

#[tauri::command]
pub fn close_window(app: AppHandle, name: String) {
    if let Some(which) = AppWindow::parse(&name) {
        crate::windows::close(&app, which);
    }
}

#[tauri::command]
pub fn show_panel(app: AppHandle) {
    panel::show(&app);
}

#[tauri::command]
pub fn finish_onboarding(app: AppHandle) {
    crate::windows::finish_onboarding(&app);
}

#[tauri::command]
pub fn hide_panel(app: AppHandle) {
    panel::hide(&app);
}

#[tauri::command]
pub fn set_panel_showing_dialog(app: AppHandle, showing: bool) {
    panel::set_showing_dialog(&app, showing);
}

#[tauri::command]
pub fn set_panel_height(app: AppHandle, height: f64) {
    panel::set_height(&app, height);
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    crate::quit(&app);
}

// MARK: - Updates

#[tauri::command]
pub fn update_status(core: Core) -> UpdateStatus {
    updater::status(&core)
}

#[tauri::command]
pub fn check_for_updates(app: AppHandle) {
    updater::check_now(&app);
}

#[tauri::command]
pub async fn install_update(core: Core<'_>) -> Result<(), String> {
    let core: SharedCore = core.inner().clone();
    updater::install(&core).await;
    Ok(())
}

// MARK: - Watched folders

#[tauri::command]
pub async fn watched_folders(core: Core<'_>) -> Result<crate::watched::engine::Overview, String> {
    blocking(&core, |core| Ok(core.watched.overview())).await
}

/// Checks a folder picked to be watched; refused folders come back as the
/// reason.
#[tauri::command]
pub async fn check_watch_folder(core: Core<'_>, path: String) -> Result<crate::watched::FolderCheck, String> {
    blocking(&core, move |core| crate::watched::check(&core, &path)).await
}

/// `upload_existing`: "Upload Them" rather than "Skip Existing Files".
#[tauri::command]
pub async fn add_watched_folder(core: Core<'_>, path: String, upload_existing: bool) -> Result<WatchedFolder, String> {
    blocking(&core, move |core| crate::watched::add(&core, &path, upload_existing)).await
}

#[tauri::command]
pub async fn add_screenshots_folder(core: Core<'_>) -> Result<WatchedFolder, String> {
    blocking(&core, |core| crate::watched::add_screenshots(&core)).await
}

#[tauri::command]
pub async fn save_watched_folder(core: Core<'_>, folder: WatchedFolder) -> Result<(), String> {
    blocking(&core, move |core| crate::watched::save(&core, folder)).await
}

/// Walking a folder takes a moment, so it's done off the async runtime's
/// workers (and the UI thread).
async fn blocking<T: Send + 'static>(
    core: &Core<'_>,
    work: impl FnOnce(SharedCore) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let core: SharedCore = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || work(core)).await.map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn remove_watched_folder(core: Core<'_>, id: String) -> Result<(), String> {
    blocking(&core, move |core| {
        core.watched.engine.remove(&id);
        core.watched.wake();
        Ok(())
    })
    .await
}

/// "Reset": forgets what the folder handled.
#[tauri::command]
pub async fn reset_watched_folder(core: Core<'_>, id: String) -> Result<(), String> {
    blocking(&core, move |core| {
        core.watched.engine.reset(&id);
        core.watched.wake();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_watched_folder_enabled(core: Core<'_>, id: String, enabled: bool) -> Result<(), String> {
    blocking(&core, move |core| {
        core.watched.engine.set_enabled(&id, enabled);
        core.watched.wake();
        Ok(())
    })
    .await
}

/// "Upload" (true) or "Skip" on a large batch waiting for the go-ahead.
#[tauri::command]
pub async fn confirm_watched_batch(core: Core<'_>, id: String, upload: bool) -> Result<(), String> {
    let core: SharedCore = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.watched.engine.confirm(&id, upload)).await.map_err(|error| error.to_string())
}

/// "Delete from Bucket" (true) or "Keep Uploaded Files" on a large
/// deletion.
#[tauri::command]
pub async fn confirm_watched_deletions(core: Core<'_>, id: String, delete: bool) -> Result<(), String> {
    blocking(&core, move |core| {
        core.watched.engine.confirm_deletions(&id, delete);
        core.watched.wake();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn upload_watched_pending(core: Core<'_>, id: String) -> Result<(), String> {
    let core: SharedCore = core.inner().clone();
    let engine_core = core.clone();
    tauri::async_runtime::spawn_blocking(move || engine_core.watched.engine.upload_pending_now(&id, Now::current()))
        .await
        .map_err(|error| error.to_string())?;
    core.watched.wake();
    Ok(())
}

#[tauri::command]
pub async fn retry_watched_failed(core: Core<'_>, id: String) -> Result<(), String> {
    let core: SharedCore = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.watched.engine.retry_failed(&id, Now::current()))
        .await
        .map_err(|error| error.to_string())
}

/// Pauses every folder for `minutes`, or until resumed when it's none.
/// `untilTomorrow` pauses until midnight instead.
#[tauri::command]
pub async fn pause_watching(core: Core<'_>, minutes: Option<u64>, until_tomorrow: Option<bool>) -> Result<(), String> {
    let minutes = if until_tomorrow == Some(true) { Some(crate::watched::minutes_until_tomorrow()) } else { minutes };
    blocking(&core, move |core| {
        crate::watched::pause(&core, minutes);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn resume_watching(core: Core<'_>) -> Result<(), String> {
    blocking(&core, |core| {
        crate::watched::resume(&core);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_watch_pause_conditions(core: Core<'_>, on_battery: Option<bool>, on_metered: Option<bool>) -> Result<(), String> {
    blocking(&core, move |core| {
        core.watched.engine.set_pause_conditions(on_battery, on_metered);
        core.watched.wake();
        Ok(())
    })
    .await
}

/// A hook's "Test": sends a sample upload through it.
#[tauri::command]
pub async fn test_watch_hook(core: Core<'_>, folder: WatchedFolder, hook: Hook) -> Result<(), String> {
    let core: SharedCore = core.inner().clone();
    crate::watched::test_hook(&core, folder, hook).await
}

/// "Add Script…": the script is picked in a file dialog this opens itself.
/// The new hook, or None when the dialog was cancelled.
#[tauri::command]
pub async fn pick_watch_script(core: Core<'_>, window: tauri::WebviewWindow) -> Result<Option<Hook>, String> {
    let core: SharedCore = core.inner().clone();
    crate::watched::pick_script(&core, &window).await
}

/// Whether a webhook address can be used, for the "Add Webhook" dialog.
#[tauri::command]
pub fn check_webhook_url(url: String) -> Result<(), String> {
    crate::watched::check_webhook_url(&url)
}

/// "Show in Explorer" for a watched folder.
#[tauri::command]
pub fn show_folder(app: AppHandle, path: String) -> Result<(), String> {
    if !std::path::Path::new(&path).is_dir() {
        return Err(t!("That folder doesn’t exist."));
    }
    app.opener().open_path(path, None::<&str>).map_err(|error| error.to_string())
}

/// What Settings should do on opening: a tab to show, a folder to add.
#[tauri::command]
pub fn take_settings_request(core: Core) -> crate::watched::SettingsRequest {
    crate::watched::take_request(&core)
}

/// The upload the Library should select on opening (a widget's thumbnail).
#[tauri::command]
pub fn take_library_reveal() -> Option<String> {
    crate::deeplink::take_library_reveal()
}
