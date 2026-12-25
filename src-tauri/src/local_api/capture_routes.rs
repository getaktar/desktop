//! The endpoints behind the CLI's MCP tools (the Mac repo's
//! docs/screen-recording.md, part 4), with the same JSON as the Mac's
//! LocalAPIRouter+Capture.swift. Screenshots and recordings always show
//! that they happened: a notification naming the token, and the recording
//! indicator in the tray.
//!
//! ```text
//! POST /v1/captures                 {"display", "windowTitle", "upload"}
//! POST /v1/recordings               {"display", "windowTitle", "audio", "maxSeconds"}
//! POST /v1/recordings/current/stop
//! GET  /v1/recordings/current       (read)
//! POST /v1/text-recognition         (raw image bytes; read-only tokens too)
//! POST /v1/galleries                {"uploadIds", "title"}
//! POST /v1/uploads/{id}/share-page
//! POST /v1/file-requests            {"destinationId", "title", "expiresIn", "maxFiles", "maxBytes", "note"}
//! GET  /v1/stats?days=30            (read)
//! ```
//!
//! Displays are numbered from 1, the main one (at the virtual screen's
//! origin) first, then from left to right. `windowTitle` matches part of a
//! window's title, ignoring case; a window's screenshot is its frame cut
//! out of the screen, so a window in front of it shows too. Wayland has no
//! way to find windows by title.

use serde::{Deserialize, Serialize};

use super::router::{decode, decode_optional, routed, run};
use super::server::{Request, Response};
use crate::captures::overlay::{self, Area, Still};
use crate::core::SharedCore;
use crate::recording::session;
use crate::recording::{Monitor, Target};
use crate::t;

/// Routes for this part, or None when the request isn't one of them.
pub async fn handle(core: &SharedCore, request: &Request, route: &[&str]) -> Option<Response> {
    let response = match (request.method.as_str(), route) {
        ("POST", ["captures"]) => capture_screenshot(core, request).await,
        ("POST", ["recordings"]) => start_recording(core, request).await,
        ("POST", ["recordings", "current", "stop"]) => stop_recording(core).await,
        ("GET", ["recordings", "current"]) => Response::json(200, serde_json::json!({ "recording": session::current().map(|session| recording_dto(&session.status())) })),
        ("POST", ["text-recognition"]) => recognize_text(request).await,
        ("POST", ["galleries"]) => create_gallery(core, request).await,
        ("POST", ["uploads", id, "share-page"]) => create_share_page(core, id).await,
        ("POST", ["file-requests"]) => create_file_request(core, request).await,
        ("GET", ["stats"]) => stats(core, request),
        _ => return None,
    };
    Some(response)
}

/// The client's name for notifications: the token's, or "An app".
fn client_name(request: &Request) -> String {
    match &request.client {
        Some(client) if !client.is_default && !client.name.trim().is_empty() => client.name.clone(),
        _ => t!("An app"),
    }
}

// MARK: - Targets

/// What a screenshot or recording is of.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CaptureTargetBody {
    display: Option<i64>,
    window_title: Option<String>,
    upload: Option<bool>,
    audio: Option<bool>,
    max_seconds: Option<f64>,
    /// `POST /v1/recordings`: "video" or "gif" (docs/recording-tools.md).
    format: Option<String>,
    /// `POST /v1/recordings`: the webcam bubble, clicks and keystrokes
    /// (keys only once the user turned them on; the API never asks).
    webcam: Option<bool>,
    clicks: Option<bool>,
    keys: Option<bool>,
}

/// The recording's `format`, or the 400 for anything else.
fn recording_format(value: Option<&str>) -> Result<Option<crate::recording::RecordingFormat>, Response> {
    match value {
        None => Ok(None),
        Some("video" | "mp4") => Ok(Some(crate::recording::RecordingFormat::Video)),
        Some("gif") => Ok(Some(crate::recording::RecordingFormat::Gif)),
        Some(_) => Err(Response::error(400, "format must be \"video\" or \"gif\".")),
    }
}

