//! Reading what FTP servers say about files: `MLSD` / `MLST` facts
//! (RFC 3659), `LIST` lines in the Unix `ls -l` form (GNU, BusyBox, BSD,
//! most servers) and the DOS form (IIS), `SIZE` and `MDTM` answers. Pure
//! functions, so they're tested without a server.

use crate::Entry;

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// Unix milliseconds of a UTC date and time.
pub fn unix_millis(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hour as i64) * 60 + minute as i64) * 60_000 + second as i64 * 1000)
}

/// The year and month of Unix milliseconds (UTC), for `LIST` dates that
/// leave the year out.
pub fn year_month(millis: i64) -> (i64, u32) {
    let days = millis.div_euclid(86_400_000);
    // civil_from_days.
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month)
}

/// `YYYYMMDDHHMMSS[.sss]` (an `MDTM` answer or an `MLSD` `modify` fact),
/// always UTC.
pub fn parse_timeval(text: &str) -> Option<i64> {
    let text = text.trim();
    let (main, fraction) = match text.split_once('.') {
        Some((main, fraction)) => (main, Some(fraction)),
        None => (text, None),
    };
    if main.len() != 14 || !main.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = |range: std::ops::Range<usize>| main[range].parse::<u32>().ok();
    let millis = unix_millis(number(0..4)? as i64, number(4..6)?, number(6..8)?, number(8..10)?, number(10..12)?, number(12..14)?)?;
    let extra = match fraction {
        Some(fraction) if !fraction.is_empty() && fraction.bytes().all(|byte| byte.is_ascii_digit()) => {
            let digits: String = fraction.chars().chain("000".chars()).take(3).collect();
            digits.parse::<i64>().unwrap_or(0)
        }
        _ => 0,
    };
    Some(millis + extra)
}

/// The text after the reply code: `213 20261206101500` is
/// `20261206101500`.
pub fn reply_text(reply: &str) -> &str {
    let reply = reply.trim();
    let bytes = reply.as_bytes();
    let has_code = bytes.len() >= 3 && bytes[..3].iter().all(u8::is_ascii_digit) && matches!(bytes.get(3), None | Some(b' ' | b'-'));
    if has_code {
        reply[3..].trim_start_matches(['-', ' ']).trim()
    } else {
        reply
    }
}

/// What `MLSD` and `MLST` say of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub name: String,
    /// `file`, `dir`, `cdir` (the folder itself), `pdir` (its parent),
    /// `OS.unix=symlink`, ... lowercased.
    pub kind: String,
    pub size: Option<i64>,
    pub modified: Option<i64>,
}

impl Facts {
    pub fn is_folder(&self) -> bool {
        self.kind == "dir" || self.kind == "cdir" || self.kind == "pdir" || self.kind.ends_with("=dir")
    }
}

/// One `MLSD` line, or the fact line of an `MLST` answer:
/// `type=file;size=1234;modify=20261206101500; name`. The name is
/// everything after the first space (it may have spaces of its own); for
/// `MLST` it may be a path, of which the last segment is the name.
pub fn parse_facts(line: &str) -> Option<Facts> {
    let line = line.trim_start().trim_end_matches(['\r', '\n']);
    let (facts, name) = line.split_once(' ')?;
    if name.is_empty() {
        return None;
    }
    let mut parsed = Facts { name: name.to_string(), kind: String::new(), size: None, modified: None };
    for fact in facts.split(';').filter(|fact| !fact.is_empty()) {
        let Some((key, value)) = fact.split_once('=') else { continue };
        match key.to_ascii_lowercase().as_str() {
            "type" => parsed.kind = value.to_ascii_lowercase(),
            "size" | "sizd" => parsed.size = value.parse().ok(),
            "modify" => parsed.modified = parse_timeval(value),
            _ => {}
        }
    }
    Some(parsed)
}

/// An `MLSD` line as a listing entry; the folder itself, its parent and
/// lines that aren't facts give None.
pub fn mlsd_entry(line: &str) -> Option<Entry> {
    let facts = parse_facts(line)?;
    if facts.kind == "cdir" || facts.kind == "pdir" || facts.name == "." || facts.name == ".." {
        return None;
    }
    Some(Entry { is_folder: facts.is_folder(), size: if facts.is_folder() { 0 } else { facts.size.unwrap_or(0) }, last_modified: facts.modified, name: facts.name })
}

/// The words of a line with where each starts, so a name with spaces in
/// it can be taken from the line as it is.
fn words(line: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    let mut start = None;
    for (index, character) in line.char_indices() {
        match (character.is_whitespace(), start) {
            (true, Some(begin)) => {
                words.push((begin, &line[begin..index]));
                start = None;
            }
            (false, None) => start = Some(index),
            _ => {}
        }
    }
    if let Some(begin) = start {
        words.push((begin, &line[begin..]));
    }
    words
}

