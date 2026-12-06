//! What history sync writes (docs/history-sync.md, "Layout in the
//! storage" and "Plaintext JSON"): `sync.json`, the names of the files in
//! each device's folder, and the JSON of segments, snapshots and
//! `device.aks`. Read leniently: unknown fields are ignored, a newer
//! version is told apart from damage.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::crypto;
use super::merge::{entities_json, parse_entities, Entity};

/// Everything sync writes is under this folder of the storage.
pub const ROOT: &str = ".aktar/sync/";
pub const HEADER_KEY: &str = ".aktar/sync/sync.json";
/// The largest `sync.json` read.
pub const MAX_HEADER: u64 = 16 * 1024;
pub const KDF: &str = "pbkdf2-sha256";

/// Whether a key is sync's own: hidden from the bucket browser, refused
/// for uploads and moves, never trashed or swept.
pub fn is_sync_key(key: &str) -> bool {
    let key = key.trim_start_matches('/');
    key.starts_with(ROOT) || key == ROOT.trim_end_matches('/')
}

/// A folder the bucket browser leaves out: `.aktar/sync/` and anything in
/// it, and `.aktar/` on the way to it (a dot folder of Aktar's own).
pub fn is_hidden_folder(folder: &str) -> bool {
    is_sync_key(folder) || folder.trim_start_matches('/') == ".aktar/"
}

/// The probe written and deleted when sync is turned on.
pub fn probe_key() -> String {
    format!("{ROOT}probe-{}", crate::share_page::random_alphanumeric(12))
}

/// `.aktar/sync/<syncID>/`
pub fn group_prefix(sync_id: &str) -> String {
    format!("{ROOT}{sync_id}/")
}

/// The path below `.aktar/sync/` (the AAD's) of a device's file.
pub fn path(sync_id: &str, device: &str, name: &str) -> String {
    format!("{sync_id}/{device}/{name}")
}

pub fn key_of(path: &str) -> String {
    format!("{ROOT}{path}")
}

/// A file in a device's folder, by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileName {
    Device,
    Segment { epoch: u32, seq: u64 },
    Snapshot { epoch: u32, seq: u64 },
}

impl FileName {
    pub fn parse(name: &str) -> Option<FileName> {
        if name == "device.aks" {
            return Some(FileName::Device);
        }
        let stem = name.strip_suffix(".aks")?;
        let (snapshot, rest) = match stem.strip_prefix("snap-") {
            Some(rest) => (true, rest),
            None => (false, stem.strip_prefix("s-")?),
        };
        let (epoch, seq) = rest.split_once('-')?;
        if epoch.is_empty() || !epoch.bytes().all(|byte| byte.is_ascii_digit()) || seq.len() != 10 || !seq.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let epoch: u32 = epoch.parse().ok()?;
        let seq: u64 = seq.parse().ok()?;
        Some(if snapshot { FileName::Snapshot { epoch, seq } } else { FileName::Segment { epoch, seq } })
    }

    pub fn name(&self) -> String {
        match self {
            FileName::Device => "device.aks".into(),
            FileName::Segment { epoch, seq } => format!("s-{epoch}-{seq:010}.aks"),
            FileName::Snapshot { epoch, seq } => format!("snap-{epoch}-{seq:010}.aks"),
        }
    }

    pub fn epoch(&self) -> Option<u32> {
        match self {
            FileName::Device => None,
            FileName::Segment { epoch, .. } | FileName::Snapshot { epoch, .. } => Some(*epoch),
        }
    }

    pub fn file_type(&self) -> crypto::FileType {
        match self {
            FileName::Device => crypto::FileType::Device,
            FileName::Segment { .. } => crypto::FileType::Segment,
            FileName::Snapshot { .. } => crypto::FileType::Snapshot,
        }
    }
}

/// A listed key inside the group: its device and file, or None for
/// anything else (temporary files, conflict copies, newer names).
pub fn parse_listed(sync_id: &str, key: &str) -> Option<(String, FileName)> {
    let rest = key.strip_prefix(&group_prefix(sync_id))?;
    let (device, name) = rest.split_once('/')?;
    if device.is_empty() || name.contains('/') {
        return None;
    }
    Some((device.to_string(), FileName::parse(name)?))
}

