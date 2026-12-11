//! Sensitive info in PDFs, text files and ZIPs (the Mac repo's
//! docs/checks-and-extras.md, part 1; shared vectors in
//! docs/sensitive-files-vectors.json with the fixtures in docs/fixtures).
//!
//! - PDF (up to 50 MB, the first 200 pages): each page's text layer
//!   (`pdf-extract`, on lopdf) and the document info. Author and XMP
//!   `dc:creator` are an "author name" when not blank; Creator, Producer,
//!   Title, Subject and Keywords go through the patterns like a page.
//! - Text: any file up to 1 MB whose first 8 KB have no NUL and decode as
//!   UTF-8, whatever its extension.
//! - ZIP (up to 500 MB, 2,000 entries): entry names that are secrets by
//!   themselves, and the text of text entries (1 MB each, 10 MB in all).
//!   A folder zipped by Aktar is read from the folder itself, before the
//!   ZIP is made, so Leave Out These Files can make it without them.

use std::io::Read;
use std::path::Path;

use super::patterns::{self, Group, Kind};

pub const PDF_MAX_BYTES: u64 = 50_000_000;
pub const PDF_MAX_PAGES: usize = 200;
pub const TEXT_MAX_BYTES: u64 = 1_000_000;
pub const TEXT_SNIFF_BYTES: usize = 8192;
pub const ZIP_MAX_BYTES: u64 = 500_000_000;
pub const ZIP_MAX_ENTRIES: usize = 2000;
pub const ZIP_ENTRY_TEXT_MAX_BYTES: u64 = 1_000_000;
pub const ZIP_TEXT_TOTAL_BYTES: u64 = 10_000_000;

/// What a finding in a file is: one of the text patterns, or a PDF's
/// author.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    Pattern(Kind),
    AuthorName,
}

impl FileKind {
    /// The vectors' name.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn id(self) -> &'static str {
        match self {
            FileKind::Pattern(kind) => kind.id(),
            FileKind::AuthorName => "author-name",
        }
    }

    pub fn group(self) -> Group {
        match self {
            FileKind::Pattern(kind) => kind.group(),
            FileKind::AuthorName => Group::AuthorName,
        }
    }
}

/// Where in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// A ZIP entry's path (with `/`).
    Entry(String),
    /// A PDF page, from 1.
    Page(u32),
    /// A PDF document info field (`Author`, `Subject`...) or `dc:creator`.
    Metadata(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFinding {
    pub place: Place,
    /// A ZIP entry that's a secret by its name; its text isn't read.
    pub by_name: bool,
    /// Sorted as in the vectors' kinds (patterns first, then author).
    pub kinds: Vec<FileKind>,
    /// The author's name, as it's shown.
    pub value: Option<String>,
    /// A masked excerpt of each match, for the prompt's list.
    pub excerpts: Vec<String>,
}

// MARK: - Entry names and the text rule

/// A ZIP entry (or a file in a folder) that's a secret by its name: the
/// last path component, lowercased.
pub fn is_secret_name(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    if name == ".env" {
        return true;
    }
    if let Some(rest) = name.strip_prefix(".env.") {
        return !rest.is_empty() && !matches!(rest, "example" | "sample" | "template" | "dist");
    }
    if matches!(name.as_str(), "id_rsa" | "id_ed25519" | ".npmrc" | ".netrc" | ".git-credentials" | "credentials.json") {
        return true;
    }
    [".pem", ".p12", ".pfx", ".key", ".kdbx"].iter().any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
}

/// The text rule on a file's first bytes (at most `TEXT_SNIFF_BYTES`) and
/// its whole length: no NUL, and UTF-8 (a character cut off by the end of
/// the sniffed bytes is fine when the file goes on).
pub fn is_text(prefix: &[u8], length: u64) -> bool {
    if length > TEXT_MAX_BYTES {
        return false;
    }
    let prefix = &prefix[..prefix.len().min(TEXT_SNIFF_BYTES)];
    if prefix.contains(&0) {
        return false;
    }
    let body = prefix.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(prefix);
    match std::str::from_utf8(body) {
        Ok(_) => true,
        // Cut off at the end of what was sniffed, with more after it.
        Err(error) => error.error_len().is_none() && body.len() - error.valid_up_to() <= 3 && (prefix.len() as u64) < length,
    }
}

/// A text's matches as a finding's kinds and excerpts (sorted).
fn text_kinds(text: &str) -> (Vec<FileKind>, Vec<String>) {
    let matches = patterns::find(text);
    let mut kinds: Vec<FileKind> = matches.iter().map(|found| FileKind::Pattern(found.kind)).collect();
    kinds.sort();
    let excerpts = matches.iter().map(|found| patterns::mask_one(&text[found.start..found.end])).collect();
    (kinds, excerpts)
}

/// The text of bytes that passed the text rule (the rest after the sniffed
/// part may not be UTF-8: read leniently).
fn decode(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    String::from_utf8_lossy(body).into_owned()
}

/// A text file's text, when it is one.
pub fn read_text_file(path: &Path) -> Option<String> {
    let length = std::fs::metadata(path).ok()?.len();
    if length > TEXT_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    is_text(&bytes, length).then(|| decode(&bytes))
}

/// Archives inside a ZIP aren't opened (nor read as text).
fn is_archive_name(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".zip", ".jar", ".7z", ".rar", ".gz", ".tgz", ".tar", ".xz", ".bz2", ".apk", ".ipa"].iter().any(|suffix| lower.ends_with(suffix))
}

