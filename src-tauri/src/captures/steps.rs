//! Step capture (the Mac repo's docs/capture-editor.md, "Step capture"):
//! Start Steps begins a session in which every Aktar capture is added as a
//! step instead of being uploaded, listed in a small floating window
//! (src/windows/capture/Steps.tsx: thumbnail, caption, reorder, delete,
//! Edit). Finish uploads the steps as one numbered gallery with the
//! guide's title and the captions as the files' notes
//! (docs/share-pages.md, part 8), or copies their links where the
//! destination makes no share pages.
//!
//! `StepsGuide` is the pure part (title, captions, Markdown); the session
//! lives in memory only, as on the Mac: quitting ends it, and the
//! captures stay in Recent Captures.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::t;

pub const LABEL: &str = "steps";
/// Emitted when the session or its steps changed.
pub const EVENT_STEPS_CHANGED: &str = "steps-changed";
/// The list's size, in logical pixels.
const WINDOW: (f64, f64) = (380.0, 500.0);

/// What Finish uploads with the steps: the guide's title, each step's
/// one-line caption (the page's `files[].note`) and whether the Markdown
/// version is copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepsGuide {
    pub title: String,
    /// By step, in order; empty when a step has none.
    pub notes: Vec<String>,
    pub copy_markdown: bool,
}

impl StepsGuide {
    /// `title` trimmed (empty: `default_title`), every note made one line.
    pub fn new(title: &str, notes: &[String], copy_markdown: bool, default_title: &str) -> Self {
        let trimmed = title.trim();
        Self {
            title: if trimmed.is_empty() { default_title.to_string() } else { trimmed.to_string() },
            notes: notes.iter().map(|note| caption(note)).collect(),
            copy_markdown,
        }
    }

    /// The caption of the step at `index`, none when it has none.
    pub fn note(&self, index: usize) -> Option<&str> {
        self.notes.get(index).map(String::as_str).filter(|note| !note.is_empty())
    }

    /// `# title`, the page's link when there is one, then `## 1. caption`
    /// and `![](url)` for every step that made it (`files`: the step's
    /// index and its file's link).
    pub fn markdown(&self, page_link: Option<&str>, files: &[(usize, String)]) -> String {
        let mut blocks = vec![format!("# {}", self.title)];
        if let Some(link) = page_link {
            blocks.push(link.to_string());
        }
        for (number, (index, url)) in files.iter().enumerate() {
            blocks.push(format!("## {}. {}", number + 1, self.note(*index).unwrap_or_default()).trim().to_string());
            blocks.push(format!("![]({url})"));
        }
        blocks.join("\n\n") + "\n"
    }
}

/// One line (line breaks become spaces), trimmed, at most the page's 500
/// characters.
pub fn caption(text: &str) -> String {
    let line = text.split(['\n', '\r', '\u{2028}', '\u{2029}', '\u{85}']).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    crate::share_page::cut_note(line.trim())
}

/// "Steps 2026-12-08": the title Finish offers when none is typed (the
/// window offers the date in the UI language's own style).
pub fn default_title(now_millis: i64) -> String {
    let day = chrono::DateTime::from_timestamp_millis(now_millis).unwrap_or_default().with_timezone(&chrono::Local);
    t!("Steps {0}", day.format("%Y-%m-%d").to_string())
}

// MARK: - The session

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub id: String,
    pub capture_id: String,
    pub caption: String,
}

/// What the list window, the panel and the overlay show.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepsState {
    pub active: bool,
    pub steps: Vec<Step>,
    /// Where Finish sends them, and whether it makes one page.
    pub destination_name: Option<String>,
    pub makes_page: bool,
    /// "Copy as Markdown", as it was left.
    pub copy_markdown: bool,
}

static SESSION: Mutex<Option<Vec<Step>>> = Mutex::new(None);
/// Finish… from the tray, the panel or the shortcut: the window opens its
/// dialog once it's up.
static FINISH_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn active() -> bool {
    SESSION.lock().unwrap().is_some()
}

pub fn count() -> usize {
    SESSION.lock().unwrap().as_ref().map_or(0, Vec::len)
}

/// Where Finish sends the steps: where "Use for" sends a PNG, else the
/// default destination.
pub fn destination(core: &SharedCore) -> Option<DestinationConfig> {
    let default = core.destinations.default_destination()?;
    let all = core.destinations.all();
    if !crate::routing::is_active(&all) {
        return Some(default);
    }
    Some(crate::routing::route(&all, Some(&default.id), "Screenshot.png").cloned().unwrap_or(default))
}

/// Whether `destination` makes one page of the steps.
pub fn makes_page(destination: &DestinationConfig) -> bool {
    destination.share_page() && destination.encryption.is_none()
}