/// The stills' order as the API numbers them: the one at the virtual
/// screen's origin first, then left to right, top to bottom.
fn display_order(places: &[(i32, i32)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by_key(|&index| {
        let (x, y) = places[index];
        (!(x == 0 && y == 0), x, y)
    });
    order
}

/// A screen and, for a window, its frame (virtual screen pixels) and handle
/// (an HWND on Windows, else 0).
struct Resolved {
    still: Still,
    window: Option<(Area, u64)>,
}

fn not_found_display(number: i64) -> Response {
    Response::error(404, format!("No display {number}. Displays are numbered from 1, the main one first."))
}

/// The screens now, and the one (or the window) the body names.
async fn resolve(core: &SharedCore, body: &CaptureTargetBody) -> Result<Resolved, Response> {
    let title = body.window_title.as_deref().map(str::trim).filter(|title| !title.is_empty());
    if title.is_some() && wayland() {
        return Err(Response::error(409, "Windows can't be picked by title on Wayland."));
    }
    let (stills, _, _) = overlay::grab(&core.app).await.map_err(|error| Response::error(500, format!("The screen couldn't be read: {error}")))?;
    if let Some(title) = title {
        let windows = titled_windows().await;
        let needle = title.to_lowercase();
        let Some((frame, handle)) = windows.into_iter().find(|(name, _, _)| name.to_lowercase().contains(&needle)).map(|(_, frame, handle)| (frame, handle)) else {
            return Err(Response::error(404, format!("No window whose title contains \"{title}\".")));
        };
        // The screen with the most of the window.
        let overlap = |still: &Still| frame.on_monitor(still.x, still.y, still.width, still.height).map_or(0, |area| i64::from(area.width) * i64::from(area.height));
        let still = stills.into_iter().max_by_key(overlap).filter(|still| overlap(still) > 0);
        let Some(still) = still else { return Err(Response::error(404, format!("No window whose title contains \"{title}\"."))) };
        return Ok(Resolved { still, window: Some((frame, handle)) });
    }
    let number = body.display.unwrap_or(1);
    let order = display_order(&stills.iter().map(|still| (still.x, still.y)).collect::<Vec<_>>());
    let Some(&index) = usize::try_from(number).ok().and_then(|number| number.checked_sub(1)).and_then(|index| order.get(index)) else {
        return Err(not_found_display(number));
    };
    let still = stills.into_iter().nth(index).ok_or_else(|| not_found_display(number))?;
    Ok(Resolved { still, window: None })
}

#[cfg(target_os = "linux")]
fn wayland() -> bool {
    crate::linux::is_wayland()
}

#[cfg(not(target_os = "linux"))]
fn wayland() -> bool {
    false
}

/// Every window with its title, frame and handle, front to back.
async fn titled_windows() -> Vec<(String, Area, u64)> {
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(windows)]
        {
            crate::captures::grab_windows::titled_windows()
                .into_iter()
                .map(|(title, frame)| (title, Area { x: frame.x, y: frame.y, width: frame.width, height: frame.height }, frame.handle as u64))
                .collect::<Vec<_>>()
        }
        #[cfg(target_os = "linux")]
        {
            crate::captures::grab_linux::x11_titled_windows()
                .unwrap_or_default()
                .into_iter()
                .map(|(title, frame)| (title, Area { x: frame.x, y: frame.y, width: frame.width, height: frame.height }, 0))
                .collect::<Vec<_>>()
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        Vec::new()
    })
    .await
    .unwrap_or_default()
}

impl Resolved {
    fn monitor(&self) -> Monitor {
        let still = &self.still;
        Monitor { frame: Area { x: still.x, y: still.y, width: still.width as i32, height: still.height as i32 }, scale: still.scale, logical: Some(overlay::logical_frame(still)) }
    }

    /// The window's part of its screen, in the still's pixels.
    fn window_area(&self) -> Option<Area> {
        let (frame, _) = self.window?;
        frame.on_monitor(self.still.x, self.still.y, self.still.width, self.still.height)
    }

    /// The screenshot: the screen, or the window cut out of it.
    fn image(&self) -> Option<image::RgbaImage> {
        let area = self.window_area().unwrap_or(Area { x: 0, y: 0, width: self.still.width as i32, height: self.still.height as i32 });
        overlay::crop(&self.still, area)
    }

    /// What to record: the screen, or the window (followed on Windows,
    /// its frame elsewhere).
    fn recording_target(&self) -> Target {
        let monitor = self.monitor();
        match self.window {
            Some((frame, handle)) if handle != 0 => Target::Window { handle, frame, monitor },
            Some((frame, _)) => match crate::recording::clip_to_monitor(frame, monitor.frame) {
                Some(area) => Target::Area { monitor, area },
                None => Target::Display { monitor },
            },
            None => Target::Display { monitor },
        }
    }
}

// MARK: - Screenshot

pub(super) const NO_DESTINATION: &str = "No destination to upload to. Add one in Aktar's Settings.";

