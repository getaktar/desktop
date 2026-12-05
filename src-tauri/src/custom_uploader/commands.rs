//! The windows' side of importing other apps' uploaders (the Mac repo's
//! docs/custom-uploaders.md, "Imports"): a picked ShareX `.sxcu`, ishare
//! `.iscu` or PicGo / PicList `data.json`, or PicGo's and PicList's own
//! files found on this computer. What's found goes to the same review as
//! Import from ShareX (`sharex::commands`), which keeps the tokens here and
//! saves only what's ticked there.

use std::path::{Path, PathBuf};

use tauri::State;

use super::import;
use crate::core::SharedCore;
use crate::sharex::commands::ShareXReview;
use crate::sharex::Parsed;
use crate::t;

type Core<'a> = State<'a, SharedCore>;

/// The file's bytes, or the file a PicGo `configPath` inside it names.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    let too_big = || t!("This file is too big to be an uploader’s settings.");
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > import::MAX_BYTES {
        return Err(too_big());
    }
    let data = std::fs::read(path).map_err(|error| error.to_string())?;
    match import::redirected(&data) {
        Some(real) if std::fs::metadata(&real).is_ok_and(|metadata| metadata.len() <= import::MAX_BYTES) => std::fs::read(real).map_err(|error| error.to_string()),
        Some(_) => Err(too_big()),
        None => Ok(data),
    }
}

fn parse_file(path: &Path) -> Result<Parsed, String> {
    let data = read(path)?;
    let filename = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    import::parse(&data, &filename, &crate::sharex::unprotect)
}

/// What keeps a custom uploader from working, for the form: the Request
/// URL's problem, then the definition's. None when it can be saved.
pub fn problem_of(endpoint: &str, uploader: Option<&super::HttpUploader>) -> Option<String> {
    let Some(uploader) = uploader else { return Some(t!("Enter the request URL.")) };
    if endpoint.trim().is_empty() {
        return Some(t!("Enter the request URL."));
    }
    uploader.endpoint_problem(endpoint).or_else(|| uploader.problem().map(|problem| problem.to_string()))
}

/// The form's check as it's typed (`problem_of`), on a sanitized copy.
#[tauri::command]
pub fn custom_uploader_problem(endpoint: String, uploader: super::HttpUploader) -> Option<String> {
    let mut uploader = uploader;
    uploader.sanitize();
    problem_of(&endpoint, Some(&uploader))
}

/// "Import Uploader…": a `.sxcu`, `.iscu` or `data.json` picked by the
/// user. None when the dialog was cancelled.
#[tauri::command]
pub async fn custom_uploader_pick_file(window: tauri::WebviewWindow, core: Core<'_>) -> Result<Option<ShareXReview>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(t!("Choose a ShareX (.sxcu), ishare (.iscu), PicGo or PicList (data.json) file"))
        .add_filter(t!("Uploaders"), &["sxcu", "iscu", "json"])
        .pick_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(path) = receiver.await.ok().flatten() else { return Ok(None) };
    let path = path.into_path().map_err(|error| error.to_string())?;
    let source = path.to_string_lossy().into_owned();
    let parsed = tauri::async_runtime::spawn_blocking(move || parse_file(&path)).await.map_err(|error| error.to_string())??;
    Ok(Some(crate::sharex::commands::review_found(&core, parsed, Vec::new(), source).await))
}

/// A file's only uploader as a new destination for the form, with its
/// token, after its consent screen: nothing is saved until the form is.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prefilled {
    pub config: crate::destinations::DestinationConfig,
    pub token: String,
}

#[tauri::command]
pub fn custom_uploader_prefill(id: String) -> Result<Prefilled, String> {
    let candidate = crate::sharex::commands::take_uploader(&id).ok_or_else(|| t!("Read the file again, then import."))?;
    Ok(prefilled(&candidate))
}

fn prefilled(candidate: &import::UploaderCandidate) -> Prefilled {
    let mut config = candidate.config();
    config.sanitize();
    Prefilled { config, token: candidate.token.clone() }
}

/// PicGo's and PicList's settings found on this computer (%APPDATA%,
/// ~/.config, ~/.picgo, ~/.piclist).
fn found_picgo_files() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for path in import::picgo_locations() {
        if path.is_file() && !found.iter().any(|seen| same_file(seen, &path)) {
            found.push(path);
        }
    }
    found
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Whether PicGo or PicList settings are on this computer, for the
/// destinations list to offer their import.
#[tauri::command]
pub async fn custom_uploader_has_picgo() -> bool {
    tauri::async_runtime::spawn_blocking(|| !found_picgo_files().is_empty()).await.unwrap_or(false)
}