// MARK: - ZIP

/// The entries' findings, in order. Reads at most `ZIP_MAX_ENTRIES`.
pub fn scan_zip<R: Read + std::io::Seek>(reader: R) -> Result<Vec<FileFinding>, String> {
    let mut archive = zip::ZipArchive::new(reader).map_err(|error| error.to_string())?;
    let mut findings = Vec::new();
    let mut text_total = 0u64;
    for index in 0..archive.len().min(ZIP_MAX_ENTRIES) {
        let Ok(mut entry) = archive.by_index(index) else { continue };
        if entry.is_dir() {
            continue;
        }
        let Ok(name) = entry.name().map(|name| name.into_owned()) else { continue };
        if let Some(finding) = entry_finding(&name, entry.size(), &mut entry, &mut text_total) {
            findings.push(finding);
        }
    }
    Ok(findings)
}

/// One entry (or a folder's file): by its name, else by its text.
fn entry_finding(name: &str, size: u64, reader: &mut dyn Read, text_total: &mut u64) -> Option<FileFinding> {
    if is_secret_name(name) {
        return Some(FileFinding { place: Place::Entry(name.to_string()), by_name: true, kinds: Vec::new(), value: None, excerpts: Vec::new() });
    }
    if is_archive_name(name) || size > ZIP_ENTRY_TEXT_MAX_BYTES || *text_total + size > ZIP_TEXT_TOTAL_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    reader.take(ZIP_ENTRY_TEXT_MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    *text_total += bytes.len() as u64;
    if !is_text(&bytes, bytes.len() as u64) {
        return None;
    }
    let (kinds, excerpts) = text_kinds(&decode(&bytes));
    (!kinds.is_empty()).then(|| FileFinding { place: Place::Entry(name.to_string()), by_name: false, kinds, value: None, excerpts })
}

pub fn scan_zip_file(path: &Path) -> Option<Vec<FileFinding>> {
    let length = std::fs::metadata(path).ok()?.len();
    if length > ZIP_MAX_BYTES {
        return None;
    }
    scan_zip(std::io::BufReader::new(std::fs::File::open(path).ok()?)).ok()
}

/// A folder Aktar is about to zip, read as its ZIP would be: entries
/// named `<folder>/<relative path>`, hidden files left out as the ZIP
/// leaves them out.
pub fn scan_folder(path: &Path) -> Option<Vec<FileFinding>> {
    let name = crate::folder_upload::name(path);
    let entries = crate::folder_upload::files(path, None).ok()?;
    let mut findings = Vec::new();
    let mut text_total = 0u64;
    for entry in entries.into_iter().take(ZIP_MAX_ENTRIES) {
        let size = std::fs::metadata(&entry.path).map(|metadata| metadata.len()).unwrap_or(u64::MAX);
        let entry_name = format!("{name}/{}", entry.relative_path);
        let Ok(mut file) = std::fs::File::open(&entry.path) else { continue };
        if let Some(finding) = entry_finding(&entry_name, size, &mut file, &mut text_total) {
            findings.push(finding);
        }
    }
    Some(findings)
}

// MARK: - PDF

/// Document info fields that go through the patterns, in this order.
const INFO_FIELDS: [&str; 5] = ["Creator", "Producer", "Title", "Subject", "Keywords"];

/// The findings of a PDF's document info (`Author`, `dc:creator` and the
/// other fields), as the vectors' `pdfMetadata` cases give them.
pub fn metadata_findings(fields: &[(&str, &str)]) -> Vec<FileFinding> {
    let get = |name: &str| fields.iter().find(|(field, _)| *field == name).map(|(_, value)| value.trim()).filter(|value| !value.is_empty());
    let mut findings = Vec::new();
    let author = get("Author");
    for (field, value) in [("Author", author), ("dc:creator", get("dc:creator").filter(|creator| Some(*creator) != author))] {
        if let Some(value) = value {
            findings.push(FileFinding { place: Place::Metadata(field.into()), by_name: false, kinds: vec![FileKind::AuthorName], value: Some(value.to_string()), excerpts: Vec::new() });
        }
    }
    for field in INFO_FIELDS {
        let Some(value) = get(field) else { continue };
        let (kinds, excerpts) = text_kinds(value);
        if !kinds.is_empty() {
            findings.push(FileFinding { place: Place::Metadata(field.into()), by_name: false, kinds, value: None, excerpts });
        }
    }
    findings
}

/// A PDF text string: UTF-16BE with its BOM, UTF-8 with its BOM, else
/// PDFDocEncoding (read as Latin-1, which it matches for letters).
fn pdf_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(rest).into_owned();
    }
    bytes.iter().map(|&byte| byte as char).collect()
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// XMP `dc:creator`: its `rdf:li` names joined with ", " (or its text).
pub fn xmp_creator(xmp: &str) -> Option<String> {
    let block = regex::Regex::new(r"(?s)<dc:creator\b[^>]*>(.*?)</dc:creator>").ok()?;
    let item = regex::Regex::new(r"(?s)<rdf:li\b[^>]*>(.*?)</rdf:li>").ok()?;
    let inner = block.captures(xmp)?.get(1)?.as_str();
    let names: Vec<String> = item.captures_iter(inner).filter_map(|found| found.get(1)).map(|name| xml_unescape(name.as_str().trim())).filter(|name| !name.is_empty()).collect();
    if names.is_empty() {
        let plain = xml_unescape(inner.trim());
        return (!plain.is_empty() && !plain.contains('<')).then_some(plain);
    }
    Some(names.join(", "))
}

