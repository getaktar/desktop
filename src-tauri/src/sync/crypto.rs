//! History sync's crypto (the Mac repo's docs/history-sync.md, "Crypto"):
//! the passphrase, the keys made from it, the check value in `sync.json`
//! and the AKS1 envelope every sync file is sealed in. `docs/sync/test.mjs`
//! in the Mac repo is the reference; `docs/sync-vectors.json` (a copy of
//! its output) is checked byte for byte in the tests.

use std::io::Read;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::Mac;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;

/// PBKDF2 iterations written to a new `sync.json`.
pub const ITERATIONS: u32 = 600_000;
/// The iterations a `sync.json` may ask for.
pub const ITERATIONS_RANGE: std::ops::RangeInclusive<u32> = 100_000..=10_000_000;
/// A passphrase has at least this many characters (Unicode scalar values,
/// after normalizing).
pub const MIN_PASSPHRASE: usize = 12;
pub const KEY_LENGTH: usize = 32;
pub const SALT_LENGTH: usize = 16;
pub const NONCE_LENGTH: usize = 12;
pub const HEADER_LENGTH: usize = 24;
const TAG_LENGTH: usize = 16;
const MAGIC: &[u8; 4] = b"AKS1";
const VERSION: u8 = 1;

/// The largest `device.aks`, segment plaintext, snapshot file and inflated
/// snapshot JSON (refused as damaged when larger).
pub const MAX_DEVICE_FILE: usize = 16 * 1024;
pub const MAX_SEGMENT_PLAINTEXT: usize = 1024 * 1024;
pub const MAX_SNAPSHOT_FILE: usize = 64 * 1024 * 1024;
pub const MAX_INFLATED: usize = 256 * 1024 * 1024;

pub type Key = [u8; KEY_LENGTH];

/// What an envelope holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    Segment = 1,
    Snapshot = 2,
    Device = 3,
}

impl FileType {
    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(FileType::Segment),
            2 => Some(FileType::Snapshot),
            3 => Some(FileType::Device),
            _ => None,
        }
    }

    /// The largest file of this type, sealed.
    pub fn max_file(self) -> usize {
        match self {
            FileType::Segment => MAX_SEGMENT_PLAINTEXT + HEADER_LENGTH + TAG_LENGTH,
            FileType::Snapshot => MAX_SNAPSHOT_FILE,
            FileType::Device => MAX_DEVICE_FILE,
        }
    }
}

/// Why a file couldn't be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// Too short, not `AKS1`, or version 0: ignored.
    NotAktar,
    /// A newer version wrote it: skipped without advancing past it.
    Newer,
    /// Wrong key, moved, altered, cut, or over a limit.
    Damaged,
}

// MARK: - Passphrase

