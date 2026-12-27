//! New Note (docs/share-pages.md in the Mac repo, part 9): a text written in
//! Aktar's note window, shared as a text page. The first share is an upload
//! with a page of its own, whatever the destination's Share Page says; once
//! shared, its file and page are written again at the same link.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::SharedCore;
use crate::history::UploadRecord;
use crate::t;
use crate::uploads::{self, JobState, Queued, UploadInput};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewNote {
    pub text: String,
    pub filename: String,
    pub destination_id: String,
    /// The upload it was shared as before.
    pub record_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedNote {
    pub record_id: String,
    pub filename: String,
    pub link: String,
}

impl SharedNote {
    fn of(record: &UploadRecord) -> Self {
        SharedNote {
            record_id: record.id.clone(),
            filename: record.local_filename.clone(),
            link: record.share_url.clone().unwrap_or_else(|| record.public_url.clone()),
        }
    }
}

/// The upload a note was shared as, while its link can still be updated: in
/// history, not encrypted, its destination still there.
pub fn shared(core: &SharedCore, record_id: &str) -> Option<SharedNote> {
    let record = core.history.get(record_id)?;
    let here = core.destinations.all().iter().any(|destination| destination.id == record.destination_id);
    (here && record.encryption_key.is_none()).then(|| SharedNote::of(&record))
}

/// Create Link and Update: the link, copied. None when the upload was
/// cancelled (the password prompt, or the sensitive info check).
pub async fn share(core: &SharedCore, note: NewNote) -> Result<Option<SharedNote>, String> {
    let existing = note.record_id.as_deref().and_then(|id| shared(core, id));
    let filename = existing.as_ref().map_or_else(|| crate::output::key_segment(&note.filename), |shared| shared.filename.clone());
    let folder = crate::clipboard::new_temporary_folder().ok_or_else(|| t!("The note couldn’t be saved for its upload."))?;
    let path: PathBuf = folder.join(crate::output::key_segment(&filename));
    if std::fs::write(&path, note.text.as_bytes()).is_err() {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(t!("The note couldn’t be saved for its upload."));
    }
    let queued = match &existing {
        Some(shared) => uploads::replace_upload(core, &shared.record_id, path, Some(filename)),
        None => {
            let destination = core.destinations.all().into_iter().find(|destination| destination.id == note.destination_id);
            let input = UploadInput { original_filename: filename, note: true, ..UploadInput::from_path(path) };
            match destination {
                Some(destination) => uploads::enqueue(core, vec![input], Some(destination)).into_iter().next().ok_or_else(|| t!("The upload could not be queued.")),
                None => Err(t!("This upload’s destination was removed.")),
            }
        }
    };
    let result = match queued {
        Ok(queued) => settle(core, queued).await,
        Err(message) => Err(message),
    };
    let _ = std::fs::remove_dir_all(&folder);
    let Some(record) = result?.and_then(|id| core.history.get(&id)) else { return Ok(None) };
    let shared = SharedNote::of(&record);
    crate::clipboard::copy(&shared.link);
    Ok(Some(shared))
}

/// The upload's history entry once it's done; None when it was cancelled.
/// One that failed is taken out of the panel: the note window says why, and
/// its Create Link tries again.
async fn settle(core: &SharedCore, mut queued: Queued) -> Result<Option<String>, String> {
    loop {
        let state = queued.receiver.borrow_and_update().clone();
        match state {
            JobState::Succeeded { record_id, .. } => return Ok(Some(record_id)),
            JobState::Failed { message } | JobState::Offline { message } => {
                uploads::dismiss(core, &queued.job_id);
                return Err(message);
            }
            JobState::Cancelled => {
                uploads::dismiss(core, &queued.job_id);
                return Ok(None);
            }
            JobState::Waiting | JobState::Uploading { .. } | JobState::Converting { .. } => {
                if queued.receiver.changed().await.is_err() {
                    return Ok(None);
                }
            }
        }
    }
}