pub fn state(core: &SharedCore) -> StepsState {
    let steps = SESSION.lock().unwrap().clone();
    let destination = destination(core);
    StepsState {
        active: steps.is_some(),
        steps: steps.unwrap_or_default(),
        makes_page: destination.as_ref().is_some_and(makes_page),
        destination_name: destination.map(|destination| destination.name),
        copy_markdown: core.settings.get().steps_copy_markdown,
    }
}

fn changed(core: &SharedCore) {
    core.emit(EVENT_STEPS_CHANGED, ());
    let app = core.app.clone();
    let _ = core.app.run_on_main_thread(move || crate::tray::refresh_menu(&app));
}

/// Start Steps: a new session (an empty list), or the list again when one
/// runs.
pub fn start(core: &SharedCore) {
    {
        let mut session = SESSION.lock().unwrap();
        if session.is_none() {
            *session = Some(Vec::new());
        }
    }
    show(core);
    changed(core);
}

/// The shortcut: Start Steps, or Finish… while a session runs.
pub fn toggle(core: &SharedCore) {
    if active() {
        request_finish(core);
    } else {
        start(core);
    }
}

/// Finish…: the list with its dialog open (nothing to finish ends it).
pub fn request_finish(core: &SharedCore) {
    if !active() {
        return;
    }
    FINISH_REQUESTED.store(true, Ordering::SeqCst);
    show(core);
    changed(core);
}

/// Whether the window should open the Finish dialog now (once).
pub fn take_finish_request() -> bool {
    FINISH_REQUESTED.swap(false, Ordering::SeqCst)
}

/// A capture becomes the next step (starting a session if none runs).
pub fn add(core: &SharedCore, capture_id: &str) {
    {
        let mut session = SESSION.lock().unwrap();
        session.get_or_insert_with(Vec::new).push(Step { id: crate::util::new_id(), capture_id: capture_id.to_string(), caption: String::new() });
    }
    show(core);
    changed(core);
}

fn with_steps(core: &SharedCore, change: impl FnOnce(&mut Vec<Step>)) {
    let done = {
        let mut session = SESSION.lock().unwrap();
        session.as_mut().map(change).is_some()
    };
    if done {
        changed(core);
    }
}

pub fn remove(core: &SharedCore, id: &str) {
    with_steps(core, |steps| steps.retain(|step| step.id != id));
}

/// Moves a step to `index` (drag, or Move Up / Down).
pub fn move_to(core: &SharedCore, id: &str, index: usize) {
    with_steps(core, |steps| move_step(steps, id, index));
}

fn move_step(steps: &mut Vec<Step>, id: &str, index: usize) {
    let Some(from) = steps.iter().position(|step| step.id == id) else { return };
    let step = steps.remove(from);
    steps.insert(index.min(steps.len()), step);
}

/// The caption as typed: one line, 500 characters at most. No event: the
/// window that typed it has it.
pub fn set_caption(id: &str, text: &str) {
    if let Some(steps) = SESSION.lock().unwrap().as_mut() {
        if let Some(step) = steps.iter_mut().find(|step| step.id == id) {
            step.caption = caption(text);
        }
    }
}

pub fn edit(core: &SharedCore, id: &str) {
    let capture = SESSION.lock().unwrap().as_ref().and_then(|steps| steps.iter().find(|step| step.id == id).map(|step| step.capture_id.clone()));
    if let Some(capture) = capture {
        super::ui::open_editor(&core.app, &capture, None);
    }
}

/// Discard: the session ends; the captures stay in Recent Captures.
pub fn discard(core: &SharedCore) {
    *SESSION.lock().unwrap() = None;
    FINISH_REQUESTED.store(false, Ordering::SeqCst);
    close_window(core);
    changed(core);
}

/// Finish: the steps go up as one group to `destination`, and the session
/// ends. `captions` are the window's, by step id (what was typed last).
pub fn finish(core: &SharedCore, title: &str, copy_markdown: bool) -> Result<(), String> {
    let steps = SESSION.lock().unwrap().clone().unwrap_or_default();
    if steps.is_empty() {
        discard(core);
        return Ok(());
    }
    let destination = destination(core).ok_or_else(|| t!("No destination to upload to. Add one in Settings."))?;
    core.settings.update(|settings| settings.steps_copy_markdown = copy_markdown);
    let mut inputs = Vec::new();
    let mut notes = Vec::new();
    for step in &steps {
        match super::upload_input(core, &step.capture_id) {
            Ok(input) => {
                inputs.push(input);
                notes.push(step.caption.clone());
            }
            Err(error) => log::warn!("A step's capture is gone: {error}"),
        }
    }
    if inputs.is_empty() {
        return Err(t!("This capture is no longer on this PC."));
    }
    let guide = StepsGuide::new(title, &notes, copy_markdown, &default_title(crate::util::now_millis()));
    *SESSION.lock().unwrap() = None;
    close_window(core);
    changed(core);
    crate::uploads::upload_steps(core, inputs, destination, Arc::new(guide));
    Ok(())
}