async fn capture_screenshot(core: &SharedCore, request: &Request) -> Response {
    let body: CaptureTargetBody = decode_optional(request).unwrap_or_default();
    let resolved = match resolve(core, &body).await {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };
    let encoded = tauri::async_runtime::spawn_blocking(move || resolved.image().ok_or_else(|| "Empty".to_string()).and_then(|image| crate::captures::encode_png(&image))).await;
    let Ok(Ok(png)) = encoded else {
        return Response::error(500, "The screenshot couldn't be taken.");
    };
    crate::uploads::show_notification(core, &t!("{0} took a screenshot", client_name(request)), &t!("Through Aktar’s local API."));
    if body.upload != Some(true) {
        return Response::png(png);
    }
    let Ok(id) = core.captures.create(&png) else {
        return Response::error(500, "The screenshot couldn't be saved.");
    };
    crate::captures::changed(core);
    let input = match crate::captures::upload_input(core, &id) {
        Ok(input) => input,
        Err(_) => return Response::error(500, "The screenshot couldn't be saved."),
    };
    let Some(destination) = routed(core, &input.original_filename) else {
        return Response::error(404, NO_DESTINATION);
    };
    run(core, input, destination).await
}

// MARK: - Recording

/// `{state, elapsedSeconds, maxSeconds, requestedBy}`; the last two are
/// left out when they're not set, as the Mac's encoder does.
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct RecordingDto {
    state: &'static str,
    elapsed_seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    requested_by: Option<String>,
}

fn recording_dto(status: &session::Status) -> RecordingDto {
    RecordingDto {
        state: status.state.api_name(),
        elapsed_seconds: (status.elapsed_seconds * 10.0).round() / 10.0,
        max_seconds: status.max_seconds,
        requested_by: status.requested_by.clone(),
    }
}

/// `maxSeconds`: positive, 60 when left out, at most 600.
fn max_seconds(value: Option<f64>) -> Result<f64, Response> {
    match value {
        Some(seconds) if seconds.is_nan() || seconds <= 0.0 || seconds.is_infinite() => Err(Response::error(400, "maxSeconds must be a positive number.")),
        Some(seconds) => Ok(seconds.min(session::MAX_API_SECONDS)),
        None => Ok(session::DEFAULT_API_SECONDS),
    }
}

async fn start_recording(core: &SharedCore, request: &Request) -> Response {
    if session::current().is_some() {
        return Response::error(409, "A recording is already running. Stop it first.");
    }
    let body: CaptureTargetBody = match decode_optional(request) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let seconds = match max_seconds(body.max_seconds) {
        Ok(seconds) => seconds,
        Err(response) => return response,
    };
    let format = match recording_format(body.format.as_deref()) {
        Ok(format) => format,
        Err(response) => return response,
    };
    let resolved = match resolve(core, &body).await {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };
    let target = resolved.recording_target();
    let still = tauri::async_runtime::spawn_blocking(move || resolved.image()).await.ok().flatten();
    let start = session::StartRequest {
        target,
        origin: Default::default(),
        requested_by: Some(client_name(request)),
        max_seconds: Some(seconds),
        audio: body.audio,
        still,
        format,
        tools: crate::recording::tools::Overrides { webcam: body.webcam, clicks: body.clicks, keys: body.keys },
    };
    match session::start(core, start).await {
        Ok(session) => Response::json(201, serde_json::json!({ "recording": recording_dto(&session.status()) })),
        Err(error) => Response::error(500, error),
    }
}

/// Stops the recording and answers once its upload is done, like
/// `POST /v1/uploads`.
async fn stop_recording(core: &SharedCore) -> Response {
    let Some(current) = session::current() else {
        return Response::error(404, "No recording is running.");
    };
    let id = match current.stop_and_wait(core).await {
        Ok(id) => id,
        Err(error) => return Response::error(500, error),
    };
    let Some(input) = crate::captures::recording_input(core, &id) else {
        return Response::error(500, "The recording couldn't be prepared for upload.");
    };
    let Some(destination) = routed(core, &input.original_filename) else {
        return Response::error(404, NO_DESTINATION);
    };
    run(core, input, destination).await
}

// MARK: - Text recognition

/// `box`: x, y, width and height as fractions of the image from its top
/// left corner.
#[derive(Debug, Serialize, PartialEq)]
struct TextLineDto {
    text: String,
    #[serde(rename = "box")]
    box_: [f64; 4],
}

#[derive(Debug, Serialize)]
struct TextDto {
    text: String,
    lines: Vec<TextLineDto>,
}

