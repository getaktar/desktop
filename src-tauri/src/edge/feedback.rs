//! Comments and reactions on share pages (docs/aktar-edge.md, E4). The
//! share page itself doesn't change: the Worker adds the widget to pages
//! that have them on. The app turns them on for new pages when the
//! destination's Edge section says so, and the Library's details show and
//! change them per page.

use serde::Serialize;

use super::admin::{Admin, Comment, PageSettings};
use super::{EdgeMode, EdgeSettings};
use crate::core::SharedCore;
use crate::destinations::DestinationConfig;
use crate::history::UploadRecord;
use crate::t;

/// The Worker's reactions, in the order its widget shows them.
pub const EMOJI: [&str; 6] = ["👍", "❤️", "😂", "🎉", "😮", "👀"];

/// Whether new share pages on the destination get comments and reactions.
pub fn on_for_new_pages(destination: &DestinationConfig) -> bool {
    destination.edge.as_ref().is_some_and(|edge| edge.comments == Some(true))
}

/// A page's link through the Worker: in workers.dev mode the bucket's own
/// address serves pages without comments, so a page that has them is
/// copied with the Edge host. None in route mode (the page's own link
/// goes through the Worker already).
pub fn edge_page_link(edge: &EdgeSettings, page_key: &str) -> Option<String> {
    (edge.mode == EdgeMode::WorkersDev).then(|| crate::output::resolve_public_url(&edge.url, page_key))
}

/// The link a new share page is copied with when it gets comments: its
/// Edge link in workers.dev mode. Encrypted pages never get comments.
pub fn new_page_link(destination: &DestinationConfig, page_key: &str, encrypted: bool) -> Option<String> {
    if encrypted || !on_for_new_pages(destination) {
        return None;
    }
    edge_page_link(destination.edge.as_ref()?, page_key)
}

/// A share page or gallery was written: with comments on for new pages,
/// `PUT pages` in the background. Best effort; a failure is logged and
/// the Library's details then show the page with them off.
pub fn page_written(destination: &DestinationConfig, page_key: &str, encrypted: bool) {
    if encrypted || !on_for_new_pages(destination) {
        return;
    }
    let Some((edge, key)) = super::edge_with_key(destination) else { return };
    let page = page_key.to_string();
    tauri::async_runtime::spawn(async move {
        let result = match Admin::new(&edge.url, &key) {
            Ok(admin) => admin.put_page(&page, true, true).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            log::warn!("Could not turn on comments for a share page: {error}");
        }
    });
}

/// One reaction and how many visitors gave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reaction {
    pub emoji: String,
    pub count: u64,
}

/// A comment as the windows get it: `at` in Unix milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommentView {
    pub id: i64,
    pub name: String,
    pub body: String,
    pub at: i64,
}

/// The Library details' Comments and Reactions for a record's page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageFeedback {
    /// Comments and reactions are on for the page.
    pub on: bool,
    /// Reactions given, in the widget's order, then any others.
    pub reactions: Vec<Reaction>,
    pub comments: Vec<CommentView>,
    /// Comments are checked by Turnstile, else by rate limits only.
    pub turnstile: bool,
    /// workers.dev mode: the link that shows the comments.
    pub edge_link: Option<String>,
}

/// Reactions with a count, the widget's emoji first in its order.
pub fn reactions(settings: &PageSettings) -> Vec<Reaction> {
    let mut known: Vec<Reaction> = EMOJI
        .iter()
        .filter_map(|emoji| settings.reaction_counts.get(*emoji).filter(|count| **count > 0).map(|count| Reaction { emoji: emoji.to_string(), count: *count }))
        .collect();
    let mut others: Vec<Reaction> = settings
        .reaction_counts
        .iter()
        .filter(|(emoji, count)| **count > 0 && !EMOJI.contains(&emoji.as_str()))
        .map(|(emoji, count)| Reaction { emoji: emoji.clone(), count: *count })
        .collect();
    others.sort_by(|a, b| a.emoji.cmp(&b.emoji));
    known.extend(others);
    known
}

pub fn comment_view(comment: Comment) -> CommentView {
    CommentView { id: comment.id, name: comment.name.trim().to_string(), body: comment.body, at: comment.at.saturating_mul(1000) }
}

/// The record's page key and the Worker to ask about it: a share page
/// (not an encrypted one) on a destination with Edge and its key here.
fn page_of(core: &SharedCore, record: &UploadRecord) -> Result<(String, EdgeSettings, Admin), String> {
    let page = record.share_page_key.clone().filter(|key| !key.is_empty() && !record.encrypted).ok_or_else(|| t!("This upload has no share page."))?;
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id).ok_or_else(|| t!("This upload’s destination was removed."))?;
    let Some(edge) = destination.edge.clone() else { return Err(t!("This destination has no Aktar Edge.")) };
    let Some(key) = crate::credentials::load_edge_key(&destination.id) else {
        return Err(t!("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one."));
    };
    let admin = Admin::new(&edge.url, &key)?;
    Ok((page, edge, admin))
}

