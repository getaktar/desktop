use std::collections::HashMap;

use super::cards::{self, Kind, Size};
use super::*;
use crate::history::test_record;

fn record(id: &str, created_at: i64, destination: &str, bytes: i64) -> UploadRecord {
    let mut record = test_record(&format!("{id}.png"), "image/png");
    record.id = id.into();
    record.created_at = created_at;
    record.destination_id = destination.into();
    record.destination_name = format!("Name {destination}");
    record.byte_size = bytes;
    record
}

fn destination(id: &str, preset: &str) -> DestinationConfig {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": format!("Name {id}"), "preset": preset, "endpoint": "https://e.example.com", "region": "auto", "bucket": "b",
        "publicBaseURL": "https://p.example.com", "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": true,
    }))
    .unwrap()
}

const DAY: i64 = 86_400_000;
/// 2026-12-15 00:00 UTC.
const NOW: i64 = 1_797_292_800_000;

fn utc_month(millis: i64) -> (i32, u32) {
    use chrono::Datelike;
    let date = chrono::DateTime::from_timestamp_millis(millis).unwrap();
    (date.year(), date.month())
}

#[test]
fn recent_uploads_are_the_newest_eight_with_web_links() {
    let mut records: Vec<UploadRecord> = (0..10).map(|index| record(&format!("r{index}"), 1_000 + index, "D1", 5)).collect();
    records[9].public_url = "ftp://example.com/r9.png".into();
    records[8].trashed_at = Some(5);
    let recent = recent_uploads(&records, |record| record.id == "r7");
    assert_eq!(recent.iter().map(|upload| upload.id.as_str()).collect::<Vec<_>>(), ["r7", "r6", "r5", "r4", "r3", "r2", "r1", "r0"]);
    assert_eq!(recent[0].thumbnail.as_deref(), Some("thumbnails/r7.png"));
    assert_eq!(recent[1].thumbnail, None);
    assert_eq!(recent[0].date, "1970-01-01T00:00:01Z");
    assert_eq!(recent[0].destination, "Name D1");
}

#[test]
fn the_link_is_the_one_the_library_copies() {
    let mut upload = record("a", 1, "D1", 1);
    assert_eq!(record_link(&upload), "https://img.example.com/a.png");
    upload.share_url = Some("https://p.example.com/a.png.html#k=secret".into());
    assert_eq!(record_link(&upload), "https://p.example.com/a.png.html#k=secret");
    upload.short_url = Some("https://s.example.com/x".into());
    assert_eq!(record_link(&upload), "https://s.example.com/x#k=secret");
}

#[test]
fn storage_counts_this_month_per_destination_with_the_cost() {
    let records = vec![
        record("a", NOW - DAY, "D1", 2_000_000_000),
        record("b", NOW - 2 * DAY, "D1", 1_000_000_000),
        record("c", NOW - 3 * DAY, "D2", 5_000),
        // Last month: stored, but not uploaded this month.
        record("d", NOW - 40 * DAY, "D1", 7),
        record("e", NOW - 40 * DAY, "D3", 7),
    ];
    let destinations = vec![destination("D1", "cloudflareR2"), destination("D2", "customS3"), destination("D3", "minIO")];
    let mut overrides = HashMap::new();
    overrides.insert("D2".to_string(), serde_json::from_value(serde_json::json!({ "perGBMonth": 1000.0, "currency": "EUR" })).unwrap());
    let rows = storage_rows(
        &records,
        &StorageInputs {
            destinations: &destinations,
            overrides: &overrides,
            counts: &HashMap::new(),
            prices: &stats::PriceData::load(),
            now: NOW,
            month_of: &utc_month,
        },
    );
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].id.as_str(), rows[0].files, rows[0].bytes), ("D1", 2, 3_000_000_000));
    // R2's first 10 GB are free.
    assert_eq!(rows[0].cost.as_deref(), Some("$0.00"));
    assert_eq!((rows[1].id.as_str(), rows[1].files, rows[1].bytes), ("D2", 1, 5_000));
    assert_eq!(rows[1].cost.as_deref(), Some("€0.0050"));
}

#[test]
fn money_is_formatted_like_the_mac_widget() {
    assert_eq!(money(1.5, "USD"), "$1.50");
    assert_eq!(money(0.004, "EUR"), "€0.0040");
    assert_eq!(money(0.0, "USD"), "$0.00");
    assert_eq!(money(2.0, "try"), "2.00 TRY");
}

