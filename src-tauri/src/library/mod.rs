//! The Library (the Mac repo's docs/library.md): a star, a note, tags and
//! collections per upload, search with filters, bulk actions, Statistics
//! with what the storage costs, and the text found in uploaded images.
//! Everything is kept in history.sqlite on this device.
//!
//! The data follows docs/history-sync.md's rules so a later history sync
//! can carry it without a migration: random UUID ids, `updated_at` on
//! every entity and per field where two devices could change the same
//! upload (`star_updated_at`, `note_updated_at`), and tombstones
//! (`deleted_at`, `removed_at`) instead of deletes. See `store`.

pub mod bulk;
pub mod commands;
pub mod copy_to;
pub mod fold;
pub mod gallery_edit;
pub mod gallery_keeper;
pub mod search;
pub mod stats;
pub mod store;
pub mod text_index;
pub mod zip_writer;

pub use fold::fold;

/// The folding test vectors shared with the Mac and mobile apps
/// (docs/library-fold-vectors.json, a copy of the Mac repo's).
#[cfg(test)]
pub const FOLD_VECTORS_JSON: &str = include_str!("../../../docs/library-fold-vectors.json");

/// Events the Library window listens to.
pub mod events {
    /// Tags, collections, memberships, stars, notes or galleries changed.
    pub const LIBRARY_CHANGED: &str = "library-changed";
    /// A bulk action's progress (`bulk::Progress`).
    pub const BULK_PROGRESS: &str = "bulk-progress";
    /// The text index's count or state changed (`text_index::IndexStatus`).
    pub const TEXT_INDEX_CHANGED: &str = "text-index-changed";
}

/// Whether tombstones must be kept for good: true while history sync is
/// on (docs/history-sync.md, "Merging": a device that comes back after
/// months must not bring a deleted tag or membership back). Off, the
/// 180-day purge runs at launch.
pub fn keeps_tombstones(core: &crate::core::SharedCore) -> bool {
    crate::sync::is_enabled(core)
}

/// At launch: purges tombstones older than 180 days unless sync keeps them.
pub fn purge_at_launch(core: &crate::core::SharedCore) {
    let keep = keeps_tombstones(core);
    core.history.library().purge_tombstones(crate::util::now_millis(), keep);
}