/// What JavaScript's `String.prototype.trim` removes (the reference
/// implementation's rule): white space and line terminators, U+FEFF
/// included. Unlike Rust's `char::is_whitespace`, U+0085 is kept.
fn is_trimmed(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// Unicode NFC, then white space trimmed at both ends. Inner spaces stay.
pub fn normalize_passphrase(passphrase: &str) -> String {
    let composed = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(passphrase);
    composed.trim_matches(is_trimmed).to_string()
}

/// Characters after normalizing, as the 12-character minimum counts them.
pub fn passphrase_length(passphrase: &str) -> usize {
    normalize_passphrase(passphrase).chars().count()
}

/// Suggest: 20 characters of the transfer code's Crockford alphabet as
/// `XXXX-XXXX-XXXX-XXXX-XXXX` (100 bits), typed exactly as shown.
pub fn suggest_passphrase() -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut bytes = [0u8; 20];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    let characters: Vec<char> = bytes.iter().map(|byte| ALPHABET[(byte & 31) as usize] as char).collect();
    characters.chunks(4).map(|chunk| chunk.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

// MARK: - Keys

/// PBKDF2-HMAC-SHA256 of the normalized passphrase.
pub fn master_key(passphrase: &str, salt: &[u8], iterations: u32) -> Key {
    let mut key = [0u8; KEY_LENGTH];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(normalize_passphrase(passphrase).as_bytes(), salt, iterations, &mut key);
    key
}

/// HKDF-SHA256 of the master key, salted with the group's id.
pub fn data_key(master: &Key, sync_id: &str) -> Key {
    let hkdf = hkdf::Hkdf::<sha2::Sha256>::new(Some(sync_id.as_bytes()), master);
    let mut key = [0u8; KEY_LENGTH];
    hkdf.expand(b"aktar-sync-v1 data", &mut key).expect("32 bytes is a valid HKDF-SHA256 length");
    key
}

/// The check value `sync.json` holds for the key and epoch.
pub fn check_value(key: &Key, sync_id: &str, epoch: u32) -> String {
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(format!("aktar-sync-v1 check|{sync_id}|{epoch}").as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// Whether `key` gives `check` for the group and epoch, compared in
/// constant time.
pub fn key_matches(key: &Key, sync_id: &str, epoch: u32, check: &str) -> bool {
    let computed = check_value(key, sync_id, epoch);
    let (left, right) = (computed.as_bytes(), check.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    left.iter().zip(right).fold(0u8, |difference, (a, b)| difference | (a ^ b)) == 0
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    bytes
}

pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// base64url, with or without padding.
pub fn from_base64url(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.trim().trim_end_matches('=')).ok()
}

pub fn key_from_base64url(text: &str) -> Option<Key> {
    from_base64url(text)?.try_into().ok()
}

// MARK: - Envelope

fn header(file_type: FileType, compressed: bool, epoch: u32, nonce: &[u8; NONCE_LENGTH]) -> [u8; HEADER_LENGTH] {
    let mut header = [0u8; HEADER_LENGTH];
    header[..4].copy_from_slice(MAGIC);
    header[4] = VERSION;
    header[5] = file_type as u8;
    header[6] = u8::from(compressed);
    header[7] = 0;
    header[8..12].copy_from_slice(&epoch.to_be_bytes());
    header[12..].copy_from_slice(nonce);
    header
}

fn aad(header: &[u8], path: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(header.len() + path.len());
    aad.extend_from_slice(header);
    aad.extend_from_slice(path.as_bytes());
    aad
}

/// Seals `payload` (the JSON, or its raw DEFLATE when `compressed`) for
/// the file at `path` (below `.aktar/sync/`).
pub fn seal_with(key: &Key, path: &str, file_type: FileType, compressed: bool, epoch: u32, nonce: &[u8; NONCE_LENGTH], payload: &[u8]) -> Vec<u8> {
    let header = header(file_type, compressed, epoch, nonce);
    let cipher = Aes256Gcm::new(key.into());
    let body = cipher
        .encrypt(&Nonce::from(*nonce), Payload { msg: payload, aad: &aad(&header, path) })
        .expect("AES-GCM seals any length that fits in memory");
    let mut sealed = Vec::with_capacity(HEADER_LENGTH + body.len());
    sealed.extend_from_slice(&header);
    sealed.extend_from_slice(&body);
    sealed
}

/// Seals a JSON document with a new nonce; snapshots are compressed, the
/// others aren't (segments sit next to text others can influence, so
/// their sizes must not depend on what's in them).
pub fn seal(key: &Key, path: &str, file_type: FileType, epoch: u32, json: &[u8]) -> Vec<u8> {
    let nonce = random_bytes::<NONCE_LENGTH>();
    if file_type == FileType::Snapshot {
        seal_with(key, path, file_type, true, epoch, &nonce, &deflate(json))
    } else {
        seal_with(key, path, file_type, false, epoch, &nonce, json)
    }
}

/// Raw DEFLATE (RFC 1951), no zlib or gzip header.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).expect("writing to memory");
    encoder.finish().expect("writing to memory")
}

/// Raw INFLATE, refusing more than `cap` bytes of output (a zip bomb).
pub fn inflate(data: &[u8], cap: usize) -> Result<Vec<u8>, OpenError> {
    let mut output = Vec::new();
    flate2::read::DeflateDecoder::new(data)
        .take(cap as u64 + 1)
        .read_to_end(&mut output)
        .map_err(|_| OpenError::Damaged)?;
    if output.len() > cap {
        return Err(OpenError::Damaged);
    }
    Ok(output)
}

/// What a file holds once opened: its plaintext JSON bytes (its type and
/// epoch were checked against its name).
#[derive(Debug)]
pub struct Opened {
    pub json: Vec<u8>,
}

/// Opens a sealed file read from `path`. `expect` is the type and epoch
/// its name says; a header that disagrees is damaged.
pub fn open(key: &Key, path: &str, bytes: &[u8], expect: Option<(FileType, u32)>) -> Result<Opened, OpenError> {
    open_capped(key, path, bytes, expect, MAX_INFLATED)
}

pub fn open_capped(key: &Key, path: &str, bytes: &[u8], expect: Option<(FileType, u32)>, inflate_cap: usize) -> Result<Opened, OpenError> {
    if bytes.len() < HEADER_LENGTH + TAG_LENGTH || &bytes[..4] != MAGIC || bytes[4] == 0 {
        return Err(OpenError::NotAktar);
    }
    if bytes[4] > VERSION || bytes[7] != 0 || bytes[6] > 1 {
        return Err(OpenError::Newer);
    }
    let file_type = FileType::from_byte(bytes[5]).ok_or(OpenError::Damaged)?;
    let epoch = u32::from_be_bytes(bytes[8..12].try_into().expect("four bytes"));
    if let Some((expected_type, expected_epoch)) = expect {
        if file_type != expected_type || epoch != expected_epoch {
            return Err(OpenError::Damaged);
        }
    }
    if bytes.len() > file_type.max_file() {
        return Err(OpenError::Damaged);
    }
    let nonce: [u8; NONCE_LENGTH] = bytes[12..HEADER_LENGTH].try_into().expect("twelve bytes");
    let cipher = Aes256Gcm::new(key.into());
    let payload = cipher
        .decrypt(&Nonce::from(nonce), Payload { msg: &bytes[HEADER_LENGTH..], aad: &aad(&bytes[..HEADER_LENGTH], path) })
        .map_err(|_| OpenError::Damaged)?;
    let json = if bytes[6] == 1 { inflate(&payload, inflate_cap)? } else { payload };
    if file_type == FileType::Segment && json.len() > MAX_SEGMENT_PLAINTEXT {
        return Err(OpenError::Damaged);
    }
    Ok(Opened { json })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    pub(crate) fn vectors() -> Value {
        serde_json::from_str(super::super::VECTORS_JSON).unwrap()
    }

    fn from_hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
    }

    fn data_key_of(vectors: &Value) -> Key {
        from_hex(vectors["keys"]["dataKey"].as_str().unwrap()).try_into().unwrap()
    }

    #[test]
    fn the_copy_matches_the_mac_repo() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/sync/vectors.json");
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, super::super::VECTORS_JSON, "copy mac/docs/sync/vectors.json to docs/sync-vectors.json");
        }
    }

    #[test]
    fn derives_the_vector_keys() {
        let vectors = vectors();
        let keys = &vectors["keys"];
        let salt = from_hex(keys["saltHex"].as_str().unwrap());
        assert_eq!(from_base64url(keys["salt"].as_str().unwrap()).unwrap(), salt);
        let sync_id = keys["syncID"].as_str().unwrap();
        let master = master_key(keys["passphrase"].as_str().unwrap(), &salt, keys["iterations"].as_u64().unwrap() as u32);
        assert_eq!(crate::util::hex(&master), keys["masterKey"].as_str().unwrap());
        let key = data_key(&master, sync_id);
        assert_eq!(crate::util::hex(&key), keys["dataKey"].as_str().unwrap());
        assert_eq!(check_value(&key, sync_id, 1), keys["check"].as_str().unwrap());
        assert_eq!(check_value(&key, sync_id, 2), keys["checkEpoch2"].as_str().unwrap());
        assert!(key_matches(&key, sync_id, 1, keys["check"].as_str().unwrap()));
        assert!(!key_matches(&key, sync_id, 2, keys["check"].as_str().unwrap()));
        assert!(!key_matches(&[7u8; 32], sync_id, 1, keys["check"].as_str().unwrap()));
    }

    #[test]
    fn normalizes_passphrases() {
        let vectors = vectors();
        let normalize = &vectors["normalize"];
        let salt = from_hex(normalize["saltHex"].as_str().unwrap());
        let iterations = normalize["iterations"].as_u64().unwrap() as u32;
        let inputs: Vec<&str> = normalize["inputs"].as_array().unwrap().iter().map(|input| input.as_str().unwrap()).collect();
        // The decomposed "café" is one of them.
        assert_ne!(inputs[1], inputs[2]);
        for input in &inputs {
            assert_eq!(normalize_passphrase(input), normalize["normalized"].as_str().unwrap());
            assert_eq!(crate::util::hex(&master_key(input, &salt, iterations)), normalize["masterKey"].as_str().unwrap());
        }
        assert_eq!(passphrase_length(inputs[1]) as u64, normalize["length"].as_u64().unwrap());
        assert_ne!(crate::util::hex(&master_key("Café au lait 2026", &salt, iterations)), normalize["masterKey"].as_str().unwrap());
        assert_eq!(passphrase_length("  short pass  "), 10);
        assert_eq!(normalize_passphrase("\u{FEFF} a b \u{3000}"), "a b");
        // NEL isn't white space to JavaScript's trim.
        assert_eq!(normalize_passphrase("\u{85}x"), "\u{85}x");
    }

    #[test]
    fn suggests_passphrases_like_the_transfer_code() {
        let suggestion = suggest_passphrase();
        assert_eq!(suggestion.len(), 24);
        let groups: Vec<&str> = suggestion.split('-').collect();
        assert_eq!(groups.len(), 5);
        assert!(groups.iter().all(|group| group.len() == 4 && group.chars().all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c))));
        assert!(passphrase_length(&suggestion) >= MIN_PASSPHRASE);
        assert_ne!(suggest_passphrase(), suggestion);
    }

    #[test]
    fn seals_and_opens_the_vector_envelopes() {
        let vectors = vectors();
        let key = data_key_of(&vectors);
        for envelope in vectors["envelopes"].as_array().unwrap() {
            let name = envelope["name"].as_str().unwrap();
            let path = envelope["path"].as_str().unwrap();
            let file_type = FileType::from_byte(envelope["type"].as_u64().unwrap() as u8).unwrap();
            let compressed = envelope["compression"].as_u64().unwrap() == 1;
            let epoch = envelope["epoch"].as_u64().unwrap() as u32;
            let nonce: [u8; 12] = from_hex(envelope["nonce"].as_str().unwrap()).try_into().unwrap();
            let payload = from_hex(envelope["payload"].as_str().unwrap());
            let sealed = seal_with(&key, path, file_type, compressed, epoch, &nonce, &payload);
            assert_eq!(sealed.len() as u64, envelope["length"].as_u64().unwrap(), "{name}");
            assert_eq!(crate::util::hex(&sealed), envelope["hex"].as_str().unwrap(), "{name}");
            let digest = <sha2::Sha256 as sha2::Digest>::digest(&sealed);
            assert_eq!(crate::util::hex(&digest), envelope["sha256"].as_str().unwrap(), "{name}");
            let opened = open(&key, path, &sealed, Some((file_type, epoch))).unwrap();
            assert_eq!(String::from_utf8(opened.json).unwrap(), envelope["plaintext"].as_str().unwrap(), "{name}");
            // Opened JSON parses to the same document.
            let plaintext: Value = serde_json::from_str(envelope["plaintext"].as_str().unwrap()).unwrap();
            assert_eq!(plaintext["v"], 1);
        }
    }

    #[test]
    fn our_snapshots_open_too() {
        let key = [9u8; 32];
        let json = br#"{"v":1,"type":"snapshot"}"#.repeat(100);
        let sealed = seal(&key, "S/D/snap-1-0000000001.aks", FileType::Snapshot, 1, &json);
        assert_eq!(sealed[6], 1);
        assert!(sealed.len() < json.len());
        assert_eq!(open(&key, "S/D/snap-1-0000000001.aks", &sealed, Some((FileType::Snapshot, 1))).unwrap().json, json);
        let segment = seal(&key, "S/D/s-1-0000000001.aks", FileType::Segment, 1, &json);
        assert_eq!(segment[6], 0);
        // A new nonce every time.
        assert_ne!(seal(&key, "S/D/s-1-0000000001.aks", FileType::Segment, 1, &json), segment);
    }

    #[test]
    fn refuses_what_the_vectors_refuse() {
        let vectors = vectors();
        let key = data_key_of(&vectors);
        for case in vectors["refused"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let bytes = from_hex(case["hex"].as_str().unwrap());
            let expect = if name == "flipped bit in the epoch" { None } else { Some((FileType::Segment, 1)) };
            let error = open(&key, case["path"].as_str().unwrap(), &bytes, expect).unwrap_err();
            let wanted = match case["error"].as_str().unwrap() {
                "damaged" => OpenError::Damaged,
                "newer" => OpenError::Newer,
                "notAktar" => OpenError::NotAktar,
                other => panic!("{other}"),
            };
            assert_eq!(error, wanted, "{name}");
        }
        // A wrong key fails the same way.
        let good = from_hex(vectors["envelopes"][0]["hex"].as_str().unwrap());
        let path = vectors["envelopes"][0]["path"].as_str().unwrap();
        assert_eq!(open(&[7u8; 32], path, &good, None).unwrap_err(), OpenError::Damaged);
        // Reserved byte and compression above 1: newer.
        let mut reserved = good.clone();
        reserved[7] = 1;
        assert_eq!(open(&key, path, &reserved, None).unwrap_err(), OpenError::Newer);
        let mut compression = good.clone();
        compression[6] = 2;
        assert_eq!(open(&key, path, &compression, None).unwrap_err(), OpenError::Newer);
    }

    #[test]
    fn refuses_a_zip_bomb() {
        // 300 MB of zeros deflate to about 300 KB; the cap stops it.
        let key = [3u8; 32];
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        let zeros = vec![0u8; 1024 * 1024];
        for _ in 0..300 {
            std::io::Write::write_all(&mut encoder, &zeros).unwrap();
        }
        let bomb = encoder.finish().unwrap();
        assert!(bomb.len() < 1024 * 1024);
        let path = "S/D/snap-1-0000000008.aks";
        let sealed = seal_with(&key, path, FileType::Snapshot, true, 1, &[1u8; 12], &bomb);
        assert_eq!(open(&key, path, &sealed, Some((FileType::Snapshot, 1))).unwrap_err(), OpenError::Damaged);
        // The cap itself, cheaply.
        assert_eq!(inflate(&deflate(&[0u8; 2000]), 1999).unwrap_err(), OpenError::Damaged);
        assert_eq!(inflate(&deflate(&[0u8; 2000]), 2000).unwrap().len(), 2000);
        assert_eq!(inflate(b"\xff\xff\xff", 10).unwrap_err(), OpenError::Damaged);
    }

    #[test]
    fn refuses_files_over_their_limits() {
        let key = [5u8; 32];
        let big = vec![b' '; MAX_DEVICE_FILE + 1];
        let sealed = seal(&key, "S/D/device.aks", FileType::Device, 1, &big);
        assert_eq!(open(&key, "S/D/device.aks", &sealed, Some((FileType::Device, 1))).unwrap_err(), OpenError::Damaged);
        let segment = vec![b' '; MAX_SEGMENT_PLAINTEXT + 1];
        let sealed = seal(&key, "S/D/s-1-0000000001.aks", FileType::Segment, 1, &segment);
        assert_eq!(open(&key, "S/D/s-1-0000000001.aks", &sealed, Some((FileType::Segment, 1))).unwrap_err(), OpenError::Damaged);
    }
}
