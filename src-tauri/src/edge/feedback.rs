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
        let comment = comment_view(Comment { id: 1, name: "  Ayşe ".into(), body: "Güzel".into(), at: 1_700_000_000 });
        assert_eq!((comment.name.as_str(), comment.at), ("Ayşe", 1_700_000_000_000));
    }
}
