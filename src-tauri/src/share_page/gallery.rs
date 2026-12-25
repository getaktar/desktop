//! A gallery's page read back from the bucket, for taking files off it and
//! putting them back (docs/share-pages.md in the Mac repo, "When a file of
//! a gallery is deleted"). It keeps the page's data as it was written, keys
//! in order, so whatever this version doesn't know stays.

use std::collections::HashSet;
use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, Serializer};

use super::{Kind, Page, PageFile};

/// JSON whose objects keep their keys as they were written
/// (`serde_json::Value` sorts them).
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<Json>),
    Object(Fields),
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Json::Null => serializer.serialize_unit(),
            Json::Bool(value) => serializer.serialize_bool(*value),
            Json::Number(value) => value.serialize(serializer),
            Json::String(value) => serializer.serialize_str(value),
            Json::Array(values) => serializer.collect_seq(values),
            Json::Object(fields) => fields.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Reader;
        impl<'de> Visitor<'de> for Reader {
            type Value = Json;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("JSON")
            }

            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
                Ok(Json::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
                Ok(Json::Number(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
                Ok(Json::Number(value.into()))
            }

            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Json, E> {
                serde_json::Number::from_f64(value).map(Json::Number).ok_or_else(|| E::custom("not a number JSON has"))
            }

            fn visit_str<E>(self, value: &str) -> Result<Json, E> {
                Ok(Json::String(value.to_string()))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut values: A) -> Result<Json, A::Error> {
                let mut read = Vec::new();
                while let Some(value) = values.next_element()? {
                    read.push(value);
                }
                Ok(Json::Array(read))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Json, A::Error> {
                let mut read = Vec::new();
                while let Some(field) = fields.next_entry()? {
                    read.push(field);
                }
                Ok(Json::Object(Fields(read)))
            }
        }
        deserializer.deserialize_any(Reader)
    }
}

/// An object of the page's data: the data itself, or one `files[]` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Fields(Vec<(String, Json)>);

impl Serialize for Fields {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
    }
}

impl Fields {
    pub fn read(json: &str) -> Option<Fields> {
        match serde_json::from_str(json).ok()? {
            Json::Object(fields) => Some(fields),
            _ => None,
        }
    }

    /// A file's entry as a new page has it.
    pub fn of_file(file: &PageFile) -> Option<Fields> {
        Fields::read(&super::file_json(file))
    }

    pub fn json(&self) -> String {
        super::json(self)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.0.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    pub fn string(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Json::String(value)) => Some(value),
            _ => None,
        }
    }

    /// The data of a page of this kind, in the version this one writes.
    fn is_kind(&self, kind: &str) -> bool {
        self.get("v") == Some(&Json::Number(1.into())) && self.string("kind") == Some(kind)
    }

    /// Changes a field in place; a new one goes last.
    pub fn set(&mut self, key: &str, value: Json) {
        match self.0.iter_mut().find(|(name, _)| name == key) {
            Some(field) => field.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.0.retain(|(name, _)| name != key);
    }

    /// The other's fields that this one doesn't have, after its own.
    fn add_missing(&mut self, other: Fields, except: &[&str]) {
        for (key, value) in other.0 {
            if self.get(&key).is_none() && !except.contains(&key.as_str()) {
                self.0.push((key, value));
            }
        }
    }

    /// Where an entry's file is, see `address`.
    pub fn address(&self) -> Option<String> {
        self.string("url").and_then(address)
    }

    /// What the page's head needs of an entry.
    fn file(&self) -> PageFile {
        let text = |key: &str| self.string(key).unwrap_or_default().to_string();
        let size = match self.get("size") {
            Some(Json::Number(size)) => size.as_u64().unwrap_or(0),
            _ => 0,
        };
        let (url, mime_type) = (text("url"), text("type"));
        PageFile { name: text("name"), og_image: super::og_image_for(&mime_type, size, &url, self.string("thumb")), url, size, mime_type, ..PageFile::default() }
    }
}

/// What a gallery's key holds.
#[derive(Debug, Clone)]
pub enum Found {
    Nothing,
    /// The page Close Link leaves at the link.
    Closed,
    Gallery(GalleryPage),
}