#[test]
fn reads_widget_links() {
    let parse = |text: &str| parse_link(&url::Url::parse(text).unwrap());
    assert_eq!(parse("aktar://widget/show?id=abc"), Some(LinkRequest::Show("abc".into())));
    assert_eq!(parse("aktar://widget/capture?token=t1"), Some(LinkRequest::Run(Action::Capture, "t1".into())));
    assert_eq!(parse("aktar://widget/Paste/?token=t1"), Some(LinkRequest::Run(Action::Paste, "t1".into())));
    assert_eq!(parse("aktar://widget/record"), None);
    assert_eq!(parse("aktar://widget/delete?token=t1"), None);
    assert_eq!(parse("aktar://widget/show"), None);
    assert_eq!(parse("aktar://library"), None);
    let token = token_or_new(None);
    assert_eq!(parse(&action_link(Action::Record, &token)), Some(LinkRequest::Run(Action::Record, token.clone())));
    assert_eq!(parse(&show_link("a b")), Some(LinkRequest::Show("a b".into())));
}

#[test]
fn tokens_are_kept_and_checked() {
    let token = token_or_new(None);
    assert_eq!(token.len(), 32);
    assert_ne!(token, token_or_new(None));
    assert_eq!(token_or_new(Some(&token)), token);
    assert_ne!(token_or_new(Some("short")), "short");
    assert!(token_matches(&token, &token));
    assert!(!token_matches("", &token));
    assert!(!token_matches(&token_or_new(None), &token));
    assert!(!token_matches("", ""));
}

#[test]
fn thumbnails_stay_in_their_folder() {
    let folder = Path::new("w");
    assert_eq!(thumbnail_path(folder, "thumbnails/a.png"), Some(folder.join("thumbnails").join("a.png")));
    assert_eq!(thumbnail_path(folder, "thumbnails/../a.png"), None);
    assert_eq!(thumbnail_path(folder, "thumbnails/..\\a.png"), None);
    assert_eq!(thumbnail_path(folder, "a.png"), None);
    assert_eq!(thumbnail_path(folder, "thumbnails/C:a.png"), None);
}

#[test]
fn thumbnails_are_small_squares() {
    let directory = std::env::temp_dir().join(format!("aktar-widget-test-{}", crate::util::new_id()));
    std::fs::create_dir_all(&directory).unwrap();
    let source = directory.join("wide.png");
    image::RgbaImage::from_pixel(400, 200, image::Rgba([10, 20, 30, 255])).save(&source).unwrap();
    let png = thumbnail_png(&source).unwrap();
    let image = image::load_from_memory(&png).unwrap();
    assert_eq!((image.width(), image.height()), (THUMBNAIL_PIXELS, THUMBNAIL_PIXELS));
    let _ = std::fs::remove_dir_all(directory);
}

fn snapshot() -> Snapshot {
    Snapshot {
        version: SNAPSHOT_VERSION,
        updated_at: "2026-12-15T00:00:00Z".into(),
        recent: (0..8)
            .map(|index| Upload {
                id: format!("r{index}"),
                name: format!("${{evil}} {index}.png"),
                link: format!("https://e.example.com/{index}"),
                date: "2026-12-15T00:00:00Z".into(),
                destination: "R2".into(),
                thumbnail: (index == 0).then(|| "thumbnails/r0.png".into()),
            })
            .collect(),
        storage: vec![StorageRow { id: "D1".into(), name: "R2".into(), files: 3, bytes: 2_400_000, cost: Some("$0.12".into()) }],
        token: "ab".repeat(16),
        strings: [("Copy Link", "Bağlantıyı Kopyala"), ("Copied", "Kopyalandı"), ("{0} files", "{0} dosya")]
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
    }
}

fn render(kind: Kind, size: Size, snapshot: Option<&Snapshot>, copied: Option<&str>) -> (serde_json::Value, serde_json::Value) {
    let words = |key: &str| snapshot.and_then(|snapshot| snapshot.strings.get(key)).cloned().unwrap_or_else(|| key.to_string());
    let thumbnail = |name: &str| (name == "thumbnails/r0.png").then(|| "data:image/png;base64,AAAA".to_string());
    let card = cards::card(kind, size, snapshot, &cards::Context { words: &words, thumbnail: &thumbnail, copied });
    (serde_json::from_str(&card.template).unwrap(), serde_json::from_str(&card.data).unwrap())
}

