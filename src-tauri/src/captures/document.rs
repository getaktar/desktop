//! The editor's document (the Mac repo's docs/capture-editor.md, "Document
//! format"): `document.json` in a capture's folder, the same on every
//! platform. The editor (src/lib/captureDocument.ts) builds and draws it;
//! this side checks what the editor saves, keeps what it doesn't know
//! (items of newer versions, unknown keys) exactly as it was, and has the
//! geometry the shared vectors pin down (docs/capture-editor-vectors.json,
//! a copy of the Mac repo's file): the export canvas with a crop and a
//! backdrop, the items that are drawn, and step renumbering.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const FORMAT: &str = "aktar-capture";
/// The newest version this build writes; a document above it opens read-only.
pub const VERSION: u64 = 1;

/// The item types this version draws. Any other type is kept on save and
/// skipped when drawing.
pub const KNOWN_TYPES: [&str; 11] = ["arrow", "line", "rect", "ellipse", "pen", "highlight", "text", "step", "blur", "pixelate", "stamp"];

/// The backdrop's aspect ratios.
pub const ASPECTS: [&str; 6] = ["auto", "16:9", "4:3", "1:1", "4:5", "9:16"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub format: String,
    pub version: u64,
    pub image: ImageInfo,
    pub crop: Option<Rect>,
    pub backdrop: Option<Backdrop>,
    pub items: Vec<Item>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    /// Keys a newer version added, kept as they were.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageInfo {
    #[serde(serialize_with = "number")]
    pub width: f64,
    #[serde(serialize_with = "number")]
    pub height: f64,
    #[serde(serialize_with = "number")]
    pub scale: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    #[serde(serialize_with = "number")]
    pub x: f64,
    #[serde(serialize_with = "number")]
    pub y: f64,
    #[serde(serialize_with = "number")]
    pub width: f64,
    #[serde(serialize_with = "number")]
    pub height: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Backdrop {
    pub kind: String,
    pub colors: Vec<String>,
    #[serde(serialize_with = "number")]
    pub angle: f64,
    #[serde(serialize_with = "number")]
    pub padding: f64,
    #[serde(rename = "cornerRadius", serialize_with = "number")]
    pub corner_radius: f64,
    pub shadow: bool,
    pub aspect: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One item: its id and type, the rest as written, so an item of a type
/// this version doesn't know goes back out exactly as it came.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

/// The exported image's size and where the (cropped) image sits in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Canvas {
    pub width: i64,
    pub height: i64,
    pub content_x: i64,
    pub content_y: i64,
}

/// Whole numbers go out as integers (`100`, not `100.0`), like the other
/// platforms write them.
fn number<S: serde::Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// `round(x) = floor(x + 0.5)`, as the vectors define it.
fn round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    NotADocument(String),
    WrongFormat,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::NotADocument(error) => write!(formatter, "not a capture document: {error}"),
            Problem::WrongFormat => formatter.write_str("not an aktar-capture document"),
        }
    }
}

impl Document {
    pub fn parse(value: Value) -> Result<Self, Problem> {
        let document: Document = serde_json::from_value(value).map_err(|error| Problem::NotADocument(error.to_string()))?;
        if document.format != FORMAT {
            return Err(Problem::WrongFormat);
        }
        Ok(document)
    }

