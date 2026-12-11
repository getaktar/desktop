//! The widgets' Adaptive Cards: a template per widget and size, and the
//! data it's filled with, made from the snapshot. File names and the
//! like only ever go into the data, so a name with `${...}` in it is shown
//! as it is, not read as a template expression.

use serde_json::{json, Value};

use super::Snapshot;

/// The definitions in packaging/msix/AppxManifest.xml.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Recent,
    Quick,
    Storage,
}

impl Kind {
    pub fn definition(self) -> &'static str {
        match self {
            Kind::Recent => "RecentUploads",
            Kind::Quick => "QuickUpload",
            Kind::Storage => "Storage",
        }
    }

    pub fn from_definition(id: &str) -> Option<Kind> {
        [Kind::Recent, Kind::Quick, Kind::Storage].into_iter().find(|kind| kind.definition() == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    Medium,
    Large,
}

impl Size {
    /// Recent Uploads' rows, as on the Mac: 1, 4, 8.
    pub fn recent_rows(self) -> usize {
        match self {
            Size::Small => 1,
            Size::Medium => 4,
            Size::Large => super::MAX_RECENT,
        }
    }

    /// Storage's rows.
    pub fn storage_rows(self) -> usize {
        match self {
            Size::Small => 2,
            Size::Medium => 4,
            Size::Large => 7,
        }
    }
}

/// What `WidgetManager.UpdateWidget` is given.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub template: String,
    pub data: String,
}

/// The verbs of the cards' `Action.Execute`s.
pub mod verbs {
    /// Copy a recent upload's link (`data.id`).
    pub const COPY: &str = "copy";
    /// Open a recent upload in Aktar (`data.id`).
    pub const SHOW: &str = "show";
    /// Quick Upload's buttons: `super::super::Action` names.
    pub const PASTE: &str = "paste";
    pub const CAPTURE: &str = "capture";
    pub const RECORD: &str = "record";
}

/// What a card needs besides the snapshot.
pub struct Context<'a> {
    /// The words in the app's language: the snapshot's, or this process's
    /// own tables when there's no snapshot yet.
    pub words: &'a dyn Fn(&str) -> String,
    /// A thumbnail's data URI, from its name in the snapshot.
    pub thumbnail: &'a dyn Fn(&str) -> Option<String>,
    /// The upload whose link was just copied, to say so on its row.
    pub copied: Option<&'a str>,
}

pub fn card(kind: Kind, size: Size, snapshot: Option<&Snapshot>, context: &Context) -> Card {
    let (template, data) = match kind {
        Kind::Recent => recent(size, snapshot, context),
        Kind::Quick => quick(context),
        Kind::Storage => storage(size, snapshot, context),
    };
    Card { template: template.to_string(), data: data.to_string() }
}

fn adaptive_card(body: Vec<Value>) -> Value {
    json!({
        "type": "AdaptiveCard",
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "version": "1.5",
        "body": body,
    })
}

/// The text shown when there's nothing to list: before Aktar ever wrote a
/// snapshot, it says to open Aktar.
fn empty_text(snapshot: Option<&Snapshot>, context: &Context, empty: &str) -> String {
    match snapshot {
        Some(_) => (context.words)(empty),
        None => (context.words)("Open Aktar to see your uploads here."),
    }
}

fn execute(verb: &str, id_binding: Option<&str>, tooltip: &str) -> Value {
    let mut action = json!({ "type": "Action.Execute", "verb": verb, "tooltip": tooltip });
    if let Some(binding) = id_binding {
        action["data"] = json!({ "id": binding });
    }
    action
}