#[test]
fn recent_cards_show_one_four_or_eight_uploads() {
    let snapshot = snapshot();
    for (size, rows) in [(Size::Small, 1), (Size::Medium, 4), (Size::Large, 8)] {
        let (template, data) = render(Kind::Recent, size, Some(&snapshot), None);
        assert_eq!(template["type"], "AdaptiveCard");
        assert_eq!(data["recent"].as_array().unwrap().len(), rows);
    }
    let (template, data) = render(Kind::Recent, Size::Medium, Some(&snapshot), Some("r1"));
    // Names only in the data, never in the template.
    assert!(!template.to_string().contains("evil"));
    assert_eq!(data["recent"][0]["name"], "${evil} 0.png");
    assert_eq!(data["recent"][0]["thumb"], "data:image/png;base64,AAAA");
    assert!(data["recent"][1]["thumb"].as_str().unwrap().starts_with("data:image/png;base64,"));
    assert_eq!(data["recent"][1]["copied"], "Kopyalandı");
    assert_eq!(data["recent"][0]["copied"], "");
    assert_eq!(data["recent"][0]["button"], "Bağlantıyı Kopyala");
    let template = template.to_string();
    assert!(template.contains(r#""verb":"copy""#) && template.contains(r#""verb":"show""#));
}

#[test]
fn cards_without_a_snapshot_ask_to_open_aktar() {
    let (_, data) = render(Kind::Recent, Size::Medium, None, None);
    assert_eq!(data["empty"], "Open Aktar to see your uploads here.");
    assert_eq!(data["recent"].as_array().unwrap().len(), 0);
    let (_, data) = render(Kind::Storage, Size::Small, None, None);
    assert_eq!(data["empty"], "Open Aktar to see your uploads here.");
}

#[test]
fn quick_upload_has_the_three_buttons() {
    let (template, data) = render(Kind::Quick, Size::Small, Some(&snapshot()), None);
    let template = template.to_string();
    for verb in ["paste", "capture", "record"] {
        assert!(template.contains(&format!(r#""verb":"{verb}""#)), "{verb}");
        assert!(Action::named(verb).is_some());
    }
    // Every button is as tall as the others, whatever its title.
    let (card, _) = render(Kind::Quick, Size::Small, Some(&snapshot()), None);
    let columns = card["body"][0]["columns"].as_array().unwrap();
    assert_eq!(columns.len(), 3);
    for column in columns {
        assert_eq!(column["minHeight"], cards::QUICK_BUTTON_HEIGHT);
        assert_eq!(column["verticalContentAlignment"], "center");
        assert_eq!(column["items"][1]["maxLines"], 2);
    }
    // The token never goes into the card.
    assert!(!template.contains("abababab") && !data.to_string().contains("abababab"));
}

#[test]
fn storage_rows_read_files_size_and_cost() {
    let snapshot = snapshot();
    let (_, data) = render(Kind::Storage, Size::Medium, Some(&snapshot), None);
    assert_eq!(data["rows"][0]["name"], "R2");
    assert_eq!(data["rows"][0]["detail"], "3 dosya \u{00B7} 2.4 MB");
    assert_eq!(data["rows"][0]["cost"], "$0.12");
    let words = |key: &str| key.to_string();
    let one = StorageRow { id: "D".into(), name: "D".into(), files: 1, bytes: 5, cost: None };
    assert_eq!(cards::storage_detail(&one, &words), "1 file \u{00B7} 5 B");
}

#[test]
fn every_definition_has_a_kind() {
    for id in ["RecentUploads", "QuickUpload", "Storage"] {
        assert_eq!(Kind::from_definition(id).map(Kind::definition), Some(id));
    }
    assert_eq!(Kind::from_definition("Other"), None);
}

#[test]
fn the_manifest_declares_the_widgets_and_the_provider_class() {
    let manifest = include_str!("../../../packaging/msix/AppxManifest.xml");
    for id in ["RecentUploads", "QuickUpload", "Storage"] {
        assert!(manifest.contains(&format!("Id=\"{id}\"")), "{id}");
    }
    assert!(manifest.contains("Name=\"com.microsoft.windows.widgets\""));
    assert_eq!(manifest.matches("7d110bb7-3bf5-4ec1-bfe0-087af960087a").count(), 2);
    assert!(manifest.contains("Arguments=\"--widget-provider\""));
}

#[test]
fn the_snapshot_reads_back_and_compares_without_its_time() {
    let snapshot = snapshot();
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(json.contains("\"updatedAt\"") && json.contains("\"recent\"") && json.contains("\"storage\""));
    assert_eq!(serde_json::from_str::<Snapshot>(&json).unwrap(), snapshot);
    let mut later = snapshot.clone();
    later.updated_at = "2027-01-01T00:00:00Z".into();
    assert_eq!(comparable(&later), comparable(&snapshot));
}
