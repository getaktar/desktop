//! Maps local API requests onto the same pieces the app's own windows use,
//! so an upload started from Raycast shows up in the panel, lands in
//! history, and follows the Output settings exactly like one dropped on the
//! panel.
//!
//! ```text
//! GET    /v1/status
//! GET    /v1/tokens                                        (full access only; [{id, name, access, createdAt, lastUsedAt, isDefault}])
//! GET    /v1/destinations                                  (each with "edge": {url, mode, version} or null)
//! GET    /v1/uploads?query=&destinationId=&limit=&tag=&collectionId=&starred=1
//! PATCH  /v1/uploads/{id}                                  {"starred", "note", "addTags", "removeTags", "addCollections", "removeCollections"}
//! GET    /v1/tags                                          ([{id, name, color, count}])
//! GET    /v1/collections                                   ([{id, name, count}])
//! POST   /v1/uploads?filename=&destinationId=&prefix=&expires=&short=     (raw file bytes)
//! POST   /v1/uploads/clipboard?destinationId=&expires=&short=
//! DELETE /v1/uploads/{id}
//! GET    /v1/uploads/{id}/short-link                          (the active short link with its stats, or null)
//! POST   /v1/uploads/{id}/short-link                          (makes one, or returns the active one: 201 / 200)
//! POST   /v1/uploads/{id}/replace?filename=                    (raw file bytes; same key and link)
//! POST   /v1/uploads/{id}/gif                                  (a video made into a GIF, uploaded as a new upload)
//! GET    /v1/uploads/{id}/thumbnail?px=&generate=             (PNG; 204 when there's none)
//! GET    /v1/uploads/{id}/views                               (Aktar Edge: {views, downloads, firstViewedAt}; 404 without Edge)
//! GET    /v1/uploads/{id}/comments                            (Aktar Edge: {enabled, turnstile, reactions, comments}; read-only tokens too)
//! PUT    /v1/uploads/{id}/comments                            {"enabled"} (the page's comments and reactions; the same answer as GET)
//! DELETE /v1/uploads/{id}/comments/{commentId}                ({"ok": true})
//! GET    /v1/destinations/{id}/check                       (Check Bucket: {destinationId, destinationName, checkedAt, results}; 400 "not-s3")
//! GET    /v1/destinations/{id}/objects?prefix=&continuationToken=
//! DELETE /v1/destinations/{id}/objects?key=
//! PUT    /v1/destinations/{id}/objects?key=&filename=          (raw file bytes; replaces the file at key)
//! POST   /v1/destinations/{id}/objects/move                {"from", "to"} ("shortLinkStatus" in the reply)
//! POST   /v1/destinations/{id}/folders                     {"prefix", "name"}
//! POST   /v1/destinations/{id}/links                       {"key", "expiresIn"}
//! GET    /v1/destinations/{id}/thumbnail?key=&objectSize=&lastModified=&px=&generate=  (PNG; 204 when there's none)
//! GET    /v1/watched-folders
//! POST   /v1/watched-folders/pause                         {"minutes"} (none: until resumed)
//! POST   /v1/watched-folders/resume
//! POST   /v1/watched-folders/{id}                          {"enabled"}
//! POST   /v1/captures                                      {"display", "windowTitle", "upload"} (PNG, or the upload)
//! POST   /v1/recordings                                    {"display", "windowTitle", "audio", "maxSeconds", "format", "webcam", "clicks", "keys"}
//! POST   /v1/recordings/current/stop                       (stops it and answers with its upload)
//! GET    /v1/recordings/current                            ({"recording": {state, elapsedSeconds, maxSeconds, requestedBy} or null})
//! POST   /v1/text-recognition                              (raw image bytes; read-only tokens too; {text, lines})
//! POST   /v1/galleries                                     {"uploadIds", "title"}
//! POST   /v1/uploads/{id}/share-page                       (201 made, 200 it had one, 400 limited)
//! POST   /v1/file-requests                                 {"destinationId", "title", "expiresIn", "maxFiles", "maxBytes", "note"}
//! GET    /v1/stats?days=30
//! ```
//!
//! The last nine are `capture_routes`'s (the Mac repo's
//! docs/screen-recording.md, part 4).
//!
//! Uploads have `fallbackFrom` (the destination's name) when the
//! destination's fallback took them, and `mirrors` (`[{destination,
//! status}]`, the copies as they stand at response time) when the
//! destination sends copies (the Mac repo's docs/mirror-destinations.md).
//!
//! An upload's response is `{"upload": {..., "reused": false}, "reused": false}`; `reused`
//! is true when the same file was already uploaded there and that upload's
//! link was used instead (Settings > General > Reuse links for duplicate
//! files). Uploads with `prefix` are never reused.
//!
//! Without `destinationId`, an upload goes where the file's kind or
//! extension says ("Use for" in a destination's settings), else to the
//! default destination. Replacing a file writes it to the same key, so its
//! link keeps working; the reply is the upload, with `replacedAt`.
//!
//! `expires` is a number of days (1, 7, 14, or 30) after which the upload is
//! deleted. Left out or 0, it's kept: the app's "Delete after" setting never
//! applies here, so a script is never surprised by a file disappearing. It's
//! refused (409) for a destination whose bucket doesn't have Aktar's
//! lifecycle rules yet, since nothing would delete the file.
//!
//! The Library (the Mac repo's docs/library.md, "Local API"): each upload
//! has `starred`, `note`, `tags` (names) and `collections` (`[{id,
//! name}]`). `query` takes the search syntax (`tag:bug is:starred ...`)
//! and matches the text in images too, which is never returned: an upload
//! found by it has `textMatch: true`. `tag` (repeatable, by name),
//! `collectionId` and `starred=1` narrow the list further.
//!
//! Short links (the Mac repo's docs/short-links.md): every upload has
//! `shortUrl`, its active short link or null, and its `formats` use it.
//! `short=1` makes one for this upload whatever the destination's length
//! rule (409 when the destination has no shortener), `short=0` makes none;
//! left out, the destination decides. When making one fails the upload
//! still succeeds, with the reason in `shortLinkError`. A move can't ask
//! first the way the bucket view does: links whose provider can't change
//! their target are moved anyway and marked orphaned, and `shortLinkStatus`
//! says what happened ("none", "updated", "orphaned", or "notUpdated" when
//! an update failed and the original file was kept so the link still
//! works).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::server::{Request, Response};
use super::API_VERSION;
use crate::bucket;
use crate::core::{events, SharedCore};
use crate::credentials::{self, CredentialError};
use crate::destinations::DestinationConfig;
use crate::history::UploadRecord;
use crate::library::gallery_keeper::LostFile;
use crate::output::{self, resolve_public_url, OutputMode};
use crate::storage::{BucketListing, BucketObject};
use crate::uploads::{self, Expiry, JobState, UploadInput};
use crate::util::iso8601;

pub async fn handle(core: &SharedCore, request: Request) -> Response {
    let parts: Vec<&str> = request.path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.first() != Some(&"v1") {
        return Response::error(404, "Not found.");
    }
    let route = &parts[1..];
    // Screenshots, recordings, text recognition, pages, file requests and
    // stats (the Mac repo's docs/screen-recording.md, part 4).
    if let Some(response) = super::capture_routes::handle(core, &request, route).await {
        return response;
    }

    match (request.method.as_str(), route) {
        ("GET", ["status"]) => status(core),
        ("GET", ["tokens"]) => list_tokens(core, &request),
        ("GET", ["destinations"]) => {
            let destinations: Vec<DestinationDto> = core.destinations.all().iter().map(|d| destination_dto(core, d)).collect();
            Response::json(200, serde_json::json!({ "destinations": destinations }))
        }
        ("GET", ["uploads"]) => list_uploads(core, &request),
        ("POST", ["uploads"]) => upload_body(core, &request).await,
        ("POST", ["uploads", "clipboard"]) => upload_clipboard(core, &request).await,
        ("DELETE", ["uploads", id]) => delete_upload(core, id).await,
        ("PATCH", ["uploads", id]) => patch_upload(core, &request, id),
        ("GET", ["tags"]) => list_groups(core, crate::library::store::GroupKind::Tag),
        ("GET", ["collections"]) => list_groups(core, crate::library::store::GroupKind::Collection),
        ("GET", ["uploads", id, "short-link"]) => short_link(core, id).await,
        ("POST", ["uploads", id, "short-link"]) => create_short_link(core, id).await,
        ("POST", ["uploads", id, "replace"]) => replace_upload(core, &request, id).await,
        ("POST", ["uploads", id, "gif"]) => upload_gif(core, id).await,
        ("GET", ["uploads", id, "thumbnail"]) => upload_thumbnail(core, &request, id).await,
        ("GET", ["uploads", id, "views"]) => upload_views(core, id).await,
        ("POST", ["uploads", id, "limited-link"]) => limited_link(core, &request, id).await,
        ("GET", ["uploads", id, "comments"]) => upload_comments(core, id, None).await,
        ("PUT", ["uploads", id, "comments"]) => {
            let body: CommentsBody = match decode(&request) {
                Ok(body) => body,
                Err(response) => return response,
            };
            upload_comments(core, id, Some(body.enabled)).await
        }
        ("DELETE", ["uploads", id, "comments", comment_id]) => delete_upload_comment(core, id, comment_id).await,
        ("GET", ["watched-folders"]) => Response::json(200, watched_dto(core)),
        ("POST", ["watched-folders", "pause"]) => {
            let body: PauseBody = match decode_optional(&request) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let minutes = match body.minutes.as_ref().map(crate::watched::pause_minutes) {
                None => None,
                Some(Some(minutes)) => Some(minutes),
                Some(None) => return Response::error(400, "minutes must be a whole number from 1 to 525600, or left out to pause until resumed."),
            };
            let blocking_core = core.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || crate::watched::pause(&blocking_core, minutes)).await;
            Response::json(200, watched_dto(core))
        }
        ("POST", ["watched-folders", "resume"]) => {
            let blocking_core = core.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || crate::watched::resume(&blocking_core)).await;
            Response::json(200, watched_dto(core))
        }
        ("POST", ["watched-folders", id]) => {
            let body: EnabledBody = match decode(&request) {
                Ok(body) => body,
                Err(response) => return response,
            };
            if core.watched.engine.store.folder(id).is_none() {
                return Response::error(404, "No watched folder with that ID.");
            }
            let (blocking_core, folder_id, enabled) = (core.clone(), id.to_string(), body.enabled);
            let _ = tauri::async_runtime::spawn_blocking(move || blocking_core.watched.engine.set_enabled(&folder_id, enabled)).await;
            core.watched.wake();
            match watched_dto(core).folders.into_iter().find(|folder| folder.id.eq_ignore_ascii_case(id)) {
                Some(folder) => Response::json(200, folder),
                None => Response::error(404, "No watched folder with that ID."),
            }
        }
        // Check Bucket (docs/checks-and-extras.md, part 3).
        ("GET", ["destinations", id, "check"]) => {
            let Some(destination) = core.destinations.find(Some(id)).filter(|destination| destination.id.eq_ignore_ascii_case(id)) else {
                return Response::error(404, "No destination with that ID.");
            };
            match crate::bucket_check::run(core, &destination).await {
                Ok(report) => Response::json(200, report),
                Err(error) if error == "not-s3" => Response::error(400, "not-s3"),
                Err(error) => Response::error(409, error),
            }
        }
        (_, ["destinations", id, rest @ ..]) if !rest.is_empty() => {
            let Some(destination) = core.destinations.find(Some(id)) else {
                return Response::error(404, "No destination with that ID.");
            };
            let rest: Vec<&str> = rest.to_vec();
            handle_bucket(core, &request, destination, &rest).await
        }
        _ => Response::error(404, "Not found."),
    }
}

