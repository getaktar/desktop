//! The merge (docs/history-sync.md, "Merging"): entities made of parts,
//! each part last writer wins on its stamp `(u, d)`, and a `deleted` part
//! removes the entity for good. Commutative, associative and idempotent.
//! Also the first sync's dedupe. `apply`, `toEntities` and `dedupe` in the
//! Mac repo's docs/sync/test.mjs are the reference.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};

/// The part that removes an entity.
pub const DELETED: &str = "deleted";

/// One last-writer-wins unit: when (`u`, hybrid clock milliseconds), who
/// (`d`, a device id) and the value (absent for a `deleted` with nothing
/// to say), kept raw so fields this version doesn't know survive.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub u: i64,
    pub d: String,
    pub v: Option<Value>,
}

impl Part {
    pub fn new(u: i64, d: &str, v: Option<Value>) -> Self {
        Self { u, d: d.to_string(), v }
    }

    /// `self` beats `other`: a later `u`, then the greater device id.
    pub fn beats(&self, other: &Part) -> bool {
        stamp_beats(self.u, &self.d, other.u, &other.d)
    }

    /// A part as JSON; `None` when it has no numeric `u` or string `d`.
    pub fn from_json(value: &Value) -> Option<Part> {
        let object = value.as_object()?;
        let u = object.get("u").and_then(number)?;
        let d = object.get("d")?.as_str()?.to_string();
        Some(Part { u, d, v: object.get("v").cloned() })
    }

    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("u".into(), self.u.into());
        object.insert("d".into(), self.d.clone().into());
        if let Some(v) = &self.v {
            object.insert("v".into(), v.clone());
        }
        Value::Object(object)
    }
}

/// A JSON number as whole milliseconds.
fn number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().filter(|number| number.is_finite()).map(|number| number as i64))
}

pub fn stamp_beats(u: i64, d: &str, other_u: i64, other_d: &str) -> bool {
    u > other_u || (u == other_u && d > other_d)
}

/// Record and destination ids as uppercase UUIDs where they parse as one,
/// else as they are.
pub fn normalized_id(entity_type: &str, id: &str) -> String {
    if matches!(entity_type, "record" | "destination") {
        if let Ok(uuid) = uuid::Uuid::parse_str(id) {
            return uuid.hyphenated().to_string().to_uppercase();
        }
    }
    id.to_string()
}

/// An entity as read from a file: its type, id and parts. Unreadable
/// parts are already left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub entity_type: String,
    pub id: String,
    pub parts: BTreeMap<String, Part>,
}

/// A file's `entities`, read leniently: an entity without a string id and
/// a part without a numeric `u` or a string `d` are skipped; unknown types
/// and parts are kept.
pub fn parse_entities(value: Option<&Value>) -> Vec<Entity> {
    let mut entities = Vec::new();
    let Some(types) = value.and_then(Value::as_object) else { return entities };
    for (entity_type, list) in types {
        let Some(list) = list.as_array() else { continue };
        for entity in list {
            let Some(id) = entity.get("id").and_then(Value::as_str) else { continue };
            let mut parts = BTreeMap::new();
            if let Some(raw_parts) = entity.get("parts").and_then(Value::as_object) {
                for (name, raw) in raw_parts {
                    if let Some(part) = Part::from_json(raw) {
                        parts.insert(name.clone(), part);
                    }
                }
            }
            entities.push(Entity { entity_type: entity_type.clone(), id: normalized_id(entity_type, id), parts });
        }
    }
    entities
}

/// Entities as a file's `entities` object: types and ids sorted, parts
/// by name.
pub fn entities_json<'a>(entities: impl IntoIterator<Item = &'a Entity>) -> Value {
    let mut by_type: BTreeMap<&str, BTreeMap<&str, &Entity>> = BTreeMap::new();
    for entity in entities {
        by_type.entry(&entity.entity_type).or_default().insert(&entity.id, entity);
    }
    let mut object = Map::new();
    for (entity_type, list) in by_type {
        let list: Vec<Value> = list
            .values()
            .map(|entity| {
                let parts: Map<String, Value> = entity.parts.iter().map(|(name, part)| (name.clone(), part.to_json())).collect();
                serde_json::json!({ "id": entity.id, "parts": parts })
            })
            .collect();
        object.insert(entity_type.to_string(), Value::Array(list));
    }
    Value::Object(object)
}

/// Everything known, in memory: for the vectors, snapshots and the dedupe.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub entities: BTreeMap<(String, String), BTreeMap<String, Part>>,
}

impl State {
    /// Merges `entities` in. Returns the `(type, id, part)`s that changed.
    pub fn apply(&mut self, entities: &[Entity]) -> Vec<(String, String, String)> {
        let mut changed = Vec::new();
        for entity in entities {
            let have = self.entities.entry((entity.entity_type.clone(), entity.id.clone())).or_default();
            for (name, part) in &entity.parts {
                if have.get(name).is_none_or(|current| part.beats(current)) {
                    have.insert(name.clone(), part.clone());
                    changed.push((entity.entity_type.clone(), entity.id.clone(), name.clone()));
                }
            }
            // Remove wins.
            if let Some(deleted) = have.get(DELETED).cloned() {
                have.retain(|name, _| name == DELETED);
                have.insert(DELETED.into(), deleted);
            }
        }
        changed
    }

    #[cfg(test)]
    pub fn to_entities(&self) -> Vec<Entity> {
        self.entities
            .iter()
            .map(|((entity_type, id), parts)| Entity { entity_type: entity_type.clone(), id: id.clone(), parts: parts.clone() })
            .collect()
    }

