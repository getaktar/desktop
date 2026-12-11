//! What "Check for sensitive info before uploading" looks for (the Mac
//! repo's docs/capture-editor.md, "Sensitive info"): the reference patterns
//! of `docs/sensitive-info-vectors.json` (a copy of the Mac repo's file),
//! their checks (Luhn, mod-97, a JWT's header), the overlap rule and the
//! masking. Pure, so the shared vectors pin it down.
//!
//! Rust's `regex` has no lookaround. The reference patterns only use
//! lookbehind and lookahead for one character on either side, so each is
//! written here as the pattern without them, plus a class the character
//! before the match must not be in (checked by hand, and the search goes
//! on one character later when it is), and a class the character after it
//! must not be in, which the regex consumes as `(?:[^...]|\z)` after a
//! capture group, so the leftmost-first match is the one a backtracking
//! engine would find.

use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

/// What a match is, in the vectors' order (which also breaks ties).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    PrivateKey,
    Jwt,
    AwsAccessKey,
    GithubToken,
    SlackToken,
    StripeKey,
    GoogleApiKey,
    ApiKey,
    LabelledSecret,
    Email,
    Iban,
    Card,
    Phone,
}

#[cfg_attr(not(test), allow(dead_code))]
pub const KINDS: [Kind; 13] = [
    Kind::PrivateKey,
    Kind::Jwt,
    Kind::AwsAccessKey,
    Kind::GithubToken,
    Kind::SlackToken,
    Kind::StripeKey,
    Kind::GoogleApiKey,
    Kind::ApiKey,
    Kind::LabelledSecret,
    Kind::Email,
    Kind::Iban,
    Kind::Card,
    Kind::Phone,
];

impl Kind {
    /// The vectors' name for it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn id(self) -> &'static str {
        match self {
            Kind::PrivateKey => "private-key",
            Kind::Jwt => "jwt",
            Kind::AwsAccessKey => "aws-access-key",
            Kind::GithubToken => "github-token",
            Kind::SlackToken => "slack-token",
            Kind::StripeKey => "stripe-key",
            Kind::GoogleApiKey => "google-api-key",
            Kind::ApiKey => "api-key",
            Kind::LabelledSecret => "labelled-secret",
            Kind::Email => "email",
            Kind::Iban => "iban",
            Kind::Card => "card",
            Kind::Phone => "phone",
        }
    }

    /// How the prompt counts it: every service's key is an API key.
    pub fn group(self) -> Group {
        match self {
            Kind::PrivateKey => Group::PrivateKey,
            Kind::Jwt => Group::Token,
            Kind::AwsAccessKey | Kind::GithubToken | Kind::SlackToken | Kind::StripeKey | Kind::GoogleApiKey | Kind::ApiKey | Kind::LabelledSecret => Group::ApiKey,
            Kind::Email => Group::Email,
            Kind::Iban => Group::Iban,
            Kind::Card => Group::Card,
            Kind::Phone => Group::Phone,
        }
    }
}

/// What the prompt and the notification name, in the order they list them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Group {
    ApiKey,
    Token,
    PrivateKey,
    Email,
    Card,
    Iban,
    Phone,
    /// A PDF's author (docs/checks-and-extras.md, part 1).
    AuthorName,
}

/// A match: byte offsets into the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

type Class = fn(char) -> bool;

struct Pattern {
    kind: Kind,
    regex: Regex,
    /// The character before a match must not be one of these.
    before: Option<Class>,
}

fn alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}
fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
fn word_dash(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}
fn email_before(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}
fn digit_plus(c: char) -> bool {
    c.is_ascii_digit() || c == '+'
}
fn alnum_plus(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '+'
}