/// "Import from PicGo or PicList": every settings file found, in one
/// review. None when there's none.
#[tauri::command]
pub async fn custom_uploader_scan_picgo(core: Core<'_>) -> Result<Option<ShareXReview>, String> {
    let (parsed, sources) = tauri::async_runtime::spawn_blocking(|| -> Result<Option<(Parsed, Vec<String>)>, String> {
        let files = found_picgo_files();
        if files.is_empty() {
            return Ok(None);
        }
        let mut merged = Parsed::default();
        let mut sources = Vec::new();
        let mut last_error = None;
        for (index, path) in files.iter().enumerate() {
            match parse_file(path) {
                Ok(parsed) => {
                    sources.push(path.to_string_lossy().into_owned());
                    merge(&mut merged, parsed, index);
                }
                Err(error) => last_error = Some(error),
            }
        }
        match (sources.is_empty(), last_error) {
            (true, Some(error)) => Err(error),
            _ => Ok(Some((merged, sources))),
        }
    })
    .await
    .map_err(|error| error.to_string())??
    .map_or((None, Vec::new()), |(parsed, sources)| (Some(parsed), sources));
    let Some(parsed) = parsed else { return Ok(None) };
    Ok(Some(crate::sharex::commands::review_found(&core, parsed, Vec::new(), sources.join("\n")).await))
}

/// Several files in one review: their review IDs made unique.
fn merge(into: &mut Parsed, parsed: Parsed, file: usize) {
    for mut candidate in parsed.destinations {
        candidate.review_id = format!("{file}-{}", candidate.review_id);
        into.destinations.push(candidate);
    }
    for mut uploader in parsed.uploaders {
        uploader.review_id = format!("{file}-{}", uploader.review_id);
        into.uploaders.push(uploader);
    }
    for mut shortener in parsed.shorteners {
        shortener.review_id = format!("{file}-{}", shortener.review_id);
        into.shorteners.push(shortener);
    }
    into.skipped.extend(parsed.skipped);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_the_form_what_is_wrong() {
        let uploader = super::super::HttpUploader { url: "{json:url}".into(), ..Default::default() };
        assert!(problem_of("", Some(&uploader)).is_some());
        assert!(problem_of("http://files.example.com/up", Some(&uploader)).is_some());
        assert_eq!(problem_of("https://files.example.com/up", Some(&uploader)), None);
        assert_eq!(problem_of("http://localhost:8080/up", Some(&uploader)), None);
        let broken = super::super::HttpUploader { url: "{json:url".into(), ..Default::default() };
        assert!(problem_of("https://files.example.com/up", Some(&broken)).is_some());
    }

    #[test]
    fn prefills_a_new_destination_with_the_token() {
        let data = br#"{"Version":"16.0.0","Name":"Mine","DestinationType":"ImageUploader","RequestMethod":"POST","RequestURL":"https://up.example.com/api","Body":"MultipartFormData","FileFormName":"file","Headers":{"Authorization":"Bearer abc"},"URL":"{json:url}"}"#;
        let parsed = import::parse(data, "mine.sxcu", &|_| None).unwrap();
        let filled = prefilled(&parsed.uploaders[0]);
        assert_eq!(filled.config.preset, crate::destinations::ProviderPreset::CustomHttp);
        assert_eq!(filled.config.endpoint, "https://up.example.com/api");
        assert!(filled.config.http_uploader.is_some());
        assert_eq!(filled.token, parsed.uploaders[0].token);
    }

    #[test]
    fn merges_files_with_unique_ids() {
        let data = br#"{"uploader":{"advancedplist":{"configList":[{"_configName":"A","endpoint":"https://a.example.com/u","resDataPath":"url"}]},"smms":{"configList":[{}]}}}"#;
        let first = import::parse(data, "data.json", &|_| None).unwrap();
        let second = import::parse(data, "data.json", &|_| None).unwrap();
        let mut merged = Parsed::default();
        merge(&mut merged, first, 0);
        merge(&mut merged, second, 1);
        let ids: Vec<&str> = merged.uploaders.iter().map(|uploader| uploader.review_id.as_str()).collect();
        assert_eq!(ids, ["0-uploader-0", "1-uploader-0"]);
        assert_eq!(merged.skipped.len(), 2);
    }

    #[test]
    fn follows_config_path() {
        let folder = std::env::temp_dir().join(format!("aktar-picgo-read-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let real = folder.join("real.json");
        std::fs::write(&real, br#"{"uploader":{"advancedplist":{"configList":[{"_configName":"R","endpoint":"https://r.example.com/u"}]}}}"#).unwrap();
        let pointer = folder.join("data.json");
        std::fs::write(&pointer, serde_json::json!({ "configPath": real.to_string_lossy() }).to_string()).unwrap();
        let parsed = parse_file(&pointer).unwrap();
        assert_eq!(parsed.uploaders[0].name, "PicList: R");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