// MARK: - Short links

/// The upload's active short link, with clicks when its provider has them
/// (fetched at most every few minutes), or null.
async fn short_link(core: &SharedCore, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    let link = match crate::short_links::active(core, &record.id) {
        Some(active) => Some(crate::short_links::refresh_stats(core, active, false).await),
        None => None,
    };
    Response::json(200, serde_json::json!({ "shortLink": link.as_ref().map(crate::short_links::ShortLinkDto::new) }))
}

/// Aktar Edge's counts for an upload (the Mac repo's docs/aktar-edge.md,
/// "Local API and CLI"): `firstViewedAt` is an ISO date or null.
async fn upload_views(core: &SharedCore, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    match crate::edge::stats::api_views(core, &record).await {
        crate::edge::stats::ApiViews::Views(views) => Response::json(200, views_json(&views)),
        crate::edge::stats::ApiViews::NoEdge => Response::error(404, NO_EDGE),
        crate::edge::stats::ApiViews::Failed(message) => Response::error(502, message),
    }
}

const NO_EDGE: &str = "This upload's destination has no Aktar Edge.";
/// For an upload with a download limit or a long link where there's none.
const DESTINATION_NO_EDGE: &str = "This destination has no Aktar Edge.";
const BAD_DOWNLOADS: &str = "downloads must be a whole number from 1 to 100.";

#[derive(Deserialize)]
struct LimitedLinkBody {
    downloads: serde_json::Value,
}

/// `downloads` from a query or a body: 1 to 100.
fn downloads_from(value: &serde_json::Value) -> Option<u32> {
    let downloads = match value {
        serde_json::Value::Number(number) => number.as_u64(),
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }?;
    u32::try_from(downloads).ok().filter(|downloads| crate::edge::links::valid_downloads(*downloads))
}

/// `POST /v1/uploads/{id}/limited-link {"downloads": n}` (docs/aktar-edge.md,
/// E2): a limited copy of the upload, `{url}`.
async fn limited_link(core: &SharedCore, request: &Request, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    let body: LimitedLinkBody = match decode(request) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(downloads) = downloads_from(&body.downloads) else {
        return Response::error(400, BAD_DOWNLOADS);
    };
    let has_edge = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id).is_some_and(|destination| destination.edge.is_some());
    if !has_edge {
        return Response::error(400, DESTINATION_NO_EDGE);
    }
    if crate::edge::links::is_limited_key(&record.object_key) {
        return Response::error(409, "This upload already has a download limit.");
    }
    match crate::edge::links::limited_link(core, &record, downloads).await {
        Ok(url) => Response::json(200, serde_json::json!({ "url": url })),
        Err(message) => Response::error(502, message),
    }
}

#[derive(Deserialize)]
struct CommentsBody {
    enabled: bool,
}

/// `GET /v1/uploads/{id}/comments`, or with `enabled` the `PUT` that
/// turns the page's comments and reactions on or off first (the Mac
/// repo's docs/aktar-edge.md, "Local API and CLI").
async fn upload_comments(core: &SharedCore, id: &str, enabled: Option<bool>) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    let result = match crate::edge::feedback::api_admin(core, &record) {
        Ok((page, admin)) => match enabled {
            Some(enabled) => crate::edge::feedback::api_set(&admin, &page, enabled).await,
            None => crate::edge::feedback::api_feedback(&admin, &page).await,
        },
        Err(error) => Err(error),
    };
    // Serialized straight to bytes so the reactions keep the widget's order.
    comments_response(result.map(|feedback| Response::json(200, feedback)))
}

/// `DELETE /v1/uploads/{id}/comments/{commentId}`: `{"ok": true}`.
async fn delete_upload_comment(core: &SharedCore, id: &str, comment_id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    let Ok(comment_id) = comment_id.parse::<i64>() else {
        return Response::error(400, "commentId must be a whole number.");
    };
    let result = match crate::edge::feedback::api_admin(core, &record) {
        Ok((_, admin)) => crate::edge::feedback::api_delete(&admin, comment_id).await,
        Err(error) => Err(error),
    };
    comments_response(result.map(|()| Response::json(200, serde_json::json!({ "ok": true }))))
}

fn comments_response(result: Result<Response, crate::edge::feedback::ApiError>) -> Response {
    result.unwrap_or_else(|error| Response::error(error.status(), error.message()))
}

/// `POST /v1/uploads?downloads=<1-100>`: the body straight to a limited
/// key on the destination's Edge, answered like any upload; its `url` is
/// the limited link.
async fn upload_limited_body(core: &SharedCore, request: &Request, destination: DestinationConfig, filename: &str, downloads: u32) -> Response {
    if destination.edge.is_none() {
        return Response::error(400, DESTINATION_NO_EDGE);
    }
    let context = match crate::edge::links::EdgeContext::for_destination(destination) {
        Ok(context) => context,
        Err(message) => return Response::error(409, message),
    };
    let (directory, path) = match staged_body(request, filename).await {
        Ok(staged) => staged,
        Err(response) => return response,
    };
    let result = crate::edge::links::upload_limited(core, &context, &path, filename, downloads).await;
    let _ = tokio::fs::remove_dir_all(&directory).await;
    match result.map(|upload| core.history.get(&upload.record_id)) {
        Ok(Some(record)) => {
            let mut upload = serde_json::to_value(upload_dto(core, &record)).unwrap_or_default();
            if let Some(fields) = upload.as_object_mut() {
                fields.insert("reused".into(), false.into());
                fields.insert("downloads".into(), downloads.into());
            }
            Response::json(201, serde_json::json!({ "upload": upload, "reused": false }))
        }
        Ok(None) => Response::error(500, "The upload finished but its history entry is missing."),
        Err(message) => Response::error(502, message),
    }
}

fn views_json(views: &crate::edge::stats::RecordViews) -> serde_json::Value {
    serde_json::json!({ "views": views.views, "downloads": views.downloads, "firstViewedAt": views.first_viewed_at.map(iso8601) })
}

/// Makes a short link for the upload, or returns its active one.
async fn create_short_link(core: &SharedCore, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    if let Some(active) = crate::short_links::active(core, &record.id) {
        return Response::json(200, serde_json::json!({ "shortLink": crate::short_links::ShortLinkDto::new(&active), "upload": upload_dto(core, &record) }));
    }
    let Some(destination) = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id) else {
        return Response::error(409, NOT_ON_THIS_DEVICE);
    };
    if destination.short_links.as_ref().and_then(|settings| settings.definition()).is_none() {
        return Response::error(409, crate::short_links::engine::ShortLinkError::NotConfigured.to_string());
    }
    match crate::short_links::create_for_record(core, &record).await {
        Ok(link) => {
            let record = core.history.get(&record.id).unwrap_or(record);
            Response::json(201, serde_json::json!({ "shortLink": crate::short_links::ShortLinkDto::new(&link), "upload": upload_dto(core, &record) }))
        }
        Err(message) => Response::error(502, message),
    }
}

/// `short=1` / `short=0`: none when left out; the error response for
/// anything else.
fn short_override(request: &Request) -> Result<Option<bool>, Response> {
    match request.query.get("short").map(|value| value.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") => Ok(None),
        Some("1" | "true") => Ok(Some(true)),
        Some("0" | "false") => Ok(Some(false)),
        _ => Err(Response::error(400, "short must be 1 or 0.")),
    }
}

/// A forced short link needs a shortener to make it with.
fn check_short_links(short: Option<bool>, destination: &DestinationConfig) -> Result<(), Response> {
    if short == Some(true) && destination.short_links.as_ref().and_then(|settings| settings.definition()).is_none() {
        return Err(Response::error(409, crate::short_links::engine::ShortLinkError::NotConfigured.to_string()));
    }
    Ok(())
}

// MARK: - Thumbnails

/// The thumbnail of an upload, as the app shows it (made or fetched now if
/// it has none yet), unless thumbnails are off for its destination.
async fn upload_thumbnail(core: &SharedCore, request: &Request, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id);
    if destination.is_some_and(|destination| destination.thumbnail_mode() == crate::thumbnails::ThumbnailMode::Off) {
        return Response::no_content();
    }
    if core.history.thumbnails.path(&record.id).is_none() && generates(request) {
        crate::thumbnails::remote::for_record(core, &record.id).await;
    }
    let data = core.history.thumbnails.path(&record.id).and_then(|path| std::fs::read(path).ok());
    thumbnail_response(data, request)
}

/// A thumbnail that doesn't exist yet is made, which can mean downloading
/// the file (up to 25 MB); `generate=0` only returns one that's at hand, for
/// asking about many files at once.
fn generates(request: &Request) -> bool {
    !matches!(request.query.get("generate").map(String::as_str), Some("0" | "false"))
}

/// PNG (any image viewer and Raycast can show it), its longest side at
/// most `px` (default 128, up to 512) pixels; 204 for no thumbnail.
fn thumbnail_response(data: Option<Vec<u8>>, request: &Request) -> Response {
    let px = request.query.get("px").and_then(|px| px.parse::<u32>().ok()).unwrap_or(128).clamp(16, 512);
    let png = data.and_then(|data| {
        let image = image::load_from_memory(&data).ok()?.thumbnail(px, px);
        let mut png = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
        Some(png)
    });
    match png {
        Some(png) => Response::png(png),
        None => Response::no_content(),
    }
}

// MARK: - Tokens

/// The tokens without their secrets (docs/api-tokens.md), so a client can
/// say which one it uses. Tokens can't be made or revoked here.
fn list_tokens(core: &SharedCore, request: &Request) -> Response {
    if request.client.as_ref().is_some_and(|client| client.access != super::Access::Full) {
        return Response::error(403, "Only a token with full access can list tokens.");
    }
    Response::json(200, core.local_api.tokens.lock().unwrap().list())
}

// MARK: - Status & history

fn status(core: &SharedCore) -> Response {
    let info = core.app.package_info();
    let settings = core.settings.get();
    Response::json(
        200,
        StatusDto {
            app: "Aktar",
            version: info.version.to_string(),
            build: info.version.to_string(),
            api_version: API_VERSION,
            default_destination_id: core.destinations.default_destination().map(|d| d.id),
            output_format: settings.output_mode.raw_value(),
            platform: PLATFORM,
            watching: {
                let overview = core.watched.overview();
                WatchingDto { paused: overview.paused, folders: overview.folders.len() }
            },
        },
    )
}

/// What `/v1/status` says it runs on (the Mac leaves it out).
const PLATFORM: &str = if cfg!(target_os = "linux") { "linux" } else { "windows" };

fn list_uploads(core: &SharedCore, request: &Request) -> Response {
    // Same as the Mac app: a negative limit means 1, and a destinationId
    // that isn't a UUID at all is ignored rather than matching nothing.
    let limit = request
        .query
        .get("limit")
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(200)
        .clamp(1, 1000) as usize;
    let query = request.query.get("query").map(|q| q.trim().to_string()).unwrap_or_default();
    let destination_id = request
        .query
        .get("destinationId")
        .filter(|id| uuid::Uuid::parse_str(id).is_ok());
    let library = core.history.library();
    // Tags by name (each one ANDed); an unknown name matches nothing.
    let mut tag_ids = Vec::new();
    for (_, name) in request.query_list.iter().filter(|(name, value)| name == "tag" && !value.trim().is_empty()) {
        match library.find_by_name(crate::library::store::GroupKind::Tag, name) {
            Some(tag) => tag_ids.push(tag.id),
            None => return Response::json(200, serde_json::json!({ "uploads": [] })),
        }
    }
    let collection_id = request.query.get("collectionId").filter(|id| !id.trim().is_empty());
    let starred = matches!(request.query.get("starred").map(String::as_str), Some("1" | "true"));

    let records: Vec<UploadRecord> = core
        .history
        .all()
        .into_iter()
        .filter(|record| destination_id.is_none_or(|id| record.destination_id.eq_ignore_ascii_case(id)))
        .filter(|record| tag_ids.iter().all(|id| record.tag_ids.contains(id)))
        .filter(|record| collection_id.is_none_or(|id| record.collection_ids.iter().any(|own| own.eq_ignore_ascii_case(id))))
        .filter(|record| !starred || record.starred_at.is_some())
        .collect();
    let found = crate::library::search::search(core, &query, &records);
    let text_only: std::collections::HashSet<&String> = found.outcome.text_only.iter().collect();
    let names = LibraryNames::load(core);
    let by_id: std::collections::HashMap<&str, &UploadRecord> = records.iter().map(|record| (record.id.as_str(), record)).collect();
    let uploads: Vec<UploadDto> = found
        .outcome
        .ids
        .iter()
        .filter_map(|id| by_id.get(id.as_str()))
        .take(limit)
        .map(|record| {
            let mut dto = upload_dto_named(core, record, &names);
            dto.text_match = text_only.contains(&record.id).then_some(true);
            dto
        })
        .collect();
    Response::json(200, serde_json::json!({ "uploads": uploads }))
}