fn patterns() -> &'static [Pattern] {
    static PATTERNS: OnceLock<Vec<Pattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        // The body, the class before (lookbehind) and the class after
        // (lookahead) as a negated character class.
        let table: [(Kind, &str, Option<Class>, Option<&str>); 13] = [
            (Kind::PrivateKey, r"-----BEGIN [A-Z ]*PRIVATE KEY-----(?:[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----|[\s\S]*$)", None, None),
            (Kind::Jwt, r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}", Some(word_dash), Some("A-Za-z0-9_-")),
            (Kind::AwsAccessKey, r"(?:AKIA|ASIA)[A-Z0-9]{16}", Some(alnum), Some("A-Za-z0-9")),
            (Kind::GithubToken, r"(?:(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36}|github_pat_[A-Za-z0-9_]{22,})", Some(word), Some("A-Za-z0-9_")),
            (Kind::SlackToken, r"xox[abprs]-[A-Za-z0-9-]{10,}", Some(alnum), Some("A-Za-z0-9-")),
            (Kind::StripeKey, r"(?:sk|rk)_live_[A-Za-z0-9]{16,}", Some(word), Some("A-Za-z0-9")),
            (Kind::GoogleApiKey, r"AIza[A-Za-z0-9_-]{35}", Some(word_dash), Some("A-Za-z0-9_-")),
            (Kind::ApiKey, r"sk-[A-Za-z0-9_-]{20,}", Some(word_dash), Some("A-Za-z0-9_-")),
            // Its value is the inner group (the match's second).
            (
                Kind::LabelledSecret,
                r#"[A-Za-z0-9_]*(?:SECRET|Secret|secret|PASSWORD|Password|password|PASSWD|passwd|TOKEN|Token|token|API_?KEY|Api_?Key|api_?key|apiKey|ACCESS_?KEY|Access_?Key|access_?key|accessKey|PRIVATE_?KEY|Private_?Key|private_?key|privateKey)[A-Za-z0-9_]*["']?[ \t]*[:=][ \t]*["']?([A-Za-z0-9/+=_.~-]{8,})"#,
                Some(word),
                Some("A-Za-z0-9/+=_.~-"),
            ),
            (Kind::Email, r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}", Some(email_before), Some("A-Za-z0-9-")),
            (Kind::Iban, r"[A-Z]{2}[0-9]{2}(?: ?[A-Z0-9]){11,30}", Some(alnum), Some("A-Za-z0-9")),
            (Kind::Card, r"[0-9](?:[ -]?[0-9]){12,18}", Some(digit_plus), Some("0-9")),
            (Kind::Phone, r"\+[0-9](?:[ ()-]{0,2}[0-9]){7,14}", Some(alnum_plus), Some("0-9")),
        ];
        table
            .into_iter()
            .map(|(kind, body, before, after)| {
                let source = match after {
                    Some(class) => format!("({body})(?:[^{class}]|\\z)"),
                    None => format!("({body})"),
                };
                Pattern { kind, regex: Regex::new(&source).expect("a valid pattern"), before }
            })
            .collect()
    })
}

