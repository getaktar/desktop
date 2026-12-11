//! One screen recording from start to the captures folder (the Mac repo's
//! docs/screen-recording.md, part 1 "While recording"). Only one runs at a
//! time (`current`). It's started from the overlay's record mode, the
//! Record screen shortcut, the tray, or the local API; while it runs the
//! tray shows a red dot with Stop, Pause / Resume, Restart and Cancel, and
//! a small control bar sits beside the area (`controls`). Stop closes the
//! file and hands it to "After a capture", with the parts already sent
//! when it uploaded while recording (`live_upload`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use super::live_upload::{self, LiveUpload};
use super::{Progress, Recorder, Target};
use crate::captures::AfterCapture;
use crate::core::SharedCore;
use crate::quick_share::Origin;
use crate::t;

/// Emitted with a `Status` whenever the recording's state or time changes.
pub const EVENT_RECORDING: &str = "recording-changed";
/// A recording asks once before it's thrown away past this many seconds.
const CONFIRM_CANCEL_AFTER: f64 = 10.0;
/// The local API's `maxSeconds`: its default and its cap.
pub const DEFAULT_API_SECONDS: f64 = 60.0;
pub const MAX_API_SECONDS: f64 = 600.0;
const TICK: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Preparing,
    Recording,
    Paused,
    Stopping,
    Finished,
    Failed,
}

impl State {
    /// The local API's word for it.
    pub fn api_name(self) -> &'static str {
        match self {
            State::Preparing => "starting",
            State::Recording => "recording",
            State::Paused => "paused",
            State::Stopping | State::Finished => "stopping",
            State::Failed => "failed",
        }
    }
}

/// What the control bar, the tray and the local API show.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    pub elapsed_seconds: f64,
    pub elapsed: String,
    pub max_seconds: Option<f64>,
    pub requested_by: Option<String>,
    pub microphone: bool,
    pub microphone_muted: bool,
}

/// How a recording that ended went: its capture's id, or why it failed.
pub type Outcome = Result<String, String>;

pub struct Session {
    pub capture_id: String,
    pub target: Target,
    /// Unix milliseconds: names the file and the upload's key.
    pub started_at: i64,
    path: std::path::PathBuf,
    state: Mutex<State>,
    recorder: Mutex<Option<Arc<dyn Recorder>>>,
    progress: Arc<Progress>,
    live: Mutex<Option<Arc<LiveUpload>>>,
    origin: Mutex<Option<Origin>>,
    /// The client that started it through the local API (its token's
    /// name); none from the app itself.
    pub requested_by: Option<String>,
    pub max_seconds: Option<f64>,
    still: Mutex<Option<image::RgbaImage>>,
    has_microphone: bool,
    /// Record as GIF (docs/recording-tools.md, part 1): the GIF is made
    /// from the recording when it's uploaded, copied or saved.
    pub gif: bool,
    /// The webcam bubble, clicks, cursor and keys (part 2).
    tools: super::tools::Tools,
    tool_overrides: super::tools::Overrides,
    microphone_muted: AtomicBool,
    elapsed: Mutex<f64>,
    /// The local API's stop waits for the capture.
    waiters: Mutex<Vec<tokio::sync::oneshot::Sender<Outcome>>>,
}

static CURRENT: Mutex<Option<Arc<Session>>> = Mutex::new(None);

/// The recording running now, if any.
pub fn current() -> Option<Arc<Session>> {
    CURRENT.lock().unwrap().clone()
}

/// The captures folder id of the recording being made (not pruned).
pub fn current_capture_id() -> Option<String> {
    current().map(|session| session.capture_id.clone())
}

pub fn is_recording() -> bool {
    current().is_some()
}

/// How a recording is started.
pub struct StartRequest {
    pub target: Target,
    pub origin: Origin,
    pub requested_by: Option<String>,
    pub max_seconds: Option<f64>,
    /// The local API's `audio`: false records no sound, true the system's
    /// (and the microphone set in Settings); none follows Settings.
    pub audio: Option<bool>,
    /// The first frame, when the overlay has it (its still).
    pub still: Option<image::RgbaImage>,
    /// The local API's `format`; none follows Settings.
    pub format: Option<super::RecordingFormat>,
    /// The local API's `webcam`, `clicks` and `keys`.
    pub tools: super::tools::Overrides,
}