/// A row's text (its cells joined by a space) and the box around them,
/// rounded to 4 decimals.
fn text_lines(rows: &[Vec<crate::text_format::Piece>]) -> Vec<TextLineDto> {
    rows.iter()
        .filter(|row| !row.is_empty())
        .map(|row| {
            let left = row.iter().map(|piece| piece.box_[0]).fold(f64::INFINITY, f64::min);
            let top = row.iter().map(|piece| piece.box_[1]).fold(f64::INFINITY, f64::min);
            let right = row.iter().map(|piece| piece.box_[0] + piece.box_[2]).fold(f64::NEG_INFINITY, f64::max);
            let bottom = row.iter().map(|piece| piece.box_[1] + piece.box_[3]).fold(f64::NEG_INFINITY, f64::max);
            let round = |value: f64| (value * 10_000.0).round() / 10_000.0;
            TextLineDto {
                text: row.iter().map(|piece| piece.text.as_str()).collect::<Vec<_>>().join(" "),
                box_: [round(left), round(top), round(right - left), round(bottom - top)],
            }
        })
        .collect()
}

async fn recognize_text(request: &Request) -> Response {
    let folder = std::env::temp_dir().join("AktarLocalAPI").join(format!("ocr-{}", crate::util::new_id()));
    let file = folder.join("image");
    let staged = async {
        tokio::fs::create_dir_all(&folder).await?;
        match &request.body_file {
            Some(body_file) => tokio::fs::copy(body_file, &file).await.map(|_| ()),
            None => tokio::fs::write(&file, &request.body).await,
        }
    };
    if request.body_file.is_none() && request.body.is_empty() {
        return Response::error(400, "Send the image's bytes as the request body.");
    }
    if staged.await.is_err() {
        let _ = tokio::fs::remove_dir_all(&folder).await;
        return Response::error(500, "The image couldn't be staged.");
    }
    let reading = file.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        // Only images the app can decode go to the engine.
        image::ImageReader::open(&reading).and_then(|reader| reader.with_guessed_format()).ok().and_then(|reader| reader.into_dimensions().ok())?;
        Some(crate::text_reader::read_rows(&reading))
    })
    .await;
    let _ = tokio::fs::remove_dir_all(&folder).await;
    match result {
        Ok(None) => Response::error(415, "The body isn't an image Aktar can read."),
        Ok(Some(Ok(rows))) => {
            let text = crate::text_format::format(&rows, crate::text_format::TextFormat::Plain);
            Response::json(200, TextDto { text, lines: text_lines(&rows) })
        }
        Ok(Some(Err(crate::text_reader::Reading::Unavailable(hint)))) => Response::error(503, hint),
        Ok(Some(Err(crate::text_reader::Reading::Unreadable))) => Response::error(415, "The body isn't an image Aktar can read."),
        Ok(Some(Err(_))) => Response::json(200, TextDto { text: String::new(), lines: Vec::new() }),
        Err(_) => Response::error(500, "The text couldn't be read."),
    }
}

// MARK: - Pages

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GalleryBody {
    #[serde(default)]
    upload_ids: Vec<String>,
    title: Option<String>,
}

#[derive(Debug, Serialize)]
struct GalleryDto {
    id: String,
    url: String,
    title: String,
    count: usize,
}

/// The gallery's uploads, checked: Err is the answer.
fn gallery_ids(body: Option<GalleryBody>) -> Result<(Vec<String>, Option<String>), Response> {
    let Some(body) = body.filter(|body| !body.upload_ids.is_empty()) else {
        return Err(Response::error(400, "uploadIds is required: the IDs of uploads already made."));
    };
    if body.upload_ids.iter().any(|id| uuid::Uuid::parse_str(id.trim()).is_err()) {
        return Err(Response::error(400, "uploadIds has an ID that isn't one."));
    }
    let title = body.title.map(|title| title.trim().to_string()).filter(|title| !title.is_empty());
    Ok((body.upload_ids.iter().map(|id| id.trim().to_string()).collect(), title))
}

async fn create_gallery(core: &SharedCore, request: &Request) -> Response {
    let (ids, title) = match gallery_ids(decode::<GalleryBody>(request).ok()) {
        Ok(found) => found,
        Err(response) => return response,
    };
    let records: Vec<_> = ids.iter().filter_map(|id| core.history.get_listed(id)).collect();
    if records.len() != ids.len() {
        return Response::error(404, "No upload with one of those IDs.");
    }
    let ids: Vec<String> = records.iter().map(|record| record.id.clone()).collect();
    let Some((host, _, _)) = crate::library::bulk::gallery_hosts(core, &ids).into_iter().next() else {
        return Response::error(409, "None of these uploads is on a destination that can hold share pages.");
    };
    let made = match crate::library::bulk::share_as_gallery(core, ids.clone(), &host, None).await {
        Ok(made) => made,
        Err(error) => return Response::error(502, error),
    };
    let mut gallery_title = made.gallery.title.clone();
    if let Some(title) = title {
        let library = core.history.library();
        // As it has them now: a file deleted since is off the page.
        let _alone = core.galleries.alone(&made.gallery.destination_id, &made.gallery.page_key).await;
        let member_ids = library.gallery(&made.gallery.id).map_or_else(|| made.gallery.member_ids.clone(), |gallery| gallery.member_ids);
        if library.set_gallery_members(&made.gallery.id, &member_ids, &title, crate::util::now_millis()).is_ok() {
            gallery_title = title;
        }
    }
    Response::json(201, serde_json::json!({ "gallery": GalleryDto { id: made.gallery.id.clone(), url: made.link.clone(), title: gallery_title, count: ids.len() } }))
}

