//! A destination's fingerprint (docs/history-sync.md, "Fingerprint"):
//! `<kind>|<location>|<container>`, the same for two destinations that
//! write to the same place however they were typed, so a record made
//! through a destination with another id can still be managed here.
//! `fingerprint` in the Mac repo's docs/sync/test.mjs is the reference.

use crate::destinations::{DestinationConfig, StorageKind};

/// `kindOf`: S3 presets are `s3`, a custom uploader `http`, any other
/// preset its own name.
fn kind_of(destination: &DestinationConfig) -> &'static str {
    match destination.preset.kind() {
        StorageKind::S3 => "s3",
        StorageKind::Http => "http",
        _ => destination.preset.raw_value(),
    }
}

/// JavaScript's `decodeURIComponent`, keeping the text as typed when it
/// isn't a valid escape sequence.
fn decode_uri_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let valid = bytes.get(index + 1).is_some_and(u8::is_ascii_hexdigit) && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit);
            if !valid {
                return text.to_string();
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    percent_encoding::percent_decode_str(text).decode_utf8().map(|decoded| decoded.into_owned()).unwrap_or_else(|_| text.to_string())
}

/// The scheme, query and fragment removed; the host lowercased without
/// `:443` / `:80`; the path decoded without trailing slashes.
fn host_and_path(endpoint: &str, lower_path: bool) -> (String, String) {
    let mut text = endpoint.trim();
    if let Some(at) = text.find("://") {
        let scheme = &text[..at];
        let valid = scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
        if valid {
            text = &text[at + 3..];
        }
    }
    let text = text.split('#').next().unwrap_or_default();
    let text = text.split('?').next().unwrap_or_default();
    let (host, path) = match text.find('/') {
        Some(slash) => (&text[..slash], &text[slash..]),
        None => (text, ""),
    };
    let mut host = host.to_lowercase();
    for port in [":443", ":80"] {
        if let Some(stripped) = host.strip_suffix(port) {
            host = stripped.to_string();
            break;
        }
    }
    let path = decode_uri_component(path);
    let path = path.trim_end_matches('/');
    let path = if lower_path { path.to_lowercase() } else { path.to_string() };
    (host, path)
}

pub fn fingerprint(destination: &DestinationConfig) -> String {
    fingerprint_of(kind_of(destination), &destination.endpoint, &destination.bucket)
}

fn fingerprint_of(kind: &str, endpoint: &str, bucket: &str) -> String {
    let bucket = bucket.trim();
    match kind {
        "s3" => {
            let (mut host, mut path) = host_and_path(endpoint, true);
            if host == "amazonaws.com" || host.ends_with(".amazonaws.com") {
                host = "amazonaws.com".into();
                path = String::new();
            }
            format!("s3|{host}{path}|{bucket}")
        }
        "webdav" | "http" => {
            let (host, path) = host_and_path(endpoint, false);
            format!("{kind}|{host}{path}|")
        }
        "sftp" => {
            let lowered = endpoint.trim().to_lowercase();
            let host = lowered.strip_suffix(":22").unwrap_or(&lowered);
            let folder = if bucket == "/" { "/" } else { bucket.trim_end_matches('/') };
            format!("sftp|{host}|{folder}")
        }
        _ => {
            let (host, path) = host_and_path(endpoint, false);
            format!("{kind}|{host}{path}|{bucket}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_of_preset(preset: &str) -> String {
        match preset {
            "cloudflareR2" | "amazonS3" | "minIO" | "backblazeB2" | "digitalOceanSpaces" | "customS3" => "s3".into(),
            "customHTTP" => "http".into(),
            other => other.into(),
        }
    }

    #[test]
    fn matches_the_vectors() {
        let vectors: serde_json::Value = serde_json::from_str(super::super::VECTORS_JSON).unwrap();
        for case in vectors["fingerprints"].as_array().unwrap() {
            let preset = case["preset"].as_str().unwrap();
            let got = fingerprint_of(&kind_of_preset(preset), case["endpoint"].as_str().unwrap(), case["bucket"].as_str().unwrap());
            assert_eq!(got, case["fingerprint"].as_str().unwrap(), "{case}");
            // And through a destination with that preset.
            let destination: crate::destinations::ProviderPreset = serde_json::from_value(case["preset"].clone()).unwrap();
            assert_eq!(kind_of_preset(preset) == "s3", destination.kind() == StorageKind::S3);
        }
    }

    #[test]
    fn decodes_like_javascript() {
        assert_eq!(decode_uri_component("/a%20b"), "/a b");
        assert_eq!(decode_uri_component("/a%2"), "/a%2");
        assert_eq!(decode_uri_component("/a%ff"), "/a%ff");
        assert_eq!(host_and_path("HTTPS://Host:80/A/?q#f", true), ("host".into(), "/a".into()));
        assert_eq!(fingerprint_of("ftp", "ftp://Files.example.com", " /up/ "), "ftp|files.example.com|/up/");
    }
}
