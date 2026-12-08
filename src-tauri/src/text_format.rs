//! Copy Text from Screen's formats (the Mac app's docs/text-from-screen.md,
//! "Formats"): what the OCR engine read becomes rows of cells, then plain
//! text, Markdown or JSON, the same way on every platform. The cases in
//! `tests/fixtures/text-from-screen-vectors.json` (a copy of the Mac app's)
//! are checked here.

use serde::{Deserialize, Serialize};

/// What Copy Text from Screen puts on the clipboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TextFormat {
    #[default]
    Plain,
    Markdown,
    Json,
}

/// Reads a stored format, plain text for one this version doesn't know.
pub fn lenient<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<TextFormat, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// A run of text and its box `[x, y, width, height]`, in fractions of the
/// image with the origin at the top left.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub text: String,
    pub box_: [f64; 4],
}

impl Piece {
    fn mid_y(&self) -> f64 {
        self.box_[1] + self.box_[3] / 2.0
    }
}

/// A word an engine read, in pixels (origin top left).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(any(windows, target_os = "linux", test)), allow(dead_code))]
pub struct Word {
    pub text: String,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

/// One line's words (left to right) as pieces: a new piece starts where the
/// gap between two words is wider than the line's tallest word, the way a
/// table's columns are spaced. Boxes become fractions of the image.
#[cfg_attr(not(any(windows, target_os = "linux", test)), allow(dead_code))]
pub fn pieces_from_line(words: &[Word], image_width: f64, image_height: f64) -> Vec<Piece> {
    let mut words: Vec<&Word> = words.iter().filter(|word| !word.text.trim().is_empty()).collect();
    words.sort_by(|a, b| a.left.total_cmp(&b.left));
    let tallest = words.iter().map(|word| word.height).fold(0.0, f64::max);
    let mut groups: Vec<Vec<&Word>> = Vec::new();
    for word in words {
        match groups.last_mut() {
            Some(group) if word.left - group.last().map_or(0.0, |last| last.left + last.width) <= tallest => group.push(word),
            _ => groups.push(vec![word]),
        }
    }
    let (width, height) = (image_width.max(1.0), image_height.max(1.0));
    groups
        .into_iter()
        .map(|group| {
            let left = group.iter().map(|word| word.left).fold(f64::INFINITY, f64::min);
            let top = group.iter().map(|word| word.top).fold(f64::INFINITY, f64::min);
            let right = group.iter().map(|word| word.left + word.width).fold(f64::NEG_INFINITY, f64::max);
            let bottom = group.iter().map(|word| word.top + word.height).fold(f64::NEG_INFINITY, f64::max);
            Piece {
                text: group.iter().map(|word| word.text.trim()).collect::<Vec<_>>().join(" "),
                box_: [left / width, top / height, (right - left) / width, (bottom - top) / height],
            }
        })
        .collect()
}

/// Tesseract's `tsv` output as pieces: its words grouped by block,
/// paragraph and line, each line split with `pieces_from_line`. The page's
/// size comes from its level 1 row.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub fn pieces_from_tsv(tsv: &str) -> Vec<Piece> {
    let (width, height, lines) = lines_from_tsv(tsv);
    lines.iter().flat_map(|words| pieces_from_line(words, width, height)).collect()
}

/// Tesseract's `tsv` output as lines of words (in pixels), with the
/// page's width and height.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub fn lines_from_tsv(tsv: &str) -> (f64, f64, Vec<Vec<Word>>) {
    let (mut width, mut height) = (0.0, 0.0);
    // Words by (page, block, paragraph, line).
    type Line = ((u32, u32, u32, u32), Vec<Word>);
    let mut lines: Vec<Line> = Vec::new();
    for row in tsv.lines().skip(1) {
        let fields: Vec<&str> = row.splitn(12, '\t').collect();
        if fields.len() < 11 {
            continue;
        }
        let number = |index: usize| fields[index].trim().parse::<f64>().unwrap_or(0.0);
        match fields[0] {
            "1" => (width, height) = (number(8), number(9)),
            "5" => {
                let text = fields.get(11).copied().unwrap_or("").trim();
                if text.is_empty() {
                    continue;
                }
                let key = (number(1) as u32, number(2) as u32, number(3) as u32, number(4) as u32);
                let word = Word { text: text.to_string(), left: number(6), top: number(7), width: number(8), height: number(9) };
                match lines.last_mut() {
                    Some((last, words)) if *last == key => words.push(word),
                    _ => lines.push((key, vec![word])),
                }
            }
            _ => {}
        }
    }
    (width, height, lines.into_iter().map(|(_, words)| words).collect())
}