/// GET /v1/tags and /v1/collections.
fn list_groups(core: &SharedCore, kind: crate::library::store::GroupKind) -> Response {
    let groups: Vec<serde_json::Value> = core
        .history
        .library()
        .groups(kind)
        .into_iter()
        .map(|group| match kind {
            crate::library::store::GroupKind::Tag => serde_json::json!({ "id": group.id, "name": group.name, "color": group.color, "count": group.count }),
            crate::library::store::GroupKind::Collection => serde_json::json!({ "id": group.id, "name": group.name, "count": group.count }),
        })
        .collect();
    Response::json(200, groups)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PatchBody {
    starred: Option<bool>,
    note: Option<String>,
    #[serde(default)]
    add_tags: Vec<String>,
    #[serde(default)]
    remove_tags: Vec<String>,
    #[serde(default)]
    add_collections: Vec<String>,
    #[serde(default)]
    remove_collections: Vec<String>,
}

/// PATCH /v1/uploads/{id}: star, note, tags and collections. Adding an
/// unknown tag name makes the tag. 400 on a limit, 404 for an unknown
/// upload or collection; nothing is changed then.
fn patch_upload(core: &SharedCore, request: &Request, id: &str) -> Response {
    use crate::library::store::{GroupKind, LibraryError};
    let body: PatchBody = match decode(request) {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    let library = core.history.library();
    let now = crate::util::now_millis();
    // Checked before anything changes.
    let mut add_collections = Vec::new();
    for collection_id in &body.add_collections {
        match library.group(GroupKind::Collection, collection_id) {
            Some(collection) => add_collections.push(collection),
            None => return Response::error(404, "No collection with that ID."),
        }
    }
    let mut remove_collections = Vec::new();
    for collection_id in &body.remove_collections {
        match library.group(GroupKind::Collection, collection_id) {
            Some(collection) => remove_collections.push(collection),
            None => return Response::error(404, "No collection with that ID."),
        }
    }
    let removing: Vec<String> = body.remove_tags.iter().filter_map(|name| library.find_by_name(GroupKind::Tag, name)).map(|tag| tag.id).collect();
    let mut adding: Vec<String> = Vec::new();
    for name in &body.add_tags {
        let folded = crate::library::fold(name);
        if !adding.contains(&folded) && library.find_by_name(GroupKind::Tag, name).is_none_or(|tag| !record.tag_ids.contains(&tag.id)) {
            adding.push(folded);
        }
        if let Err(error) = crate::library::store::checked_name(GroupKind::Tag, name) {
            return Response::error(400, error.to_string());
        }
    }
    if too_many_tags(&record.tag_ids, &removing, adding.len()) {
        return Response::error(400, LibraryError::TooManyTagsOnUpload.to_string());
    }
    if body.note.as_deref().is_some_and(|note| note.chars().count() > crate::library::store::MAX_NOTE_CHARACTERS) {
        return Response::error(400, LibraryError::NoteTooLong.to_string());
    }
    let ids = std::slice::from_ref(&record.id);
    let result = (|| -> Result<(), LibraryError> {
        if let Some(starred) = body.starred {
            library.set_starred(ids, starred, now)?;
        }
        if let Some(note) = &body.note {
            library.set_note(&record.id, note, now)?;
        }
        for tag_id in &removing {
            library.remove_members(GroupKind::Tag, tag_id, ids, now)?;
        }
        for name in &body.add_tags {
            let tag = library.tag_named(name, now)?;
            library.add_members(GroupKind::Tag, &tag.id, ids, now)?;
        }
        for collection in &add_collections {
            let report = library.add_members(GroupKind::Collection, &collection.id, ids, now)?;
            if !report.skipped.is_empty() {
                return Err(LibraryError::CollectionFull);
            }
        }
        for collection in &remove_collections {
            library.remove_members(GroupKind::Collection, &collection.id, ids, now)?;
        }
        Ok(())
    })();
    core.notify(crate::library::events::LIBRARY_CHANGED);
    core.notify(events::HISTORY_CHANGED);
    match result {
        Ok(()) => match core.history.get_listed(&record.id) {
            Some(record) => Response::json(200, upload_dto(core, &record)),
            None => Response::error(404, "No upload with that ID."),
        },
        Err(error @ LibraryError::NotFound) => Response::error(404, error.to_string()),
        Err(error) => Response::error(400, error.to_string()),
    }
}

/// Whether a PATCH would leave an upload with more than 20 tags: what it
/// has, less what's removed, plus the new names (not counted twice).
fn too_many_tags(current: &[String], removing: &[String], adding: usize) -> bool {
    current.iter().filter(|id| !removing.contains(id)).count() + adding > crate::library::store::MAX_TAGS_PER_UPLOAD
}

/// Tag and collection names by id, for the uploads' `tags` and
/// `collections`.
struct LibraryNames {
    tags: std::collections::HashMap<String, String>,
    collections: std::collections::HashMap<String, String>,
}

impl LibraryNames {
    fn load(core: &SharedCore) -> Self {
        use crate::library::store::GroupKind;
        let library = core.history.library();
        let names = |kind| library.groups(kind).into_iter().map(|group| (group.id, group.name)).collect();
        LibraryNames { tags: names(GroupKind::Tag), collections: names(GroupKind::Collection) }
    }
}

async fn delete_upload(core: &SharedCore, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    if let Err(response) = check_destination_here(core, &record) {
        return response;
    }
    // A custom uploader's file goes only through its deletion link, an
    // Immich asset through its record; SCP without shell commands can't
    // delete at all.
    let destination = core.destinations.find(Some(&record.destination_id)).filter(|destination| destination.id == record.destination_id);
    if destination.is_some_and(|destination| !destination.can_delete(record.deletion_url.is_some(), record.remote.as_ref())) {
        return Response::error(409, "This upload has no deletion link, so it can't be deleted from Aktar.");
    }
    match uploads::delete_remote(core, &record.id).await {
        Ok(()) => Response::json(200, serde_json::json!({ "deleted": id })),
        Err(message) => Response::error(502, message),
    }
}

// MARK: - Uploading

/// Callers send the file's bytes rather than a path, same as on the Mac.
/// They're written back out under the original name (the content type comes
/// from the extension) and handed to the upload manager like any other file.
/// For what needs keys on a custom uploader.
const NO_KEYS: &str = "This destination's server names its files, so it has no keys or folders to work with.";
const CANT_DO: &str = "This destination's storage can't do that.";

async fn upload_body(core: &SharedCore, request: &Request) -> Response {
    let filename = crate::util::last_component(request.query.get("filename").map(String::as_str).unwrap_or_default()).to_string();
    if filename.is_empty() || filename == "." || filename == ".." {
        return Response::error(400, "The filename query parameter is required.");
    }
    // One segment of a key, without control characters.
    let filename = output::key_segment(&filename);
    let prefix = match request.query.get("prefix").map(|raw| bucket::checked_folder(raw)) {
        Some(Err(message)) => return Response::error(400, message),
        Some(Ok(prefix)) => Some(prefix),
        None => None,
    };
    // A prefix names a folder of the destination (the default one without
    // destinationId), so only a plain upload is routed by "Use for".
    let named = request.query.get("destinationId").map(String::as_str).filter(|id| !id.trim().is_empty());
    let destination = match (named, request.query.contains_key("prefix")) {
        (None, false) => routed(core, &filename),
        _ => core.destinations.find(named),
    };
    let Some(destination) = destination else {
        return Response::error(404, "No destination to upload to. Add one in Aktar's Settings.");
    };
    if request.query.contains_key("prefix") && !destination.capabilities().keys {
        return Response::error(409, NO_KEYS);
    }
    // Aktar Edge's download limit (docs/aktar-edge.md, E2): its own key,
    // so no prefix, and it's gone after the downloads, so no expiry.
    if let Some(raw) = request.query.get("downloads") {
        let Some(downloads) = downloads_from(&serde_json::Value::String(raw.clone())) else {
            return Response::error(400, BAD_DOWNLOADS);
        };
        if request.query.contains_key("prefix") || request.query.get("expires").is_some_and(|expires| !expires.trim().is_empty() && expires.trim() != "0") {
            return Response::error(400, "The downloads parameter can't be combined with prefix or expires.");
        }
        return upload_limited_body(core, request, destination, &filename, downloads).await;
    }
    let expiry = match expiry_from(request, &destination, &crate::expiry::durations(core, &destination.id)) {
        Ok(expiry) => expiry,
        Err(response) => return response,
    };
    // A prefix picks the exact key, and exact keys never expire.
    if request.query.contains_key("prefix") && expiry != Expiry::Never {
        return Response::error(400, "The expires parameter can't be combined with prefix.");
    }
    let short = match short_override(request).and_then(|short| check_short_links(short, &destination).map(|()| short)) {
        Ok(short) => short,
        Err(response) => return response,
    };

    // The file is staged under a fixed name: the caller's name only becomes
    // the object key and history entry. Joining it into a path would let
    // a name like "C:evil.dll" escape the staging folder, and names Windows
    // can't store (CON, "a?b") would fail. Only its extension is kept, for
    // what goes by it (thumbnails, image processing).
    let directory = std::env::temp_dir().join("AktarLocalAPI").join(format!("upload-{}", crate::util::new_id()));
    let path = directory.join(staged_name("upload", &filename));
    let staged = async {
        tokio::fs::create_dir_all(&directory).await?;
        match &request.body_file {
            Some(body_file) => tokio::fs::rename(body_file, &path).await,
            None => tokio::fs::write(&path, &request.body).await,
        }
    }
    .await;
    if staged.is_err() {
        let _ = tokio::fs::remove_dir_all(&directory).await;
        return Response::error(500, "Could not stage the file for upload.");
    }

    let mut input = UploadInput { original_filename: filename.clone(), expiry, short_link: short, ..UploadInput::from_path(path) };
    if let Some(prefix) = prefix {
        let key = match credentials::load(&destination.id) {
            Ok(creds) => match crate::storage::backend(&destination, &creds) {
                Ok(storage) => bucket::available_key(&storage, &filename, &prefix, &[]).await,
                Err(error) => Err(error),
            },
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&directory).await;
                return credential_failure(error);
            }
        };
        match key {
            Ok(key) => {
                input.object_key = Some(key);
                input.keep_existing = true;
            }
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&directory).await;
                return Response::error(502, error.to_string());
            }
        }
    }
    let response = run(core, input, destination).await;
    let _ = tokio::fs::remove_dir_all(&directory).await;
    response
}