impl Found {
    /// None for a page this version can't write again.
    pub fn read(html: &str) -> Option<Found> {
        let data = Fields::read(super::data_text(html)?)?;
        if data.is_kind("closed") { Some(Found::Closed) } else { GalleryPage::from_data(data).map(Found::Gallery) }
    }
}

#[derive(Debug, Clone)]
pub struct GalleryPage {
    data: Fields,
    /// Its `files[]`.
    pub entries: Vec<Fields>,
}

impl GalleryPage {
    /// None when the HTML isn't a gallery Aktar wrote, or its data is of a
    /// later version.
    pub fn read(html: &str) -> Option<GalleryPage> {
        Self::from_data(Fields::read(super::data_text(html)?)?)
    }

    /// A new gallery.
    pub fn new(mut page: Page) -> Option<GalleryPage> {
        page.files = Some(page.files.unwrap_or_default());
        Self::from_data(Fields::read(&super::data_json(&page))?)
    }

    fn from_data(data: Fields) -> Option<GalleryPage> {
        if !data.is_kind("gallery") {
            return None;
        }
        let Some(Json::Array(files)) = data.get("files") else { return None };
        let entries = files
            .iter()
            .map(|file| match file {
                Json::Object(fields) => Some(fields.clone()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Some(GalleryPage { data, entries })
    }

    /// Edit Gallery makes the page again from its uploads. What only the
    /// old one knows stays: a guide's title, numbers and captions (part 8),
    /// the subtitles and chapters another device gave a video, and whatever
    /// this version doesn't know. Not its look: a page gets the one its
    /// destination has when it's written. `addresses`: what the old page
    /// may link each file by.
    pub fn keep_rest(&mut self, old: GalleryPage, addresses: &[HashSet<String>]) {
        self.data.add_missing(old.data, &["brand", "theme"]);
        let mut left = old.entries;
        for (entry, links) in self.entries.iter_mut().zip(addresses) {
            if let Some(index) = left.iter().position(|other| other.address().is_some_and(|address| links.contains(&address))) {
                entry.add_missing(left.remove(index), &[]);
            }
        }
    }

    pub fn created(&self) -> Option<i64> {
        self.data.string("created").and_then(crate::util::parse_iso8601)
    }

    pub fn expires(&self) -> Option<&str> {
        self.data.string("expires")
    }

    /// One field of each file.
    pub fn texts(&self, field: &str) -> Vec<String> {
        self.entries.iter().filter_map(|entry| entry.string(field).map(str::to_string)).collect()
    }

    /// Past its `expires`: the page already says so instead of its files.
    pub fn is_expired(&self, now: i64) -> bool {
        self.expires().and_then(crate::util::parse_iso8601).is_some_and(|expires| expires <= now)
    }

    /// The page again, its head made for the files it has now.
    pub fn html(&self) -> String {
        let mut page = Page::new(Kind::Gallery, self.data.string("lang").unwrap_or("en"), 0);
        page.files = Some(self.entries.iter().map(Fields::file).collect());
        page.title = self.data.string("title").map(str::to_string);
        let mut data = self.data.clone();
        data.set("files", Json::Array(self.entries.iter().cloned().map(Json::Object).collect()));
        super::build_with_data(&page, &data.json())
    }
}

/// What two links to one file have in common: the host (with a port of its
/// own), the decoded path, and a query that tells files apart (a custom
/// uploader's `?id=1`), but not a temporary link's signature.
pub fn address(link: &str) -> Option<String> {
    let url = url::Url::parse(link).ok()?;
    let host = url.host_str().filter(|host| !host.is_empty())?.to_lowercase();
    let port = url.port().filter(|port| !matches!(port, 80 | 443)).map(|port| format!(":{port}")).unwrap_or_default();
    let query = url.query().filter(|query| !query.contains("X-Amz-Signature=")).map(|query| format!("?{query}")).unwrap_or_default();
    Some(format!("{host}{port}{}{query}", percent_encoding::percent_decode_str(url.path()).decode_utf8_lossy()))
}

/// A gallery's files in their order, the ones in the trash included. Those
/// keep their place, so files restored in any order end up where they were.
#[derive(Debug, Clone)]
pub struct GalleryFiles {
    items: Vec<Item>,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub entry: Fields,
    /// The history entry of a file that is or was in the trash.
    pub record: Option<String>,
    /// In the trash: the page doesn't show it.
    pub is_away: bool,
}

impl Item {
    fn is_shown_at(&self, addresses: &HashSet<String>) -> bool {
        !self.is_away && self.entry.address().is_some_and(|address| addresses.contains(&address))
    }

    fn is_away_for(&self, record: &str) -> bool {
        self.is_away && self.record.as_deref() == Some(record)
    }
}

/// A file in the trash and the place it had.
#[derive(Debug, Clone)]
pub struct Away {
    pub entry: Fields,
    pub record: String,
    pub place: usize,
}

impl GalleryFiles {
    pub fn new(shown: &[Fields], mut away: Vec<Away>) -> Self {
        let mut items: Vec<Item> = shown.iter().map(|entry| Item { entry: entry.clone(), record: None, is_away: false }).collect();
        away.sort_by_key(|file| file.place);
        for file in away {
            items.insert(file.place.min(items.len()), Item { entry: file.entry, record: Some(file.record), is_away: true });
        }
        Self { items }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// What the page shows.
    pub fn shown(&self) -> Vec<Fields> {
        self.items.iter().filter(|item| !item.is_away).map(|item| item.entry.clone()).collect()
    }

    pub fn shows(&self, addresses: &HashSet<String>) -> bool {
        self.items.iter().any(|item| item.is_shown_at(addresses))
    }

    /// The entry of a file in the trash.
    pub fn away(&self, record: &str) -> Option<&Fields> {
        self.items.iter().find(|item| item.is_away_for(record)).map(|item| &item.entry)
    }

    /// Takes the file with these addresses off the page: for good, or into
    /// the trash, where `record` keeps its place.
    pub fn take(&mut self, addresses: &HashSet<String>, record: Option<&str>) {
        if !self.shows(addresses) {
            return;
        }
        if let Some(record) = record {
            self.forget(record);
            if let Some(first) = self.items.iter_mut().find(|item| item.is_shown_at(addresses)) {
                first.record = Some(record.to_string());
                first.is_away = true;
            }
        }
        self.items.retain(|item| !item.is_shown_at(addresses));
    }

    /// Shows a file from the trash again, where it was.
    pub fn put_back(&mut self, record: &str, entry: Fields) {
        if let Some(item) = self.items.iter_mut().find(|item| item.is_away_for(record)) {
            item.entry = entry;
            item.is_away = false;
        }
    }

    pub fn forget(&mut self, record: &str) {
        self.items.retain(|item| !item.is_away_for(record));
    }

    pub fn append(&mut self, record: &str, entry: Fields) {
        self.items.push(Item { entry, record: Some(record.to_string()), is_away: false });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As a later version may write it: fields this one doesn't know.
    fn entry(name: &str, size: u64, mime_type: &str) -> String {
        format!(
            r#"{{"name":"{name}","url":"https://cdn.example.com/{name}","size":{size},"type":"{mime_type}","thumb":null,"captions":[{{"url":"https://cdn.example.com/v.vtt","lang":"en","label":null}}],"chapters":[{{"start":3.5,"title":"Two"}}],"note":"line\n<b>"}}"#
        )
    }

    fn data(files: &[String]) -> String {
        format!(
            r#"{{"v":1,"kind":"gallery","lang":"tr","created":"2026-10-27T08:00:00Z","expires":null,"files":[{}],"brand":false,"theme":{{"preset":"dark"}},"future":{{"x":[true,null,-2,1.25],"a":{{}}}},"title":"Steps","steps":true}}"#,
            files.join(",")
        )
    }

    #[test]
    fn a_page_keeps_what_its_files_dont_change() {
        let files = [entry("a.png", 1_000, "image/png"), entry("b.mp4", 2_000_000, "video/mp4"), entry("c.png", 3_000, "image/png")];
        let page = Page::new(Kind::Gallery, "tr", 0);
        let mut gallery = GalleryPage::read(&super::super::build_with_data(&page, &data(&files))).unwrap();
        assert_eq!(gallery.html(), {
            let mut page = page.clone();
            page.title = Some("Steps".into());
            page.files = Some(gallery.entries.iter().map(Fields::file).collect());
            super::super::build_with_data(&page, &data(&files))
        });
        assert_eq!((gallery.created(), gallery.expires()), (crate::util::parse_iso8601("2026-10-27T08:00:00Z"), None));
        assert_eq!(gallery.texts("name"), ["a.png", "b.mp4", "c.png"]);
        gallery.entries.remove(0);
        let html = gallery.html();
        assert!(html.contains(&format!(">{}</script>", super::super::escape_json(&data(&files[1..])))));
        assert!(html.contains("<title>Steps</title>"));
        assert!(html.contains("<html lang=\"tr\""));
        assert!(html.contains("content=\"2 files \u{b7} 2.0 MB\""));
        // The first file with a picture.
        assert!(html.contains("<meta property=\"og:image\" content=\"https://cdn.example.com/c.png\">"));
    }

    /// Edit Gallery: the uploads say what's on the page, but a step guide's
    /// title, numbers and captions are only on the page before.
    #[test]
    fn a_page_made_again_keeps_what_only_it_knew() {
        let entry = |name: &str, url: &str, rest: &str| format!(r#"{{"name":"{name}","url":"{url}","size":100,"type":"image/png","thumb":null{rest}}}"#);
        let subtitles = |name: &str| format!(r#","captions":[{{"url":"https://cdn.example.com/{name}.vtt","lang":"en","label":null}}]"#);
        let data = |lang: &str, files: &[String], rest: &str| {
            format!(r#"{{"v":1,"kind":"gallery","lang":"{lang}","created":"2026-10-27T08:00:00Z","expires":null,"files":[{}]{rest}}}"#, files.join(","))
        };
        let guide = r#","title":"Set up","steps":true,"later":{"x":[true,null]}"#;
        let signed = "https://acc.r2.cloudflarestorage.com/b/two.mp4?X-Amz-Signature=old";
        let first = entry("one.png", "https://cdn.example.com/one.png", r#","note":"Open <b>Settings</b>\nthen General""#);
        let old = [
            first.clone(),
            entry("two.mp4", signed, &format!(r#"{},"chapters":"https://cdn.example.com/c.vtt","note":"Watch","later":1"#, subtitles("old"))),
            entry("three.mp4", "https://cdn.example.com/three.mp4", &subtitles("three")),
            entry("sub/one.png", "https://cdn.example.com/sub/one.png", r#","note":"Another one.png""#),
        ];
        let old = data("tr", &old, &format!(r#","brand":false,"theme":{{"preset":"dark"}}{guide}"#));

        // In another order, one gone, one added; the links are new, and one
        // has subtitles of its own.
        let mut page = Page::new(Kind::Gallery, "en", crate::util::parse_iso8601("2026-10-27T08:00:00Z").unwrap());
        let names = ["three.mp4", "two.mp4", "added.png", "one.png"];
        let file = |name: &&str| PageFile { name: name.to_string(), url: format!("https://cdn.example.com/{name}"), size: 100, mime_type: "image/png".into(), ..PageFile::default() };
        let mut files: Vec<PageFile> = names.iter().map(file).collect();
        files[1].captions = vec![super::super::Caption { url: "https://cdn.example.com/new.vtt".into(), lang: Some("en".into()), label: None }];
        page.files = Some(files);
        let addresses = names.map(|name| HashSet::from([format!("cdn.example.com/{name}"), format!("acc.r2.cloudflarestorage.com/b/{name}")]));
        let mut again = GalleryPage::new(page).unwrap();
        again.keep_rest(GalleryPage::from_data(Fields::read(&old).unwrap()).unwrap(), &addresses);

        let expected = [
            entry("three.mp4", "https://cdn.example.com/three.mp4", &subtitles("three")),
            entry("two.mp4", "https://cdn.example.com/two.mp4", &format!(r#"{},"chapters":"https://cdn.example.com/c.vtt","note":"Watch","later":1"#, subtitles("new"))),
            entry("added.png", "https://cdn.example.com/added.png", ""),
            first,
        ];
        let html = again.html();
        assert!(html.contains(&format!(">{}</script>", super::super::escape_json(&data("en", &expected, guide)))), "{}", super::super::data_text(&html).unwrap());
        assert!(html.contains("<title>Set up</title>"));
    }

    #[test]
    fn other_pages_are_left_alone() {
        let page = |v: u32, kind: &str, files: &str| {
            GalleryPage::read(&format!(r#"<script id="aktar-data" type="application/json">{{"v":{v},"kind":"{kind}","files":{files}}}</script>"#))
        };
        assert!(page(1, "gallery", "[]").is_some());
        assert!(page(1, "gallery", "[1]").is_none());
        assert!(page(1, "file", "[]").is_none());
        assert!(page(1, "closed", "[]").is_none());
        assert!(page(2, "gallery", "[]").is_none(), "a later version's data");
        assert!(GalleryPage::read("<html></html>").is_none());
    }

    #[test]
    fn expires_with_its_date() {
        let mut page = Page::new(Kind::Gallery, "en", 0);
        assert!(!GalleryPage::new(page.clone()).unwrap().is_expired(i64::MAX));
        page.expires = Some(super::super::iso8601(5_000));
        let page = GalleryPage::new(page).unwrap();
        assert!(!page.is_expired(4_999));
        assert!(page.is_expired(5_000));
    }

    #[test]
    fn addresses() {
        let wanted = Some("cdn.example.com/a b/\u{e7}.png".to_string());
        assert_eq!(address("https://CDN.example.com/a%20b/%C3%A7.png?X-Amz-Signature=1#x"), wanted);
        assert_eq!(address("http://cdn.example.com:80/a%20b/%C3%A7.png"), wanted);
        assert_eq!(address("http://localhost:9000/b/a.png").as_deref(), Some("localhost:9000/b/a.png"));
        // A custom uploader's files.
        assert_eq!(address("https://up.example.com/f.php?id=1").as_deref(), Some("up.example.com/f.php?id=1"));
        assert_eq!(address("a.png"), None);
        // A key's own "%", "?" and "#" aren't the link's.
        assert_eq!(address(&crate::output::resolve_public_url("https://x.example", "50%25?#.png")).as_deref(), Some("x.example/50%25?#.png"));
    }

    #[test]
    fn files_in_the_trash_keep_their_places() {
        let entries: Vec<Fields> = ["a", "b", "c", "d"].iter().map(|name| Fields::read(&format!(r#"{{"name":"{name}","url":"https://x.example/{name}"}}"#)).unwrap()).collect();
        let names = |files: &GalleryFiles| files.shown().iter().map(|entry| entry.string("name").unwrap().to_string()).collect::<String>();
        let away = |record: &str, place: usize| Away { entry: entries[place].clone(), record: record.into(), place };
        for order in [["B", "C"], ["C", "B"]] {
            let mut files = GalleryFiles::new(&[entries[0].clone(), entries[3].clone()], vec![away("C", 2), away("B", 1)]);
            assert_eq!(names(&files), "ad");
            for (step, record) in order.iter().enumerate() {
                let entry = files.away(record).unwrap().clone();
                files.put_back(record, entry);
                assert_eq!(names(&files), if step == 1 { "abcd" } else if *record == "B" { "abd" } else { "acd" });
            }
        }
        // One deleted for good leaves no gap.
        let mut files = GalleryFiles::new(&[entries[0].clone(), entries[1].clone(), entries[3].clone()], vec![away("C", 2)]);
        files.take(&HashSet::from(["x.example/a".to_string()]), None);
        assert_eq!(files.items().iter().map(|item| item.is_away).collect::<Vec<_>>(), [false, true, false]);
        // Two entries of one file: the first keeps the place.
        let mut files = GalleryFiles::new(&[entries[1].clone(), entries[0].clone(), entries[1].clone()], Vec::new());
        files.take(&HashSet::from(["x.example/b".to_string()]), Some("B"));
        assert_eq!(files.items().iter().map(|item| item.record.as_deref()).collect::<Vec<_>>(), [Some("B"), None]);
    }
}
