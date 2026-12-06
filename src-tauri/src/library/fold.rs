//! Folding (the Mac repo's docs/library.md, "Folding"): how tag and
//! collection names, search words and the text found in images are
//! compared, the same on every platform. Unicode NFKD, nonspacing marks
//! (general category Mn) dropped, `ı` mapped to `i`, lowercased without a
//! locale, NFC, then runs of whitespace collapsed to one space and trimmed.
//! "İstanbul", "istanbul" and "ISTANBUL" fold the same; so do "Çalışma"
//! and "calisma". docs/library-fold-vectors.json is the shared test.

use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use icu_properties::props::GeneralCategory;
use icu_properties::CodePointMapData;

/// See the module's documentation.
pub fn fold(text: &str) -> String {
    let composed = fold_keeping_spaces(text);
    composed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `fold` without collapsing whitespace: every whitespace character stays
/// (as itself). For snippets, where positions in a line matter.
fn fold_keeping_spaces(text: &str) -> String {
    let categories = CodePointMapData::<GeneralCategory>::new();
    let stripped: String = DecomposingNormalizerBorrowed::new_nfkd()
        .normalize_iter(text.chars())
        .filter(|character| categories.get(*character) != GeneralCategory::NonspacingMark)
        .map(|character| if character == 'ı' { 'i' } else { character })
        .collect();
    // `str::to_lowercase` rather than per character: a final sigma
    // becomes "ς", as ICU's root lowercasing (Swift's `lowercased()`) does.
    let lowered = stripped.to_lowercase();
    ComposingNormalizerBorrowed::new_nfc().normalize(&lowered).into_owned()
}

/// Where the folded `needle` first appears in `line`, as a range of
/// characters of `line` (not of its folded form): what a snippet shows in
/// bold. Each character is folded on its own, which is the same as folding
/// the line except across characters that compose; None then.
pub fn find_in_line(line: &str, needle: &str) -> Option<(usize, usize)> {
    if needle.is_empty() {
        return None;
    }
    // The folded line, and for each of its bytes the character it came from.
    let mut folded = String::new();
    let mut origin: Vec<usize> = Vec::new();
    for (index, character) in line.chars().enumerate() {
        let piece = if character.is_whitespace() { " ".to_string() } else { fold_keeping_spaces(&character.to_string()) };
        folded.push_str(&piece);
        origin.extend(std::iter::repeat_n(index, piece.len()));
    }
    let start = folded.find(needle)?;
    let end = start + needle.len();
    let first = *origin.get(start)?;
    let last = *origin.get(end - 1)?;
    Some((first, last + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_the_examples_of_the_spec() {
        assert_eq!(fold("İstanbul"), "istanbul");
        assert_eq!(fold("ISTANBUL"), "istanbul");
        assert_eq!(fold("Çalışma"), "calisma");
        assert_eq!(fold("  Bug \t\n Report  "), "bug report");
        assert_eq!(fold("ﬁle"), "file");
        assert_eq!(fold(""), "");
    }

    #[test]
    fn finds_a_match_in_the_original_line() {
        assert_eq!(find_in_line("Fatura Çalışma 4471", "calisma"), Some((7, 14)));
        assert_eq!(find_in_line("INVOICE 4471", "invoice"), Some((0, 7)));
        assert_eq!(find_in_line("nothing", "else"), None);
        assert_eq!(find_in_line("x", ""), None);
    }

    /// The vectors every app checks its folding against.
    #[test]
    fn matches_the_shared_vectors() {
        let vectors: serde_json::Value = serde_json::from_str(super::super::FOLD_VECTORS_JSON).unwrap();
        let list = vectors.get("vectors").unwrap_or(&vectors).as_array().expect("an array of vectors");
        assert!(!list.is_empty());
        for vector in list {
            let (input, folded) = match vector {
                serde_json::Value::Array(pair) => (pair[0].as_str().unwrap(), pair[1].as_str().unwrap()),
                _ => (vector["input"].as_str().unwrap(), vector["folded"].as_str().unwrap()),
            };
            assert_eq!(fold(input), folded, "{input:?}");
        }
    }

    #[test]
    fn vectors_are_the_same_as_the_mac_apps() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/library-fold-vectors.json");
        // Only where the Mac repo sits next to this one.
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, super::super::FOLD_VECTORS_JSON, "copy mac/docs/library-fold-vectors.json to docs/");
        }
    }
}
