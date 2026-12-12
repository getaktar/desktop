//! What the overlay, the editor, pins, the quick access card and the
//! Library ask of the captures (the Mac repo's docs/capture-editor.md).

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, State, WebviewWindow};

use super::document::Document;
use super::overlay::{self, Area, OverlayInfo};
use super::scrolling;
use super::stitch::Direction;
use super::{ui, CaptureInfo};
use crate::core::SharedCore;
use crate::t;

type Core<'a> = State<'a, SharedCore>;

fn overlay_index(window: &WebviewWindow) -> Option<usize> {
    window.label().strip_prefix(overlay::LABEL_PREFIX)?.parse().ok()
}

// MARK: - Overlay

#[tauri::command]
pub fn capture_overlay_info(core: Core, window: WebviewWindow) -> Option<OverlayInfo> {
    overlay::info(&core, overlay_index(&window)?)
}

/// The monitor's still as raw RGBA rows (width x height x 4 bytes).
#[tauri::command]
pub fn capture_overlay_still(window: WebviewWindow) -> Result<tauri::ipc::Response, String> {
    let still = overlay_index(&window).and_then(overlay::still_pixels).ok_or("The capture is over")?;
    Ok(tauri::ipc::Response::new(still.rgba.clone()))
}

#[tauri::command]
pub fn capture_overlay_ready(app: AppHandle, window: WebviewWindow) {
    overlay::ready(&app, window.label());
}

#[tauri::command]
pub fn capture_overlay_focus(app: AppHandle, window: WebviewWindow) {
    overlay::focus(&app, window.label());
}

/// "C": the color at a still pixel, copied as `#RRGGBB`.
#[tauri::command]
pub fn capture_overlay_color(window: WebviewWindow, x: i32, y: i32) -> Option<String> {
    overlay::pick_color(overlay_index(&window)?, x, y)
}

#[tauri::command]
pub async fn capture_overlay_finish(core: Core<'_>, window: WebviewWindow, area: Area, action: String) -> Result<(), String> {
    let index = overlay_index(&window).ok_or("Not an overlay")?;
    overlay::finish(&core, index, area, &action).await
}

/// "R": the last area again. False when there's none on any monitor.
#[tauri::command]
pub async fn capture_overlay_repeat(core: Core<'_>) -> Result<bool, String> {
    overlay::repeat(&core).await
}

#[tauri::command]
pub fn capture_overlay_cancel(app: AppHandle) {
    overlay::end(&app);
}

// MARK: - Scrolling capture

/// "S" on an area: it becomes a scrolling capture.
#[tauri::command]
pub async fn capture_scroll_start(core: Core<'_>, window: WebviewWindow, area: Area) -> Result<(), String> {
    let index = overlay_index(&window).ok_or("Not an overlay")?;
    overlay::start_scrolling(&core, index, area).await
}

#[tauri::command]
pub fn capture_scroll_info() -> Option<scrolling::ScrollInfo> {
    scrolling::info()
}

/// The stitched image so far, small, as PNG bytes.
#[tauri::command]
pub async fn capture_scroll_preview() -> Result<tauri::ipc::Response, String> {
    let png = tauri::async_runtime::spawn_blocking(scrolling::preview).await.map_err(|error| error.to_string())?;
    png.map(tauri::ipc::Response::new).ok_or_else(|| "Nothing yet".to_string())
}

#[tauri::command]
pub fn capture_scroll_set(core: Core, direction: Option<Direction>, auto_scroll: Option<bool>) {
    scrolling::set(&core, direction, auto_scroll);
}

/// Done (`done`) or Esc.
#[tauri::command]
pub fn capture_scroll_finish(done: bool) {
    scrolling::finish(done);
}

// MARK: - Captures

/// Recent Captures: the last 20.
#[tauri::command]
pub async fn captures_recent(core: Core<'_>) -> Result<Vec<CaptureInfo>, String> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || super::recent(&core)).await.map_err(|error| error.to_string())
}

#[tauri::command]
pub fn capture_info(core: Core, id: String) -> Option<CaptureInfo> {
    super::info(&core, &id)
}

/// The ids of the captures on this PC, for the Library's Edit Again.
#[tauri::command]
pub fn capture_ids(core: Core) -> Vec<String> {
    core.captures.ids().into_iter().collect()
}