    pub fn from_slice(data: &[u8]) -> Result<Self, Problem> {
        let value: Value = serde_json::from_slice(data).map_err(|error| Problem::NotADocument(error.to_string()))?;
        Self::parse(value)
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// A newer version's document: opened to look at, never saved over.
    pub fn is_read_only(&self) -> bool {
        self.version > VERSION
    }

    /// The part of the image that's exported: the crop, else all of it.
    pub fn content_size(&self) -> (i64, i64) {
        match &self.crop {
            Some(crop) => (round(crop.width), round(crop.height)),
            None => (round(self.image.width), round(self.image.height)),
        }
    }

    /// The export canvas (docs/capture-editor-vectors.json, "notes"):
    /// without a backdrop the content itself; with one, the content plus
    /// padding on every side, then widened or heightened to the aspect
    /// ratio, with the content centered.
    pub fn canvas(&self) -> Canvas {
        let (content_width, content_height) = self.content_size();
        let Some(backdrop) = &self.backdrop else {
            return Canvas { width: content_width, height: content_height, content_x: 0, content_y: 0 };
        };
        let padding = round(backdrop.padding.max(0.0));
        let mut width = content_width + 2 * padding;
        let mut height = content_height + 2 * padding;
        if let Some(ratio) = aspect_ratio(&backdrop.aspect) {
            if height > 0 {
                let current = width as f64 / height as f64;
                if current < ratio {
                    width = round(height as f64 * ratio);
                } else if current > ratio {
                    height = round(width as f64 / ratio);
                }
            }
        }
        Canvas {
            width,
            height,
            content_x: (width - content_width).div_euclid(2),
            content_y: (height - content_height).div_euclid(2),
        }
    }

    /// The ids of the items that are drawn, in drawing order: the known
    /// types; the others are skipped. (The editor, src/lib/captureDocument.ts,
    /// draws and edits; these are the reference the shared vectors check.)
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn drawn_item_ids(&self) -> Vec<&str> {
        self.items.iter().filter(|item| item.is_drawn()).map(|item| item.id.as_str()).collect()
    }

    /// Removes an item; the steps left are numbered 1, 2, 3... again in
    /// array order.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn delete_item(&mut self, id: &str) {
        self.items.retain(|item| item.id != id);
        self.renumber_steps();
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn renumber_steps(&mut self) {
        let mut number = 0;
        for item in self.items.iter_mut().filter(|item| item.kind == "step") {
            number += 1;
            item.fields.insert("number".into(), Value::from(number));
        }
    }

    /// Pixel rectangles (in image pixels, inside the image) whose content
    /// must never reach the export as it was: the blur and pixelate items.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn redacted_rects(&self) -> Vec<(f64, f64, f64, f64)> {
        self.items
            .iter()
            .filter(|item| item.kind == "blur" || item.kind == "pixelate")
            .filter_map(|item| {
                let get = |key: &str| item.fields.get(key).and_then(Value::as_f64);
                Some((get("x")?, get("y")?, get("width")?, get("height")?))
            })
            .collect()
    }

    /// A new, empty document for an image, as the editor starts one.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(width: u32, height: u32, scale: f64, now: &str) -> Self {
        Document {
            format: FORMAT.into(),
            version: VERSION,
            image: ImageInfo { width: width as f64, height: height as f64, scale, extra: Map::new() },
            crop: None,
            backdrop: None,
            items: Vec::new(),
            created_at: now.into(),
            updated_at: now.into(),
            extra: Map::new(),
        }
    }
}

impl Item {
    /// A known type, drawn; unknown ones (a newer version's) are skipped.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_drawn(&self) -> bool {
        KNOWN_TYPES.contains(&self.kind.as_str())
    }
}