fn pdf_fields(document: &pdf_extract::Document) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let info = document.trailer.get(b"Info").ok().and_then(|info| document.dereference(info).ok()).and_then(|(_, object)| object.as_dict().ok());
    if let Some(info) = info {
        for field in ["Author"].into_iter().chain(INFO_FIELDS) {
            let value = info.get(field.as_bytes()).ok().and_then(|value| document.dereference(value).ok()).and_then(|(_, object)| object.as_str().ok()).map(pdf_text);
            if let Some(value) = value {
                fields.push((field.to_string(), value));
            }
        }
    }
    let xmp = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get(b"Metadata").ok())
        .and_then(|metadata| document.dereference(metadata).ok())
        .and_then(|(_, object)| object.as_stream().ok())
        .and_then(|stream| stream.decompressed_content().ok().or_else(|| Some(stream.content.clone())));
    if let Some(creator) = xmp.and_then(|xmp| xmp_creator(&String::from_utf8_lossy(&xmp))) {
        fields.push(("dc:creator".into(), creator));
    }
    fields
}

/// A PDF's findings: its document info first, then its pages in order.
pub fn scan_pdf(bytes: &[u8]) -> Result<Vec<FileFinding>, String> {
    // pdf-extract can panic on a broken PDF: that's "couldn't read it".
    std::panic::catch_unwind(|| {
        let mut document = pdf_extract::Document::load_mem(bytes).map_err(|error| error.to_string())?;
        if document.is_encrypted() {
            // Encrypted for its owner only (an empty user password) is
            // readable; with a password it isn't.
            document.decrypt("").map_err(|error| error.to_string())?;
        }
        let fields = pdf_fields(&document);
        let borrowed: Vec<(&str, &str)> = fields.iter().map(|(field, value)| (field.as_str(), value.as_str())).collect();
        let mut findings = metadata_findings(&borrowed);
        for &page in document.get_pages().keys().take(PDF_MAX_PAGES) {
            let mut text = String::new();
            {
                let mut output = pdf_extract::PlainTextOutput::new(&mut text);
                if pdf_extract::output_doc_page(&document, &mut output, page).is_err() {
                    continue;
                }
            }
            let (kinds, excerpts) = text_kinds(&text);
            if !kinds.is_empty() {
                findings.push(FileFinding { place: Place::Page(page), by_name: false, kinds, value: None, excerpts });
            }
        }
        Ok(findings)
    })
    .unwrap_or_else(|_| Err("The PDF couldn't be read".into()))
}