/// The Record screen shortcut and the tray: stops the recording running,
/// else opens the overlay in record mode.
pub fn toggle(core: &SharedCore) {
    match current() {
        Some(session) => session.stop(core, None),
        None => crate::capture::start_recording(core),
    }
}

/// Starts a recording; fails when one runs already or the platform's
/// recorder couldn't start.
pub async fn start(core: &SharedCore, request: StartRequest) -> Result<Arc<Session>, String> {
    let settings = core.settings.get();
    let capabilities = super::capabilities();
    if !capabilities.available {
        return Err(capabilities.problem.unwrap_or_else(|| t!("Recording couldn’t start")));
    }
    let mut options = settings.recording.options();
    let gif = request.format.unwrap_or(settings.recording.format) == super::RecordingFormat::Gif;
    // A GIF has no sound.
    let audio = if gif { Some(false) } else { request.audio };
    match audio {
        Some(false) => {
            options.system_audio = false;
            options.microphone = None;
        }
        Some(true) => options.system_audio = true,
        None => {}
    }
    if !capabilities.hevc {
        options.codec = super::Codec::H264;
    }
    let fastest = capabilities.frame_rates.iter().copied().max().unwrap_or(60);
    options.frame_rate = options.frame_rate.min(fastest);
    let started_at = crate::util::now_millis();
    let extension = capabilities.extension.clone();
    let filename = super::filename(started_at, &extension);
    // A destination that turns videos into H.264 gets H.264 right away, so
    // nothing has to be re-encoded and the upload can run while recording.
    let probe = crate::uploads::UploadInput { original_filename: filename.clone(), ..crate::uploads::UploadInput::from_path(filename.clone().into()) };
    if crate::uploads::routed_destination(core, &probe).is_some_and(|destination| destination.video_processing.is_some()) {
        options.codec = super::Codec::H264;
    }
    // A GIF recording's bytes aren't the file that goes up.
    let plan = if request.requested_by.is_none() && !gif { live_upload::plan(core, &filename, &extension) } else { None };

    let (capture_id, path) = core.captures.new_recording(&extension).map_err(|error| error.to_string())?;
    let progress = Arc::new(Progress::default());
    let session = Arc::new(Session {
        capture_id: capture_id.clone(),
        target: request.target.clone(),
        started_at,
        path: path.clone(),
        state: Mutex::new(State::Preparing),
        recorder: Mutex::new(None),
        progress: progress.clone(),
        live: Mutex::new(None),
        origin: Mutex::new(Some(request.origin)),
        requested_by: request.requested_by.clone(),
        max_seconds: request.max_seconds,
        still: Mutex::new(request.still),
        has_microphone: options.microphone.is_some(),
        gif,
        tools: super::tools::Tools::new(&settings.recording, request.tools, capabilities.input_events),
        tool_overrides: request.tools,
        microphone_muted: AtomicBool::new(false),
        elapsed: Mutex::new(0.0),
        waiters: Mutex::new(Vec::new()),
    });
    {
        let mut current = CURRENT.lock().unwrap();
        if current.is_some() {
            let _ = std::fs::remove_dir_all(path.parent().unwrap_or(&path));
            return Err(t!("A recording is already running."));
        }
        *current = Some(session.clone());
    }
    let state_folder = tauri::Manager::path(&core.app).app_local_data_dir().unwrap_or_else(|_| std::env::temp_dir());
    let started = tauri::async_runtime::spawn_blocking({
        let request = super::Request { target: request.target, options, path: path.clone(), progress, state_folder };
        move || super::start_recorder(request)
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|result| result);
    let recorder: Arc<dyn Recorder> = match started {
        Ok(recorder) => Arc::from(recorder),
        Err(error) => {
            *CURRENT.lock().unwrap() = None;
            if let Some(folder) = path.parent() {
                let _ = std::fs::remove_dir_all(folder);
            }
            return Err(t!("The recording couldn’t start: {0}", error));
        }
    };
    *session.recorder.lock().unwrap() = Some(recorder);
    if let Some(plan) = plan {
        *session.live.lock().unwrap() = Some(LiveUpload::start(core, plan, path, session.progress.clone()));
    }
    session.set_state(core, State::Recording);
    if let Some(name) = &session.requested_by {
        crate::uploads::show_notification(core, &t!("{0} is recording the screen", name), &t!("Stop it from Aktar’s tray icon."));
    }
    super::controls::show(core, &session);
    super::tools::show(core, &session.target, &session.tools);
    let ticking = session.clone();
    let ticker_core = core.clone();
    tauri::async_runtime::spawn(async move { ticking.tick_until_done(&ticker_core).await });
    Ok(session)
}

impl Session {
    pub fn state(&self) -> State {
        *self.state.lock().unwrap()
    }

    fn recorder(&self) -> Option<Arc<dyn Recorder>> {
        self.recorder.lock().unwrap().clone()
    }

    pub fn elapsed(&self) -> f64 {
        *self.elapsed.lock().unwrap()
    }

    pub fn status(&self) -> Status {
        let elapsed = self.elapsed();
        Status {
            state: self.state(),
            elapsed_seconds: (elapsed * 10.0).round() / 10.0,
            elapsed: super::elapsed_label(elapsed),
            max_seconds: self.max_seconds,
            requested_by: self.requested_by.clone(),
            microphone: self.has_microphone,
            microphone_muted: self.microphone_muted.load(Ordering::SeqCst),
        }
    }

    fn set_state(&self, core: &SharedCore, state: State) {
        *self.state.lock().unwrap() = state;
        self.changed(core, true);
    }

    /// Tells the control bar and the tray; `menu` rebuilds the tray menu
    /// (a state change, not every tick).
    fn changed(&self, core: &SharedCore, menu: bool) {
        core.emit(EVENT_RECORDING, self.status());
        let app = core.app.clone();
        let status = self.status();
        let _ = core.app.run_on_main_thread(move || crate::tray::show_recording(&app, Some(&status), menu));
    }

    async fn tick_until_done(self: Arc<Self>, core: &SharedCore) {
        loop {
            tokio::time::sleep(TICK).await;
            if !matches!(self.state(), State::Recording | State::Paused) {
                return;
            }
            if let Some(recorder) = self.recorder() {
                *self.elapsed.lock().unwrap() = recorder.elapsed();
            }
            self.changed(core, false);
            if self.max_seconds.is_some_and(|max| self.elapsed() >= max) {
                self.stop(core, None);
                return;
            }
            if self.progress.ended.load(Ordering::SeqCst) {
                let reason = self.progress.ended_reason.lock().unwrap().clone();
                self.stop(core, reason);
                return;
            }
            let free = crate::win32::free_disk_space(self.path.parent().unwrap_or(&self.path));
            if free.is_some_and(|free| free < super::MINIMUM_FREE_BYTES) {
                self.stop(core, Some(t!("The disk is almost full.")));
                return;
            }
        }
    }

    pub fn toggle_pause(self: &Arc<Self>, core: &SharedCore) {
        let Some(recorder) = self.recorder() else { return };
        let state = self.state();
        let next = match state {
            State::Recording => State::Paused,
            State::Paused => State::Recording,
            _ => return,
        };
        tauri::async_runtime::spawn_blocking(move || if next == State::Paused { recorder.pause() } else { recorder.resume() });
        self.set_state(core, next);
    }

    pub fn set_microphone_muted(&self, core: &SharedCore, muted: bool) {
        self.microphone_muted.store(muted, Ordering::SeqCst);
        if let Some(recorder) = self.recorder() {
            recorder.set_microphone_muted(muted);
        }
        self.changed(core, false);
    }

    /// Stop: the file is closed and goes on to "After a capture".
    /// `reason`: it ended by itself (shown in a notification).
    pub fn stop(self: &Arc<Self>, core: &SharedCore, reason: Option<String>) {
        {
            let mut state = self.state.lock().unwrap();
            if !matches!(*state, State::Recording | State::Paused) {
                return;
            }
            *state = State::Stopping;
        }
        self.changed(core, true);
        super::controls::close(&core.app);
        let (session, core) = (self.clone(), core.clone());
        tauri::async_runtime::spawn(async move { session.finish(&core, reason).await });
    }

    /// Throws it away; asks first past 10 seconds unless `confirmed`.
    pub async fn cancel(self: &Arc<Self>, core: &SharedCore, confirmed: bool) {
        if !matches!(self.state(), State::Recording | State::Paused | State::Preparing) {
            return;
        }
        if !confirmed && self.elapsed() > CONFIRM_CANCEL_AFTER {
            let message = t!("{0} of recording will be thrown away.", super::elapsed_label(self.elapsed()));
            if !ask(core, t!("Discard this recording?"), message, t!("Discard"), t!("Keep Recording")).await {
                return;
            }
        }
        {
            let mut state = self.state.lock().unwrap();
            if !matches!(*state, State::Recording | State::Paused | State::Preparing) {
                return;
            }
            *state = State::Failed;
        }
        super::controls::close(&core.app);
        let live = self.live.lock().unwrap().take();
        if let Some(live) = live {
            live.abort().await;
        }
        if let Some(recorder) = self.recorder() {
            let _ = tauri::async_runtime::spawn_blocking(move || recorder.discard()).await;
        }
        if let Some(folder) = self.path.parent() {
            let _ = std::fs::remove_dir_all(folder);
        }
        self.end(core, Err(t!("The recording was cancelled.")));
    }

    /// Throws away what was recorded and starts again on the same target.
    pub async fn restart(self: &Arc<Self>, core: &SharedCore) {
        if !matches!(self.state(), State::Recording | State::Paused) {
            return;
        }
        let origin = self.origin.lock().unwrap().take().unwrap_or_default();
        let still = self.still.lock().unwrap().take();
        self.cancel(core, true).await;
        // Let the old capture let go of the screen first.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let request = StartRequest {
            target: self.target.clone(),
            origin,
            requested_by: self.requested_by.clone(),
            max_seconds: self.max_seconds,
            audio: None,
            still,
            format: Some(if self.gif { super::RecordingFormat::Gif } else { super::RecordingFormat::Video }),
            tools: self.tool_overrides,
        };
        if let Err(error) = start(core, request).await {
            crate::uploads::show_notification(core, &t!("Recording couldn’t start"), &error);
        }
    }

    async fn finish(self: Arc<Self>, core: &SharedCore, reason: Option<String>) {
        let Some(recorder) = self.recorder() else { return };
        let closing = recorder.clone();
        let finished = tauri::async_runtime::spawn_blocking(move || closing.finish()).await.map_err(|error| error.to_string()).and_then(|result| result);
        let duration = match finished {
            Ok(duration) => duration,
            Err(error) => {
                *self.state.lock().unwrap() = State::Failed;
                let live = self.live.lock().unwrap().take();
                if let Some(live) = live {
                    live.abort().await;
                }
                if let Some(folder) = self.path.parent() {
                    let _ = std::fs::remove_dir_all(folder);
                }
                let message = t!("The recording failed: {0}", error);
                if self.waiters.lock().unwrap().is_empty() {
                    crate::uploads::show_notification(core, &t!("Recording stopped"), &message);
                }
                self.end(core, Err(message));
                return;
            }
        };
        let still = self.still.lock().unwrap().take().or_else(|| recorder.first_frame()).unwrap_or_else(|| image::RgbaImage::from_pixel(320, 180, image::Rgba([24, 24, 27, 255])));
        // A GIF of more than a minute asks first; no keeps the video.
        let gif = self.gif && (!self.waiters.lock().unwrap().is_empty() || crate::gif_maker::confirm_long(core, duration).await);
        let (adding, id, started_at) = (core.clone(), self.capture_id.clone(), self.started_at);
        let added = tauri::async_runtime::spawn_blocking(move || adding.captures.add_recording(&id, &still, started_at, duration, gif)).await.map_err(|error| error.to_string()).and_then(|result| result);
        if let Err(error) = added {
            log::error!("Could not keep the recording: {error}");
            *self.state.lock().unwrap() = State::Failed;
            self.end(core, Err(error));
            return;
        }
        crate::captures::changed(core);
        let live = self.live.lock().unwrap().take();
        let handed_over = match live {
            Some(live) => live.finish(&self.path).await,
            None => None,
        };
        *self.state.lock().unwrap() = State::Finished;
        if let Some(reason) = reason {
            crate::uploads::show_notification(core, &t!("Recording stopped"), &reason);
        }
        let waited = !self.waiters.lock().unwrap().is_empty();
        self.end(core, Ok(self.capture_id.clone()));
        if waited {
            // The local API uploads it itself, and waits for that.
            if let Some(session) = handed_over.and_then(|id| core.upload_sessions.get(&id)) {
                crate::multipart::abort_in_background(core, session);
            }
            return;
        }
        let origin = self.origin.lock().unwrap().take().unwrap_or_default();
        self.after_capture(core, handed_over, origin);
    }

    /// "After a capture": Upload right away (with the parts already sent),
    /// the quick access card, or the trim editor (Open the editor).
    fn after_capture(&self, core: &SharedCore, handed_over: Option<String>, origin: Origin) {
        let id = &self.capture_id;
        match core.settings.get().after_capture {
            AfterCapture::Upload => {
                let Some(mut input) = crate::captures::recording_input(core, id) else { return };
                input.live_session = handed_over;
                crate::uploads::enqueue_with(core, vec![input], None, origin);
            }
            AfterCapture::QuickAccess | AfterCapture::Editor => {
                if let Some(session) = handed_over.and_then(|id| core.upload_sessions.get(&id)) {
                    crate::multipart::abort_in_background(core, session);
                }
                if core.settings.get().after_capture == AfterCapture::Editor {
                    crate::captures::ui::open_video_editor(&core.app, id, None);
                } else {
                    crate::captures::ui::show_quick_access(&core.app, id);
                }
            }
        }
        crate::captures::changed(core);
    }

    fn end(&self, core: &SharedCore, outcome: Outcome) {
        {
            let mut current = CURRENT.lock().unwrap();
            if current.as_ref().is_some_and(|running| running.capture_id == self.capture_id) {
                *current = None;
            }
        }
        for waiter in self.waiters.lock().unwrap().drain(..) {
            let _ = waiter.send(outcome.clone());
        }
        core.emit(EVENT_RECORDING, self.status());
        super::controls::close(&core.app);
        let app = core.app.clone();
        let _ = core.app.run_on_main_thread(move || crate::tray::show_recording(&app, None, true));
    }

    /// Stops it and waits for the file (the local API's stop).
    pub async fn stop_and_wait(self: &Arc<Self>, core: &SharedCore) -> Outcome {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.waiters.lock().unwrap().push(sender);
        self.stop(core, None);
        receiver.await.unwrap_or_else(|_| Err(t!("The recording failed: {0}", "stopped")))
    }
}

