//! The WebVTT writer and reader (the Mac repo's docs/local-transcripts.md
//! and `Transcripts/Transcript.swift`). The writer follows the rules in
//! docs/transcript-vtt-vectors.json byte for byte, as every platform does.

pub const CONTENT_TYPE: &str = "text/vtt; charset=utf-8";
pub const MAX_LINE_LENGTH: usize = 42;
pub const MAX_CUE_SECONDS: f64 = 7.0;

/// A stretch of speech from the engine: its time and what was said.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// One caption as the file has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    /// Its lines, unescaped.
    pub lines: Vec<String>,
}

impl Cue {
    pub fn text(&self) -> String {
        self.lines.join(" ")
    }
}

/// Unicode code points, as the vectors count.
fn length(text: &str) -> usize {
    text.chars().count()
}

/// Greedy lines of at most 42 code points; a longer word stays whole on a
/// line of its own.
fn wrap(words: &[&str]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in words {
        if current.is_empty() {
            current = word.to_string();
        } else if length(&current) + 1 + length(word) <= MAX_LINE_LENGTH {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::replace(&mut current, word.to_string()));
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// The cues of the segments, in order.
pub fn cues(segments: &[Segment]) -> Vec<Cue> {
    let mut cues = Vec::new();
    for segment in segments {
        let words: Vec<&str> = segment.text.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let lines = wrap(&words);
        let total = words.iter().map(|word| length(word)).sum::<usize>() + words.len() - 1;
        let duration = segment.end - segment.start;
        let groups: Vec<&[String]> = lines.chunks(2).collect();
        let mut starts = Vec::with_capacity(groups.len());
        let mut before = 0;
        for group in &groups {
            starts.push(segment.start + duration * before as f64 / total as f64);
            before += length(&group.join(" ")) + 1;
        }
        for (number, group) in groups.iter().enumerate() {
            let start = starts[number];
            let end = starts.get(number + 1).copied().unwrap_or(segment.end);
            let cue_length = end - start;
            if group.len() == 2 && cue_length > MAX_CUE_SECONDS {
                let text_length = length(&group.join(" "));
                let middle = start + cue_length * (length(&group[0]) + 1) as f64 / (text_length + 1) as f64;
                cues.push(Cue { start, end: middle, lines: vec![group[0].clone()] });
                cues.push(Cue { start: middle, end, lines: vec![group[1].clone()] });
            } else {
                cues.push(Cue { start, end, lines: group.to_vec() });
            }
        }
    }
    cues
}

/// The file: `WEBVTT`, a blank line, the cues separated by blank lines, a
/// final newline.
pub fn write(segments: &[Segment]) -> String {
    write_cues(&cues(segments))
}

/// A WebVTT file of these cues, as `write` makes it.
pub fn write_cues(cues: &[Cue]) -> String {
    if cues.is_empty() {
        return "WEBVTT\n".into();
    }
    let body: Vec<String> = cues
        .iter()
        .map(|cue| format!("{} --> {}\n{}", timestamp(cue.start), timestamp(cue.end), cue.lines.iter().map(|line| escape(line)).collect::<Vec<_>>().join("\n")))
        .collect();
    format!("WEBVTT\n\n{}\n", body.join("\n\n"))
}

/// The cues with their text fixed by hand (Show Transcript's editing):
/// `texts` has one per cue, rewrapped like the writer does; a cue whose
/// text was cleared goes. None when the counts don't match.
pub fn edited(cues: &[Cue], texts: &[String]) -> Option<Vec<Cue>> {
    if cues.len() != texts.len() {
        return None;
    }
    Some(
        cues.iter()
            .zip(texts)
            .filter_map(|(cue, text)| {
                let words: Vec<&str> = text.split_whitespace().collect();
                if words.is_empty() {
                    return None;
                }
                let lines = if text.split_whitespace().eq(cue.text().split_whitespace()) { cue.lines.clone() } else { wrap(&words) };
                Some(Cue { start: cue.start, end: cue.end, lines })
            })
            .collect(),
    )
}

/// SubRip: numbered cues, a comma before the milliseconds.
pub fn srt(cues: &[Cue]) -> String {
    let stamp = |seconds: f64| timestamp(seconds).replace('.', ",");
    let mut text = cues
        .iter()
        .enumerate()
        .map(|(number, cue)| format!("{}\n{} --> {}\n{}", number + 1, stamp(cue.start), stamp(cue.end), cue.lines.join("\n")))
        .collect::<Vec<_>>()
        .join("\n\n");
    text.push('\n');
    text
}

/// `HH:MM:SS.mmm`, milliseconds rounded half up.
pub fn timestamp(seconds: f64) -> String {
    let total = (seconds.max(0.0) * 1000.0 + 0.5).floor() as i64;
    format!("{:02}:{:02}:{:02}.{:03}", total / 3_600_000, (total / 60_000) % 60, (total / 1000) % 60, total % 1000)
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", "\u{a0}").replace("&amp;", "&")
}

/// The cues of a WebVTT file (Aktar's own or another app's): identifiers,
/// settings after the times, NOTE and STYLE blocks are skipped.
pub fn parse(vtt: &str) -> Vec<Cue> {
    let normalized = vtt.replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block.split('\n').filter(|line| !line.is_empty()).collect();
        let Some(time_index) = lines.iter().position(|line| line.contains("-->")) else { continue };
        let parts: Vec<&str> = lines[time_index].split("-->").collect();
        if parts.len() != 2 {
            continue;
        }
        let (Some(start), Some(end)) = (seconds(parts[0]), parts[1].split_whitespace().next().and_then(seconds)) else { continue };
        let text: Vec<String> = lines[time_index + 1..].iter().map(|line| unescape(line)).collect();
        if !text.is_empty() {
            cues.push(Cue { start, end, lines: text });
        }
    }
    cues
}

/// `HH:MM:SS.mmm` or `MM:SS.mmm` in seconds.
fn seconds(raw: &str) -> Option<f64> {
    let parts: Vec<&str> = raw.trim().split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    let last: f64 = parts.last()?.parse().ok()?;
    let mut total = 0.0;
    for part in &parts[..parts.len() - 1] {
        total = total * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(total * 60.0 + last)
}

/// The transcript as text for the index: the cues' text, one per line.
pub fn plain_text(cues: &[Cue]) -> String {
    cues.iter().map(Cue::text).collect::<Vec<_>>().join("\n")
}

/// Show Transcript's Copy and Save As .txt: `[HH:MM:SS] text` per cue.
pub fn timestamped_text(cues: &[Cue]) -> String {
    let mut text: String = cues.iter().map(|cue| format!("[{}] {}", &timestamp(cue.start)[..8], cue.text())).collect::<Vec<_>>().join("\n");
    if !cues.is_empty() {
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS_JSON: &str = include_str!("../../../docs/transcript-vtt-vectors.json");

    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        segments: Vec<Segment>,
        vtt: String,
    }

    #[derive(serde::Deserialize)]
    struct Vectors {
        cases: Vec<Case>,
    }

    #[test]
    fn writes_the_shared_vectors() {
        let vectors: Vectors = serde_json::from_str(VECTORS_JSON).unwrap();
        assert!(vectors.cases.len() >= 9);
        for case in vectors.cases {
            assert_eq!(write(&case.segments), case.vtt, "{}", case.name);
            // And reads back to the same text.
            let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
            let read = plain_text(&parse(&case.vtt)).replace('\n', " ");
            let written: Vec<String> = case.segments.iter().map(|segment| words(&segment.text)).filter(|text| !text.is_empty()).collect();
            assert_eq!(words(&read), written.join(" "), "{}", case.name);
        }
    }

    #[test]
    fn timestamps_and_escaping() {
        assert_eq!(timestamp(0.0), "00:00:00.000");
        assert_eq!(timestamp(3661.5), "01:01:01.500");
        assert_eq!(timestamp(1.0004), "00:00:01.000");
        assert_eq!(timestamp(1.0005), "00:00:01.001");
        assert_eq!(timestamp(-3.0), "00:00:00.000");
        assert_eq!(escape("a --> b & <c>"), "a --&gt; b &amp; &lt;c&gt;");
        assert_eq!(write(&[]), "WEBVTT\n");
    }

    #[test]
    fn reads_other_apps_files() {
        let vtt = "WEBVTT\r\n\r\nNOTE a comment\r\n\r\n1\r\n00:01.000 --> 00:02.500 align:start\r\nHi &amp; bye\r\n\r\nSTYLE\r\n::cue {}\r\n";
        let cues = parse(vtt);
        assert_eq!(cues, vec![Cue { start: 1.0, end: 2.5, lines: vec!["Hi & bye".into()] }]);
        assert_eq!(timestamped_text(&cues), "[00:00:01] Hi & bye\n");
        assert_eq!(timestamped_text(&[]), "");
    }

    #[test]
    fn edits_rewrap_and_drop_cleared_cues() {
        let cues = parse("WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nhello there\n\n00:00:02.000 --> 00:00:04.500\nsecond\n");
        assert_eq!(edited(&cues, &["hello".into()]), None);
        let fixed = edited(&cues, &["  hello   there ".into(), "".into()]).unwrap();
        assert_eq!(fixed.len(), 1);
        assert_eq!(fixed[0].lines, vec!["hello there".to_string()]);
        let changed = edited(&cues, &["hi & bye".into(), "second".into()]).unwrap();
        assert_eq!(write_cues(&changed), "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nhi &amp; bye\n\n00:00:02.000 --> 00:00:04.500\nsecond\n");
        assert_eq!(srt(&changed), "1\n00:00:00,000 --> 00:00:02,000\nhi & bye\n\n2\n00:00:02,000 --> 00:00:04,500\nsecond\n");
        assert_eq!(write_cues(&[]), "WEBVTT\n");
    }
}