/// Every match of one pattern, before its check: the inner group's range
/// when the pattern has one (a labelled secret's value).
fn raw_matches(pattern: &Pattern, text: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at <= text.len() {
        let Some(captures) = pattern.regex.captures_at(text, at) else { break };
        let Some(body) = captures.get(1) else { break };
        let (start, end) = (body.start(), body.end());
        let refused = pattern.before.is_some_and(|class| text[..start].chars().next_back().is_some_and(class));
        if refused {
            // As a backtracking engine would: the next place to start.
            at = start + text[start..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        found.push(captures.get(2).map_or((start, end), |value| (value.start(), value.end())));
        at = if end > start { end } else { end + text[end..].chars().next().map_or(1, char::len_utf8) };
    }
    found
}

/// The Luhn check over a card number's digits.
fn luhn(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(index, &digit)| {
            if index % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 {
                    doubled - 9
                } else {
                    doubled
                }
            } else {
                digit
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

fn card_valid(text: &str) -> bool {
    let digits: Vec<u32> = text.chars().filter_map(|c| c.to_digit(10)).collect();
    (13..=19).contains(&digits.len()) && luhn(&digits)
}

/// mod-97 over an IBAN without spaces (ISO 13616).
fn iban_valid(compact: &str) -> bool {
    if !(15..=34).contains(&compact.len()) || !compact.is_ascii() {
        return false;
    }
    let (head, rest) = compact.split_at(4);
    let mut remainder: u32 = 0;
    for c in rest.chars().chain(head.chars()) {
        let value = match c {
            '0'..='9' => c as u32 - '0' as u32,
            'A'..='Z' => c as u32 - 'A' as u32 + 10,
            _ => return false,
        };
        let digits = if value >= 10 { 100 } else { 10 };
        remainder = (remainder * digits + value) % 97;
    }
    remainder == 1
}

/// The longest prefix of an IBAN match (shrinking one character at a time
/// from the end) that passes: its end, or None.
fn iban_end(text: &str, start: usize, end: usize) -> Option<usize> {
    let matched = &text[start..end];
    let mut length = matched.len();
    while length > 0 {
        let prefix = &matched[..length];
        if !prefix.ends_with(' ') {
            let compact: String = prefix.chars().filter(|c| *c != ' ').collect();
            if compact.len() < 15 {
                return None;
            }
            if iban_valid(&compact) {
                return Some(start + length);
            }
        }
        length -= 1;
    }
    None
}

/// A JWT's first part decodes to a JSON object with `alg`.
fn jwt_valid(text: &str) -> bool {
    use base64::engine::{general_purpose::GeneralPurpose, general_purpose::GeneralPurposeConfig, DecodePaddingMode};
    use base64::Engine as _;
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent).with_decode_allow_trailing_bits(true),
    );
    let header = text.split('.').next().unwrap_or_default();
    let Ok(decoded) = ENGINE.decode(header) else { return false };
    serde_json::from_slice::<serde_json::Value>(&decoded).ok().and_then(|value| value.as_object().map(|object| object.contains_key("alg"))).unwrap_or(false)
}

fn phone_valid(text: &str) -> bool {
    (8..=15).contains(&text.chars().filter(char::is_ascii_digit).count())
}

/// Everything found in `text`: every pattern, checked, sorted by start
/// (longer first, then by kind), without a match that starts inside an
/// earlier kept one.
pub fn find(text: &str) -> Vec<Match> {
    let mut all = Vec::new();
    for pattern in patterns() {
        for (start, end) in raw_matches(pattern, text) {
            let matched = &text[start..end];
            let end = match pattern.kind {
                Kind::Card if !card_valid(matched) => continue,
                Kind::Jwt if !jwt_valid(matched) => continue,
                Kind::Phone if !phone_valid(matched) => continue,
                Kind::LabelledSecret if !(matched.chars().any(|c| c.is_ascii_alphabetic()) && matched.chars().any(|c| c.is_ascii_digit())) => continue,
                Kind::Iban => match iban_end(text, start, end) {
                    Some(end) => end,
                    None => continue,
                },
                _ => end,
            };
            all.push(Match { kind: pattern.kind, start, end });
        }
    }
    all.sort_by(|a, b| a.start.cmp(&b.start).then((b.end - b.start).cmp(&(a.end - a.start))).then(a.kind.cmp(&b.kind)));
    let mut kept: Vec<Match> = Vec::new();
    for found in all {
        if kept.iter().any(|earlier| found.start >= earlier.start && found.start < earlier.end) {
            continue;
        }
        kept.push(found);
    }
    kept
}

/// The mask character.
pub const BULLET: char = '\u{2022}';

/// A run of up to five words before `:` or `=` (group 1).
pub const LABEL_WORDS: &str = r"([A-Za-z0-9_]+(?: [A-Za-z0-9_]+){1,4})[ \t]*[:=]";
/// The names of a labelled secret.
pub const LABEL_NAMES: &str = "SECRET|Secret|secret|PASSWORD|Password|password|PASSWD|passwd|TOKEN|Token|token|API_?KEY|Api_?Key|api_?key|apiKey|ACCESS_?KEY|Access_?Key|access_?key|accessKey|PRIVATE_?KEY|Private_?Key|private_?key|privateKey";

/// Text read from an image with the spaces of a label joined by `_` when
/// that makes a secret's name (text recognition reads
/// `AWS_SECRET_ACCESS_KEY` as `AWS SECRET ACCESS KEY`). Same length (a
/// space and `_` are one byte each), so offsets in it are offsets in `text`
/// (the vectors' `recognizedText`).
pub fn join_label_words(text: &str) -> String {
    static WORDS: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (words, names) = WORDS.get_or_init(|| (Regex::new(LABEL_WORDS).unwrap(), Regex::new(LABEL_NAMES).unwrap()));
    let mut joined = text.to_string();
    for captures in words.captures_iter(text) {
        let label = captures.get(1).unwrap();
        let replaced = label.as_str().replace(' ', "_");
        if names.is_match(&replaced) {
            joined.replace_range(label.range(), &replaced);
        }
    }
    joined
}

/// One match as the mask shows it: its first 4 characters, then a bullet
/// for every other one (newlines included).
pub fn mask_one(matched: &str) -> String {
    matched.chars().enumerate().map(|(index, c)| if index < 4 { c } else { BULLET }).collect()
}

/// "Mask and Upload": each match masked, the rest as it was.
pub fn mask(text: &str, matches: &[Match]) -> String {
    let mut sorted: Vec<&Match> = matches.iter().collect();
    sorted.sort_by_key(|found| found.start);
    let mut masked = String::with_capacity(text.len());
    let mut at = 0;
    for found in sorted {
        if found.start < at {
            continue;
        }
        masked.push_str(&text[at..found.start]);
        masked.push_str(&mask_one(&text[found.start..found.end]));
        at = found.end;
    }
    masked.push_str(&text[at..]);
    masked
}

/// How many of each group, in the prompt's order.
#[cfg(test)]
pub fn counts(kinds: impl IntoIterator<Item = Kind>) -> Vec<(Group, usize)> {
    let mut counts: std::collections::BTreeMap<Group, usize> = std::collections::BTreeMap::new();
    for kind in kinds {
        *counts.entry(kind.group()).or_default() += 1;
    }
    counts.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS_JSON: &str = include_str!("../../../docs/sensitive-info-vectors.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS_JSON).unwrap()
    }

    #[test]
    fn the_copy_matches_the_mac_repo() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/sensitive-info-vectors.json");
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, VECTORS_JSON, "copy mac/docs/sensitive-info-vectors.json to docs/sensitive-info-vectors.json");
        }
    }

    #[test]
    fn kinds_are_in_the_vectors_order() {
        let vectors = vectors();
        let ids: Vec<&str> = vectors["kinds"].as_array().unwrap().iter().map(|kind| kind.as_str().unwrap()).collect();
        assert_eq!(ids, KINDS.iter().map(|kind| kind.id()).collect::<Vec<_>>());
        // Every reference pattern is one of ours.
        let patterns = vectors["patterns"].as_object().unwrap();
        assert_eq!(patterns.len(), KINDS.len());
        assert!(KINDS.iter().all(|kind| patterns.contains_key(kind.id())));
    }

    #[test]
    fn text_read_from_an_image_has_its_label_words_joined() {
        let vectors = vectors();
        let recognized = &vectors["recognizedText"];
        assert_eq!(recognized["pattern"].as_str().unwrap(), LABEL_WORDS);
        assert_eq!(recognized["names"].as_str().unwrap(), LABEL_NAMES);
        let cases = recognized["cases"].as_array().unwrap();
        assert!(cases.len() > 5);
        for case in cases {
            let text = case["text"].as_str().unwrap();
            assert_eq!(join_label_words(text), case["joined"].as_str().unwrap(), "{text}");
        }
        // What Windows read in device QA: found once joined.
        let line = format!("AWS SECRET ACCESS KEY:{}", "wJalrXUtnFEMI/K7MDENG");
        assert!(find(&line).is_empty());
        assert_eq!(find(&join_label_words(&line)).iter().map(|found| found.kind).collect::<Vec<_>>(), vec![Kind::LabelledSecret]);
    }

    #[test]
    fn every_case_finds_and_masks_what_the_vectors_say() {
        for case in vectors()["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let text: String = case["textParts"].as_array().unwrap().iter().map(|part| part.as_str().unwrap()).collect();
            let found = find(&text);
            // The texts are ASCII: byte offsets are character offsets.
            let got: Vec<(String, usize, usize)> = found.iter().map(|found| (found.kind.id().to_string(), found.start, found.end)).collect();
            let expected: Vec<(String, usize, usize)> = case["expect"]
                .as_array()
                .unwrap()
                .iter()
                .map(|expect| (expect["kind"].as_str().unwrap().to_string(), expect["start"].as_u64().unwrap() as usize, expect["end"].as_u64().unwrap() as usize))
                .collect();
            assert_eq!(got, expected, "{name}");
            assert_eq!(mask(&text, &found), case["masked"].as_str().unwrap(), "{name}");
        }
    }

    #[test]
    fn checks_and_boundaries() {
        assert!(luhn(&[4, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]));
        assert!(iban_valid("GB82WEST12345698765432"));
        assert!(!iban_valid("GB82WEST12345698765433"));
        // A key inside a longer word isn't one.
        assert!(find(&format!("x{}{}", "AKIA", "QWERTYUIOPASDFGH")).is_empty());
        // Non-ASCII around a match: offsets stay on character boundaries.
        let text = format!("ğ {}{} ş", "AKIA", "QWERTYUIOPASDFGH");
        let found = find(&text);
        assert_eq!(found.len(), 1);
        assert_eq!(&text[found[0].start..found[0].end], format!("{}{}", "AKIA", "QWERTYUIOPASDFGH"));
        assert!(mask(&text, &found).starts_with("ğ AKIA•"));
    }

    #[test]
    fn counts_group_the_kinds() {
        let counted = counts([Kind::AwsAccessKey, Kind::ApiKey, Kind::Email, Kind::Jwt]);
        assert_eq!(counted, vec![(Group::ApiKey, 2), (Group::Token, 1), (Group::Email, 1)]);
    }
}