pub fn scan_pdf_file(path: &Path) -> Option<Vec<FileFinding>> {
    let length = std::fs::metadata(path).ok()?.len();
    if length > PDF_MAX_BYTES {
        return None;
    }
    scan_pdf(&std::fs::read(path).ok()?).ok()
}

/// The entries Leave Out These Files takes out of a folder's ZIP, as
/// paths inside the folder (the entry without the folder's name).
pub fn left_out(findings: &[FileFinding], folder_name: &str) -> Vec<String> {
    findings
        .iter()
        .filter_map(|finding| match &finding.place {
            Place::Entry(entry) => Some(entry.strip_prefix(&format!("{folder_name}/")).unwrap_or(entry).to_string()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS_JSON: &str = include_str!("../../../docs/sensitive-files-vectors.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS_JSON).unwrap()
    }

    fn docs() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs")
    }

    #[test]
    fn the_copies_match_the_mac_repo() {
        let mac = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs");
        if let Ok(theirs) = std::fs::read_to_string(mac.join("sensitive-files-vectors.json")) {
            assert_eq!(theirs, VECTORS_JSON, "copy mac/docs/sensitive-files-vectors.json to docs/");
            for fixture in vectors()["fixtures"].as_array().unwrap() {
                let file = fixture["file"].as_str().unwrap();
                assert_eq!(std::fs::read(mac.join(file)).unwrap(), std::fs::read(docs().join(file)).unwrap(), "copy mac/docs/{file} to docs/");
            }
        }
    }

    #[test]
    fn the_limits_are_the_vectors() {
        let limits = &vectors()["limits"];
        assert_eq!(limits["pdfMaxBytes"].as_u64(), Some(PDF_MAX_BYTES));
        assert_eq!(limits["pdfMaxPages"].as_u64(), Some(PDF_MAX_PAGES as u64));
        assert_eq!(limits["textMaxBytes"].as_u64(), Some(TEXT_MAX_BYTES));
        assert_eq!(limits["textSniffBytes"].as_u64(), Some(TEXT_SNIFF_BYTES as u64));
        assert_eq!(limits["zipMaxBytes"].as_u64(), Some(ZIP_MAX_BYTES));
        assert_eq!(limits["zipMaxEntries"].as_u64(), Some(ZIP_MAX_ENTRIES as u64));
        assert_eq!(limits["zipEntryTextMaxBytes"].as_u64(), Some(ZIP_ENTRY_TEXT_MAX_BYTES));
        assert_eq!(limits["zipTextTotalBytes"].as_u64(), Some(ZIP_TEXT_TOTAL_BYTES));
    }

    #[test]
    fn secret_entry_names() {
        let vectors = vectors();
        for name in vectors["secretEntryNames"]["match"].as_array().unwrap() {
            assert!(is_secret_name(name.as_str().unwrap()), "{name}");
        }
        for name in vectors["secretEntryNames"]["noMatch"].as_array().unwrap() {
            assert!(!is_secret_name(name.as_str().unwrap()), "{name}");
        }
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
    }

    #[test]
    fn the_text_rule() {
        for case in vectors()["textRule"]["cases"].as_array().unwrap() {
            let bytes = hex(case["hex"].as_str().unwrap());
            assert_eq!(is_text(&bytes, bytes.len() as u64), case["text"].as_bool().unwrap(), "{}", case["name"]);
        }
        // A character cut off by the end of the sniffed bytes.
        let mut long = vec![b'a'; 8191];
        long.extend([0xC3, 0xA7]);
        assert!(is_text(&long[..TEXT_SNIFF_BYTES], long.len() as u64));
        assert!(is_text(&long, long.len() as u64));
        // Too big.
        assert!(!is_text(b"hello", TEXT_MAX_BYTES + 1));
    }

    fn expected(findings: &Value) -> Vec<Value> {
        findings.as_array().unwrap().clone()
    }

    fn as_json(findings: &[FileFinding]) -> Vec<Value> {
        findings
            .iter()
            .map(|finding| {
                let kinds: Vec<&str> = finding.kinds.iter().map(|kind| kind.id()).collect();
                match &finding.place {
                    Place::Entry(entry) if finding.by_name => serde_json::json!({ "entry": entry, "byName": true }),
                    Place::Entry(entry) => serde_json::json!({ "entry": entry, "kinds": kinds }),
                    Place::Page(page) => serde_json::json!({ "page": page, "kinds": kinds }),
                    Place::Metadata(field) => match &finding.value {
                        Some(value) => serde_json::json!({ "metadata": field, "kinds": kinds, "value": value }),
                        None => serde_json::json!({ "metadata": field, "kinds": kinds }),
                    },
                }
            })
            .collect()
    }

    #[test]
    fn pdf_metadata_cases() {
        for case in vectors()["pdfMetadata"]["cases"].as_array().unwrap() {
            let fields: Vec<(&str, &str)> = case["fields"].as_object().unwrap().iter().map(|(field, value)| (field.as_str(), value.as_str().unwrap())).collect();
            assert_eq!(as_json(&metadata_findings(&fields)), expected(&case["findings"]), "{}", case["fields"]);
        }
    }

    #[test]
    fn every_fixture_has_its_findings() {
        for fixture in vectors()["fixtures"].as_array().unwrap() {
            let file = fixture["file"].as_str().unwrap();
            let path = docs().join(file);
            let findings = match fixture["type"].as_str().unwrap() {
                "pdf" => {
                    let bytes = std::fs::read(&path).unwrap();
                    let document = pdf_extract::Document::load_mem(&bytes).unwrap();
                    assert_eq!(document.get_pages().len() as u64, fixture["pages"].as_u64().unwrap(), "{file}");
                    scan_pdf(&bytes).unwrap()
                }
                _ => {
                    let archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
                    assert_eq!(archive.len() as u64, fixture["entries"].as_u64().unwrap(), "{file}");
                    scan_zip_file(&path).unwrap()
                }
            };
            assert_eq!(as_json(&findings), expected(&fixture["findings"]), "{file}");
            if let Some(leave_out) = fixture.get("leaveOut") {
                let expected: Vec<String> = leave_out.as_array().unwrap().iter().map(|entry| entry.as_str().unwrap().to_string()).collect();
                assert_eq!(left_out(&findings, "unrelated"), expected, "{file}");
            }
        }
    }

    #[test]
    fn a_folder_reads_like_its_zip() {
        let root = std::env::temp_dir().join(format!("aktar-sensitive-{}", crate::util::new_id()));
        let folder = root.join("build");
        std::fs::create_dir_all(folder.join("config")).unwrap();
        std::fs::write(folder.join("readme.txt"), "nothing here").unwrap();
        std::fs::write(folder.join("config").join("app.yml"), format!("contact: jane.doe@{}\n", "example.com")).unwrap();
        std::fs::write(folder.join("server.pem"), "x").unwrap();
        std::fs::write(folder.join("blob.bin"), [0u8, 1, 2]).unwrap();
        let findings = scan_folder(&folder).unwrap();
        let mut places: Vec<String> = findings.iter().map(|finding| format!("{:?}", finding.place)).collect();
        places.sort();
        assert_eq!(places, vec![r#"Entry("build/config/app.yml")"#, r#"Entry("build/server.pem")"#]);
        let mut out = left_out(&findings, "build");
        out.sort();
        assert_eq!(out, vec!["config/app.yml", "server.pem"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn xmp_creators() {
        let xmp = r#"<x:xmpmeta><rdf:RDF><rdf:Description><dc:creator><rdf:Seq><rdf:li>Jane &amp; Doe</rdf:li><rdf:li>Bob</rdf:li></rdf:Seq></dc:creator></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(xmp_creator(xmp).as_deref(), Some("Jane & Doe, Bob"));
        assert_eq!(xmp_creator("<dc:creator><rdf:Seq><rdf:li> </rdf:li></rdf:Seq></dc:creator>"), None);
        assert_eq!(xmp_creator("<x/>"), None);
        assert_eq!(pdf_text(b"\xFE\xFF\x00J\x00o"), "Jo");
        assert_eq!(pdf_text(b"Caf\xE9"), "Café");
    }

    #[test]
    fn a_broken_pdf_is_an_error_not_a_panic() {
        assert!(scan_pdf(b"%PDF-1.4 not really").is_err());
        assert!(scan_pdf(b"").is_err());
    }
}