// MARK: - sync.json

#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub id: String,
    pub epoch: u32,
    pub iterations: u32,
    pub salt: Vec<u8>,
    pub check: String,
    pub created_at: i64,
    pub changed_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    /// `aktarSync` above 1: set up by a newer version; nothing is written.
    Newer,
    Damaged,
}

impl Header {
    pub fn parse(data: &[u8]) -> Result<Header, HeaderError> {
        if data.len() as u64 > MAX_HEADER {
            return Err(HeaderError::Damaged);
        }
        let root: Value = serde_json::from_slice(data).map_err(|_| HeaderError::Damaged)?;
        let object = root.as_object().ok_or(HeaderError::Damaged)?;
        if object.get("aktarSync").and_then(Value::as_i64).is_some_and(|version| version > 1) {
            return Err(HeaderError::Newer);
        }
        let id = object.get("id").and_then(Value::as_str).filter(|id| !id.is_empty() && !id.contains('/')).ok_or(HeaderError::Damaged)?;
        let epoch = object.get("epoch").and_then(Value::as_u64).and_then(|epoch| u32::try_from(epoch).ok()).filter(|epoch| *epoch >= 1).ok_or(HeaderError::Damaged)?;
        let salt = object.get("salt").and_then(Value::as_str).and_then(crypto::from_base64url).filter(|salt| !salt.is_empty()).ok_or(HeaderError::Damaged)?;
        let check = object.get("check").and_then(Value::as_str).ok_or(HeaderError::Damaged)?;
        if object.get("kdf").and_then(Value::as_str).is_some_and(|kdf| kdf != KDF) {
            return Err(HeaderError::Damaged);
        }
        let iterations = match object.get("iterations") {
            None => crypto::ITERATIONS,
            Some(value) => value.as_u64().and_then(|value| u32::try_from(value).ok()).filter(|value| crypto::ITERATIONS_RANGE.contains(value)).ok_or(HeaderError::Damaged)?,
        };
        Ok(Header {
            id: id.to_string(),
            epoch,
            iterations,
            salt,
            check: check.to_string(),
            created_at: object.get("createdAt").and_then(Value::as_i64).unwrap_or_default(),
            changed_at: object.get("changedAt").and_then(Value::as_i64).unwrap_or_default(),
        })
    }

    pub fn to_json(&self) -> Vec<u8> {
        let value = json!({
            "aktarSync": 1,
            "id": self.id,
            "epoch": self.epoch,
            "kdf": KDF,
            "iterations": self.iterations,
            "salt": crypto::base64url(&self.salt),
            "check": self.check,
            "createdAt": self.created_at,
            "changedAt": self.changed_at,
        });
        serde_json::to_vec_pretty(&value).unwrap_or_default()
    }
}

/// 22 random characters `[0-9A-Za-z]`, the encrypted links' generator.
pub fn new_sync_id() -> String {
    crate::share_page::random_alphanumeric(22)
}

// MARK: - Segments and snapshots

#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub snapshot: bool,
    pub device: String,
    pub seq: u64,
    pub epoch: u32,
    pub at: i64,
    /// Snapshots: each device's highest segment seq whose content is in.
    pub covers: BTreeMap<String, u64>,
    pub entities: Vec<Entity>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentError {
    Newer,
    Damaged,
}

impl Document {
    pub fn to_json(&self) -> Vec<u8> {
        let mut object = Map::new();
        object.insert("v".into(), 1.into());
        object.insert("type".into(), (if self.snapshot { "snapshot" } else { "segment" }).into());
        object.insert("device".into(), self.device.clone().into());
        object.insert("seq".into(), self.seq.into());
        object.insert("epoch".into(), self.epoch.into());
        object.insert("at".into(), self.at.into());
        if self.snapshot {
            object.insert("covers".into(), self.covers.iter().map(|(device, seq)| (device.clone(), Value::from(*seq))).collect::<Map<_, _>>().into());
        }
        object.insert("entities".into(), entities_json(&self.entities));
        serde_json::to_vec(&Value::Object(object)).unwrap_or_default()
    }