/// The upload's share page: the one it has, or one written now next to the
/// file (the Mac's `ensureSharePage`). The bool is true when it was made.
async fn ensure_share_page(core: &SharedCore, record: &crate::history::UploadRecord) -> Result<(String, bool), Response> {
    use crate::share_page::{Kind, Page, PageFile};
    limited_refused(&record.object_key)?;
    if let Some(url) = &record.share_url {
        return Ok((url.clone(), false));
    }
    if record.encrypted {
        return Err(Response::error(409, t!("An encrypted upload already opens through its own page.")));
    }
    let allowed = core.destinations.find(Some(&record.destination_id)).filter(|destination| destination.id == record.destination_id && destination.capabilities().share_pages && destination.encryption.is_none());
    let Some(destination) = allowed else {
        return Err(Response::error(409, t!("This upload’s destination can’t hold share pages.")));
    };
    let (_, storage) = crate::library::bulk::storage_for(core, &destination.id).map_err(|error| Response::error(502, error))?;
    let now = crate::util::now_millis();
    let file = crate::library::bulk::gallery_file(core, record, now).await.map_err(|error| Response::error(502, error))?;
    let mut page = Page::new(Kind::File, &crate::i18n::current(), now).with_look(destination.page_theme.as_ref());
    page.files = Some(vec![PageFile {
        og_image: crate::share_page::og_image_for(&file.mime_type, file.size, &file.url, file.thumb.as_deref()),
        name: file.name,
        url: file.url,
        size: file.size,
        mime_type: file.mime_type,
        thumb: file.thumb,
        captions: file.captions,
        ..PageFile::default()
    }]);
    page.expires = file.expires_at.map(crate::share_page::iso8601);
    let page_key = crate::share_page::page_key(&record.object_key);
    let write_key = core.history.page_write_key(&destination.id, &page_key);
    storage.put_page(&write_key, crate::share_page::build_page(&page)).await.map_err(|error| Response::error(502, error.to_string()))?;
    // Comments and reactions on new share pages, as for pages made at upload.
    crate::edge::feedback::page_written(&destination, &page_key, false);
    core.history.set_share_page(std::slice::from_ref(&record.id), &page_key);
    core.notify(crate::core::events::HISTORY_CHANGED);
    let url = core.history.get(&record.id).and_then(|record| record.share_url).ok_or_else(|| Response::error(502, "The page was written but has no link."))?;
    Ok((crate::edge::feedback::new_page_link(&destination, &page_key, false).unwrap_or(url), true))
}

/// 400 for a limited key (Aktar Edge): a share page would show the file to
/// every visitor, around its download limit.
fn limited_refused(key: &str) -> Result<(), Response> {
    if crate::edge::links::is_limited_key(key) {
        return Err(Response::error(400, "A file with a download limit never gets a share page."));
    }
    Ok(())
}