/// A small PNG of the capture as it is now.
#[tauri::command]
pub async fn capture_thumbnail(core: Core<'_>, id: String) -> Result<tauri::ipc::Response, String> {
    let core = core.inner().clone();
    let data = tauri::async_runtime::spawn_blocking(move || core.captures.thumbnail(&id)).await.map_err(|error| error.to_string())?;
    data.map(tauri::ipc::Response::new).ok_or_else(|| t!("This capture is no longer on this PC."))
}

/// An action on a capture: `upload`, `copyLink`, `copy`, `edit`, `pin`,
/// `save`.
#[tauri::command]
pub async fn capture_action(core: Core<'_>, id: String, action: String) -> Result<(), String> {
    let core = core.inner().clone();
    super::run_action(&core, &id, &action, Default::default()).await?;
    if action == "upload" {
        super::changed(&core);
    }
    Ok(())
}

/// Edit Again on a history record: the editor with the capture's document,
/// whose Save and Replace writes over the record's file.
#[tauri::command]
pub fn capture_edit_record(core: Core, record_id: String) -> Result<(), String> {
    let record = core.history.get(&record_id).ok_or_else(|| t!("This upload is no longer in your history."))?;
    let capture_id = record.capture_id.filter(|id| core.captures.exists(id)).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    // A recording opens the trim editor (docs/recording-tools.md, part 3).
    if core.captures.recording(&capture_id).is_some() {
        ui::open_video_editor(&core.app, &capture_id, Some(&record.id));
    } else {
        ui::open_editor(&core.app, &capture_id, Some(&record.id));
    }
    Ok(())
}

// MARK: - Editor

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorLoad {
    /// The saved document, as it was written (unknown items and keys
    /// included); none before the first edit.
    document: Option<Value>,
    /// The original's size in pixels.
    width: u32,
    height: u32,
    /// A newer version's document: shown, never saved over.
    read_only: bool,
    /// For Edit Again: the record whose file Save and Replace writes over,
    /// with its name.
    record_id: Option<String>,
    record_name: Option<String>,
    created_at: i64,
}

#[tauri::command]
pub fn editor_load(core: Core, id: String, record_id: Option<String>) -> Result<EditorLoad, String> {
    let original = core.captures.original(&id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let (width, height) = image::image_dimensions(&original).map_err(|error| error.to_string())?;
    let document = core.captures.document(&id);
    let record = record_id.and_then(|record_id| core.history.get(&record_id));
    let created_at = core.captures.list().into_iter().find(|(capture, _)| *capture == id).map_or(0, |(_, at)| at);
    Ok(EditorLoad {
        read_only: document.as_ref().is_some_and(Document::is_read_only),
        document: document.map(|document| document.to_value()),
        width,
        height,
        record_name: record.as_ref().map(|record| record.local_filename.clone()),
        record_id: record.map(|record| record.id),
        created_at,
    })
}

/// The untouched capture, as PNG bytes.
#[tauri::command]
pub async fn editor_original(core: Core<'_>, id: String) -> Result<tauri::ipc::Response, String> {
    let path = core.captures.original(&id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let data = tokio::fs::read(path).await.map_err(|error| error.to_string())?;
    Ok(tauri::ipc::Response::new(data))
}

/// The capture as it is now (the edit, else the original), as PNG bytes:
/// what a pin shows.
#[tauri::command]
pub async fn capture_image(core: Core<'_>, id: String) -> Result<tauri::ipc::Response, String> {
    let path = core.captures.current_image(&id).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let data = tokio::fs::read(path).await.map_err(|error| error.to_string())?;
    Ok(tauri::ipc::Response::new(data))
}

/// Splits the editor's export: a 4-byte big-endian length, the document's
/// JSON, then the PNG.
fn split_export(body: &[u8]) -> Result<(Document, &[u8]), String> {
    let length = body.get(..4).map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize).ok_or("Empty export")?;
    let json = body.get(4..4 + length).ok_or("Short export")?;
    let png = &body[4 + length..];
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("The export isn't a PNG".into());
    }
    let document = Document::from_slice(json).map_err(|error| error.to_string())?;
    Ok((document, png))
}