/// `GET pages` and, when they're on or there are any, `GET comments`.
pub async fn feedback(core: &SharedCore, record: &UploadRecord) -> Result<PageFeedback, String> {
    let (page, edge, admin) = page_of(core, record)?;
    let settings = admin.page(&page).await?;
    let on = settings.comments || settings.reactions;
    let comments = if on { admin.comments(&page).await?.into_iter().map(comment_view).collect() } else { Vec::new() };
    Ok(PageFeedback {
        on,
        reactions: reactions(&settings),
        comments,
        turnstile: edge.turnstile_site_key.is_some(),
        edge_link: if on { edge_page_link(&edge, &page) } else { None },
    })
}

/// The Comments and Reactions toggle: both on or both off.
pub async fn set(core: &SharedCore, record: &UploadRecord, on: bool) -> Result<(), String> {
    let (page, _, admin) = page_of(core, record)?;
    admin.put_page(&page, on, on).await
}

pub async fn delete_comment(core: &SharedCore, record: &UploadRecord, id: i64) -> Result<(), String> {
    let (_, _, admin) = page_of(core, record)?;
    admin.delete_comment(id).await
}

// MARK: - Local API

/// Why the local API's comments routes can't answer (docs/aktar-edge.md,
/// "Local API and CLI").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// 404: the upload's destination has no Edge.
    NoEdge,
    /// 400: the upload has no share page (or only an encrypted one).
    NoPage,
    /// 409: the edge key isn't on this PC.
    NoKey,
    /// 503: the Worker failed or can't be reached, with the message.
    Failed(String),
}

impl ApiError {
    pub fn status(&self) -> u16 {
        match self {
            ApiError::NoEdge => 404,
            ApiError::NoPage => 400,
            ApiError::NoKey => 409,
            ApiError::Failed(_) => 503,
        }
    }

    /// The local API's English text (the Worker's message as it is).
    pub fn message(&self) -> String {
        match self {
            ApiError::NoEdge => "This upload's destination has no Aktar Edge.".into(),
            ApiError::NoPage => "This upload has no share page.".into(),
            ApiError::NoKey => "This destination's edge key isn't on this PC. Set up Edge again in Aktar to make a new one.".into(),
            ApiError::Failed(message) => message.clone(),
        }
    }
}

/// The page a record's comments routes use, and its destination's Edge:
/// no Edge is checked first, then the page (the gallery page for a
/// gallery's files; encrypted pages never get comments).
pub fn api_page(destination: Option<&DestinationConfig>, record: &UploadRecord) -> Result<(String, EdgeSettings), ApiError> {
    let edge = destination.and_then(|destination| destination.edge.clone()).ok_or(ApiError::NoEdge)?;
    let page = record.share_page_key.clone().filter(|key| !key.is_empty() && !record.encrypted).ok_or(ApiError::NoPage)?;
    Ok((page, edge))
}

/// The Worker to ask about a record's page, for the local API.
pub fn api_admin(core: &SharedCore, record: &UploadRecord) -> Result<(String, Admin), ApiError> {
    let destination = core.destinations.all().into_iter().find(|destination| destination.id == record.destination_id);
    let (page, edge) = api_page(destination.as_ref(), record)?;
    let key = crate::credentials::load_edge_key(&record.destination_id).ok_or(ApiError::NoKey)?;
    let admin = Admin::new(&edge.url, &key).map_err(ApiError::Failed)?;
    Ok((page, admin))
}

/// Reactions as a JSON object in the widget's order (serde_json's own
/// map would sort them).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrderedReactions(pub Vec<Reaction>);

impl Serialize for OrderedReactions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for reaction in &self.0 {
            map.serialize_entry(&reaction.emoji, &reaction.count)?;
        }
        map.end()
    }
}

/// A comment as the local API answers it: `at` an ISO date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiComment {
    pub id: i64,
    pub name: String,
    pub body: String,
    pub at: String,
}

/// `GET /v1/uploads/{id}/comments`' answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiFeedback {
    pub enabled: bool,
    pub turnstile: bool,
    pub reactions: OrderedReactions,
    pub comments: Vec<ApiComment>,
}

