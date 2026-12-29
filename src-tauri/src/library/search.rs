//! The search syntax (the Mac repo's docs/library.md, part 2). Plain words
//! are ANDed, folded and matched as substrings of the file name, key,
//! link, note, tag and collection names and the text in images; a quoted
//! phrase matches as one piece. Filters combine with words and each other:
//!
//! ```text
//! tag:bug  tag:"bug report"  -tag:bug  in:design  in:"Q4 launch"
//! is:starred  has:note  has:tag  -has:tag  has:text  type:image
//! dest:r2  dest:"Work S3"  after:2026-11-01  before:2026-12-01  -word
//! ```
//!
//! An unknown `name:value` is a plain word, so `https://...` still works.
//! The terms aren't translated.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use serde::Serialize;

use super::fold;
use super::stats::FileKind;
use super::store::{Group, GroupKind};
use super::text_index::Snippet;
use crate::history::UploadRecord;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filter {
    /// Folded, exact name; `display` is as typed, for "No tag named ...".
    Tag { folded: String, display: String },
    Collection { folded: String, display: String },
    Starred,
    HasNote,
    HasTag,
    HasText,
    Kind(FileKind),
    /// Folded prefix of the destination's name.
    Destination(String),
    /// Upload date, local day: `after` inclusive, `before` exclusive.
    After(NaiveDate),
    Before(NaiveDate),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    /// Folded; a quoted phrase is one word.
    Word(String),
    Filter(Filter),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clause {
    pub term: Term,
    pub negated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub clauses: Vec<Clause>,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.clauses.is_empty()
    }

    /// The folded words that must be found (not negated).
    pub fn positive_words(&self) -> Vec<String> {
        self.clauses
            .iter()
            .filter_map(|clause| match &clause.term {
                Term::Word(word) if !clause.negated => Some(word.clone()),
                _ => None,
            })
            .collect()
    }

    fn words(&self) -> Vec<String> {
        self.clauses
            .iter()
            .filter_map(|clause| match &clause.term {
                Term::Word(word) => Some(word.clone()),
                _ => None,
            })
            .collect()
    }
}

struct Token {
    negated: bool,
    name: Option<String>,
    value: String,
    /// The token as typed, without its quotes: what an unknown
    /// `name:value` searches for.
    raw: String,
}

fn tokens(input: &str) -> Vec<Token> {
    let characters: Vec<char> = input.chars().collect();
    let mut index = 0;
    let mut result = Vec::new();
    let quoted = |index: &mut usize| -> String {
        // At the opening quote: up to the closing one, or the end.
        *index += 1;
        let start = *index;
        while *index < characters.len() && characters[*index] != '"' {
            *index += 1;
        }
        let value: String = characters[start..*index].iter().collect();
        *index += 1;
        value
    };
    loop {
        while index < characters.len() && characters[index].is_whitespace() {
            index += 1;
        }
        if index >= characters.len() {
            break;
        }
        let mut negated = false;
        if characters[index] == '-' && index + 1 < characters.len() && !characters[index + 1].is_whitespace() {
            negated = true;
            index += 1;
        }
        if characters[index] == '"' {
            let value = quoted(&mut index);
            result.push(Token { negated, name: None, raw: value.clone(), value });
            continue;
        }
        let start = index;
        while index < characters.len() && !characters[index].is_whitespace() && characters[index] != ':' && characters[index] != '"' {
            index += 1;
        }
        let head: String = characters[start..index].iter().collect();
        if index < characters.len() && characters[index] == ':' && !head.is_empty() {
            index += 1;
            let value = if index < characters.len() && characters[index] == '"' {
                quoted(&mut index)
            } else {
                let from = index;
                while index < characters.len() && !characters[index].is_whitespace() {
                    index += 1;
                }
                characters[from..index].iter().collect()
            };
            result.push(Token { negated, raw: format!("{head}:{value}"), name: Some(head), value });
            continue;
        }
        // A word, with any quotes inside it kept as they are.
        while index < characters.len() && !characters[index].is_whitespace() {
            index += 1;
        }
        let word: String = characters[start..index].iter().collect();
        result.push(Token { negated, name: None, raw: word.clone(), value: word });
    }
    result
}