/// The editor's export (see `split_export`) with headers `x-capture-id`,
/// `x-action` (`save`, `upload`, `replace`, `copy`, `saveAs`, `pin`) and,
/// for `replace`, `x-record-id`. The document and the flat image are
/// written to the capture's folder first; the action goes from there.
#[tauri::command]
pub async fn editor_save(core: Core<'_>, request: tauri::ipc::Request<'_>) -> Result<bool, String> {
    let tauri::ipc::InvokeBody::Raw(body) = request.body() else { return Err("Expected the export's bytes".into()) };
    let header = |name: &str| request.headers().get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
    let id = header("x-capture-id").ok_or("No capture")?;
    let action = header("x-action").unwrap_or_else(|| "save".into());
    let (document, png) = split_export(body)?;
    let core = core.inner().clone();
    {
        let core = core.clone();
        let id = id.clone();
        let png = png.to_vec();
        tauri::async_runtime::spawn_blocking(move || core.captures.save_edit(&id, &document, &png)).await.map_err(|error| error.to_string())??;
    }
    let result = match action.as_str() {
        "save" => Ok(true),
        "upload" => super::upload(&core, &id, Default::default()).map(|()| true),
        "replace" => {
            let record_id = header("x-record-id").ok_or("No record")?;
            super::replace(&core, &id, &record_id).map(|()| true)
        }
        "saveAs" => super::save_as(&core, &id).await,
        other => super::run_action(&core, &id, other, Default::default()).await.map(|()| true),
    };
    super::changed(&core);
    result
}

// MARK: - Pins and the quick access card