/// `GET pages`, `GET comments` (newest last) and whether the Worker has a
/// Turnstile secret (`GET status`; false when it can't be read).
pub async fn api_feedback(admin: &Admin, page: &str) -> Result<ApiFeedback, ApiError> {
    let settings = admin.page(page).await.map_err(ApiError::Failed)?;
    let comments = admin.comments(page).await.map_err(ApiError::Failed)?;
    let turnstile = admin.status().await.is_ok_and(|status| status.config.has_turnstile_secret);
    let mut comments: Vec<ApiComment> = comments
        .into_iter()
        .map(|comment| ApiComment { id: comment.id, name: comment.name.trim().to_string(), body: comment.body, at: crate::util::iso8601(comment.at.saturating_mul(1000)) })
        .collect();
    comments.sort_by_key(|comment| comment.id);
    Ok(ApiFeedback { enabled: settings.comments || settings.reactions, turnstile, reactions: OrderedReactions(reactions(&settings)), comments })
}

/// `PUT /v1/uploads/{id}/comments {"enabled"}`: both on or both off, then
/// the same answer as GET.
pub async fn api_set(admin: &Admin, page: &str, enabled: bool) -> Result<ApiFeedback, ApiError> {
    admin.put_page(page, enabled, enabled).await.map_err(ApiError::Failed)?;
    api_feedback(admin, page).await
}