/// `base` ("upload"), with the extension of `filename` when it's plain
/// letters and digits. Also used for thumbnail downloads, whose names come
/// from object keys.
pub(crate) fn staged_name(base: &str, filename: &str) -> String {
    match crate::util::split_extension(filename).1 {
        extension if !extension.is_empty() && extension.len() <= 16 && extension.chars().all(|c| c.is_ascii_alphanumeric()) => {
            format!("{base}.{extension}")
        }
        _ => base.to_string(),
    }
}

async fn upload_clipboard(core: &SharedCore, request: &Request) -> Response {
    let short = match short_override(request) {
        Ok(short) => short,
        Err(response) => return response,
    };
    let named = request.query.get("destinationId").map(String::as_str).filter(|id| !id.trim().is_empty());
    if core.destinations.find(named).is_none() {
        return Response::error(404, "No destination to upload to. Add one in Aktar's Settings.");
    }
    let inputs = tauri::async_runtime::spawn_blocking(crate::clipboard::read_inputs).await.unwrap_or_default();
    let Some(mut input) = inputs.into_iter().next() else {
        return Response::error(422, "The clipboard has nothing to upload: no file, image, link or text.");
    };
    // Without destinationId, where the file's kind says (a folder as a ZIP).
    let destination = match named {
        Some(_) => core.destinations.find(named),
        None if input.path.is_dir() => routed(core, &format!("{}.zip", crate::folder_upload::name(&input.path))),
        None => routed(core, &input.original_filename),
    };
    let Some(destination) = destination else {
        input.remove_if_temporary();
        return Response::error(404, "No destination to upload to. Add one in Aktar's Settings.");
    };
    let expiry = match expiry_from(request, &destination, &crate::expiry::durations(core, &destination.id)) {
        Ok(expiry) => expiry,
        Err(response) => {
            input.remove_if_temporary();
            return response;
        }
    };
    if let Err(response) = check_short_links(short, &destination) {
        input.remove_if_temporary();
        return response;
    }
    input.expiry = expiry;
    input.short_link = short;
    // One request, one upload: a folder always goes up as a ZIP here,
    // whatever the destination does with folders.
    let mut destination = destination;
    if input.path.is_dir() {
        destination.folder_upload = Some(crate::destinations::FolderUploadMode::Zip);
    }
    run(core, input, destination).await
}

/// Where a file called `filename` goes when the request names no
/// destination: as "Use for" says, else the default destination.
pub(super) fn routed(core: &SharedCore, filename: &str) -> Option<DestinationConfig> {
    let default = core.destinations.default_destination()?;
    let destinations = core.destinations.all();
    Some(crate::routing::route(&destinations, Some(&default.id), filename).cloned().unwrap_or(default))
}

// MARK: - Replacing

/// The request body, staged under a fixed name like an upload's, with the
/// extension of `filename` (see `staged_name`), so it gets a thumbnail.
async fn staged_body(request: &Request, filename: &str) -> Result<(PathBuf, PathBuf), Response> {
    let directory = std::env::temp_dir().join("AktarLocalAPI").join(format!("upload-{}", crate::util::new_id()));
    let path = directory.join(staged_name("upload", filename));
    let staged = async {
        tokio::fs::create_dir_all(&directory).await?;
        match &request.body_file {
            Some(body_file) => tokio::fs::rename(body_file, &path).await,
            None => tokio::fs::write(&path, &request.body).await,
        }
    }
    .await;
    if staged.is_err() {
        let _ = tokio::fs::remove_dir_all(&directory).await;
        return Err(Response::error(500, "Could not stage the file for upload."));
    }
    Ok((directory, path))
}

/// The `filename` query parameter, as one segment of a key.
fn filename_from(request: &Request) -> Option<String> {
    let name = crate::util::last_component(request.query.get("filename").map(String::as_str).unwrap_or_default());
    (!name.is_empty() && name != "." && name != "..").then(|| output::key_segment(name))
}

async fn replace_upload(core: &SharedCore, request: &Request, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    if let Err(response) = check_destination_here(core, &record) {
        return response;
    }
    if core.destinations.find(Some(&record.destination_id)).is_some_and(|destination| destination.id == record.destination_id && !destination.capabilities().keys) {
        return Response::error(409, NO_KEYS);
    }
    let filename = filename_from(request).unwrap_or_else(|| record.local_filename.clone());
    let (directory, path) = match staged_body(request, &filename).await {
        Ok(staged) => staged,
        Err(response) => return response,
    };
    let response = match uploads::replace_upload(core, &record.id, path, Some(filename)) {
        Ok(queued) => wait_for_replace(core, queued).await,
        Err(message) => Response::error(404, message),
    };
    let _ = tokio::fs::remove_dir_all(&directory).await;
    response
}

/// POST /v1/uploads/{id}/gif: the video made into a GIF (Settings >
/// Screen Recording > GIF), uploaded where a GIF goes, as a new upload.
async fn upload_gif(core: &SharedCore, id: &str) -> Response {
    let Some(record) = core.history.get_listed(id) else {
        return Response::error(404, "No upload with that ID.");
    };
    if !record.mime_type.starts_with("video/") {
        return Response::error(400, "Only videos can be made into GIFs.");
    }
    let input = match crate::gif_maker::record_input(core, &record).await {
        Ok(input) => input,
        Err(message) => return Response::error(502, message),
    };
    let gif_name = crate::gif_maker::gif_name(&input.original_filename);
    let Some(destination) = routed(core, &gif_name) else {
        return Response::error(404, super::capture_routes::NO_DESTINATION);
    };
    run(core, input, destination).await
}

/// Waits for a replace to settle and answers like an upload. A replaced
/// file always has a history entry (one is made for a file never uploaded
/// with Aktar); should it be gone already, the reply has just the link.
async fn wait_for_replace(core: &SharedCore, mut queued: uploads::Queued) -> Response {
    loop {
        let state = queued.receiver.borrow_and_update().clone();
        match state {
            JobState::Succeeded { record_id, public_url, .. } => {
                return match core.history.get(&record_id) {
                    Some(record) => Response::json(200, serde_json::json!({ "upload": upload_dto(core, &record), "reused": false })),
                    None => Response::json(200, serde_json::json!({ "upload": { "url": public_url, "replacedAt": iso8601(crate::util::now_millis()) }, "reused": false })),
                };
            }
            JobState::Failed { message } | JobState::Offline { message } => {
                uploads::dismiss(core, &queued.job_id);
                return Response::error(502, message);
            }
            JobState::Cancelled => {
                uploads::dismiss(core, &queued.job_id);
                return Response::error(409, "The upload was cancelled in Aktar.");
            }
            JobState::Waiting | JobState::Uploading { .. } | JobState::Converting { .. } => {
                if queued.receiver.changed().await.is_err() {
                    return Response::error(409, "The upload was cancelled in Aktar.");
                }
            }
        }
    }
}

const EXPIRY_NOT_SET_UP: &str =
    "Auto-delete isn't set up for this destination. Set it up from Aktar's panel (Delete after) or the destination's settings.";
const EXPIRY_DURATION_MISSING: &str = "This destination's bucket has no auto-delete rule for that duration yet. Open the destination in Aktar's settings and click Check Again under Auto-Delete.";

/// The `expires` query parameter: days until the upload is deleted. Only
/// accepted for a destination whose lifecycle rules are active, since those
/// are what deletes the file.
fn expiry_from(request: &Request, destination: &DestinationConfig, durations: &[u32]) -> Result<Expiry, Response> {
    let Some(raw) = request.query.get("expires").map(|value| value.trim()).filter(|value| !value.is_empty()) else {
        return Ok(Expiry::Never);
    };
    match raw.parse::<u32>() {
        Ok(0) => Ok(Expiry::Never),
        Ok(days) if crate::expiry::is_valid(days) && !destination.capabilities().expiry_rules => {
            Err(Response::error(409, "This destination can't delete uploads after a while (its storage has no lifecycle rules)."))
        }
        Ok(days) if crate::expiry::is_valid(days) && durations.contains(&days) => Ok(Expiry::Days(days)),
        Ok(days) if crate::expiry::is_valid(days) && durations.is_empty() => Err(Response::error(409, EXPIRY_NOT_SET_UP)),
        Ok(days) if crate::expiry::is_valid(days) => Err(Response::error(409, EXPIRY_DURATION_MISSING)),
        _ => Err(Response::error(400, "The expires parameter must be 0, 1, 3, 7, 14, 30, 60, 90, 180, or 365 (days).")),
    }
}

/// Queues the upload and waits for it to settle, so the caller gets the
/// finished history entry (and its links) back in the response.
pub(super) async fn run(core: &SharedCore, mut input: UploadInput, destination: DestinationConfig) -> Response {
    // Waited for: no early link, and a failure is answered, not waited out.
    input.waited = true;
    let Some(mut queued) = uploads::enqueue(core, vec![input], Some(destination)).into_iter().next() else {
        return Response::error(500, "The upload could not be queued.");
    };
    loop {
        let state = queued.receiver.borrow_and_update().clone();
        match state {
            JobState::Succeeded { record_id, reused, short_link_error, .. } => {
                // `reused`: the file was already in the bucket, and that
                // upload's entry is what's returned.
                return match core.history.get(&record_id) {
                    Some(record) => {
                        // In the upload too, where the Mac puts it; the
                        // top-level copy stays for clients written against 0.3.0.
                        let mut upload = serde_json::to_value(upload_dto(core, &record)).unwrap_or_default();
                        if let Some(fields) = upload.as_object_mut() {
                            fields.insert("reused".into(), reused.into());
                            // The upload succeeded; its short link didn't.
                            if let Some(message) = short_link_error {
                                fields.insert("shortLinkError".into(), message.into());
                            }
                        }
                        Response::json(201, serde_json::json!({ "upload": upload, "reused": reused }))
                    }
                    None => Response::error(500, "The upload finished but its history entry is missing."),
                };
            }
            // The staged copy of the file is deleted once this returns, so
            // a failed job can't be retried from the panel; remove it and
            // let the caller (Raycast) show the error instead.
            JobState::Failed { message } | JobState::Offline { message } => {
                uploads::dismiss(core, &queued.job_id);
                return Response::error(502, message);
            }
            JobState::Cancelled => {
                uploads::dismiss(core, &queued.job_id);
                return Response::error(409, "The upload was cancelled in Aktar.");
            }
            JobState::Waiting | JobState::Uploading { .. } | JobState::Converting { .. } => {
                if queued.receiver.changed().await.is_err() {
                    return Response::error(409, "The upload was cancelled in Aktar.");
                }
            }
        }
    }
}

// MARK: - Bucket browsing