/// Rows top to bottom, each one's cells left to right ("Pieces and rows").
pub fn rows(pieces: &[Piece]) -> Vec<Vec<Piece>> {
    let mut sorted: Vec<Piece> = pieces
        .iter()
        .map(|piece| Piece { text: piece.text.trim().to_string(), box_: piece.box_ })
        .filter(|piece| !piece.text.is_empty())
        .collect();
    sorted.sort_by(|a, b| a.mid_y().total_cmp(&b.mid_y()).then(a.box_[0].total_cmp(&b.box_[0])).then(a.text.cmp(&b.text)));
    let mut rows: Vec<Vec<Piece>> = Vec::new();
    for piece in sorted {
        match rows.last_mut() {
            Some(row) if (row[0].mid_y() - piece.mid_y()).abs() < row[0].box_[3] / 2.0 => row.push(piece),
            _ => rows.push(vec![piece]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.box_[0].total_cmp(&b.box_[0]).then(a.text.cmp(&b.text)));
    }
    rows
}

pub fn format(rows: &[Vec<Piece>], format: TextFormat) -> String {
    match format {
        TextFormat::Plain => plain(rows),
        TextFormat::Markdown => markdown(rows),
        TextFormat::Json => json(rows),
    }
}

fn plain(rows: &[Vec<Piece>]) -> String {
    rows.iter().map(|row| row.iter().map(|piece| piece.text.as_str()).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n")
}

fn markdown(rows: &[Vec<Piece>]) -> String {
    enum Block {
        Text(Vec<String>),
        Table(Vec<String>),
    }
    let escape = |text: &str| text.replace('\\', "\\\\").replace('|', "\\|");
    let mut blocks: Vec<Block> = Vec::new();
    let mut index = 0;
    while index < rows.len() {
        let mut end = index;
        while end < rows.len() && rows[end].len() >= 2 {
            end += 1;
        }
        if end - index >= 2 {
            let table = &rows[index..end];
            let columns = table.iter().map(Vec::len).max().unwrap_or(0);
            let mut lines = Vec::new();
            for (offset, row) in table.iter().enumerate() {
                let mut cells: Vec<String> = row.iter().map(|piece| escape(&piece.text)).collect();
                cells.resize(columns, String::new());
                lines.push(format!("| {} |", cells.join(" | ")));
                if offset == 0 {
                    lines.push(format!("|{}|", vec![" --- "; columns].join("|")));
                }
            }
            blocks.push(Block::Table(lines));
            index = end;
        } else {
            let line = rows[index].iter().map(|piece| piece.text.as_str()).collect::<Vec<_>>().join(" ");
            match blocks.last_mut() {
                Some(Block::Text(lines)) => lines.push(line),
                _ => blocks.push(Block::Text(vec![line])),
            }
            index += 1;
        }
    }
    blocks
        .into_iter()
        .map(|block| match block {
            Block::Text(lines) | Block::Table(lines) => lines.join("\n"),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn json(rows: &[Vec<Piece>]) -> String {
    // Rounded through a string, so 0.0333 isn't written as 0.033300000000000003.
    let rounded = |value: f64| -> serde_json::Value { format!("{value:.4}").parse::<f64>().map(serde_json::Value::from).unwrap_or_default() };
    let value = serde_json::json!({
        "format": "aktar-text",
        "version": 1,
        "text": plain(rows),
        "rows": rows.iter().map(|row| serde_json::json!({
            "cells": row.iter().map(|piece| serde_json::json!({
                "text": piece.text,
                "box": piece.box_.iter().map(|value| rounded(*value)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS: &str = include_str!("../tests/fixtures/text-from-screen-vectors.json");

    #[test]
    fn matches_the_shared_vectors() {
        let vectors: serde_json::Value = serde_json::from_str(VECTORS).unwrap();
        let cases = vectors["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let pieces: Vec<Piece> = case["pieces"]
                .as_array()
                .unwrap()
                .iter()
                .map(|piece| {
                    let b: Vec<f64> = piece["box"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
                    Piece { text: piece["text"].as_str().unwrap().to_string(), box_: [b[0], b[1], b[2], b[3]] }
                })
                .collect();
            let rows = rows(&pieces);
            assert_eq!(format(&rows, TextFormat::Plain), case["plain"].as_str().unwrap(), "{name}");
            assert_eq!(format(&rows, TextFormat::Markdown), case["markdown"].as_str().unwrap(), "{name}");
            let json: serde_json::Value = serde_json::from_str(&format(&rows, TextFormat::Json)).unwrap();
            assert_eq!(json, case["json"], "{name}");
        }
    }

    #[test]
    fn vectors_match_the_mac_apps() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/text-from-screen-vectors.json");
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, VECTORS, "copy mac/docs/text-from-screen-vectors.json to src-tauri/tests/fixtures/");
        }
    }

    #[test]
    fn tesseract_tsv_becomes_a_table() {
        // Two columns Tesseract put in two blocks, as it does with tables.
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
1\t1\t0\t0\t0\t0\t0\t0\t1000\t200\t-1\t\n\
5\t1\t1\t1\t1\t1\t10\t10\t60\t20\t96\tName\n\
5\t1\t1\t1\t2\t1\t10\t60\t80\t20\t95\tapp.zip\n\
5\t1\t2\t1\t1\t1\t500\t11\t50\t20\t96\tSize\n\
5\t1\t2\t1\t2\t1\t500\t61\t30\t20\t95\t12\n\
5\t1\t2\t1\t2\t2\t535\t61\t30\t20\t95\tMB\n";
        let rows = rows(&pieces_from_tsv(tsv));
        assert_eq!(format(&rows, TextFormat::Markdown), "| Name | Size |\n| --- | --- |\n| app.zip | 12 MB |");
    }

    fn word(text: &str, left: f64, top: f64, width: f64) -> Word {
        Word { text: text.into(), left, top, width, height: 20.0 }
    }

    #[test]
    fn a_wide_gap_splits_a_line_into_cells() {
        // "Total size" then a column 200 px away: two pieces.
        let pieces = pieces_from_line(&[word("size", 70.0, 10.0, 40.0), word("Total", 10.0, 10.0, 50.0), word("12 MB", 310.0, 12.0, 60.0)], 1000.0, 100.0);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0].text, "Total size");
        assert_eq!(pieces[0].box_, [0.01, 0.1, 0.1, 0.2]);
        assert_eq!(pieces[1].text, "12 MB");
        assert!(pieces_from_line(&[word("  ", 0.0, 0.0, 10.0)], 100.0, 100.0).is_empty());
    }
}