    #[cfg(test)]
    pub fn to_json(&self) -> Value {
        entities_json(&self.to_entities())
    }

    /// The first sync's dedupe: alive records (no `deleted`, no
    /// `remoteDeletedAt`) on the same destination (same id, or the same
    /// fingerprint in the destination directory) with the same `objectKey`
    /// are one upload. The smallest id survives and takes the others'
    /// parts where they win; the others get `deleted` with `mergedInto`,
    /// stamped `(u, d)`. Returns `(merged, survivor)` pairs.
    pub fn dedupe(&mut self, u: i64, d: &str) -> Vec<(String, String)> {
        let mut fingerprints: HashMap<String, String> = HashMap::new();
        for ((entity_type, id), parts) in &self.entities {
            if entity_type != "destination" {
                continue;
            }
            if let Some(fp) = parts.get("info").and_then(|part| part.v.as_ref()).and_then(|v| v.get("fp")).and_then(Value::as_str).filter(|fp| !fp.is_empty()) {
                fingerprints.insert(id.clone(), fp.to_string());
            }
        }
        let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for ((entity_type, id), parts) in &self.entities {
            if entity_type != "record" || parts.contains_key(DELETED) {
                continue;
            }
            let Some(file) = parts.get("file").and_then(|part| part.v.as_ref()) else { continue };
            if file.get("remoteDeletedAt").is_some_and(|value| !value.is_null()) {
                continue;
            }
            let destination = file.get("destinationID").and_then(Value::as_str).unwrap_or_default();
            let destination = normalized_id("destination", destination);
            let place = fingerprints.get(&destination).cloned().unwrap_or_else(|| format!("id:{destination}"));
            let key = file.get("objectKey").and_then(Value::as_str).unwrap_or_default().to_string();
            groups.entry((place, key)).or_default().push(id.clone());
        }
        let mut merged = Vec::new();
        for mut group in groups.into_values() {
            if group.len() < 2 {
                continue;
            }
            group.sort();
            let survivor = group[0].clone();
            for other in &group[1..] {
                let other_parts = self.entities.remove(&("record".to_string(), other.clone())).unwrap_or_default();
                let survivor_parts = self.entities.entry(("record".to_string(), survivor.clone())).or_default();
                for (name, part) in other_parts {
                    if survivor_parts.get(&name).is_none_or(|current| part.beats(current)) {
                        survivor_parts.insert(name, part);
                    }
                }
                let tombstone = Part::new(u, d, Some(serde_json::json!({ "mergedInto": survivor })));
                self.entities.insert(("record".to_string(), other.clone()), BTreeMap::from([(DELETED.to_string(), tombstone)]));
                merged.push((other.clone(), survivor.clone()));
            }
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_of(inputs: &[&Value]) -> State {
        let mut state = State::default();
        for input in inputs {
            state.apply(&parse_entities(Some(input)));
        }
        state
    }

    #[test]
    fn merges_the_vector_cases_in_any_order_and_twice() {
        let vectors: Value = serde_json::from_str(super::super::VECTORS_JSON).unwrap();
        for case in vectors["merge"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let inputs: Vec<&Value> = case["inputs"].as_array().unwrap().iter().collect();
            let expected = &case["expected"];
            assert_eq!(state_of(&inputs).to_json(), *expected, "{name}");
            let reversed: Vec<&Value> = inputs.iter().rev().copied().collect();
            assert_eq!(state_of(&reversed).to_json(), *expected, "{name}, reversed");
            let twice: Vec<&Value> = inputs.iter().chain(inputs.iter()).copied().collect();
            assert_eq!(state_of(&twice).to_json(), *expected, "{name}, twice");
        }
    }

    #[test]
    fn dedupes_like_the_vector() {
        let vectors: Value = serde_json::from_str(super::super::VECTORS_JSON).unwrap();
        let dedupe = &vectors["dedupe"];
        let mut state = state_of(&[&dedupe["input"]]);
        let by = &dedupe["by"];
        let merged = state.dedupe(by["u"].as_i64().unwrap(), by["d"].as_str().unwrap());
        assert_eq!(merged, vec![("E2".to_string(), "E1".to_string())]);
        assert_eq!(state.to_json(), dedupe["expected"]);
        // Running it again changes nothing.
        let before = state.clone();
        assert!(state.dedupe(5000, "X").is_empty());
        assert_eq!(state, before);
    }

    #[test]
    fn reads_leniently() {
        let raw = serde_json::json!({
            "record": [
                { "id": "6f1c2b3a-4d5e-4f60-8172-93a4b5c6d7e8", "parts": { "star": { "u": 1.0, "d": "A", "v": true }, "bad": { "u": "x", "d": "A" } } },
                { "parts": {} },
                { "id": 7 }
            ],
            "membership": [ { "id": "tag:a:b", "parts": { "state": { "u": 1, "d": "A", "v": { "removed": false } } } } ],
            "odd": "not a list"
        });
        let entities = parse_entities(Some(&raw));
        assert_eq!(entities.len(), 2);
        let record = entities.iter().find(|entity| entity.entity_type == "record").unwrap();
        assert_eq!(record.id, "6F1C2B3A-4D5E-4F60-8172-93A4B5C6D7E8");
        assert_eq!(record.parts.keys().collect::<Vec<_>>(), vec!["star"]);
        let membership = entities.iter().find(|entity| entity.entity_type == "membership").unwrap();
        assert_eq!(membership.id, "tag:a:b");
        assert!(parse_entities(None).is_empty());
    }
}
