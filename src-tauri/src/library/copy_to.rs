//! Copy to another destination (the Board view's drag between columns)
//! and Move to another destination (the Storage map's "Free up" card).
//!
//! Each upload's file is downloaded through its destination into a folder
//! of its own in the temp folder, then queued as a new upload to the other
//! destination: it gets that destination's key, link, share page and
//! copies like any upload, and a new history entry. A move then deletes
//! the original once its new upload is done (`UploadInput::moving_from`),
//! through the destination's trash where that's on; a failed or cancelled
//! upload leaves the original where it was. Links change either way.

use serde::Serialize;

use crate::core::SharedCore;
use crate::history::UploadRecord;
use crate::t;

/// Files bigger than this aren't read back for a copy.
const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// What was queued, and what couldn't be, by name.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyReport {
    pub queued: usize,
    pub failed: Vec<CopyFailure>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyFailure {
    pub name: String,
    pub message: String,
}

/// Why `record` can't go to `destination_id`, if it can't.
pub fn refusal(record: &UploadRecord, destination_id: &str) -> Option<String> {
    if record.destination_id == destination_id {
        return Some(t!("It’s already in {0}.", record.destination_name.clone()));
    }
    if record.encrypted {
        return Some(t!("This upload is encrypted, so Aktar can’t read it back."));
    }
    if record.trashed_at.is_some() {
        return Some(t!("This upload is no longer in your history."));
    }
    None
}

/// Copies (or moves, with `moving`) the uploads `ids` to `destination_id`.
pub async fn copy_to(core: &SharedCore, ids: Vec<String>, destination_id: &str, moving: bool) -> Result<CopyReport, String> {
    let destination = core
        .destinations
        .all()
        .into_iter()
        .find(|destination| destination.id == destination_id)
        .ok_or_else(|| t!("This upload’s destination was removed."))?;
    let mut report = CopyReport::default();
    let mut inputs = Vec::new();
    for id in ids {
        let Some(record) = core.history.get(&id) else { continue };
        if let Some(message) = refusal(&record, destination_id) {
            report.failed.push(CopyFailure { name: record.local_filename.clone(), message });
            continue;
        }
        match read_back(core, &record).await {
            Ok((path, folder)) => inputs.push(crate::uploads::UploadInput {
                original_filename: record.local_filename.clone(),
                temporary: true,
                temporary_folder: folder,
                moving_from: moving.then(|| record.id.clone()),
                ..crate::uploads::UploadInput::from_path(path)
            }),
            Err(message) => report.failed.push(CopyFailure { name: record.local_filename.clone(), message }),
        }
    }
    report.queued = inputs.len();
    if !inputs.is_empty() {
        crate::uploads::enqueue(core, inputs, Some(destination));
    }
    Ok(report)
}

/// The upload's file, downloaded into a folder of its own (deleted with
/// the new upload): exactly the bytes that went up.
async fn read_back(core: &SharedCore, record: &UploadRecord) -> Result<(std::path::PathBuf, Option<std::path::PathBuf>), String> {
    let folder = std::env::temp_dir().join("Aktar").join(format!("copy-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let name = safe_name(&record.local_filename);
    let target = folder.join(&name);
    match super::bulk::fetch_record(core, record, &target, MAX_BYTES).await {
        Ok(()) => Ok((target, Some(folder))),
        Err(message) => {
            let _ = std::fs::remove_dir_all(&folder);
            Err(message)
        }
    }
}

/// The last part of a name, without anything a file name can't hold.
fn safe_name(name: &str) -> String {
    let last = crate::util::last_component(name);
    let cleaned: String = last.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '-' } else { c }).collect();
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        "file".into()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_file_names() {
        assert_eq!(safe_name("report.pdf"), "report.pdf");
        assert_eq!(safe_name("a/b/c.png"), "c.png");
        assert_eq!(safe_name("what?.txt"), "what-.txt");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name(""), "file");
    }

    #[test]
    fn refuses_the_same_destination_encrypted_and_trashed_uploads() {
        let record = crate::history::test_record("a.png", "image/png");
        assert!(refusal(&record, "D2").is_none());
        assert!(refusal(&record, "D1").is_some());
        let encrypted = UploadRecord { encrypted: true, ..record.clone() };
        assert!(refusal(&encrypted, "D2").is_some());
        let trashed = UploadRecord { trashed_at: Some(1), ..record };
        assert!(refusal(&trashed, "D2").is_some());
    }
}