fn recent(size: Size, snapshot: Option<&Snapshot>, context: &Context) -> (Value, Value) {
    let uploads: Vec<Value> = snapshot
        .map(|snapshot| snapshot.recent.iter().take(size.recent_rows()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|upload| {
            let thumbnail = upload.thumbnail.as_deref().and_then(|name| (context.thumbnail)(name)).unwrap_or_else(|| file_icon_uri().to_string());
            let copied = context.copied == Some(upload.id.as_str());
            json!({
                "id": upload.id,
                "name": upload.name,
                "date": upload.date,
                "thumb": thumbnail,
                "copied": if copied { (context.words)("Copied") } else { String::new() },
                "button": if copied { (context.words)("Copied") } else { (context.words)("Copy Link") },
            })
        })
        .collect();
    let data = json!({
        "empty": empty_text(snapshot, context, "No uploads yet"),
        "show": (context.words)("Show in Aktar"),
        "copy": (context.words)("Copy Link"),
        "recent": uploads,
    });
    let when = "{{DATE(${date},SHORT)}} {{TIME(${date})}}";
    let empty = json!({
        "type": "TextBlock", "text": "${empty}", "wrap": true, "isSubtle": true,
        "horizontalAlignment": "center", "$when": "${count(recent) == 0}",
    });
    let template = if size == Size::Small {
        adaptive_card(vec![
            empty,
            json!({
                "type": "Container",
                "$data": "${recent}",
                "items": [
                    {
                        "type": "ColumnSet",
                        "columns": [
                            {
                                "type": "Column", "width": "auto",
                                "selectAction": execute(verbs::SHOW, Some("${id}"), "${$root.show}"),
                                "items": [{ "type": "Image", "url": "${thumb}", "width": "48px", "height": "48px", "altText": "${name}" }],
                            },
                            {
                                "type": "Column", "width": "stretch", "verticalContentAlignment": "center",
                                "selectAction": execute(verbs::COPY, Some("${id}"), "${$root.copy}"),
                                "items": [
                                    { "type": "TextBlock", "text": "${name}", "weight": "bolder", "size": "small", "wrap": true, "maxLines": 2 },
                                    { "type": "TextBlock", "text": when, "size": "small", "isSubtle": true, "spacing": "none", "maxLines": 1 },
                                ],
                            },
                        ],
                    },
                    {
                        "type": "ActionSet", "spacing": "small",
                        "actions": [{ "type": "Action.Execute", "verb": verbs::COPY, "title": "${button}", "data": { "id": "${id}" } }],
                    },
                ],
            }),
        ])
    } else {
        let side = if size == Size::Large { "32px" } else { "36px" };
        adaptive_card(vec![
            empty,
            json!({
                "type": "ColumnSet",
                "$data": "${recent}",
                "spacing": "small",
                "columns": [
                    {
                        "type": "Column", "width": "auto", "verticalContentAlignment": "center",
                        "selectAction": execute(verbs::SHOW, Some("${id}"), "${$root.show}"),
                        "items": [{ "type": "Image", "url": "${thumb}", "width": side, "height": side, "altText": "${name}" }],
                    },
                    {
                        "type": "Column", "width": "stretch", "verticalContentAlignment": "center",
                        "selectAction": execute(verbs::COPY, Some("${id}"), "${$root.copy}"),
                        "items": [
                            { "type": "TextBlock", "text": "${name}", "size": "small", "maxLines": 1 },
                            { "type": "TextBlock", "text": when, "size": "small", "isSubtle": true, "spacing": "none", "maxLines": 1 },
                        ],
                    },
                    {
                        "type": "Column", "width": "auto", "verticalContentAlignment": "center", "$when": "${copied != ''}",
                        "items": [{ "type": "TextBlock", "text": "${copied}", "size": "small", "color": "good" }],
                    },
                ],
            }),
        ])
    };
    (template, data)
}

/// Quick Upload's buttons are all this tall: the symbol and two lines of
/// small text, the most a title shows. The board sizes each column to its
/// own content, so without it a title that wraps ("Paste and Upload",
/// "Einsetzen und hochladen") makes its button taller than the others.
pub const QUICK_BUTTON_HEIGHT: &str = "64px";

fn quick(context: &Context) -> (Value, Value) {
    let data = json!({
        "paste": (context.words)("Paste and Upload"),
        "capture": (context.words)("Capture"),
        "record": (context.words)("Record Screen"),
    });
    let button = |verb: &str, symbol: &str, title: &str| {
        json!({
            "type": "Column", "width": "stretch", "style": "emphasis", "spacing": "small",
            "verticalContentAlignment": "center", "minHeight": QUICK_BUTTON_HEIGHT,
            "selectAction": { "type": "Action.Execute", "verb": verb, "tooltip": title },
            "items": [
                { "type": "TextBlock", "text": symbol, "size": "large", "horizontalAlignment": "center" },
                { "type": "TextBlock", "text": title, "size": "small", "wrap": true, "maxLines": 2, "horizontalAlignment": "center", "spacing": "small" },
            ],
        })
    };
    let template = adaptive_card(vec![json!({
        "type": "ColumnSet",
        "height": "stretch",
        "columns": [
            button(verbs::PASTE, "\u{1F4CB}", "${paste}"),
            button(verbs::CAPTURE, "\u{1F4F7}", "${capture}"),
            button(verbs::RECORD, "\u{23FA}\u{FE0F}", "${record}"),
        ],
    })]);
    (template, data)
}

/// "12 files · 2.4 MB"; the estimated cost has its own column.
pub fn storage_detail(row: &super::StorageRow, words: &dyn Fn(&str) -> String) -> String {
    let files = if row.files == 1 { words("1 file") } else { words("{0} files").replace("{0}", &row.files.to_string()) };
    [files, crate::share_page::format_size(row.bytes)].join(" \u{00B7} ")
}

fn storage(size: Size, snapshot: Option<&Snapshot>, context: &Context) -> (Value, Value) {
    let rows: Vec<Value> = snapshot
        .map(|snapshot| snapshot.storage.iter().take(size.storage_rows()).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|row| json!({ "name": row.name, "detail": storage_detail(row, context.words), "cost": row.cost.clone().unwrap_or_default() }))
        .collect();
    let data = json!({
        "title": (context.words)("This Month"),
        "empty": empty_text(snapshot, context, "No uploads this month"),
        "rows": rows,
    });
    // A destination per row: its name and what went there on the left, the
    // estimated cost on the right. The medium card has the room to give
    // each row its own tile, as the board's own list widgets do; the small
    // one keeps them plain and close.
    let row = json!({
        "type": "ColumnSet",
        "columns": [
            {
                "type": "Column", "width": "stretch", "verticalContentAlignment": "center",
                "items": [
                    { "type": "TextBlock", "text": "${name}", "size": "small", "weight": "bolder", "maxLines": 1 },
                    { "type": "TextBlock", "text": "${detail}", "size": "small", "isSubtle": true, "spacing": "none", "maxLines": 1 },
                ],
            },
            {
                "type": "Column", "width": "auto", "verticalContentAlignment": "center", "$when": "${cost != ''}",
                "items": [{ "type": "TextBlock", "text": "${cost}", "weight": "bolder", "horizontalAlignment": "right" }],
            },
        ],
    });
    let rows = if size == Size::Small {
        let mut row = row;
        row["$data"] = json!("${rows}");
        row["spacing"] = json!("small");
        row
    } else {
        // The board draws an emphasis container without padding: narrow
        // empty columns and a minimum height keep the text off its edges.
        let mut row = row;
        let columns = row["columns"].as_array_mut().expect("columns");
        columns[0]["spacing"] = json!("small");
        columns.insert(0, json!({ "type": "Column", "width": "4px" }));
        columns.push(json!({ "type": "Column", "width": "4px", "spacing": "small" }));
        json!({
            "type": "Container", "$data": "${rows}", "style": "emphasis", "spacing": "small",
            "minHeight": "50px", "verticalContentAlignment": "center", "items": [row],
        })
    };
    let template = adaptive_card(vec![
        json!({ "type": "TextBlock", "text": "${title}", "size": "small", "weight": "bolder", "isSubtle": true }),
        json!({ "type": "TextBlock", "text": "${empty}", "size": "small", "isSubtle": true, "wrap": true, "$when": "${count(rows) == 0}" }),
        rows,
    ]);
    (template, data)
}

/// A file icon for uploads without a thumbnail: a grey page on a light
/// tile, readable on light and dark boards.
pub fn file_icon_uri() -> &'static str {
    static URI: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    URI.get_or_init(|| {
        let side = 64u32;
        let mut image = image::RgbaImage::new(side, side);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let inside_tile = rounded(x, y, 0, 0, side, side, 10);
            let page = (20..44).contains(&x) && (14..50).contains(&y);
            let page_inner = (22..42).contains(&x) && (16..48).contains(&y);
            *pixel = if page && !page_inner {
                image::Rgba([128, 128, 128, 255])
            } else if page {
                image::Rgba([235, 235, 235, 255])
            } else if inside_tile {
                image::Rgba([128, 128, 128, 70])
            } else {
                image::Rgba([0, 0, 0, 0])
            };
        }
        let mut png = Vec::new();
        let _ = image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png);
        png_data_uri(&png)
    })
}

fn rounded(x: u32, y: u32, left: u32, top: u32, width: u32, height: u32, radius: u32) -> bool {
    let (x, y) = (x as i64, y as i64);
    let (left, top, right, bottom, radius) = (left as i64, top as i64, (left + width) as i64 - 1, (top + height) as i64 - 1, radius as i64);
    if x < left || y < top || x > right || y > bottom {
        return false;
    }
    let cx = x.clamp(left + radius, right - radius);
    let cy = y.clamp(top + radius, bottom - radius);
    (x - cx).pow(2) + (y - cy).pow(2) <= radius.pow(2)
}

pub fn png_data_uri(png: &[u8]) -> String {
    use base64::Engine as _;
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}