#[tauri::command]
pub fn pin_menu(window: WebviewWindow) -> Result<(), String> {
    ui::show_pin_menu(&window).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn quick_access_list(core: Core) -> Vec<CaptureInfo> {
    ui::quick_access_ids().into_iter().filter_map(|id| super::info(&core, &id)).collect()
}

/// A card closed; none closes them all.
#[tauri::command]
pub fn quick_access_dismiss(app: AppHandle, id: Option<String>) {
    ui::dismiss_quick_access(&app, id.as_deref());
}

/// The card's page measured its height (logical pixels).
#[tauri::command]
pub fn quick_access_place(app: AppHandle, height: f64) {
    ui::place_quick_access(&app, height);
}

/// Starts dragging the capture's PNG out of the card.
#[tauri::command]
pub fn capture_drag(app: AppHandle, window: WebviewWindow, id: String) -> Result<(), String> {
    ui::drag_out(&app, &window, &id)
}

// MARK: - Step capture

#[tauri::command]
pub fn steps_state(core: Core) -> super::steps::StepsState {
    super::steps::state(&core)
}

#[tauri::command]
pub fn steps_start(core: Core) {
    super::steps::start(&core);
}

/// Finish… from the panel: the list with its dialog open.
#[tauri::command]
pub fn steps_request_finish(core: Core) {
    super::steps::request_finish(&core);
}

/// Whether the list should open its Finish dialog now (asked once).
#[tauri::command]
pub fn steps_take_finish_request() -> bool {
    super::steps::take_finish_request()
}

#[tauri::command]
pub fn steps_remove(core: Core, id: String) {
    super::steps::remove(&core, &id);
}

#[tauri::command]
pub fn steps_move(core: Core, id: String, index: usize) {
    super::steps::move_to(&core, &id, index);
}

#[tauri::command]
pub fn steps_caption(id: String, caption: String) {
    super::steps::set_caption(&id, &caption);
}

#[tauri::command]
pub fn steps_edit(core: Core, id: String) {
    super::steps::edit(&core, &id);
}

/// Capture: another step, with Aktar's own overlay whatever "Capture
/// with" says.
#[tauri::command]
pub fn steps_capture(core: Core) {
    crate::capture::start_own(&core);
}

#[tauri::command]
pub fn steps_discard(core: Core) {
    super::steps::discard(&core);
}

#[tauri::command]
pub fn steps_finish(core: Core, title: String, copy_markdown: bool) -> Result<(), String> {
    super::steps::finish(&core, &title, copy_markdown)
}

// MARK: - Combine and Split (docs/checks-and-extras.md, part 4)

/// Combine's live preview: the canvas's size and a small PNG of it.
#[tauri::command]
pub async fn captures_combine_preview(core: Core<'_>, sources: Vec<super::combine::Source>, options: super::combine::CombineOptions, fresh: bool) -> Result<tauri::ipc::Response, String> {
    let core = core.inner().clone();
    let (width, height, png) = super::combine::preview(&core, &sources, &options, fresh).await?;
    // The combined size first (two little-endian u32s), then the PNG.
    let mut data = Vec::with_capacity(png.len() + 8);
    data.extend_from_slice(&width.to_le_bytes());
    data.extend_from_slice(&height.to_le_bytes());
    data.extend_from_slice(&png);
    Ok(tauri::ipc::Response::new(data))
}

/// Combine: a new capture from 2 to 20 images, opened in the editor.
#[tauri::command]
pub async fn captures_combine(core: Core<'_>, sources: Vec<super::combine::Source>, options: super::combine::CombineOptions) -> Result<String, String> {
    let core = core.inner().clone();
    let id = super::combine::combine(&core, &sources, &options).await?;
    ui::open_editor(&core.app, &id, None);
    Ok(id)
}

/// A layer's PNG (an `image` item's file).
#[tauri::command]
pub async fn editor_layer(core: Core<'_>, id: String, src: String) -> Result<tauri::ipc::Response, String> {
    let path = core.captures.layer(&id, &src).ok_or_else(|| t!("This capture is no longer on this PC."))?;
    let data = tokio::fs::read(path).await.map_err(|error| error.to_string())?;
    Ok(tauri::ipc::Response::new(data))
}

/// Split: the editor's export (a PNG) with headers `x-capture-id`,
/// `x-guides` (`{"xs": [...], "ys": [...]}`, the inner lines in export
/// pixels) and `x-action` (`upload`: the parts as one upload, a gallery
/// where the destination makes share pages; `save`: into a folder the
/// user picks). False when the folder dialog was cancelled.
#[tauri::command]
pub async fn editor_split(core: Core<'_>, request: tauri::ipc::Request<'_>) -> Result<bool, String> {
    #[derive(serde::Deserialize)]
    struct Guides {
        xs: Vec<u32>,
        ys: Vec<u32>,
    }
    let tauri::ipc::InvokeBody::Raw(body) = request.body() else { return Err("Expected the export's bytes".into()) };
    let header = |name: &str| request.headers().get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
    let id = header("x-capture-id").ok_or("No capture")?;
    let guides: Guides = serde_json::from_str(&header("x-guides").ok_or("No guides")?).map_err(|error| error.to_string())?;
    let action = header("x-action").unwrap_or_else(|| "upload".into());
    let core = core.inner().clone();
    if !core.captures.exists(&id) {
        return Err(t!("This capture is no longer on this PC."));
    }
    let created_at = core.captures.list().into_iter().find(|(capture, _)| *capture == id).map_or_else(crate::util::now_millis, |(_, at)| at);
    let filename = super::capture_filename(created_at);
    let stem = filename.strip_suffix(".png").unwrap_or(&filename).to_string();
    let png = body.to_vec();
    let pieces = tauri::async_runtime::spawn_blocking(move || super::combine::cut(&png, &stem, &guides.xs, &guides.ys)).await.map_err(|error| error.to_string())??;
    if action == "save" {
        use tauri_plugin_dialog::DialogExt;
        let (sender, receiver) = tokio::sync::oneshot::channel();
        core.app.dialog().file().pick_folder(move |path| {
            let _ = sender.send(path);
        });
        let Some(folder) = receiver.await.map_err(|error| error.to_string())? else { return Ok(false) };
        let folder = folder.into_path().map_err(|error| error.to_string())?;
        for (name, data) in pieces {
            let target = super::combine::free_name(&folder, &name);
            std::fs::write(&target, data).map_err(|error| error.to_string())?;
        }
        return Ok(true);
    }
    let mut inputs = Vec::with_capacity(pieces.len());
    for (name, data) in pieces {
        let (path, _) = crate::clipboard::new_capture_file("png").ok_or_else(|| t!("The upload could not be queued."))?;
        std::fs::write(&path, data).map_err(|error| error.to_string())?;
        inputs.push(crate::clipboard::temporary_input(path, name));
    }
    crate::uploads::enqueue(&core, inputs, None);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_editors_export() {
        let document = Document::new(4, 3, 1.0, "2026-12-08T10:00:00Z");
        let json = serde_json::to_vec(&document).unwrap();
        let png = super::super::encode_png(&image::RgbaImage::new(1, 1)).unwrap();
        let mut body = (json.len() as u32).to_be_bytes().to_vec();
        body.extend(&json);
        body.extend(&png);
        let (parsed, image) = split_export(&body).unwrap();
        assert_eq!(parsed, document);
        assert_eq!(image, png.as_slice());
        assert!(split_export(&body[..10]).is_err());
        assert!(split_export(&[]).is_err());
        let mut not_png = body[..4 + json.len()].to_vec();
        not_png.extend(b"GIF89a");
        assert!(split_export(&not_png).is_err());
    }
}
