//! The speech model (docs/local-transcripts.md, "Engines"): whisper.cpp's
//! multilingual base model, downloaded once over HTTPS from the official
//! whisper.cpp model repository on Hugging Face into the app's local data
//! folder, and checked against the SHA-256 pinned here. A file that
//! doesn't match is deleted, and the download fails.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::Digest;

pub const FILE_NAME: &str = "ggml-base.bin";
pub const URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";
/// SHA-256 of ggml-base.bin as the repository serves it (its Git LFS
/// object id, checked against the `x-linked-etag` header on 2026-12-08).
pub const SHA256: &str = "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe";
/// Its size in bytes (about 148 MB).
pub const SIZE: u64 = 147_951_465;

/// Where the model lives.
pub fn path(folder: &Path) -> PathBuf {
    folder.join(FILE_NAME)
}

/// The model is there and whole (its size; the hash was checked when it
/// was downloaded).
pub fn is_ready(folder: &Path) -> bool {
    std::fs::metadata(path(folder)).is_ok_and(|metadata| metadata.len() == SIZE)
}

#[derive(Debug, PartialEq, Eq)]
pub enum DownloadError {
    Cancelled,
    Failed(String),
}

/// Downloads the model into `folder` (a `.part` file renamed when its hash
/// matches). `progress` gets the bytes so far.
pub async fn download(folder: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64)) -> Result<PathBuf, DownloadError> {
    let failed = |error: &dyn std::fmt::Display| DownloadError::Failed(error.to_string());
    std::fs::create_dir_all(folder).map_err(|error| failed(&error))?;
    let target = path(folder);
    let part = folder.join(format!("{FILE_NAME}.part"));
    let result = fetch(&part, cancel, &mut progress).await;
    let digest = match result {
        Ok(digest) => digest,
        Err(error) => {
            let _ = std::fs::remove_file(&part);
            return Err(error);
        }
    };
    if !digest.eq_ignore_ascii_case(SHA256) {
        let _ = std::fs::remove_file(&part);
        return Err(DownloadError::Failed(crate::t!("The speech model didn’t download correctly. Try again.")));
    }
    std::fs::rename(&part, &target).map_err(|error| {
        let _ = std::fs::remove_file(&part);
        failed(&error)
    })?;
    Ok(target)
}

async fn fetch(part: &Path, cancel: &AtomicBool, progress: &mut impl FnMut(u64)) -> Result<String, DownloadError> {
    use tokio::io::AsyncWriteExt;
    let failed = |error: &dyn std::fmt::Display| DownloadError::Failed(error.to_string());
    let client = crate::http::client_builder().user_agent(format!("Aktar/{}", env!("CARGO_PKG_VERSION"))).build().map_err(|error| failed(&error))?;
    let mut response = client.get(URL).send().await.map_err(|error| failed(&error))?;
    if !response.status().is_success() {
        return Err(DownloadError::Failed(format!("HTTP {}", response.status().as_u16())));
    }
    let mut file = tokio::fs::File::create(part).await.map_err(|error| failed(&error))?;
    let mut hasher = sha2::Sha256::new();
    let mut received: u64 = 0;
    while let Some(chunk) = response.chunk().await.map_err(|error| failed(&error))? {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }
        received += chunk.len() as u64;
        if received > SIZE {
            return Err(DownloadError::Failed(crate::t!("The speech model didn’t download correctly. Try again.")));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|error| failed(&error))?;
        progress(received);
    }
    file.flush().await.map_err(|error| failed(&error))?;
    Ok(crate::util::hex(&hasher.finalize()))
}

/// Turning the setting off keeps the model; Remove deletes it.
pub fn remove(folder: &Path) {
    let _ = std::fs::remove_file(path(folder));
    let _ = std::fs::remove_file(folder.join(format!("{FILE_NAME}.part")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pin_is_a_sha256() {
        assert_eq!(SHA256.len(), 64);
        assert!(SHA256.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(URL.starts_with("https://huggingface.co/ggerganov/whisper.cpp/") && URL.ends_with(FILE_NAME));
        let folder = std::env::temp_dir().join(format!("aktar-model-{}", crate::util::new_id()));
        assert!(!is_ready(&folder));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(path(&folder), b"short").unwrap();
        assert!(!is_ready(&folder), "a cut file isn't the model");
        remove(&folder);
        assert!(!path(&folder).exists());
        let _ = std::fs::remove_dir_all(folder);
    }
}