fn month_number(word: &str) -> Option<u32> {
    let lower = word.to_ascii_lowercase();
    MONTHS.iter().position(|month| lower.starts_with(month) && lower.len() <= 4).map(|index| index as u32 + 1)
}

/// One `LIST` line in either form, or None for what isn't a file
/// (`total 12`, blank lines, ones this can't read). `now` (Unix
/// milliseconds) decides the year of Unix dates that leave it out.
pub fn list_entry(line: &str, now: i64) -> Option<Entry> {
    let line = line.trim_end_matches(['\r', '\n']);
    let entry = unix_list_entry(line, now).or_else(|| dos_list_entry(line))?;
    if entry.name == "." || entry.name == ".." || entry.name.is_empty() {
        return None;
    }
    Some(entry)
}

/// `drwxr-xr-x 2 user group 4096 Nov  5 13:46 name`, with or without
/// the group, the link count or a year instead of the time
/// (`Nov  5  2025`). A link's ` -> target` is left out of its name.
fn unix_list_entry(line: &str, now: i64) -> Option<Entry> {
    let words = words(line);
    let kind = line.chars().next()?;
    if !matches!(kind, '-' | 'd' | 'l') || words.first()?.1.len() < 10 {
        return None;
    }
    // The date: a month name, a day, and a time or a year.
    let at = (2..words.len().saturating_sub(3)).find(|&index| {
        month_number(words[index].1).is_some()
            && words[index + 1].1.parse::<u32>().is_ok_and(|day| (1..=31).contains(&day))
            && (words[index + 2].1.contains(':') || words[index + 2].1.len() == 4)
            && words[index - 1].1.parse::<u64>().is_ok()
    })?;
    let size = words[at - 1].1.parse::<i64>().ok()?;
    let month = month_number(words[at].1)?;
    let day = words[at + 1].1.parse::<u32>().ok()?;
    let when = words[at + 2].1;
    let modified = if let Some((hour, minute)) = when.split_once(':') {
        let (hour, minute) = (hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?);
        // Within the last six months: this year, unless that's ahead of now.
        let (this_year, _) = year_month(now);
        let this = unix_millis(this_year, month, day, hour, minute, 0)?;
        if this > now + 86_400_000 {
            unix_millis(this_year - 1, month, day, hour, minute, 0)
        } else {
            Some(this)
        }
    } else {
        unix_millis(when.parse::<i64>().ok()?, month, day, 0, 0, 0)
    };
    let mut name = &line[words[at + 3].0..];
    if kind == 'l' {
        if let Some((link, _)) = name.split_once(" -> ") {
            name = link;
        }
    }
    let is_folder = kind == 'd';
    Some(Entry { name: name.to_string(), is_folder, size: if is_folder { 0 } else { size }, last_modified: modified })
}

/// `12-06-26  01:23PM       <DIR>          folder` or
/// `12-06-2026  13:23        1,234 file.txt` (IIS, Windows servers).
fn dos_list_entry(line: &str) -> Option<Entry> {
    let words = words(line);
    if words.len() < 4 {
        return None;
    }
    let date: Vec<&str> = words[0].1.split(['-', '/']).collect();
    if date.len() != 3 {
        return None;
    }
    let month = date[0].parse::<u32>().ok()?;
    let day = date[1].parse::<u32>().ok()?;
    let year = match date[2].parse::<i64>().ok()? {
        year if year < 70 => 2000 + year,
        year if year < 100 => 1900 + year,
        year => year,
    };
    let time = words[1].1.to_ascii_uppercase();
    let (clock, afternoon, morning) = match (time.strip_suffix("PM"), time.strip_suffix("AM")) {
        (Some(clock), _) => (clock.to_string(), true, false),
        (_, Some(clock)) => (clock.to_string(), false, true),
        _ => (time.clone(), false, false),
    };
    // "01:23 PM" splits the time from its half of the day.
    let (size_at, afternoon, morning) = match words[2].1.to_ascii_uppercase().as_str() {
        "PM" => (3, true, false),
        "AM" => (3, false, true),
        _ => (2, afternoon, morning),
    };
    let (hour, minute) = clock.split_once(':')?;
    let mut hour = hour.parse::<u32>().ok()?;
    let minute = minute.parse::<u32>().ok()?;
    if afternoon && hour < 12 {
        hour += 12;
    } else if morning && hour == 12 {
        hour = 0;
    }
    let modified = unix_millis(year, month, day, hour, minute, 0);
    let size_word = words.get(size_at)?.1;
    let name_at = words.get(size_at + 1)?.0;
    let name = line[name_at..].to_string();
    if size_word.eq_ignore_ascii_case("<DIR>") {
        return Some(Entry { name, is_folder: true, size: 0, last_modified: modified });
    }
    let size = size_word.replace([',', '.'], "").parse::<i64>().ok()?;
    Some(Entry { name, is_folder: false, size, last_modified: modified })
}