/// A native dialog of the app's own. True when `action` was picked.
async fn ask(core: &SharedCore, title: String, message: String, action: String, keep: String) -> bool {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let (sender, receiver) = tokio::sync::oneshot::channel();
    core.app
        .dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(action, keep))
        .show(move |approved| {
            let _ = sender.send(approved);
        });
    receiver.await.unwrap_or(false)
}

/// The tray and control bar's actions by name: `stop`, `pause` (toggles),
/// `restart`, `cancel`, `mute`, `unmute`.
pub async fn run_action(core: &SharedCore, action: &str) -> Result<(), String> {
    let Some(session) = current() else { return Ok(()) };
    match action {
        "stop" => session.stop(core, None),
        "pause" => session.toggle_pause(core),
        "restart" => session.restart(core).await,
        "cancel" => session.cancel(core, false).await,
        "mute" => session.set_microphone_muted(core, true),
        "unmute" => session.set_microphone_muted(core, false),
        other => return Err(format!("Unknown action {other}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_read_as_the_local_api_names_them() {
        assert_eq!(State::Preparing.api_name(), "starting");
        assert_eq!(State::Recording.api_name(), "recording");
        assert_eq!(State::Paused.api_name(), "paused");
        assert_eq!(State::Stopping.api_name(), "stopping");
        assert_eq!(State::Finished.api_name(), "stopping");
        assert_eq!(State::Failed.api_name(), "failed");
    }
}
