//! Checking received files (docs/share-pages.md, part 7, "Checking
//! received files"): a file request's file is checked after it's
//! downloaded and before it's uploaded. Its first bytes must agree with its
//! extension when the request takes only some types, and, when it's turned
//! on, VirusTotal must not know it as malicious (only the SHA-256 is sent).

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use crate::t;

/// Why a file was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Its bytes aren't a file of its extension (`label`: "PNG").
    WrongType { label: String },
    /// VirusTotal's engines that call it malicious.
    Flagged { engines: u64 },
}

impl Refusal {
    /// "not a PNG file", "VirusTotal: flagged by 3 engines".
    pub fn reason(&self) -> String {
        match self {
            Refusal::WrongType { label } => t!("not a {0} file", label),
            Refusal::Flagged { engines: 1 } => t!("VirusTotal: flagged by 1 engine"),
            Refusal::Flagged { engines } => t!("VirusTotal: flagged by {0} engines", engines),
        }
    }
}

/// The notification's line about refused files: "1 file was refused (not
/// a PNG file)", "3 files were refused". None when none were.
pub fn refused_line(refused: &[Refusal]) -> Option<String> {
    match refused {
        [] => None,
        [one] => Some(format!("{} ({})", t!("1 file was refused"), one.reason())),
        _ => Some(t!("{0} files were refused", refused.len())),
    }
}

// MARK: - Type

fn is_ftyp(head: &[u8]) -> bool {
    head.get(4..8) == Some(b"ftyp")
}

fn is_riff(head: &[u8], kind: &[u8; 4]) -> bool {
    head.starts_with(b"RIFF") && head.get(8..12) == Some(kind)
}