fn filter_for(name: &str, value: &str) -> Option<Filter> {
    let value_folded = fold(value);
    let filter = match name.to_ascii_lowercase().as_str() {
        "tag" if !value_folded.is_empty() => Filter::Tag { folded: value_folded, display: value.trim().to_string() },
        "in" if !value_folded.is_empty() => Filter::Collection { folded: value_folded, display: value.trim().to_string() },
        "is" if value_folded == "starred" => Filter::Starred,
        "has" => match value_folded.as_str() {
            "note" => Filter::HasNote,
            "tag" => Filter::HasTag,
            "text" => Filter::HasText,
            _ => return None,
        },
        "type" => Filter::Kind(FileKind::named(&value_folded)?),
        "dest" if !value_folded.is_empty() => Filter::Destination(value_folded),
        "after" => Filter::After(NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d").ok()?),
        "before" => Filter::Before(NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d").ok()?),
        _ => return None,
    };
    Some(filter)
}

/// Reads what was typed into the search field.
pub fn parse(input: &str) -> Query {
    let mut clauses = Vec::new();
    for token in tokens(input) {
        let term = match token.name.as_deref().and_then(|name| filter_for(name, &token.value)) {
            Some(filter) => Term::Filter(filter),
            None => {
                let word = fold(&token.raw);
                if word.is_empty() {
                    continue;
                }
                Term::Word(word)
            }
        };
        clauses.push(Clause { term, negated: token.negated });
    }
    Query { clauses }
}

/// What a search needs besides the records.
pub struct Context<'a> {
    pub tags: &'a [Group],
    pub collections: &'a [Group],
    /// Per folded word, the uploads whose image text contains it.
    pub text_matches: HashMap<String, HashSet<String>>,
    /// Uploads with text found in them (`has:text`).
    pub with_text: HashSet<String>,
    /// The local day of a Unix millisecond time.
    pub local_day: &'a dyn Fn(i64) -> NaiveDate,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    /// The matching uploads, in the records' order.
    pub ids: Vec<String>,
    /// Uploads that matched a word only by the text in the image.
    pub text_only: Vec<String>,
    /// `tag:` named a tag that doesn't exist: nothing matches.
    pub unknown_tag: Option<String>,
    pub unknown_collection: Option<String>,
}

/// The upload's searchable text, folded: name, key, link, note, its tags'
/// and collections' names.
fn haystack(record: &UploadRecord, names: &HashMap<&str, &str>) -> String {
    let mut parts = vec![fold(&record.local_filename), fold(&record.object_key), fold(&record.public_url)];
    if let Some(note) = &record.note {
        parts.push(fold(note));
    }
    for id in record.tag_ids.iter().chain(&record.collection_ids) {
        if let Some(name) = names.get(id.as_str()) {
            parts.push((*name).to_string());
        }
    }
    parts.join("\u{1}")
}

/// Runs a query over `records`.
pub fn evaluate(query: &Query, records: &[UploadRecord], context: &Context) -> Outcome {
    let mut outcome = Outcome::default();
    if query.is_empty() {
        outcome.ids = records.iter().map(|record| record.id.clone()).collect();
        return outcome;
    }
    let find = |groups: &[Group], folded: &str| groups.iter().find(|group| group.folded_name == folded).map(|group| group.id.clone());
    // Resolved names of tag: and in: filters; an unknown one in a positive
    // filter matches nothing.
    let mut resolved: HashMap<(GroupKind, String), Option<String>> = HashMap::new();
    for clause in &query.clauses {
        match &clause.term {
            Term::Filter(Filter::Tag { folded, display }) => {
                let id = find(context.tags, folded);
                if id.is_none() && !clause.negated {
                    outcome.unknown_tag = Some(display.clone());
                }
                resolved.insert((GroupKind::Tag, folded.clone()), id);
            }
            Term::Filter(Filter::Collection { folded, display }) => {
                let id = find(context.collections, folded);
                if id.is_none() && !clause.negated {
                    outcome.unknown_collection = Some(display.clone());
                }
                resolved.insert((GroupKind::Collection, folded.clone()), id);
            }
            _ => {}
        }
    }
    if outcome.unknown_tag.is_some() || outcome.unknown_collection.is_some() {
        return outcome;
    }
    let names: HashMap<&str, &str> =
        context.tags.iter().chain(context.collections).map(|group| (group.id.as_str(), group.folded_name.as_str())).collect();
    let empty = HashSet::new();
    // Folding each upload's names, link and note is most of the work, and
    // only words are looked for in it.
    let has_words = query.clauses.iter().any(|clause| matches!(clause.term, Term::Word(_)));
    for record in records {
        let haystack = if has_words { haystack(record, &names) } else { String::new() };
        let mut only_by_text = false;
        let matches = query.clauses.iter().all(|clause| {
            let found = match &clause.term {
                Term::Word(word) => {
                    let in_fields = haystack.contains(word.as_str());
                    let in_text = context.text_matches.get(word).unwrap_or(&empty).contains(&record.id);
                    if !in_fields && in_text && !clause.negated {
                        only_by_text = true;
                    }
                    in_fields || in_text
                }
                Term::Filter(filter) => match filter {
                    Filter::Tag { folded, .. } => {
                        resolved.get(&(GroupKind::Tag, folded.clone())).cloned().flatten().is_some_and(|id| record.tag_ids.contains(&id))
                    }
                    Filter::Collection { folded, .. } => resolved
                        .get(&(GroupKind::Collection, folded.clone()))
                        .cloned()
                        .flatten()
                        .is_some_and(|id| record.collection_ids.contains(&id)),
                    Filter::Starred => record.starred_at.is_some(),
                    Filter::HasNote => record.note.as_deref().is_some_and(|note| !note.trim().is_empty()),
                    Filter::HasTag => !record.tag_ids.is_empty(),
                    Filter::HasText => context.with_text.contains(&record.id),
                    Filter::Kind(kind) => FileKind::of(&record.mime_type, &record.local_filename) == *kind,
                    Filter::Destination(prefix) => fold(&record.destination_name).starts_with(prefix.as_str()),
                    Filter::After(day) => (context.local_day)(record.created_at) >= *day,
                    Filter::Before(day) => (context.local_day)(record.created_at) < *day,
                },
            };
            found != clause.negated
        });
        if matches {
            outcome.ids.push(record.id.clone());
            if only_by_text {
                outcome.text_only.push(record.id.clone());
            }
        }
    }
    outcome
}

/// A search's result for the windows: the ids, and the line of image text
/// that matched for rows found only by it.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    #[serde(flatten)]
    pub outcome: Outcome,
    pub snippets: HashMap<String, Snippet>,
}