    /// Parses a file's JSON, checking it against its name.
    pub fn parse(json: &[u8], device: &str, name: FileName) -> Result<Document, DocumentError> {
        let root: Value = serde_json::from_slice(json).map_err(|_| DocumentError::Damaged)?;
        let object = root.as_object().ok_or(DocumentError::Damaged)?;
        if object.get("v").and_then(Value::as_i64).is_some_and(|version| version > 1) {
            return Err(DocumentError::Newer);
        }
        let (snapshot, epoch, seq) = match name {
            FileName::Segment { epoch, seq } => (false, epoch, seq),
            FileName::Snapshot { epoch, seq } => (true, epoch, seq),
            FileName::Device => return Err(DocumentError::Damaged),
        };
        let wanted_type = if snapshot { "snapshot" } else { "segment" };
        let matches = object.get("type").and_then(Value::as_str) == Some(wanted_type)
            && object.get("device").and_then(Value::as_str) == Some(device)
            && object.get("seq").and_then(Value::as_u64) == Some(seq)
            && object.get("epoch").and_then(Value::as_u64) == Some(epoch as u64);
        if !matches {
            return Err(DocumentError::Damaged);
        }
        let covers = object
            .get("covers")
            .and_then(Value::as_object)
            .map(|covers| covers.iter().filter_map(|(device, seq)| Some((device.clone(), seq.as_u64()?))).collect())
            .unwrap_or_default();
        Ok(Document {
            snapshot,
            device: device.to_string(),
            seq,
            epoch,
            at: object.get("at").and_then(Value::as_i64).unwrap_or_default(),
            covers,
            entities: parse_entities(object.get("entities")),
        })
    }
}

// MARK: - device.aks

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceInfo {
    pub name: String,
    pub platform: String,
    pub app: String,
    pub at: i64,
    pub left: bool,
}