/// "16:9" is 16/9; "auto" (or anything else) has no fixed ratio.
pub fn aspect_ratio(aspect: &str) -> Option<f64> {
    if !ASPECTS.contains(&aspect) {
        return None;
    }
    let (width, height) = aspect.split_once(':')?;
    let (width, height): (f64, f64) = (width.trim().parse().ok()?, height.trim().parse().ok()?);
    (width > 0.0 && height > 0.0).then_some(width / height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS_JSON: &str = include_str!("../../../docs/capture-editor-vectors.json");

    fn cases() -> Vec<Value> {
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        vectors["cases"].as_array().unwrap().clone()
    }

    /// Equal JSON with object key order free and numbers compared as
    /// numbers (`100` equals `100.0`).
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
            (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(key, value)| b.get(key).is_some_and(|other| same(value, other))),
            _ => a == b,
        }
    }

    #[test]
    fn the_copy_matches_the_mac_repo() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/capture-editor-vectors.json");
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, VECTORS_JSON, "copy mac/docs/capture-editor-vectors.json to docs/capture-editor-vectors.json");
        }
    }

    #[test]
    fn every_vector_round_trips_with_unknown_items_and_keys_kept() {
        for case in cases() {
            let name = case["name"].as_str().unwrap();
            let document = Document::parse(case["document"].clone()).unwrap_or_else(|error| panic!("{name}: {error}"));
            let written = document.to_value();
            assert!(same(&written, &case["document"]), "{name}: {written}");
            // And through text, as it's saved.
            let text = serde_json::to_string(&document).unwrap();
            let again = Document::from_slice(text.as_bytes()).unwrap();
            assert_eq!(again, document, "{name}");
        }
    }

    #[test]
    fn every_vector_has_its_canvas() {
        for case in cases() {
            let name = case["name"].as_str().unwrap();
            let document = Document::parse(case["document"].clone()).unwrap();
            let canvas = serde_json::to_value(document.canvas()).unwrap();
            assert!(same(&canvas, &case["expect"]["canvas"]), "{name}: {canvas}");
        }
    }

    #[test]
    fn only_known_items_are_drawn_in_array_order() {
        for case in cases() {
            let Some(expected) = case["expect"].get("drawnItemIds") else { continue };
            let document = Document::parse(case["document"].clone()).unwrap();
            let expected: Vec<&str> = expected.as_array().unwrap().iter().map(|id| id.as_str().unwrap()).collect();
            assert_eq!(document.drawn_item_ids(), expected);
        }
    }

    #[test]
    fn deleting_a_step_renumbers_the_rest() {
        for case in cases() {
            let Some(expected) = case["expect"].get("stepNumbersAfterDeleting") else { continue };
            let mut document = Document::parse(case["document"].clone()).unwrap();
            document.delete_item(expected["id"].as_str().unwrap());
            for (id, number) in expected["numbers"].as_object().unwrap() {
                let item = document.items.iter().find(|item| &item.id == id).unwrap();
                assert_eq!(item.fields["number"].as_f64(), number.as_f64(), "{id}");
            }
            assert!(document.items.iter().all(|item| item.id != expected["id"].as_str().unwrap()));
        }
    }

    #[test]
    fn unknown_top_level_keys_and_newer_versions() {
        let mut value = cases()[1]["document"].clone();
        value["version"] = Value::from(2);
        value["layers"] = serde_json::json!([{ "a": 1 }]);
        value["image"]["colorSpace"] = Value::from("p3");
        let document = Document::parse(value.clone()).unwrap();
        assert!(document.is_read_only());
        assert!(same(&document.to_value(), &value));
    }

    #[test]
    fn refuses_other_formats() {
        let mut value = cases()[0]["document"].clone();
        value["format"] = Value::from("something-else");
        assert_eq!(Document::parse(value), Err(Problem::WrongFormat));
        assert!(Document::from_slice(b"[1, 2]").is_err());
    }

    #[test]
    fn whole_numbers_are_written_as_integers() {
        let document = Document::new(2880, 1800, 2.0, "2026-12-08T10:00:00Z");
        let text = serde_json::to_string(&document).unwrap();
        assert!(text.contains(r#""width":2880"#), "{text}");
        assert_eq!(document.canvas(), Canvas { width: 2880, height: 1800, content_x: 0, content_y: 0 });
    }

    #[test]
    fn redacted_rects_are_the_blur_and_pixelate_items() {
        let document = Document::parse(cases()[0]["document"].clone()).unwrap();
        assert_eq!(document.redacted_rects(), vec![(900.0, 40.0, 300.0, 60.0), (900.0, 140.0, 300.0, 60.0)]);
    }

    #[test]
    fn aspect_ratios() {
        assert_eq!(aspect_ratio("auto"), None);
        assert_eq!(aspect_ratio("1:1"), Some(1.0));
        assert_eq!(aspect_ratio("9:16"), Some(0.5625));
        assert!(ASPECTS.iter().skip(1).all(|aspect| aspect_ratio(aspect).is_some()));
        assert_eq!(aspect_ratio("2:1"), None, "only the editor's ratios");
    }
}
