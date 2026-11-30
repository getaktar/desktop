//! Which of an upload's links is copied (the Mac app's docs/copied-link.md):
//! set per destination, and for one upload by holding Shift (Settings >
//! General says which link that is).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CopiedLink {
    /// The short link when one is made, else the share page's link when
    /// there is a page, else the file's. What Aktar always copied.
    #[default]
    Best,
    /// The share page's link, never shortened; the file's when the
    /// destination writes no pages.
    Page,
    /// The file's own link (temporary when the destination makes those),
    /// never shortened, even when a share page is written next to it.
    File,
}

impl CopiedLink {
    /// Whether a short link is made for an upload that copies this.
    pub fn shortens(self) -> bool {
        self == Self::Best
    }

    /// What's formatted and copied, from an upload's links: `link` (the
    /// page's when there's a page, else the file's), its short link, and
    /// the file's own link when `link` is a page.
    pub fn choose<'a>(self, link: &'a str, short_url: Option<&'a str>, file_link: Option<&'a str>) -> (&'a str, Option<&'a str>, Option<&'a str>) {
        match self {
            Self::Best => (link, short_url, file_link),
            Self::Page => (link, None, file_link),
            Self::File => (file_link.unwrap_or(link), None, None),
        }
    }
}

/// Reads a value this version doesn't know as the default.
pub fn lenient<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<CopiedLink>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// What holding Shift picks: `File` unless Settings > General says
/// otherwise; `Best` there means Shift does nothing.
pub fn shift_choice(setting: Option<CopiedLink>) -> Option<CopiedLink> {
    match setting.unwrap_or(CopiedLink::File) {
        CopiedLink::Best => None,
        other => Some(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://f.example.com/a.png.html";
    const SHORT: &str = "https://s.example.com/x";
    const FILE: &str = "https://f.example.com/a.png";

    #[test]
    fn chooses_the_link() {
        assert_eq!(CopiedLink::Best.choose(PAGE, Some(SHORT), Some(FILE)), (PAGE, Some(SHORT), Some(FILE)));
        assert_eq!(CopiedLink::Page.choose(PAGE, Some(SHORT), Some(FILE)), (PAGE, None, Some(FILE)));
        assert_eq!(CopiedLink::Page.choose(FILE, Some(SHORT), None), (FILE, None, None));
        assert_eq!(CopiedLink::File.choose(PAGE, Some(SHORT), Some(FILE)), (FILE, None, None));
        assert_eq!(CopiedLink::File.choose(FILE, None, None), (FILE, None, None));
        assert!(CopiedLink::Best.shortens() && !CopiedLink::Page.shortens() && !CopiedLink::File.shortens());
    }

    #[test]
    fn reads_and_writes_like_the_mac() {
        assert_eq!(serde_json::to_string(&CopiedLink::File).unwrap(), "\"file\"");
        #[derive(Deserialize)]
        struct Holder {
            #[serde(default, deserialize_with = "lenient")]
            copied: Option<CopiedLink>,
        }
        let read = |json: &str| serde_json::from_str::<Holder>(json).unwrap().copied;
        assert_eq!(read(r#"{"copied":"page"}"#), Some(CopiedLink::Page));
        assert_eq!(read(r#"{"copied":"embed"}"#), None);
        assert_eq!(read(r#"{}"#), None);
    }

    #[test]
    fn shift_defaults_to_the_file() {
        assert_eq!(shift_choice(None), Some(CopiedLink::File));
        assert_eq!(shift_choice(Some(CopiedLink::Page)), Some(CopiedLink::Page));
        assert_eq!(shift_choice(Some(CopiedLink::Best)), None);
    }
}