// MARK: - The window

/// The floating list, kept out of captures (on Windows by the system; on
/// Linux it's hidden while the screens are frozen).
pub fn show(core: &SharedCore) {
    let app = core.app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(window) = app.get_webview_window(LABEL) {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        let built = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::App("index.html#/steps".into()))
            .title(format!("{} - Aktar", t!("Steps")))
            .background_color(crate::windows::background_color())
            .inner_size(WINDOW.0, WINDOW.1)
            .min_inner_size(320.0, 260.0)
            .always_on_top(true)
            .minimizable(false)
            .maximizable(false)
            .visible(false)
            .build();
        match built {
            Ok(window) => {
                place(&app, &window);
                #[cfg(windows)]
                if let Ok(hwnd) = window.hwnd() {
                    super::grab_windows::exclude_from_capture(hwnd.0 as isize);
                }
                let _ = window.show();
                let _ = window.set_focus();
            }
            Err(error) => log::error!("Could not open the steps window: {error}"),
        }
    });
}

/// Top right of the monitor with the pointer (where the system lets the
/// app place it).
fn place(app: &tauri::AppHandle, window: &tauri::WebviewWindow) {
    let cursor = app.cursor_position().ok();
    let monitor = cursor.and_then(|cursor| app.monitor_from_point(cursor.x, cursor.y).ok().flatten()).or_else(|| app.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        let scale = monitor.scale_factor();
        let area = monitor.work_area();
        let width = (WINDOW.0 * scale) as i32;
        let margin = (16.0 * scale) as i32;
        let x = area.position.x + area.size.width as i32 - width - margin;
        let y = area.position.y + margin;
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

fn close_window(core: &SharedCore) {
    if let Some(window) = core.app.get_webview_window(LABEL) {
        let _ = window.destroy();
    }
}

/// Linux has no way to keep a window out of a capture: the list is hidden
/// while the screens are read, and shown again after.
#[cfg(target_os = "linux")]
pub fn hide_for_capture(app: &tauri::AppHandle) -> bool {
    match app.get_webview_window(LABEL) {
        Some(window) if window.is_visible().unwrap_or(false) => window.hide().is_ok(),
        _ => false,
    }
}

#[cfg(target_os = "linux")]
pub fn show_after_capture(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: &str) -> Step {
        Step { id: id.into(), capture_id: format!("C-{id}"), caption: String::new() }
    }

    #[test]
    fn makes_the_guide() {
        let guide = StepsGuide::new("  ", &["Open Settings\nthen General".into(), String::new(), "x".repeat(600)], true, "Steps 2026-12-08");
        assert_eq!(guide.title, "Steps 2026-12-08");
        assert_eq!(guide.note(0), Some("Open Settings then General"));
        assert_eq!(guide.note(1), None);
        assert_eq!(guide.note(2).unwrap().chars().count(), 500);
        assert_eq!(guide.note(9), None);
        assert_eq!(StepsGuide::new(" Set up \n", &[], false, "x").title, "Set up");
        assert_eq!(caption("  a\r\n\r\nb  "), "a b");
    }

    #[test]
    fn writes_the_markdown() {
        let guide = StepsGuide::new("Set up Aktar", &["Open Settings".into(), String::new(), "Pick a bucket".into()], true, "");
        let files = vec![(0, "https://cdn.example.com/1.png".to_string()), (2, "https://cdn.example.com/3.png".to_string())];
        assert_eq!(
            guide.markdown(Some("https://cdn.example.com/1.png.gallery.html"), &files),
            "# Set up Aktar\n\nhttps://cdn.example.com/1.png.gallery.html\n\n## 1. Open Settings\n\n![](https://cdn.example.com/1.png)\n\n## 2. Pick a bucket\n\n![](https://cdn.example.com/3.png)\n"
        );
        // Without a page, and a step without a caption.
        let files = vec![(1, "https://x/2.png".to_string())];
        assert_eq!(guide.markdown(None, &files), "# Set up Aktar\n\n## 1.\n\n![](https://x/2.png)\n");
    }

    #[test]
    fn moves_steps() {
        let mut steps = vec![step("a"), step("b"), step("c")];
        move_step(&mut steps, "c", 0);
        assert_eq!(steps.iter().map(|step| step.id.as_str()).collect::<String>(), "cab");
        move_step(&mut steps, "c", 9);
        assert_eq!(steps.iter().map(|step| step.id.as_str()).collect::<String>(), "abc");
        move_step(&mut steps, "x", 0);
        assert_eq!(steps.len(), 3);
    }
}
