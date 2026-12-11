//! What Settings > Recording, the overlay's record mode and the control
//! bar ask of the recorder.

use serde::Serialize;
use tauri::State;

use super::{session, Capabilities, Microphone, RecordingSettings};
use crate::core::SharedCore;

type Core<'a> = State<'a, SharedCore>;

/// Settings > Recording and the overlay's Options: the settings, what this
/// platform can do, and the microphones to pick from.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingOptionsView {
    pub settings: RecordingSettings,
    pub capabilities: Capabilities,
    pub microphones: Vec<Microphone>,
}

#[tauri::command]
pub async fn recording_options(core: Core<'_>) -> Result<RecordingOptionsView, String> {
    let settings = core.settings.get().recording;
    let (capabilities, microphones) = tauri::async_runtime::spawn_blocking(|| (super::capabilities(), super::microphones())).await.map_err(|error| error.to_string())?;
    Ok(RecordingOptionsView { settings, capabilities, microphones })
}

#[tauri::command]
pub fn recording_set(core: Core<'_>, settings: RecordingSettings) -> RecordingSettings {
    core.settings.update(|current| current.recording = settings.sanitized()).recording
}

#[tauri::command]
pub fn recording_status() -> Option<session::Status> {
    session::current().map(|session| session.status())
}

/// The control bar's buttons: `stop`, `pause`, `restart`, `cancel`, `mute`,
/// `unmute`.
#[tauri::command]
pub async fn recording_action(core: Core<'_>, action: String) -> Result<(), String> {
    session::run_action(&core, &action).await
}

/// The panel's and the tray's Record Screen: the overlay in record mode,
/// or Stop when one runs.
#[tauri::command]
pub fn recording_toggle(core: Core<'_>) {
    session::toggle(&core);
}