impl DeviceInfo {
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(&json!({ "v": 1, "name": self.name, "platform": self.platform, "app": self.app, "at": self.at, "left": self.left })).unwrap_or_default()
    }

    pub fn parse(json: &[u8]) -> Result<DeviceInfo, DocumentError> {
        let root: Value = serde_json::from_slice(json).map_err(|_| DocumentError::Damaged)?;
        let object = root.as_object().ok_or(DocumentError::Damaged)?;
        if object.get("v").and_then(Value::as_i64).is_some_and(|version| version > 1) {
            return Err(DocumentError::Newer);
        }
        let text = |name: &str| object.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
        Ok(DeviceInfo {
            name: text("name"),
            platform: text("platform"),
            app: text("app"),
            at: object.get("at").and_then(Value::as_i64).unwrap_or_default(),
            left: object.get("left").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

/// This device's platform, as `device.aks` names it.
pub const PLATFORM: &str = if cfg!(target_os = "linux") { "linux" } else if cfg!(target_os = "macos") { "macos" } else { "windows" };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_files() {
        assert_eq!(FileName::parse("s-1-0000000042.aks"), Some(FileName::Segment { epoch: 1, seq: 42 }));
        assert_eq!(FileName::parse("snap-12-0000000007.aks"), Some(FileName::Snapshot { epoch: 12, seq: 7 }));
        assert_eq!(FileName::parse("device.aks"), Some(FileName::Device));
        for ignored in ["s-1-42.aks", ".s-1-0000000042.aks.tmp-abcdefgh", "s-1-0000000042 (conflicted copy).aks", "s--0000000001.aks", "x.aks", "s-1-000000004a.aks"] {
            assert_eq!(FileName::parse(ignored), None, "{ignored}");
        }
        assert_eq!(FileName::Segment { epoch: 1, seq: 42 }.name(), "s-1-0000000042.aks");
        assert_eq!(parse_listed("G", ".aktar/sync/G/D1/s-2-0000000001.aks"), Some(("D1".into(), FileName::Segment { epoch: 2, seq: 1 })));
        assert_eq!(parse_listed("G", ".aktar/sync/H/D1/s-2-0000000001.aks"), None);
        assert_eq!(parse_listed("G", ".aktar/sync/G/D1/x/s-2-0000000001.aks"), None);
    }

    #[test]
    fn tells_sync_keys() {
        assert!(is_sync_key(".aktar/sync/sync.json"));
        assert!(is_sync_key(".aktar/sync/"));
        assert!(is_sync_key(".aktar/sync"));
        assert!(!is_sync_key(".aktar/thumbnails/a.webp"));
        assert!(!is_sync_key("a/.aktar/sync/x"));
        assert!(is_hidden_folder(".aktar/"));
        assert!(is_hidden_folder(".aktar/sync/G/"));
        assert!(!is_hidden_folder(".aktar/requests/"));
    }

    #[test]
    fn reads_sync_json_leniently() {
        let header = Header {
            id: "Q2v8Zr4NkT6pWm1XyB7cHd".into(),
            epoch: 1,
            iterations: 600_000,
            salt: vec![1; 16],
            check: "abc".into(),
            created_at: 5,
            changed_at: 6,
        };
        assert_eq!(Header::parse(&header.to_json()).unwrap(), header);
        let mut value: Value = serde_json::from_slice(&header.to_json()).unwrap();
        value["future"] = json!({"x": 1});
        assert_eq!(Header::parse(&serde_json::to_vec(&value).unwrap()).unwrap(), header);
        value["aktarSync"] = 2.into();
        assert_eq!(Header::parse(&serde_json::to_vec(&value).unwrap()), Err(HeaderError::Newer));
        value["aktarSync"] = 1.into();
        for (field, bad) in [("id", json!(5)), ("epoch", json!("1")), ("salt", json!(null)), ("check", json!(1)), ("iterations", json!(1000)), ("kdf", json!("scrypt"))] {
            let mut broken = value.clone();
            broken[field] = bad;
            assert_eq!(Header::parse(&serde_json::to_vec(&broken).unwrap()), Err(HeaderError::Damaged), "{field}");
        }
        assert_eq!(Header::parse(b"not json"), Err(HeaderError::Damaged));
        assert_eq!(Header::parse(&vec![b' '; 17 * 1024]), Err(HeaderError::Damaged));
    }

    #[test]
    fn reads_the_vector_documents() {
        let vectors: Value = serde_json::from_str(super::super::VECTORS_JSON).unwrap();
        let segment = &vectors["envelopes"][0];
        let name = FileName::Segment { epoch: 1, seq: 1 };
        let document = Document::parse(segment["plaintext"].as_str().unwrap().as_bytes(), "B3A1F0C2-7D4E-4E2B-9A55-0C1D2E3F4A5B", name).unwrap();
        assert_eq!(document.entities.len(), 3);
        // Written again, it's the same JSON.
        let written: Value = serde_json::from_slice(&document.to_json()).unwrap();
        let original: Value = serde_json::from_str(segment["plaintext"].as_str().unwrap()).unwrap();
        assert_eq!(written, original);
        // Another device's name, seq or type: damaged.
        assert_eq!(Document::parse(segment["plaintext"].as_str().unwrap().as_bytes(), "OTHER", name), Err(DocumentError::Damaged));
        assert_eq!(
            Document::parse(segment["plaintext"].as_str().unwrap().as_bytes(), "B3A1F0C2-7D4E-4E2B-9A55-0C1D2E3F4A5B", FileName::Segment { epoch: 1, seq: 2 }),
            Err(DocumentError::Damaged)
        );
        let snapshot = &vectors["envelopes"][2];
        let document = Document::parse(snapshot["plaintext"].as_str().unwrap().as_bytes(), "B3A1F0C2-7D4E-4E2B-9A55-0C1D2E3F4A5B", FileName::Snapshot { epoch: 1, seq: 7 }).unwrap();
        assert_eq!(document.covers.get("0F9E8D7C-6B5A-4948-8776-655443322110"), Some(&3));
        let written: Value = serde_json::from_slice(&document.to_json()).unwrap();
        assert_eq!(written, serde_json::from_str::<Value>(snapshot["plaintext"].as_str().unwrap()).unwrap());
        let device = DeviceInfo::parse(vectors["envelopes"][1]["plaintext"].as_str().unwrap().as_bytes()).unwrap();
        assert_eq!(device.platform, "macos");
        assert!(!device.left);
        assert_eq!(Document::parse(br#"{"v":2}"#, "D", name), Err(DocumentError::Newer));
    }
}