/// `DELETE /v1/uploads/{id}/comments/{commentId}`.
pub async fn api_delete(admin: &Admin, comment_id: i64) -> Result<(), ApiError> {
    admin.delete_comment(comment_id).await.map_err(ApiError::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edge::tests::sample;

    #[test]
    fn pages_are_copied_through_edge_in_workers_dev_mode_with_comments() {
        let mut destination = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://pub-1.r2.dev", true);
        assert_eq!(new_page_link(&destination, "p/a b.html", false), None);
        assert!(!on_for_new_pages(&destination));
        let workers_dev = EdgeSettings { url: "https://aktar-edge-aktar.me.workers.dev".into(), mode: EdgeMode::WorkersDev, ..sample() };
        destination.edge = Some(workers_dev.clone());
        // Comments off for new pages: the page's own link.
        assert_eq!(new_page_link(&destination, "p/a b.html", false), None);
        destination.edge = Some(EdgeSettings { comments: Some(true), ..workers_dev });
        assert!(on_for_new_pages(&destination));
        assert_eq!(new_page_link(&destination, "p/a b.html", false).as_deref(), Some("https://aktar-edge-aktar.me.workers.dev/p/a%20b.html"));
        // Never for an encrypted page.
        assert_eq!(new_page_link(&destination, "p/a b.html", true), None);
        // Route mode: the page's own link goes through the Worker.
        destination.edge = Some(EdgeSettings { comments: Some(true), ..sample() });
        assert_eq!(new_page_link(&destination, "p/a.html", false), None);
    }

    #[test]
    fn reactions_in_the_widgets_order() {
        let settings = PageSettings {
            comments: true,
            reactions: true,
            reaction_counts: [("👀", 1), ("👍", 3), ("🙃", 2), ("😂", 0)].into_iter().map(|(emoji, count)| (emoji.to_string(), count)).collect(),
        };
        let shown: Vec<(String, u64)> = reactions(&settings).into_iter().map(|reaction| (reaction.emoji, reaction.count)).collect();
        assert_eq!(shown, [("👍".to_string(), 3), ("👀".to_string(), 1), ("🙃".to_string(), 2)]);
        // Turned off, a page keeps its counts (the Worker still sends them):
        // they're shown, not "no reactions".
        let off = PageSettings { comments: false, reactions: false, ..settings };
        assert_eq!(reactions(&off).len(), 3);
        let comment = comment_view(Comment { id: 1, name: "  Ayşe ".into(), body: "Güzel".into(), at: 1_700_000_000 });
        assert_eq!((comment.name.as_str(), comment.at), ("Ayşe", 1_700_000_000_000));
    }

    fn page_record(page: Option<&str>, encrypted: bool) -> UploadRecord {
        let destination = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://files.example.com", true);
        let mut record = UploadRecord::from_object(&destination, "2026/12/a.png", 10);
        record.share_page_key = page.map(str::to_string);
        record.encrypted = encrypted;
        record
    }

    #[test]
    fn local_api_needs_edge_first_then_a_page() {
        let mut destination = crate::cloudflare_setup::destination("R2", "acc", "aktar", "https://files.example.com", true);
        let with_page = page_record(Some("2026/12/a.png.gallery.html"), false);
        // No destination or no Edge: 404, even without a page.
        assert_eq!(api_page(None, &with_page).unwrap_err(), ApiError::NoEdge);
        assert_eq!(api_page(Some(&destination), &page_record(None, false)).unwrap_err(), ApiError::NoEdge);
        destination.edge = Some(sample());
        // No page, an empty one or an encrypted one: 400.
        for record in [page_record(None, false), page_record(Some(""), false), page_record(Some("p/a.html"), true)] {
            assert_eq!(api_page(Some(&destination), &record).unwrap_err(), ApiError::NoPage);
        }
        // A gallery's files use the gallery page.
        let (page, edge) = api_page(Some(&destination), &with_page).unwrap();
        assert_eq!((page.as_str(), edge.url.as_str()), ("2026/12/a.png.gallery.html", "https://files.example.com"));
        assert_eq!((ApiError::NoEdge.status(), ApiError::NoEdge.message()), (404, "This upload's destination has no Aktar Edge.".to_string()));
        assert_eq!((ApiError::NoPage.status(), ApiError::NoPage.message()), (400, "This upload has no share page.".to_string()));
        assert_eq!(ApiError::NoKey.status(), 409);
        assert_eq!((ApiError::Failed("Aktar Edge answered: x".into()).status(), ApiError::Failed("Aktar Edge answered: x".into()).message()), (503, "Aktar Edge answered: x".to_string()));
    }

    #[tokio::test]
    async fn local_api_reads_changes_and_deletes_comments() {
        use crate::storage::test_server::{requests, serve, Reply};
        let (base, log) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/_aktar/v1/admin/pages") => Reply::json(200, r#"{"page":"p/a.html","comments":true,"reactions":true,"reactionCounts":{"👀":2,"👍":3}}"#),
            ("PUT", "/_aktar/v1/admin/pages") => Reply::json(200, r#"{"page":"p/a.html","comments":false,"reactions":false}"#),
            ("GET", "/_aktar/v1/admin/comments") => Reply::json(200, r#"{"comments":[{"id":5,"name":" Ali ","body":"First","at":1700000000},{"id":9,"name":"","body":"Second","at":1700000060}]}"#),
            ("GET", "/_aktar/v1/admin/status") => Reply::json(200, r#"{"app":"aktar-edge","version":"1.0.0","config":{"hasTurnstileSecret":true}}"#),
            ("DELETE", "/_aktar/v1/admin/comments") => Reply::json(200, r#"{"ok":true}"#),
            _ => Reply::json(404, r#"{"error":"No such admin endpoint."}"#),
        })
        .await;
        let admin = Admin::new(&base, "edge_secret-key-for-tests").unwrap();
        let feedback = api_feedback(&admin, "p/a.html").await.unwrap();
        // The documented shape: reactions in the widget's order, `at` ISO, newest last.
        let text = serde_json::to_string(&feedback).unwrap();
        assert_eq!(
            text,
            r#"{"enabled":true,"turnstile":true,"reactions":{"👍":3,"👀":2},"comments":[{"id":5,"name":"Ali","body":"First","at":"2023-11-14T22:13:20Z"},{"id":9,"name":"","body":"Second","at":"2023-11-14T22:14:20Z"}]}"#
        );
        api_set(&admin, "p/a.html", false).await.unwrap();
        api_delete(&admin, 9).await.unwrap();
        let sent = requests(&log);
        let put = sent.iter().find(|request| request.method == "PUT").unwrap();
        assert_eq!(put.json(), serde_json::json!({ "page": "p/a.html", "comments": false, "reactions": false }));
        let delete = sent.iter().find(|request| request.method == "DELETE").unwrap();
        assert_eq!(delete.query("id").as_deref(), Some("9"));
    }

    #[tokio::test]
    async fn local_api_failures_are_the_workers_message_and_turnstile_defaults_off() {
        use crate::storage::test_server::{serve, Reply};
        let (base, _) = serve(|request| match (request.method.as_str(), request.path()) {
            ("GET", "/_aktar/v1/admin/pages") => Reply::json(200, r#"{"page":"p/a.html","comments":false,"reactions":false}"#),
            ("GET", "/_aktar/v1/admin/comments") => Reply::json(200, r#"{"comments":[]}"#),
            ("GET", "/_aktar/v1/admin/status") => Reply::json(500, r#"{"error":"D1 is down"}"#),
            ("PUT", "/_aktar/v1/admin/pages") => Reply::json(400, r#"{"error":"page is required"}"#),
            _ => Reply::json(404, "{}"),
        })
        .await;
        let admin = Admin::new(&base, "edge_secret-key-for-tests").unwrap();
        let feedback = api_feedback(&admin, "p/a.html").await.unwrap();
        assert_eq!((feedback.enabled, feedback.turnstile, feedback.comments.len()), (false, false, 0));
        let failed = api_set(&admin, "p/a.html", true).await.unwrap_err();
        assert_eq!(failed.status(), 503);
        assert!(failed.message().contains("page is required"), "{failed:?}");
        let gone = Admin::new("http://127.0.0.1:9", "edge_secret-key-for-tests").unwrap();
        // A Worker that can't be reached, with the system's error.
        let ApiError::Failed(message) = api_delete(&gone, 1).await.unwrap_err() else { panic!("not a failure") };
        assert!(message.starts_with(&format!("{} (", crate::edge::admin::unreachable())), "{message}");
    }
}