async fn create_share_page(core: &SharedCore, id: &str) -> Response {
    let Some(record) = core.history.get(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    match ensure_share_page(core, &record).await {
        Ok((url, created)) => Response::json(if created { 201 } else { 200 }, serde_json::json!({ "sharePage": { "url": url } })),
        Err(response) => response,
    }
}

// MARK: - File requests

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileRequestBody {
    destination_id: Option<String>,
    title: Option<String>,
    expires_in: Option<f64>,
    max_files: Option<i64>,
    max_bytes: Option<i64>,
    note: Option<String>,
}

/// The longest a request stays open (presigned upload links work for 7
/// days at most), its most files and its biggest file.
const MAX_REQUEST_SECONDS: u64 = 7 * 86_400;
/// The Mac's defaults: a day, 10 files of up to 2 GB.
const DEFAULT_REQUEST_SECONDS: u64 = 86_400;
const DEFAULT_REQUEST_FILES: u32 = 10;
const DEFAULT_REQUEST_BYTES: u64 = 2_000_000_000;

/// The request to make from the body, checked as the Mac checks it.
fn new_request(body: FileRequestBody, destination_id: String) -> Result<crate::file_requests::NewRequest, Response> {
    let most_files = crate::file_requests::SLOT_COUNTS.iter().copied().max().unwrap_or(20);
    let most_bytes = crate::file_requests::SIZE_LIMITS.iter().copied().max().unwrap_or(5_000_000_000);
    let seconds = match body.expires_in {
        Some(seconds) if (3_600.0..=MAX_REQUEST_SECONDS as f64).contains(&seconds) => seconds.round() as u64,
        Some(_) => return Err(Response::error(400, "expiresIn is in seconds, from 3600 (1 hour) to 604800 (7 days).")),
        None => DEFAULT_REQUEST_SECONDS,
    };
    let slot_count = match body.max_files {
        Some(files) if files >= 1 && files <= i64::from(most_files) => files as u32,
        Some(_) => return Err(Response::error(400, format!("maxFiles must be from 1 to {most_files}."))),
        None => DEFAULT_REQUEST_FILES,
    };
    let max_bytes = match body.max_bytes {
        Some(bytes) if bytes >= 1 && bytes as u64 <= most_bytes => bytes as u64,
        Some(_) => return Err(Response::error(400, format!("maxBytes must be from 1 to {most_bytes}."))),
        None => DEFAULT_REQUEST_BYTES,
    };
    Ok(crate::file_requests::NewRequest {
        destination_id: Some(destination_id),
        title: body.title.unwrap_or_default(),
        note: body.note.unwrap_or_default(),
        seconds,
        slot_count,
        max_bytes,
        accept: String::new(),
        webhook: String::new(),
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FileRequestDto {
    id: String,
    url: String,
    expires_at: String,
    max_files: u32,
}

async fn create_file_request(core: &SharedCore, request: &Request) -> Response {
    let body: FileRequestBody = decode_optional(request).unwrap_or_default();
    let named = body.destination_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(str::to_string);
    let destination = match &named {
        Some(id) => core.destinations.find(Some(id)).filter(|destination| destination.id.eq_ignore_ascii_case(id)),
        None => core.destinations.default_destination(),
    };
    let Some(destination) = destination else {
        return Response::error(404, "No destination with that ID.");
    };
    let new = match new_request(body, destination.id) {
        Ok(new) => new,
        Err(response) => return response,
    };
    match crate::file_requests::create(core, new).await {
        Ok(created) => Response::json(
            201,
            serde_json::json!({ "fileRequest": FileRequestDto { id: created.id, url: created.link, expires_at: created.expires_at, max_files: created.slot_count } }),
        ),
        Err(crate::file_requests::CreateError::Cors { message, .. } | crate::file_requests::CreateError::Failed { message }) => Response::error(409, message),
    }
}

// MARK: - Stats

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct StatsDto {
    days: i64,
    uploads: usize,
    bytes: i64,
    destinations: Vec<StatsDestination>,
    /// Clicks the app knows of, from the short links' last check.
    short_link_clicks: i64,
}

#[derive(Debug, Serialize, PartialEq)]
struct StatsDestination {
    id: String,
    name: String,
    uploads: usize,
    bytes: i64,
}

/// `days` from the query: 30 when left out, 1 to 3650.
fn stats_days(value: Option<&String>) -> Result<i64, Response> {
    match value {
        None => Ok(30),
        Some(text) => match text.trim().parse::<i64>() {
            Ok(days) if (1..=3_650).contains(&days) => Ok(days),
            _ => Err(Response::error(400, "days must be from 1 to 3650.")),
        },
    }
}

/// The uploads since `since` (Unix milliseconds) to the destinations that
/// still exist (`(id, name)`), counted per destination, busiest first.
/// `clicks` is an upload's short link's known clicks.
fn aggregate(records: &[crate::history::UploadRecord], destinations: &[(String, String)], since: i64, days: i64, clicks: impl Fn(&crate::history::UploadRecord) -> i64) -> StatsDto {
    let counted: Vec<&crate::history::UploadRecord> = records
        .iter()
        .filter(|record| record.created_at >= since && record.trashed_at.is_none() && destinations.iter().any(|(id, _)| *id == record.destination_id))
        .collect();
    let mut per: Vec<StatsDestination> = Vec::new();
    for record in &counted {
        match per.iter_mut().find(|entry| entry.id == record.destination_id) {
            Some(entry) => {
                entry.uploads += 1;
                entry.bytes += record.byte_size.max(0);
            }
            None => per.push(StatsDestination {
                id: record.destination_id.clone(),
                name: destinations.iter().find(|(id, _)| *id == record.destination_id).map(|(_, name)| name.clone()).unwrap_or_default(),
                uploads: 1,
                bytes: record.byte_size.max(0),
            }),
        }
    }
    per.sort_by_key(|entry| std::cmp::Reverse(entry.uploads));
    StatsDto {
        days,
        uploads: counted.len(),
        bytes: counted.iter().map(|record| record.byte_size.max(0)).sum(),
        destinations: per,
        short_link_clicks: counted.iter().map(|record| clicks(record)).sum(),
    }
}

fn stats(core: &SharedCore, request: &Request) -> Response {
    let days = match stats_days(request.query.get("days")) {
        Ok(days) => days,
        Err(response) => return response,
    };
    let since = crate::util::now_millis() - days * 86_400_000;
    let destinations: Vec<(String, String)> = core.destinations.all().iter().map(|destination| (destination.id.clone(), destination.name.clone())).collect();
    let records = core.history.all();
    let links = core.history.short_links();
    let clicks = |record: &crate::history::UploadRecord| record.short_link_id.as_deref().and_then(|id| links.get(id)).and_then(|link| link.clicks).unwrap_or(0);
    Response::json(200, aggregate(&records, &destinations, since, days, clicks))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(response: &Response) -> serde_json::Value {
        serde_json::from_slice(&response.body).unwrap()
    }

    #[test]
    fn a_limited_file_never_gets_a_share_page() {
        let response = limited_refused("aktar-limited/Q2xd8LmP0aZk3VbN7rT1yW/a.png").unwrap_err();
        assert_eq!(response.status, 400);
        assert_eq!(body(&response), serde_json::json!({ "error": "A file with a download limit never gets a share page." }));
        assert!(limited_refused("2026/aktar-limited/a.png").is_ok());
        assert!(limited_refused("2026/12/a.png").is_ok());
    }

    #[test]
    fn displays_are_numbered_main_first_then_left_to_right() {
        assert_eq!(display_order(&[(1920, 0), (0, 0), (-1280, 200)]), vec![1, 2, 0]);
        assert_eq!(display_order(&[(0, 0)]), vec![0]);
        // No monitor at the origin: left to right.
        assert_eq!(display_order(&[(100, 0), (-50, 0)]), vec![1, 0]);
    }

    #[test]
    fn max_seconds_is_positive_and_capped() {
        assert_eq!(max_seconds(None).unwrap(), 60.0);
        assert_eq!(max_seconds(Some(5.0)).unwrap(), 5.0);
        assert_eq!(max_seconds(Some(10_000.0)).unwrap(), 600.0);
        for bad in [0.0, -1.0, f64::NAN] {
            let response = max_seconds(Some(bad)).unwrap_err();
            assert_eq!(response.status, 400);
            assert_eq!(body(&response), serde_json::json!({ "error": "maxSeconds must be a positive number." }));
        }
    }

    #[test]
    fn recording_dto_leaves_out_what_isnt_set() {
        let status = session::Status {
            state: session::State::Recording,
            elapsed_seconds: 12.34,
            elapsed: "0:12".into(),
            max_seconds: None,
            requested_by: None,
            microphone: false,
            microphone_muted: false,
        };
        assert_eq!(serde_json::to_value(recording_dto(&status)).unwrap(), serde_json::json!({ "state": "recording", "elapsedSeconds": 12.3 }));
        let asked = session::Status { state: session::State::Preparing, max_seconds: Some(60.0), requested_by: Some("CLI".into()), ..status };
        assert_eq!(serde_json::to_value(recording_dto(&asked)).unwrap(), serde_json::json!({ "state": "starting", "elapsedSeconds": 12.3, "maxSeconds": 60.0, "requestedBy": "CLI" }));
    }

    #[test]
    fn text_lines_join_cells_and_round_boxes() {
        use crate::text_format::Piece;
        let rows = vec![
            vec![Piece { text: "Total".into(), box_: [0.1, 0.2, 0.1, 0.05] }, Piece { text: "42".into(), box_: [0.5, 0.199_99, 0.05, 0.051_234] }],
            vec![Piece { text: "Next".into(), box_: [0.1, 0.4, 0.2, 0.05] }],
        ];
        let lines = text_lines(&rows);
        assert_eq!(lines[0], TextLineDto { text: "Total 42".into(), box_: [0.1, 0.2, 0.45, 0.0512] });
        assert_eq!(serde_json::to_value(&lines[1]).unwrap(), serde_json::json!({ "text": "Next", "box": [0.1, 0.4, 0.2, 0.05] }));
    }

    #[test]
    fn gallery_bodies_are_checked() {
        let missing = gallery_ids(None).unwrap_err();
        assert_eq!(body(&missing)["error"], "uploadIds is required: the IDs of uploads already made.");
        let empty = gallery_ids(Some(GalleryBody { upload_ids: Vec::new(), title: None })).unwrap_err();
        assert_eq!(empty.status, 400);
        let odd = gallery_ids(Some(GalleryBody { upload_ids: vec!["nope".into()], title: None })).unwrap_err();
        assert_eq!(body(&odd)["error"], "uploadIds has an ID that isn't one.");
        let id = crate::util::new_id();
        let (ids, title) = gallery_ids(Some(GalleryBody { upload_ids: vec![format!(" {id} ")], title: Some("  ".into()) })).unwrap();
        assert_eq!((ids, title), (vec![id], None));
    }

    #[test]
    fn file_request_bodies_are_checked_like_the_macs() {
        let made = new_request(FileRequestBody::default(), "D".into()).unwrap();
        assert_eq!((made.seconds, made.slot_count, made.max_bytes), (86_400, 10, 2_000_000_000));
        let made = new_request(FileRequestBody { expires_in: Some(7_200.0), max_files: Some(3), max_bytes: Some(1_000), title: Some("Logs".into()), ..Default::default() }, "D".into()).unwrap();
        assert_eq!((made.seconds, made.slot_count, made.max_bytes, made.title.as_str()), (7_200, 3, 1_000, "Logs"));
        let error = |body: FileRequestBody| serde_json::from_slice::<serde_json::Value>(&new_request(body, "D".into()).unwrap_err().body).unwrap()["error"].as_str().unwrap().to_string();
        assert_eq!(error(FileRequestBody { expires_in: Some(60.0), ..Default::default() }), "expiresIn is in seconds, from 3600 (1 hour) to 604800 (7 days).");
        assert_eq!(error(FileRequestBody { expires_in: Some(604_801.0), ..Default::default() }), "expiresIn is in seconds, from 3600 (1 hour) to 604800 (7 days).");
        assert_eq!(error(FileRequestBody { max_files: Some(21), ..Default::default() }), "maxFiles must be from 1 to 20.");
        assert_eq!(error(FileRequestBody { max_files: Some(0), ..Default::default() }), "maxFiles must be from 1 to 20.");
        assert_eq!(error(FileRequestBody { max_bytes: Some(5_000_000_001), ..Default::default() }), "maxBytes must be from 1 to 5000000000.");
        assert_eq!(error(FileRequestBody { max_bytes: Some(0), ..Default::default() }), "maxBytes must be from 1 to 5000000000.");
    }

    #[test]
    fn stats_days_default_and_range() {
        assert_eq!(stats_days(None).unwrap(), 30);
        assert_eq!(stats_days(Some(&"7".to_string())).unwrap(), 7);
        for bad in ["0", "3651", "x"] {
            assert_eq!(body(&stats_days(Some(&bad.to_string())).unwrap_err())["error"], "days must be from 1 to 3650.");
        }
    }

    #[test]
    fn stats_count_recent_uploads_per_destination() {
        let config: crate::destinations::DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "A", "name": "Alpha", "preset": "customS3", "endpoint": "https://s3.example.com", "region": "auto",
            "bucket": "b", "publicBaseURL": "https://cdn.example.com", "objectPathTemplate": "{filename}.{ext}", "forcePathStyle": false
        }))
        .unwrap();
        let record = |id: &str, destination: &str, created_at: i64, size: i64| {
            let mut record = crate::history::UploadRecord::from_object(&config, "a.png", 0);
            record.id = id.into();
            record.destination_id = destination.into();
            record.created_at = created_at;
            record.byte_size = size;
            record
        };
        let mut trashed = record("T", "A", 2_000, 50);
        trashed.trashed_at = Some(3_000);
        let records = vec![record("1", "A", 2_000, 10), record("2", "B", 2_500, 20), record("3", "B", 3_000, 30), record("4", "A", 500, 99), record("5", "Gone", 2_000, 7), trashed];
        let destinations = vec![("A".to_string(), "Alpha".to_string()), ("B".to_string(), "Beta".to_string())];
        let stats = aggregate(&records, &destinations, 1_000, 30, |record| if record.id == "2" { 4 } else { 0 });
        assert_eq!(
            serde_json::to_value(&stats).unwrap(),
            serde_json::json!({
                "days": 30,
                "uploads": 3,
                "bytes": 60,
                "destinations": [{ "id": "B", "name": "Beta", "uploads": 2, "bytes": 50 }, { "id": "A", "name": "Alpha", "uploads": 1, "bytes": 10 }],
                "shortLinkClicks": 4
            })
        );
    }
}