/// Whether `head` (the file's first bytes) is a file of `extension`; None
/// for an extension without a signature to check (it passes).
pub fn matches_signature(extension: &str, head: &[u8]) -> Option<bool> {
    let matched = match extension.to_ascii_lowercase().as_str() {
        "png" => head.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => head.starts_with(&[0xFF, 0xD8, 0xFF]),
        "gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "webp" => is_riff(head, b"WEBP"),
        "pdf" => head.starts_with(b"%PDF-"),
        // Office files are ZIPs; an empty ZIP or a spanned one too.
        "zip" | "docx" | "xlsx" | "pptx" => head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08"),
        "heic" | "heif" => {
            is_ftyp(head) && head.get(8..12).is_some_and(|brand| [b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1"].iter().any(|known| brand == *known))
        }
        "mp4" | "m4v" => is_ftyp(head),
        // QuickTime files may start with another atom than ftyp.
        "mov" => is_ftyp(head) || [b"moov", b"mdat", b"wide", b"free", b"skip", b"pnot"].iter().any(|atom| head.get(4..8) == Some(&atom[..])),
        "mp3" => head.starts_with(b"ID3") || (head.len() >= 2 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0),
        "wav" => is_riff(head, b"WAVE"),
        _ => return None,
    };
    Some(matched)
}

/// The type check of a downloaded file named `name`: a refusal when its
/// first bytes aren't its extension's.
pub fn check_type(path: &Path, name: &str) -> Option<Refusal> {
    let extension = crate::util::split_extension(name).1;
    let mut head = [0u8; 32];
    let mut file = std::fs::File::open(path).ok()?;
    let mut read = 0;
    while read < head.len() {
        match file.read(&mut head[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(_) => return None,
        }
    }
    match matches_signature(extension, &head[..read]) {
        Some(false) => Some(Refusal::WrongType { label: extension.to_ascii_uppercase() }),
        _ => None,
    }
}

// MARK: - VirusTotal

/// What VirusTotal said about a hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// This many engines call it malicious (1 or more).
    Malicious(u64),
    Clean,
    /// Not known (404), rate limited (429), refused or unreadable: the
    /// file goes through, and why is logged.
    Unchecked(String),
}

/// `GET /api/v3/files/<sha256>`'s answer.
pub fn parse_report(status: u16, body: &str) -> Verdict {
    match status {
        200 => {
            let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else { return Verdict::Unchecked("unreadable answer".into()) };
            match json["data"]["attributes"]["last_analysis_stats"]["malicious"].as_u64() {
                Some(0) => Verdict::Clean,
                Some(engines) => Verdict::Malicious(engines),
                None => Verdict::Unchecked("no analysis".into()),
            }
        }
        404 => Verdict::Unchecked("unknown file".into()),
        429 => Verdict::Unchecked("rate limited".into()),
        401 | 403 => Verdict::Unchecked(format!("API key refused ({status})")),
        _ => Verdict::Unchecked(format!("HTTP {status}")),
    }
}

/// Looks the file's SHA-256 up; the file itself is never sent.
pub async fn look_up(api_key: &str, sha256: &str) -> Verdict {
    let Ok(client) = crate::http::client_builder().timeout(Duration::from_secs(20)).build() else { return Verdict::Unchecked("no HTTP client".into()) };
    let response = client.get(format!("https://www.virustotal.com/api/v3/files/{sha256}")).header("x-apikey", api_key).send().await;
    match response {
        Ok(response) => {
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            parse_report(status, &body)
        }
        Err(error) => Verdict::Unchecked(format!("network error: {error}")),
    }
}

/// Every check that applies to a downloaded file: the type when the request
/// takes only some (`typed`), then VirusTotal with `virus_total_key`.
pub async fn check(path: &Path, name: &str, typed: bool, virus_total_key: Option<&str>) -> Option<Refusal> {
    if typed {
        if let Some(refusal) = check_type(path, name) {
            return Some(refusal);
        }
    }
    let key = virus_total_key?;
    let owned = path.to_path_buf();
    let hash = match tauri::async_runtime::spawn_blocking(move || crate::util::sha256_file(&owned)).await {
        Ok(Ok(hash)) => hash,
        _ => return None,
    };
    match look_up(key, &hash).await {
        Verdict::Malicious(engines) => Some(Refusal::Flagged { engines }),
        Verdict::Clean => None,
        Verdict::Unchecked(why) => {
            log::info!("VirusTotal didn't check a received file ({why}); it goes through");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_signatures() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
        assert_eq!(matches_signature("png", png), Some(true));
        assert_eq!(matches_signature("PNG", b"GIF89a"), Some(false));
        assert_eq!(matches_signature("jpeg", &[0xFF, 0xD8, 0xFF, 0xE0]), Some(true));
        assert_eq!(matches_signature("jpg", b"<html>"), Some(false));
        assert_eq!(matches_signature("gif", b"GIF87a.."), Some(true));
        assert_eq!(matches_signature("webp", b"RIFF\x10\0\0\0WEBPVP8 "), Some(true));
        assert_eq!(matches_signature("webp", b"RIFF\x10\0\0\0WAVEfmt "), Some(false));
        assert_eq!(matches_signature("wav", b"RIFF\x10\0\0\0WAVEfmt "), Some(true));
        assert_eq!(matches_signature("pdf", b"%PDF-1.7\n"), Some(true));
        assert_eq!(matches_signature("pdf", b"MZ\x90\0"), Some(false));
        for extension in ["zip", "docx", "xlsx", "pptx"] {
            assert_eq!(matches_signature(extension, b"PK\x03\x04\x14\0"), Some(true), "{extension}");
            assert_eq!(matches_signature(extension, b"MZ\x90\0"), Some(false), "{extension}");
        }
        assert_eq!(matches_signature("heic", b"\0\0\0\x18ftypheic\0\0\0\0"), Some(true));
        assert_eq!(matches_signature("heic", b"\0\0\0\x18ftypisom\0\0\0\0"), Some(false));
        assert_eq!(matches_signature("mp4", b"\0\0\0\x20ftypisom"), Some(true));
        assert_eq!(matches_signature("mov", b"\0\0\0\x08wide\0\0"), Some(true));
        assert_eq!(matches_signature("mov", b"#!/bin/sh"), Some(false));
        assert_eq!(matches_signature("mp3", b"ID3\x04\0"), Some(true));
        assert_eq!(matches_signature("mp3", &[0xFF, 0xFB, 0x90, 0x64]), Some(true));
        assert_eq!(matches_signature("mp3", b"text"), Some(false));
        // No signature to check: passes.
        assert_eq!(matches_signature("txt", b"\x89PNG"), None);
        assert_eq!(matches_signature("", b""), None);
    }

    #[test]
    fn checks_a_downloaded_file() {
        let folder = std::env::temp_dir().join(format!("aktar-received-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("file.png");
        std::fs::write(&path, b"MZ not a png").unwrap();
        assert_eq!(check_type(&path, "photo.png"), Some(Refusal::WrongType { label: "PNG".into() }));
        assert_eq!(check_type(&path, "notes.log"), None);
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        assert_eq!(check_type(&path, "photo.PNG"), None);
        // Too short to be one.
        std::fs::write(&path, b"").unwrap();
        assert_eq!(check_type(&path, "photo.png"), Some(Refusal::WrongType { label: "PNG".into() }));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn reads_virustotal_answers() {
        let report = |malicious: u64| format!(r#"{{"data":{{"id":"x","attributes":{{"last_analysis_stats":{{"harmless":60,"malicious":{malicious},"suspicious":0,"undetected":10}}}}}}}}"#);
        assert_eq!(parse_report(200, &report(3)), Verdict::Malicious(3));
        assert_eq!(parse_report(200, &report(0)), Verdict::Clean);
        assert!(matches!(parse_report(200, "{}"), Verdict::Unchecked(_)));
        assert!(matches!(parse_report(200, "<html>"), Verdict::Unchecked(_)));
        assert_eq!(parse_report(404, r#"{"error":{"code":"NotFoundError"}}"#), Verdict::Unchecked("unknown file".into()));
        assert_eq!(parse_report(429, ""), Verdict::Unchecked("rate limited".into()));
        assert!(matches!(parse_report(401, ""), Verdict::Unchecked(_)));
    }

    #[test]
    fn says_why_files_were_refused() {
        assert_eq!(refused_line(&[]), None);
        let one = refused_line(&[Refusal::WrongType { label: "PNG".into() }]).unwrap();
        assert!(one.contains("PNG"), "{one}");
        let two = refused_line(&[Refusal::Flagged { engines: 4 }, Refusal::WrongType { label: "PDF".into() }]).unwrap();
        assert!(two.contains('2'), "{two}");
    }
}