/// Searches `records` (the history, or a filtered part of it) with what was
/// typed, against the library and the text index of `core`.
pub fn search(core: &crate::core::SharedCore, input: &str, records: &[UploadRecord]) -> SearchResult {
    let query = parse(input);
    let library = core.history.library();
    let index = core.history.text_index();
    let tags = library.groups(GroupKind::Tag);
    let collections = library.groups(GroupKind::Collection);
    let text_matches = query.words().into_iter().map(|word| (word.clone(), index.matching(&word))).collect();
    let needs_text = query.clauses.iter().any(|clause| clause.term == Term::Filter(Filter::HasText));
    let local_day = |millis: i64| local_day(millis);
    let context = Context {
        tags: &tags,
        collections: &collections,
        text_matches,
        with_text: if needs_text { index.with_text() } else { HashSet::new() },
        local_day: &local_day,
    };
    let outcome = evaluate(&query, records, &context);
    let words = query.positive_words();
    let snippets = outcome
        .text_only
        .iter()
        .filter_map(|id| {
            let text = index.text(id)?;
            Some((id.clone(), super::text_index::snippet(&text, &words)?))
        })
        .collect();
    SearchResult { outcome, snippets }
}

pub fn local_day(millis: i64) -> NaiveDate {
    chrono::DateTime::from_timestamp_millis(millis).unwrap_or_default().with_timezone(&chrono::Local).date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str) -> Clause {
        Clause { term: Term::Word(text.into()), negated: false }
    }

    fn filter(filter: Filter, negated: bool) -> Clause {
        Clause { term: Term::Filter(filter), negated }
    }

    #[test]
    fn parses_each_term() {
        assert_eq!(parse("").clauses, vec![]);
        assert_eq!(parse("   ").clauses, vec![]);
        assert_eq!(parse("Invoice  4471").clauses, vec![word("invoice"), word("4471")]);
        assert_eq!(parse("\"Build  Failed\"").clauses, vec![word("build failed")]);
        assert_eq!(parse("\"unclosed phrase").clauses, vec![word("unclosed phrase")]);
        assert_eq!(parse("-draft").clauses, vec![Clause { term: Term::Word("draft".into()), negated: true }]);
        assert_eq!(
            parse("tag:Bug tag:\"Bug Report\" -tag:wip").clauses,
            vec![
                filter(Filter::Tag { folded: "bug".into(), display: "Bug".into() }, false),
                filter(Filter::Tag { folded: "bug report".into(), display: "Bug Report".into() }, false),
                filter(Filter::Tag { folded: "wip".into(), display: "wip".into() }, true),
            ]
        );
        assert_eq!(parse("in:\"Q4 launch\"").clauses, vec![filter(Filter::Collection { folded: "q4 launch".into(), display: "Q4 launch".into() }, false)]);
        assert_eq!(parse("is:starred has:note -has:tag has:text").clauses, vec![
            filter(Filter::Starred, false),
            filter(Filter::HasNote, false),
            filter(Filter::HasTag, true),
            filter(Filter::HasText, false)
        ]);
        assert_eq!(parse("type:image type:PDF").clauses, vec![filter(Filter::Kind(FileKind::Image), false), filter(Filter::Kind(FileKind::Pdf), false)]);
        assert_eq!(parse("dest:\"Work S3\"").clauses, vec![filter(Filter::Destination("work s3".into()), false)]);
        assert_eq!(parse("after:2026-11-01 before:2026-12-01").clauses, vec![
            filter(Filter::After(NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()), false),
            filter(Filter::Before(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()), false)
        ]);
    }

    #[test]
    fn unknown_names_are_plain_words() {
        assert_eq!(parse("https://img.example.com/a.png").clauses, vec![word("https://img.example.com/a.png")]);
        assert_eq!(parse("is:pinned").clauses, vec![word("is:pinned")]);
        assert_eq!(parse("type:spreadsheet").clauses, vec![word("type:spreadsheet")]);
        assert_eq!(parse("after:soon").clauses, vec![word("after:soon")]);
        assert_eq!(parse("tag:").clauses, vec![word("tag:")]);
        assert_eq!(parse("note:\"two words\"").clauses, vec![word("note:two words")]);
    }

    fn group(kind: GroupKind, id: &str, name: &str) -> Group {
        Group { id: id.into(), kind, name: name.into(), folded_name: fold(name), color: None, created_at: 0, updated_at: 0, count: 0 }
    }

    fn records() -> Vec<UploadRecord> {
        let mut a = crate::history::test_record("Invoice-4471.png", "image/png");
        a.id = "A".into();
        a.tag_ids = vec!["T1".into()];
        a.starred_at = Some(5);
        a.note = Some("Çalışma notes".into());
        a.created_at = 1_000;
        let mut b = crate::history::test_record("clip.mp4", "video/mp4");
        b.id = "B".into();
        b.collection_ids = vec!["C1".into()];
        b.destination_name = "Work S3".into();
        b.created_at = 2_000;
        let mut c = crate::history::test_record("screenshot.png", "image/png");
        c.id = "C".into();
        c.created_at = 3_000;
        vec![a, b, c]
    }

    fn run(input: &str) -> Outcome {
        let tags = vec![group(GroupKind::Tag, "T1", "Bug Report")];
        let collections = vec![group(GroupKind::Collection, "C1", "Q4 Launch")];
        let query = parse(input);
        let text_matches = query
            .words()
            .into_iter()
            .map(|word| {
                let ids = if "receipt total 4471".contains(&word) { HashSet::from(["C".to_string()]) } else { HashSet::new() };
                (word, ids)
            })
            .collect();
        // Day 1 is before 2_000 ms, day 2 from there.
        let day = |millis: i64| NaiveDate::from_ymd_opt(2026, 11, if millis < 2_000 { 1 } else { 2 }).unwrap();
        let context = Context { tags: &tags, collections: &collections, text_matches, with_text: HashSet::from(["C".to_string()]), local_day: &day };
        evaluate(&query, &records(), &context)
    }

    fn ids(outcome: &Outcome) -> Vec<&str> {
        outcome.ids.iter().map(String::as_str).collect()
    }

    #[test]
    fn matches_words_and_filters() {
        assert_eq!(ids(&run("")), ["A", "B", "C"]);
        assert_eq!(ids(&run("invoice")), ["A"]);
        // Notes, tag names and collection names are searched by words.
        assert_eq!(ids(&run("calisma")), ["A"]);
        assert_eq!(ids(&run("bug")), ["A"]);
        assert_eq!(ids(&run("launch")), ["B"]);
        assert_eq!(ids(&run("tag:\"bug report\"")), ["A"]);
        assert_eq!(ids(&run("-tag:\"bug report\"")), ["B", "C"]);
        assert_eq!(ids(&run("in:\"q4 launch\"")), ["B"]);
        assert_eq!(ids(&run("is:starred")), ["A"]);
        assert_eq!(ids(&run("-is:starred")), ["B", "C"]);
        assert_eq!(ids(&run("has:note")), ["A"]);
        assert_eq!(ids(&run("has:tag")), ["A"]);
        assert_eq!(ids(&run("-has:tag")), ["B", "C"]);
        assert_eq!(ids(&run("has:text")), ["C"]);
        assert_eq!(ids(&run("type:video")), ["B"]);
        assert_eq!(ids(&run("type:image -invoice")), ["C"]);
        assert_eq!(ids(&run("dest:work")), ["B"]);
        assert_eq!(ids(&run("dest:s3")), Vec::<&str>::new());
        assert_eq!(ids(&run("after:2026-11-02")), ["B", "C"]);
        assert_eq!(ids(&run("before:2026-11-02")), ["A"]);
        // Only filters, and words with filters, all ANDed.
        assert_eq!(ids(&run("type:image is:starred")), ["A"]);
        assert_eq!(ids(&run("png -screenshot")), ["A"]);
    }

    #[test]
    fn image_text_matches_are_marked() {
        let outcome = run("4471");
        assert_eq!(ids(&outcome), ["A", "C"]);
        // A by its name, C only by the text in the image.
        assert_eq!(outcome.text_only, vec!["C".to_string()]);
        let outcome = run("receipt");
        assert_eq!(ids(&outcome), ["C"]);
        assert_eq!(outcome.text_only, vec!["C".to_string()]);
        assert_eq!(ids(&run("-receipt")), ["A", "B"]);
    }

    #[test]
    fn an_unknown_tag_matches_nothing() {
        let outcome = run("tag:nope invoice");
        assert!(outcome.ids.is_empty());
        assert_eq!(outcome.unknown_tag.as_deref(), Some("nope"));
        let outcome = run("in:nowhere");
        assert_eq!(outcome.unknown_collection.as_deref(), Some("nowhere"));
        // Not having an unknown tag is true of everything.
        assert_eq!(ids(&run("-tag:nope")), ["A", "B", "C"]);
    }
}