#[derive(Deserialize)]
struct MoveBody {
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct FolderBody {
    prefix: Option<String>,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkBody {
    key: String,
    expires_in: Option<i64>,
}

async fn handle_bucket(core: &SharedCore, request: &Request, destination: DestinationConfig, route: &[&str]) -> Response {
    // A custom uploader's server names its files: there are no keys to
    // list, move or link to (docs/custom-uploaders.md, "Local API").
    if !destination.capabilities().keys {
        return Response::error(409, NO_KEYS);
    }
    let storage = match credentials::load(&destination.id) {
        Ok(creds) => match crate::storage::backend(&destination, &creds) {
            Ok(storage) => storage,
            Err(error) => return Response::error(409, error.to_string()),
        },
        Err(error) => return credential_failure(error),
    };

    // Aktar's own thumbnail folders, hidden and kept in step with their files.
    let thumbnail_prefixes = crate::thumbnails::bucket_prefixes(&destination, &core.destinations.all());
    // What the kind can't do (SCP lists and moves nothing; without shell
    // commands it can't check or delete either) answers 409.
    let capabilities = destination.capabilities();
    let unsupported = match (request.method.as_str(), route) {
        ("GET", ["objects"]) => !capabilities.list,
        ("POST", ["objects", "move"]) => !capabilities.copy,
        ("DELETE", ["objects"]) => !capabilities.delete,
        ("PUT", ["objects"]) => !capabilities.exists,
        _ => false,
    };
    if unsupported {
        return Response::error(409, CANT_DO);
    }
    match (request.method.as_str(), route) {
        ("GET", ["objects"]) => {
            let prefix = bucket::normalized_folder(request.query.get("prefix").map(String::as_str).unwrap_or_default());
            let token = request.query.get("continuationToken").filter(|token| !token.is_empty()).cloned();
            match storage.list(&prefix, token).await {
                Ok(mut listing) => {
                    listing.folders.retain(|folder| !crate::thumbnails::is_hidden_folder(folder, &thumbnail_prefixes));
                    listing.objects.retain(|object| !crate::thumbnails::is_thumbnail(&object.key, &thumbnail_prefixes));
                    // And the trash (`trash`).
                    listing.folders.retain(|folder| !crate::trash::is_trash_key(folder));
                    listing.objects.retain(|object| !crate::trash::is_trash_key(&object.key));
                    listing.folders.retain(|folder| !crate::sync::format::is_hidden_folder(folder));
                    listing.objects.retain(|object| !crate::sync::format::is_sync_key(&object.key));
                    Response::json(200, listing_dto(&listing, &destination))
                }
                Err(error) => Response::error(502, error.to_string()),
            }
        }
        ("GET", ["thumbnail"]) => {
            let Some(key) = request.query.get("key").filter(|key| !key.is_empty()) else {
                return Response::error(400, "The key query parameter is required.");
            };
            if let Err(response) = existing_key("key", key) {
                return response;
            }
            if destination.thumbnail_mode() == crate::thumbnails::ThumbnailMode::Off {
                return Response::no_content();
            }
            // The listing gives both; without them the bucket is asked.
            let object = match request.query.get("objectSize").and_then(|size| size.parse::<i64>().ok()) {
                Some(size) => BucketObject {
                    key: key.clone(),
                    size,
                    last_modified: request.query.get("lastModified").and_then(|date| crate::util::parse_iso8601(date)),
                    etag: None,
                },
                None => match storage.object_info(key).await {
                    Ok(Some(object)) => object,
                    Ok(None) => return Response::error(404, "No object with that key."),
                    Err(error) => return Response::error(502, error.to_string()),
                },
            };
            let data = crate::thumbnails::remote::for_object(core, &destination, &object, &thumbnail_prefixes, generates(request)).await;
            thumbnail_response(data, request)
        }
        ("PUT", ["objects"]) => {
            let Some(key) = request.query.get("key").filter(|key| !key.is_empty()).cloned() else {
                return Response::error(400, "The key query parameter is required.");
            };
            if let Err(response) = replace_target(&storage, &key, &thumbnail_prefixes).await {
                return response;
            }
            let filename = filename_from(request).unwrap_or_else(|| crate::bucket::split_key(&key).1.to_string());
            let (directory, path) = match staged_body(request, &filename).await {
                Ok(staged) => staged,
                Err(response) => return response,
            };
            let response = match uploads::replace_object(core, destination.clone(), key, path, Some(filename)) {
                Ok(queued) => wait_for_replace(core, queued).await,
                Err(message) => Response::error(400, message),
            };
            let _ = tokio::fs::remove_dir_all(&directory).await;
            response
        }
        ("DELETE", ["objects"]) => {
            let Some(key) = request.query.get("key").filter(|key| !key.is_empty()) else {
                return Response::error(400, "The key query parameter is required.");
            };
            if let Err(response) = existing_key("key", key) {
                return response;
            }
            if crate::trash::key_goes_to_trash(&destination, key) {
                // To the trash (`trash`); history entries stay, hidden. A
                // limited key is deleted for good.
                return match crate::trash::trash_object(core, key, &destination, &storage).await {
                    Ok(()) => {
                        core.notify(events::HISTORY_CHANGED);
                        Response::json(200, serde_json::json!({ "deleted": key }))
                    }
                    Err(error) => Response::error(502, error.to_string()),
                };
            }
            let records = core.history.with_object(&destination.id, key);
            let mut lost = LostFile::at(&core.history, key, &destination);
            // Only this object goes, not a page it was the last file of.
            lost.takes_page = false;
            match bucket::delete_object(&storage, key, &thumbnail_prefixes).await {
                Ok(()) => {
                    crate::thumbnails::remote::forget(core, &destination.id, key);
                    crate::short_links::clean_up_object(core, &destination, key);
                    core.history.object_deleted(key, &destination.id);
                    crate::edge::links::object_deleted(core, &destination, key, &records);
                    core.notify(events::HISTORY_CHANGED);
                    core.galleries.lost(core, lost).await;
                    Response::json(200, serde_json::json!({ "deleted": key }))
                }
                Err(error) => Response::error(502, error.to_string()),
            }
        }
        ("POST", ["objects", "move"]) => {
            let body: MoveBody = match decode(request) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let new_key = body.to.trim().trim_end_matches('/').to_string();
            if new_key.is_empty() || new_key == body.from {
                return Response::error(400, "Pick a different name or folder.");
            }
            if let Err(response) = existing_key("from", &body.from) {
                return response;
            }
            if let Err(message) = bucket::check_key(&new_key) {
                return Response::error(400, message);
            }
            // The bucket view's rule 7, without the question: links that can
            // follow are updated between the copy and the delete, the others
            // are orphaned.
            match crate::short_links::move_object(core, &destination, &storage, &body.from, &new_key, &thumbnail_prefixes).await {
                Ok(status) => {
                    // A link that couldn't be updated still points at the
                    // old object, so that stays.
                    if status != crate::short_links::MoveStatus::NotUpdated {
                        crate::thumbnails::remote::forget(core, &destination.id, &body.from);
                    }
                    core.history.object_moved(&body.from, &new_key, &destination, crate::expiry::is_active(core, &destination.id));
                    core.notify(events::HISTORY_CHANGED);
                    let object = BucketObject { key: new_key, size: 0, last_modified: Some(crate::util::now_millis()), etag: None };
                    let mut reply = serde_json::to_value(object_dto(&object, &destination)).unwrap_or_default();
                    if let Some(fields) = reply.as_object_mut() {
                        fields.insert("shortLinkStatus".into(), serde_json::to_value(status).unwrap_or_default());
                    }
                    Response::json(200, reply)
                }
                Err(bucket::MoveError::Exists) => {
                    Response::error(409, format!("An object named \u{201C}{new_key}\u{201D} already exists."))
                }
                Err(bucket::MoveError::Storage(error)) => Response::error(502, error.to_string()),
            }
        }
        ("POST", ["folders"]) => {
            let body: FolderBody = match decode(request) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let name = body.name.trim().trim_end_matches('/');
            if name.is_empty() {
                return Response::error(400, "The folder name is required.");
            }
            let prefix = match bucket::check_key(name).and_then(|()| bucket::checked_folder(body.prefix.as_deref().unwrap_or_default())) {
                Ok(prefix) => prefix,
                Err(message) => return Response::error(400, message),
            };
            let folder = format!("{prefix}{name}/");
            match storage.create_folder(&folder).await {
                Ok(()) => Response::json(201, FolderDto::new(&folder)),
                Err(error) => Response::error(502, error.to_string()),
            }
        }
        ("POST", ["links"]) => {
            let body: LinkBody = match decode(request) {
                Ok(body) => body,
                Err(response) => return response,
            };
            if let Err(response) = existing_key("key", &body.key) {
                return response;
            }
            // Never for a limited key, presigned or long: either would go
            // around its download limit (docs/aktar-edge.md, E2).
            if let Err(response) = not_limited(&body.key) {
                return response;
            }
            // Over 7 days with Aktar Edge: a long link signed here
            // (docs/aktar-edge.md, E3), in the same shape.
            if body.expires_in.is_some_and(|seconds| seconds > crate::edge::PRESIGNED_MAX_SECONDS as i64) && destination.edge.is_some() {
                return long_link_response(&destination, &body.key, body.expires_in.unwrap_or_default());
            }
            // Presigned links are S3's alone; another kind can't make one.
            let Some(s3) = storage.as_s3().filter(|_| destination.capabilities().temporary_links) else {
                return Response::error(409, "This destination can't make temporary links.");
            };
            // SigV4 presigned URLs are capped at seven days.
            let seconds = body.expires_in.unwrap_or(3600).clamp(60, 604_800);
            match s3.temporary_url(&body.key, seconds as u64).await {
                Ok(url) => Response::json(
                    200,
                    serde_json::json!({ "url": url, "expiresAt": iso8601(crate::util::now_millis() + seconds * 1000) }),
                ),
                Err(error) => Response::error(502, error.to_string()),
            }
        }
        _ => Response::error(404, "Not found."),
    }
}

/// `POST /v1/destinations/{id}/links` for longer than 7 days on a
/// destination with Edge: `{url, expiresAt}`, the link ending by 2100.
fn long_link_response(destination: &DestinationConfig, key: &str, expires_in: i64) -> Response {
    if let Err(response) = not_limited(key) {
        return response;
    }
    let now = crate::util::now_millis() / 1000;
    let expires = now.saturating_add(expires_in);
    if !crate::edge::valid_expiry(expires, now) {
        return Response::error(400, "expiresIn must end by the year 2100.");
    }
    let Some((edge, edge_key)) = crate::edge::edge_with_key(destination) else {
        return Response::error(409, "This destination's edge key isn't on this PC. Set up Edge again in Aktar to make a new one.");
    };
    Response::json(200, serde_json::json!({ "url": crate::edge::link_url(&edge, &edge_key, key, expires), "expiresAt": iso8601(expires * 1000) }))
}

/// 400 for a limited key in `POST /v1/destinations/{id}/links`.
fn not_limited(key: &str) -> Result<(), Response> {
    if crate::edge::links::is_limited_key(key) {
        return Err(Response::error(400, "A key with a download limit never gets a temporary link."));
    }
    Ok(())
}

/// 400 for the key of an object that's already there when it could be
/// resolved to another object ("." or ".." segments, control characters),
/// as the Mac app's `problem(withExistingKey:)`; `name` is the parameter.
fn existing_key(name: &str, key: &str) -> Result<(), Response> {
    bucket::check_existing_key(key).map_err(|message| Response::error(400, format!("{name}: {message}")))
}

/// What `PUT /objects` writes over: an object that's there (404
/// otherwise, so the route can't make new ones), with a key checked as an
/// existing one, outside the thumbnail folder.
async fn replace_target(storage: &crate::storage::Backend, key: &str, thumbnail_prefixes: &[String]) -> Result<(), Response> {
    existing_key("key", key)?;
    if crate::thumbnails::is_thumbnail(key, thumbnail_prefixes) {
        return Err(Response::error(400, "That key is in this bucket's thumbnail folder."));
    }
    match storage.object_exists(key).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(Response::error(404, "No object with that key.")),
        Err(error) => Err(Response::error(502, error.to_string())),
    }
}

pub(super) fn decode<T: for<'de> Deserialize<'de>>(request: &Request) -> Result<T, Response> {
    serde_json::from_slice(&request.body).map_err(|error| Response::error(400, format!("Invalid request body: {error}")))
}

/// Like `decode`, with an empty body counting as `{}`.
pub(super) fn decode_optional<T: for<'de> Deserialize<'de> + Default>(request: &Request) -> Result<T, Response> {
    if request.body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    decode(request)
}

// MARK: - Watched folders

#[derive(Deserialize, Default)]
struct PauseBody {
    /// Checked by `watched::pause_minutes`; null or missing pauses until
    /// resumed.
    minutes: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WatchedDto {
    paused: bool,
    paused_until: Option<String>,
    folders: Vec<WatchedFolderDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WatchedFolderDto {
    id: String,
    name: String,
    path: String,
    enabled: bool,
    status: crate::watched::engine::Status,
    #[serde(rename = "destinationID")]
    destination_id: Option<String>,
    waiting: usize,
    uploading: usize,
    failed: usize,
    awaiting_confirmation: usize,
    on_delete: crate::watched::model::OnDelete,
    confirm_delete: bool,
    deleting: usize,
    awaiting_delete_confirmation: usize,
    last_upload_at: Option<String>,
}

fn watched_dto(core: &SharedCore) -> WatchedDto {
    let overview = core.watched.overview();
    WatchedDto {
        paused: overview.paused,
        paused_until: overview.paused_until.iso(),
        folders: overview
            .folders
            .into_iter()
            .map(|info| WatchedFolderDto {
                id: info.folder.id,
                name: info.folder.name,
                path: info.folder.path.to_string_lossy().into_owned(),
                enabled: info.folder.enabled,
                status: info.status,
                destination_id: info.folder.destination_id,
                waiting: info.waiting,
                uploading: info.uploading,
                failed: info.failed,
                awaiting_confirmation: info.awaiting_confirmation,
                on_delete: info.folder.on_delete,
                confirm_delete: info.folder.confirm_delete,
                deleting: info.deleting,
                awaiting_delete_confirmation: info.awaiting_delete_confirmation,
                last_upload_at: info.last_upload_at.map(iso8601),
            })
            .collect(),
    }
}

fn credential_failure(error: CredentialError) -> Response {
    match error {
        CredentialError::NotFound => Response::error(409, error.to_string()),
        other => Response::error(502, other.to_string()),
    }
}

// MARK: - DTOs

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusDto {
    app: &'static str,
    version: String,
    build: String,
    api_version: u32,
    // Left out when empty, as the Mac app does, rather than sent as null.
    #[serde(skip_serializing_if = "Option::is_none")]
    default_destination_id: Option<String>,
    output_format: &'static str,
    platform: &'static str,
    watching: WatchingDto,
}

#[derive(Serialize)]
struct WatchingDto {
    paused: bool,
    folders: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DestinationDto {
    id: String,
    name: String,
    provider: &'static str,
    /// The kind of storage (`s3`, `webdav`, `sftp`, `http`, `ftp`, `scp`,
    /// `github`, `immich`, `pcloud`, `local`), told by `provider`.
    kind: crate::destinations::StorageKind,
    provider_name: String,
    bucket: String,
    #[serde(rename = "publicBaseURL")]
    public_base_url: String,
    is_default: bool,
    /// What comes here when an upload names no destination.
    #[serde(skip_serializing_if = "Option::is_none")]
    use_for: Option<crate::routing::FileRouting>,
    short_cache: bool,
    has_cloudflare_purge: bool,
    /// A link shortener is set up, so `POST /v1/uploads/{id}/short-link` can make one.
    has_shortener: bool,
    /// How many "After Upload" hooks are on.
    hooks: usize,
    /// The service a custom uploader was set up for ("imgur"), from the
    /// upload provider list.
    #[serde(skip_serializing_if = "Option::is_none")]
    upload_provider: Option<String>,
    /// What the destination can do, so clients hide what it can't.
    capabilities: CapabilitiesDto,
    /// Aktar Edge (the Mac repo's docs/aktar-edge.md), null without it.
    /// Never the key.
    edge: Option<EdgeDto>,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
struct EdgeDto {
    url: String,
    mode: crate::edge::EdgeMode,
    version: Option<String>,
}

impl EdgeDto {
    fn new(destination: &DestinationConfig) -> Option<Self> {
        let edge = destination.edge.as_ref()?;
        Some(EdgeDto { url: edge.url.clone(), mode: edge.mode, version: edge.version.clone() })
    }
}

/// A destination's capabilities (with what its settings change) in
/// `GET /v1/destinations`; the Mac app reports the same fields.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct CapabilitiesDto {
    keys: bool,
    list: bool,
    copy: bool,
    /// The storage moves a file by itself, without copying it.
    rename: bool,
    temporary_links: bool,
    expiry_rules: bool,
    file_requests: bool,
    share_pages: bool,
    key_links: bool,
    exists: bool,
    /// Whether an upload here can be deleted from the storage: by key, by
    /// the record Immich kept, or a custom uploader's through its deletion
    /// link (only when one is set up). The answer for one upload is its
    /// `deletable`.
    delete: bool,
}

impl CapabilitiesDto {
    fn new(destination: &DestinationConfig) -> Self {
        use crate::destinations::StorageKind;
        let capabilities = destination.capabilities();
        let kind = destination.kind();
        let delete = match kind {
            StorageKind::Http => destination.http_uploader.as_ref().and_then(|uploader| uploader.deletion_url.as_deref()).is_some_and(|url| !url.trim().is_empty()),
            _ => capabilities.delete,
        };
        CapabilitiesDto {
            keys: capabilities.keys,
            list: capabilities.list,
            copy: capabilities.copy,
            // As `bucket::rename_for_move`.
            rename: matches!(kind, StorageKind::Sftp | StorageKind::Ftp | StorageKind::Github | StorageKind::Pcloud | StorageKind::Local),
            temporary_links: capabilities.temporary_links,
            expiry_rules: capabilities.expiry_rules,
            file_requests: capabilities.file_requests,
            share_pages: capabilities.share_pages,
            key_links: capabilities.key_links,
            exists: capabilities.exists,
            delete,
        }
    }
}

fn destination_dto(core: &SharedCore, destination: &DestinationConfig) -> DestinationDto {
    DestinationDto {
        id: destination.id.clone(),
        name: destination.name.clone(),
        provider: destination.preset.raw_value(),
        kind: destination.kind(),
        provider_name: destination.provider_name(),
        bucket: destination.bucket.clone(),
        public_base_url: destination.public_base_url.clone(),
        is_default: core.destinations.default_destination().map(|d| d.id) == Some(destination.id.clone()),
        use_for: destination.use_for.clone(),
        short_cache: destination.short_cache(),
        has_cloudflare_purge: destination.cloudflare_zone_id.is_some()
            && credentials::load(&destination.id).is_ok_and(|keys| keys.cloudflare_token.is_some_and(|token| !token.is_empty())),
        has_shortener: destination.short_links.as_ref().and_then(|settings| settings.definition()).is_some(),
        hooks: destination.enabled_hooks().len(),
        upload_provider: destination.upload_provider.clone(),
        capabilities: CapabilitiesDto::new(destination),
        edge: EdgeDto::new(destination),
    }
}

#[derive(Serialize)]
struct Formats {
    url: String,
    markdown: String,
    html: String,
    custom: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UploadDto {
    id: String,
    filename: String,
    object_key: String,
    url: String,
    destination_id: String,
    destination_name: String,
    mime_type: String,
    size: i64,
    created_at: String,
    /// When an expiring upload gets deleted.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
    /// When the file was last replaced in place.
    #[serde(skip_serializing_if = "Option::is_none")]
    replaced_at: Option<String>,
    /// The formats use the active short link, as copying does.
    formats: Formats,
    /// The active short link; null (written out) when there's none.
    short_url: Option<String>,
    /// Whether Aktar can delete the file: always where files have keys,
    /// and a custom uploader's only with a deletion link. The link itself
    /// is never returned.
    deletable: bool,
    /// What the storage named the upload by (GitHub's blob, Immich's asset
    /// and shared link, pCloud's file and link, Nextcloud's share).
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<crate::history::RemoteIds>,
    /// The Library: star, note (null when there's none), tag names and
    /// collections.
    starred: bool,
    note: Option<String>,
    tags: Vec<String>,
    collections: Vec<CollectionRef>,
    /// Found by the text in the image (which is never returned).
    #[serde(skip_serializing_if = "Option::is_none")]
    text_match: Option<bool>,
    /// History sync: the name of the device that made the upload, left
    /// out for this device's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    /// False when the upload's destination isn't on this device (a synced
    /// record): it can be copied and tagged, not changed in storage.
    destination_available: bool,
    /// docs/mirror-destinations.md: the destination this upload was meant
    /// for, when it failed there and its fallback took it.
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback_from: Option<String>,
    /// Its copies on the destination's mirrors and how they stand now
    /// (right after an upload, usually pending). Left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mirrors: Vec<MirrorDto>,
}

#[derive(Serialize)]
struct MirrorDto {
    destination: String,
    status: crate::history::CopyStatus,
}

#[derive(Serialize)]
struct CollectionRef {
    id: String,
    name: String,
}

fn upload_dto(core: &SharedCore, record: &UploadRecord) -> UploadDto {
    upload_dto_named(core, record, &LibraryNames::load(core))
}

fn upload_dto_named(core: &SharedCore, record: &UploadRecord, names: &LibraryNames) -> UploadDto {
    let deletable = core
        .destinations
        .find(Some(&record.destination_id))
        .filter(|destination| destination.id == record.destination_id)
        .is_none_or(|destination| destination.can_delete(record.deletion_url.is_some(), record.remote.as_ref()));
    let mut dto = upload_dto_with(record, &core.settings.get().custom_template, deletable);
    dto.remote = record.remote.clone();
    dto.destination_available = destination_here(core, record);
    dto.tags = record.tag_ids.iter().filter_map(|id| names.tags.get(id).cloned()).collect();
    dto.collections = record
        .collection_ids
        .iter()
        .filter_map(|id| names.collections.get(id).map(|name| CollectionRef { id: id.clone(), name: name.clone() }))
        .collect();
    dto
}

/// Whether the upload's destination is on this device (a synced record's
/// may not be).
fn destination_here(core: &SharedCore, record: &UploadRecord) -> bool {
    core.destinations.all().iter().any(|destination| destination.id == record.destination_id)
}

/// 409 for an action on storage through a destination that isn't here.
fn check_destination_here(core: &SharedCore, record: &UploadRecord) -> Result<(), Response> {
    if destination_here(core, record) {
        Ok(())
    } else {
        Err(Response::error(409, NOT_ON_THIS_DEVICE))
    }
}

const NOT_ON_THIS_DEVICE: &str = "This upload's destination isn't on this device.";

/// An encrypted upload's file is noise: its link is the share page, with
/// the key in the fragment when it's in the link, as on the Mac. None for
/// any other upload.
fn encrypted_page_link(record: &UploadRecord) -> Option<&str> {
    record.share_url.as_deref().filter(|_| record.encrypted)
}

fn upload_dto_with(record: &UploadRecord, template: &str, keys: bool) -> UploadDto {
    let short_url = record.short_url.as_deref();
    let page_link = encrypted_page_link(record);
    let formatted = |mode: OutputMode| match page_link {
        // Never formatted, and the key goes after the short link (the
        // shortener never sees it), as copying does.
        Some(page_link) => match (short_url, page_link.find('#')) {
            (Some(short_url), Some(fragment)) => format!("{short_url}{}", &page_link[fragment..]),
            (Some(short_url), None) => short_url.to_string(),
            (None, _) => page_link.to_string(),
        },
        None => output::format(&record.public_url, short_url, mode, &record.local_filename, template),
    };
    UploadDto {
        id: record.id.clone(),
        filename: record.local_filename.clone(),
        object_key: record.object_key.clone(),
        url: page_link.unwrap_or(&record.public_url).to_string(),
        destination_id: record.destination_id.clone(),
        destination_name: record.destination_name.clone(),
        mime_type: record.mime_type.clone(),
        size: record.byte_size,
        created_at: iso8601(record.created_at),
        expires_at: record.expires_at.map(iso8601),
        replaced_at: record.replaced_at.map(iso8601),
        formats: Formats {
            url: formatted(OutputMode::Url),
            markdown: formatted(OutputMode::Markdown),
            html: formatted(OutputMode::Html),
            custom: formatted(OutputMode::Custom),
        },
        short_url: record.short_url.clone(),
        deletable: keys || record.deletion_url.is_some(),
        remote: None,
        starred: record.starred_at.is_some(),
        note: record.note.clone(),
        tags: Vec::new(),
        collections: Vec::new(),
        text_match: None,
        origin: record.origin_name.clone(),
        destination_available: true,
        fallback_from: record.fallback_from.clone(),
        mirrors: record.mirror_copies.iter().map(|copy| MirrorDto { destination: copy.destination_name.clone(), status: copy.status }).collect(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListingDto {
    prefix: String,
    folders: Vec<FolderDto>,
    objects: Vec<ObjectDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_continuation_token: Option<String>,
}

#[derive(Serialize)]
struct FolderDto {
    prefix: String,
    name: String,
}

impl FolderDto {
    fn new(prefix: &str) -> Self {
        Self { prefix: prefix.to_string(), name: bucket::folder_display_name(prefix).to_string() }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ObjectDto {
    key: String,
    name: String,
    size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
}

fn listing_dto(listing: &BucketListing, destination: &DestinationConfig) -> ListingDto {
    ListingDto {
        prefix: listing.prefix.clone(),
        folders: listing.folders.iter().map(|folder| FolderDto::new(folder)).collect(),
        objects: listing.objects.iter().map(|object| object_dto(object, destination)).collect(),
        next_continuation_token: listing.next_continuation_token.clone(),
    }
}

fn object_dto(object: &BucketObject, destination: &DestinationConfig) -> ObjectDto {
    // Where a link isn't the key's (a Nextcloud share, a pCloud link), the
    // listing has none: making one is a request per file.
    let has_public_url = !destination.public_base_url.trim().is_empty() && destination.capabilities().key_links;
    ObjectDto {
        key: object.key.clone(),
        name: object.name().to_string(),
        size: object.size,
        last_modified: object.last_modified.map(iso8601),
        url: has_public_url.then(|| resolve_public_url(&destination.public_base_url, &object.key)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn request(expires: Option<&str>) -> Request {
        Request {
            method: "POST".into(),
            path: "/v1/uploads".into(),
            query: expires.map(|value| HashMap::from([("expires".to_string(), value.to_string())])).unwrap_or_default(),
            query_list: Vec::new(),
            body: Vec::new(),
            body_file: None,
            client: None,
        }
    }

    #[test]
    fn stages_bodies_under_a_fixed_name_with_their_extension() {
        assert_eq!(staged_name("upload", "Ekran görüntüsü 2026-10-03 180756.png"), "upload.png");
        assert_eq!(staged_name("upload", "clip.MOV"), "upload.MOV");
        for name in ["noextension", ".env", "a.", "C:evil.dll:stream", "a.p n g", "a.ünï", "..\\..\\x", "C:\\a.png\\b"] {
            assert_eq!(staged_name("upload", name), "upload", "{name}");
        }
    }

    #[test]
    fn thumbnails_are_sent_as_small_pngs() {
        let mut webp = Vec::new();
        let picture = image::DynamicImage::new_rgba8(512, 256);
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp).encode(picture.as_bytes(), 512, 256, image::ExtendedColorType::Rgba8).unwrap();
        let mut request = request(None);
        request.query.insert("px".into(), "64".into());
        let response = thumbnail_response(Some(webp), &request);
        assert_eq!((response.status, response.content_type), (200, "image/png"));
        let png = image::load_from_memory(&response.body).unwrap();
        assert_eq!((png.width(), png.height()), (64, 32));
        assert_eq!(thumbnail_response(None, &request).status, 204);
        assert_eq!(thumbnail_response(Some(b"not an image".to_vec()), &request).status, 204);
    }

    const ALL: &[u32] = &crate::expiry::DURATIONS;
    const NONE: &[u32] = &[];

    fn error(result: Result<Expiry, Response>) -> (u16, String) {
        let response = result.expect_err("should be refused");
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        (response.status, body["error"].as_str().unwrap().to_string())
    }

    #[test]
    fn reads_expires() {
        assert_eq!(expiry_from(&request(None), &s3(), NONE).ok(), Some(Expiry::Never));
        assert_eq!(expiry_from(&request(Some("")), &s3(), NONE).ok(), Some(Expiry::Never));
        assert_eq!(expiry_from(&request(Some("0")), &s3(), NONE).ok(), Some(Expiry::Never));
        assert_eq!(expiry_from(&request(Some("7")), &s3(), ALL).ok(), Some(Expiry::Days(7)));
        assert_eq!(expiry_from(&request(Some(" 30 ")), &s3(), ALL).ok(), Some(Expiry::Days(30)));
        assert_eq!(expiry_from(&request(Some("365")), &s3(), ALL).ok(), Some(Expiry::Days(365)));
        assert_eq!(error(expiry_from(&request(Some("2")), &s3(), ALL)).0, 400);
        assert_eq!(error(expiry_from(&request(Some("soon")), &s3(), NONE)).0, 400);
    }

    #[test]
    fn refuses_expires_without_rules() {
        let (status, message) = error(expiry_from(&request(Some("7")), &s3(), NONE));
        assert_eq!(status, 409);
        assert_eq!(message, EXPIRY_NOT_SET_UP);
        // A bucket an older version set up has the first four rules only.
        let (status, message) = error(expiry_from(&request(Some("90")), &s3(), &crate::expiry::FIRST_DURATIONS));
        assert_eq!(status, 409);
        assert_eq!(message, EXPIRY_DURATION_MISSING);
        assert_eq!(expiry_from(&request(Some("30")), &s3(), &crate::expiry::FIRST_DURATIONS).ok(), Some(Expiry::Days(30)));
    }

    fn destination(preset: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": "A", "name": "N", "preset": preset, "endpoint": "https://e.example.com", "region": "", "bucket": "b",
            "publicBaseURL": "https://p.example.com", "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": false,
        }))
        .unwrap()
    }

    fn s3() -> DestinationConfig {
        destination("minIO")
    }

    #[test]
    fn refuses_expires_where_the_storage_cannot() {
        let webdav = destination("webdav");
        let (status, message) = error(expiry_from(&request(Some("7")), &webdav, ALL));
        assert_eq!(status, 409);
        assert!(message.contains("lifecycle rules"), "{message}");
        assert_eq!(expiry_from(&request(Some("0")), &webdav, NONE).ok(), Some(Expiry::Never));
    }

    #[test]
    fn long_links_end_by_2100_and_never_open_a_limited_file() {
        let mut destination = s3();
        destination.edge = Some(crate::edge::tests::sample());
        assert_eq!(status_and_error(long_link_response(&destination, "aktar-limited/x/a.png", 30 * 86_400)), (400, "A key with a download limit never gets a temporary link.".to_string()));
        // Presigned ones too.
        assert!(not_limited("aktar-limited/x/a.png").is_err());
        assert!(not_limited("2026/aktar-limited/a.png").is_ok());
        assert_eq!(status_and_error(long_link_response(&destination, "a.png", 200 * 365 * 86_400)), (400, "expiresIn must end by the year 2100.".to_string()));
    }

    #[test]
    fn reads_downloads() {
        assert_eq!(downloads_from(&serde_json::json!(1)), Some(1));
        assert_eq!(downloads_from(&serde_json::json!("100")), Some(100));
        assert_eq!(downloads_from(&serde_json::json!(0)), None);
        assert_eq!(downloads_from(&serde_json::json!(101)), None);
        assert_eq!(downloads_from(&serde_json::json!(2.5)), None);
        assert_eq!(downloads_from(&serde_json::json!("x")), None);
        assert_eq!(downloads_from(&serde_json::Value::Null), None);
    }

    #[test]
    fn comments_routes_answer_their_errors() {
        use crate::edge::feedback::ApiError;
        let no_edge = status_and_error(comments_response(Err(ApiError::NoEdge)));
        assert_eq!(no_edge, (404, "This upload's destination has no Aktar Edge.".to_string()));
        let no_page = status_and_error(comments_response(Err(ApiError::NoPage)));
        assert_eq!(no_page, (400, "This upload has no share page.".to_string()));
        let failed = status_and_error(comments_response(Err(ApiError::Failed("Aktar Edge can’t be reached right now.".into()))));
        assert_eq!(failed.0, 503);
        assert_eq!(comments_response(Ok(Response::json(200, serde_json::json!({ "ok": true })))).status, 200);
        // PUT takes a boolean only.
        assert!(serde_json::from_str::<CommentsBody>(r#"{"enabled":true}"#).unwrap().enabled);
        assert!(serde_json::from_str::<CommentsBody>(r#"{"enabled":"yes"}"#).is_err());
    }

    #[test]
    fn views_answer_in_the_documented_shape() {
        let views = crate::edge::stats::RecordViews { views: 4, downloads: 2, first_viewed_at: Some(1_700_000_000_000), counted: true, error: None };
        assert_eq!(views_json(&views), serde_json::json!({ "views": 4, "downloads": 2, "firstViewedAt": "2023-11-14T22:13:20Z" }));
        let none = crate::edge::stats::RecordViews::default();
        assert_eq!(views_json(&none)["firstViewedAt"], serde_json::Value::Null);
        assert_eq!(NO_EDGE, "This upload's destination has no Aktar Edge.");
    }

    #[test]
    fn destinations_say_their_kind() {
        let dto = |destination: &DestinationConfig| {
            serde_json::to_value(DestinationDto {
                id: destination.id.clone(),
                name: destination.name.clone(),
                provider: destination.preset.raw_value(),
                kind: destination.kind(),
                provider_name: destination.provider_name(),
                bucket: destination.bucket.clone(),
                public_base_url: destination.public_base_url.clone(),
                is_default: false,
                use_for: None,
                short_cache: false,
                has_cloudflare_purge: false,
                has_shortener: false,
                hooks: 0,
                upload_provider: destination.upload_provider.clone(),
                capabilities: CapabilitiesDto::new(destination),
                edge: EdgeDto::new(destination),
            })
            .unwrap()
        };
        let s3 = dto(&s3());
        assert_eq!((s3["provider"].as_str(), s3["kind"].as_str()), (Some("minIO"), Some("s3")));
        let webdav = dto(&destination("webdav"));
        assert_eq!((webdav["provider"].as_str(), webdav["kind"].as_str(), webdav["providerName"].as_str()), (Some("webdav"), Some("webdav"), Some("WebDAV")));
        let sftp = dto(&destination("sftp"));
        assert_eq!((sftp["provider"].as_str(), sftp["kind"].as_str(), sftp["providerName"].as_str()), (Some("sftp"), Some("sftp"), Some("SFTP")));
        let http = dto(&destination("customHTTP"));
        assert_eq!((http["provider"].as_str(), http["kind"].as_str()), (Some("customHTTP"), Some("http")));
        assert_eq!(http["hasShortener"].as_bool(), Some(false));
        // The kinds of docs/more-destinations.md: Nextcloud is WebDAV,
        // Imgur a custom uploader with its provider.
        for (preset, kind, name) in [
            ("ftp", "ftp", "FTP"),
            ("ftps", "ftp", "FTPS"),
            ("scp", "scp", "SCP"),
            ("nextcloud", "webdav", "Nextcloud"),
            ("github", "github", "GitHub Repository"),
            ("immich", "immich", "Immich"),
            ("pcloud", "pcloud", "pCloud"),
            ("localFolder", "local", "Folder"),
        ] {
            let value = dto(&destination(preset));
            assert_eq!((value["provider"].as_str(), value["kind"].as_str(), value["providerName"].as_str()), (Some(preset), Some(kind), Some(name)));
            assert!(value.get("uploadProvider").is_none());
        }
        let mut imgur = destination("customHTTP");
        imgur.upload_provider = Some("imgur".into());
        assert_eq!(dto(&imgur)["uploadProvider"], "imgur");
        // Aktar Edge: null without it, its address, mode and version with
        // it, never the key.
        assert_eq!(s3["edge"], serde_json::Value::Null);
        let mut edged = destination("cloudflareR2");
        edged.edge = Some(crate::edge::tests::sample());
        let edge = dto(&edged)["edge"].clone();
        assert_eq!(edge, serde_json::json!({ "url": "https://files.example.com", "mode": "route", "version": "1.0.0" }));
    }

    #[test]
    fn destinations_say_what_they_can_do() {
        let capabilities = |destination: &DestinationConfig| serde_json::to_value(CapabilitiesDto::new(destination)).unwrap();
        let fields = ["keys", "list", "copy", "rename", "temporaryLinks", "expiryRules", "fileRequests", "sharePages", "keyLinks", "exists", "delete"];
        let r2 = capabilities(&destination("cloudflareR2"));
        let mut keys: Vec<&str> = r2.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut expected = fields.to_vec();
        expected.sort_unstable();
        assert_eq!(keys, expected);
        for field in fields {
            assert_eq!(r2[field], field != "rename", "{field}");
        }
        let sftp = capabilities(&destination("sftp"));
        assert_eq!((sftp["rename"].as_bool(), sftp["temporaryLinks"].as_bool(), sftp["delete"].as_bool()), (Some(true), Some(false), Some(true)));

        // A custom uploader deletes only through a deletion link.
        let mut http = destination("customHTTP");
        http.http_uploader = Some(crate::custom_uploader::HttpUploader::default());
        let none = capabilities(&http);
        for field in fields {
            assert_eq!(none[field], false, "{field}");
        }
        http.http_uploader.as_mut().unwrap().deletion_url = Some("{json:delete}".into());
        assert_eq!(capabilities(&http)["delete"], true);

        let immich = capabilities(&destination("immich"));
        assert_eq!((immich["keys"].as_bool(), immich["delete"].as_bool()), (Some(false), Some(true)));

        // SCP asks and deletes only with shell commands.
        let mut scp = destination("scp");
        assert_eq!((capabilities(&scp)["exists"].as_bool(), capabilities(&scp)["delete"].as_bool()), (Some(false), Some(false)));
        scp.scp_commands = Some(true);
        assert_eq!((capabilities(&scp)["exists"].as_bool(), capabilities(&scp)["delete"].as_bool()), (Some(true), Some(true)));

        // A folder's links come from the key only with a Public Base URL.
        let mut folder = destination("localFolder");
        assert_eq!(capabilities(&folder)["keyLinks"], true);
        folder.public_base_url = String::new();
        assert_eq!(capabilities(&folder)["keyLinks"], false);
        assert_eq!(capabilities(&destination("pcloud"))["keyLinks"], false);
    }

    #[test]
    fn says_which_desktop_it_runs_on() {
        let expected = if cfg!(target_os = "linux") { "linux" } else { "windows" };
        assert_eq!(PLATFORM, expected);
    }

    fn status_and_error(response: Response) -> (u16, String) {
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        (response.status, body["error"].as_str().unwrap_or_default().to_string())
    }

    #[test]
    fn existing_keys_with_dot_segments_or_control_characters_are_refused() {
        for key in ["../x", "a/../../b", "/../etc/passwd", "a/./b", "..", "a\u{0}b", "a\nb"] {
            let (status, message) = status_and_error(existing_key("from", key).expect_err(key));
            assert_eq!(status, 400, "{key:?}");
            assert!(message.starts_with("from: "), "{message}");
        }
        // Keys a bucket can hold, though new ones can't use them.
        for key in ["/a.png", "a//b.png", "a:b.png", "a\\b.png", "a/.env", "a/..."] {
            assert!(existing_key("key", key).is_ok(), "{key:?}");
        }
    }

    /// A WebDAV server on 127.0.0.1 answering HEAD with `status`, and
    /// counting the requests it gets.
    async fn webdav_answering(status: u16) -> (crate::storage::Backend, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = requests.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buffer = [0u8; 8192];
                    let mut data = Vec::new();
                    while let Ok(read) = socket.read(&mut buffer).await {
                        if read == 0 {
                            break;
                        }
                        data.extend_from_slice(&buffer[..read]);
                        if data.windows(4).any(|window| window == b"\r\n\r\n") {
                            let answer = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            let _ = socket.write_all(answer.as_bytes()).await;
                            break;
                        }
                    }
                });
            }
        });
        let mut config = destination("webdav");
        config.endpoint = format!("http://{address}/dav/");
        let credentials = crate::credentials::StorageCredentials {
            access_key_id: "me".into(),
            secret_access_key: "secret".into(),
            session_token: None,
            cloudflare_token: None,
            short_link_token: None,
            key_passphrase: None,
        };
        (crate::storage::backend(&config, &credentials).unwrap(), requests)
    }

    #[tokio::test]
    async fn replaces_only_objects_that_are_there() {
        let (missing, _) = webdav_answering(404).await;
        assert_eq!(status_and_error(replace_target(&missing, "a.png", &[]).await.unwrap_err()).0, 404);
        let (present, _) = webdav_answering(200).await;
        assert!(replace_target(&present, "a.png", &[]).await.is_ok());
        // Existing-key rules, not new-key ones: keys the bucket can hold.
        assert!(replace_target(&present, "/a.png", &[]).await.is_ok());
        assert!(replace_target(&present, "a//b.png", &[]).await.is_ok());
        let (failing, _) = webdav_answering(403).await;
        assert_eq!(status_and_error(replace_target(&failing, "a.png", &[]).await.unwrap_err()).0, 502);
    }

    #[tokio::test]
    async fn refuses_a_replace_target_before_asking_the_storage() {
        let (storage, requests) = webdav_answering(200).await;
        for key in ["../outside.png", "a/../../b.png", "a\u{1}b"] {
            assert_eq!(status_and_error(replace_target(&storage, key, &[]).await.unwrap_err()).0, 400, "{key:?}");
        }
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    fn record(encrypted: bool, share_url: Option<&str>, short_url: Option<&str>) -> UploadRecord {
        UploadRecord {
            id: "U".into(),
            local_filename: "a.png".into(),
            object_key: "e/X".into(),
            public_url: "https://img.example.com/e/X".into(),
            destination_id: "A".into(),
            destination_name: "N".into(),
            mime_type: "image/png".into(),
            byte_size: 5,
            created_at: 0,
            expires_at: None,
            content_hash: None,
            source: None,
            source_name: None,
            request_note: None,
            replaced_at: None,
            has_thumbnail: false,
            thumbnail_path: None,
            short_url: short_url.map(str::to_string),
            short_link_id: None,
            short_provider: None,
            share_page_key: share_url.map(|_| "e/X.html".to_string()),
            share_page_closed: false,
            encryption_key: encrypted.then(|| "KEY".to_string()),
            encryption_salt: None,
            share_url: share_url.map(str::to_string),
            encrypted,
            trashed_at: None,
            trash_key: None,
            deletion_url: None,
            has_deletion_url: false,
            remote_thumbnail_url: None,
            remote: None,
            starred_at: None,
            note: None,
            tag_ids: Vec::new(),
            collection_ids: Vec::new(),
            expiry_by_app: false,
            origin: None,
            origin_name: None,
            mirror_copies: Vec::new(),
            fallback_from: None,
            capture_id: None,
            transcript_key: None,
            transcript_lang: None,
            edge_limit: None,
        }
    }

    #[test]
    fn limits_tags_in_a_patch() {
        let current: Vec<String> = (0..19).map(|index| format!("T{index}")).collect();
        assert!(!too_many_tags(&current, &[], 1));
        assert!(too_many_tags(&current, &[], 2));
        assert!(!too_many_tags(&current, &["T0".to_string()], 2));
        let body: PatchBody = serde_json::from_str(r#"{"starred":true,"note":"","addTags":["Bug"],"removeCollections":["C1"]}"#).unwrap();
        assert_eq!((body.starred, body.note.as_deref(), body.add_tags.len(), body.remove_collections.len()), (Some(true), Some(""), 1, 1));
        assert!(body.remove_tags.is_empty() && body.add_collections.is_empty());
    }

    #[test]
    fn uploads_carry_the_library_fields() {
        let mut plain = record(false, None, None);
        let dto = serde_json::to_value(upload_dto_with(&plain, "{url}", true)).unwrap();
        assert_eq!((dto["starred"].as_bool(), dto["note"].is_null()), (Some(false), true));
        assert_eq!(dto["tags"], serde_json::json!([]));
        assert!(dto.get("textMatch").is_none(), "only when matched by image text");
        plain.starred_at = Some(1);
        plain.note = Some("Build failed".into());
        let dto = serde_json::to_value(upload_dto_with(&plain, "{url}", true)).unwrap();
        assert_eq!((dto["starred"].as_bool(), dto["note"].as_str()), (Some(true), Some("Build failed")));
    }

    #[test]
    fn synced_uploads_say_where_they_came_from() {
        let mut plain = record(false, None, None);
        let dto = serde_json::to_value(upload_dto_with(&plain, "{url}", true)).unwrap();
        assert!(dto.get("origin").is_none(), "this device's own");
        assert_eq!(dto["destinationAvailable"], true);
        plain.origin = Some("BBBBBBBB-0000-4000-8000-000000000002".into());
        plain.origin_name = Some("Mert’s MacBook Pro".into());
        let mut dto = upload_dto_with(&plain, "{url}", true);
        dto.destination_available = false;
        let dto = serde_json::to_value(dto).unwrap();
        assert_eq!(dto["origin"], "Mert’s MacBook Pro");
        assert_eq!(dto["destinationAvailable"], false);
        assert_eq!(NOT_ON_THIS_DEVICE, "This upload's destination isn't on this device.");
    }

    #[test]
    fn custom_uploader_uploads_are_deletable_only_with_a_link() {
        let mut plain = record(false, None, None);
        assert!(upload_dto_with(&plain, "{url}", true).deletable);
        assert!(!upload_dto_with(&plain, "{url}", false).deletable);
        plain.deletion_url = Some("https://up.example.com/d/1?k=secret".into());
        let dto = upload_dto_with(&plain, "{url}", false);
        assert!(dto.deletable);
        // The link itself is never in the answer.
        assert!(!serde_json::to_string(&dto).unwrap().contains("secret"));
    }

    #[test]
    fn encrypted_uploads_link_their_page_with_the_key() {
        let page = "https://img.example.com/e/X.html#k=KEY";
        let dto = upload_dto_with(&record(true, Some(page), None), "{url}", true);
        assert_eq!(dto.url, page);
        assert_eq!((dto.formats.url.as_str(), dto.formats.markdown.as_str(), dto.formats.html.as_str(), dto.formats.custom.as_str()), (page, page, page, page));
        // The key goes after the short link; `url` stays the page.
        let dto = upload_dto_with(&record(true, Some(page), Some("https://s.example/ab")), "{url}", true);
        assert_eq!(dto.url, page);
        assert_eq!(dto.formats.markdown, "https://s.example/ab#k=KEY");
        // A password's key is never in the link.
        let dto = upload_dto_with(&record(true, Some("https://img.example.com/e/X.html"), Some("https://s.example/ab")), "{url}", true);
        assert_eq!((dto.url.as_str(), dto.formats.url.as_str()), ("https://img.example.com/e/X.html", "https://s.example/ab"));
        // Anything else keeps the file's own link.
        let dto = upload_dto_with(&record(false, Some("https://img.example.com/e/X.html"), None), "{url}", true);
        assert_eq!((dto.url.as_str(), dto.formats.url.as_str()), ("https://img.example.com/e/X", "https://img.example.com/e/X"));
    }
}
