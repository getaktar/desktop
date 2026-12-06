//! Download as ZIP (the Mac repo's docs/library.md, 3.3): the files go
//! into one archive written to `<name>.zip.part` and renamed when done.
//! Method STORE (most uploads are compressed already), UTF-8 names (the
//! zip crate sets general purpose bit 11 for names that aren't ASCII), and
//! ZIP64 for a file of 4 GB or more (`large_file`) and for an archive that
//! passes 4 GB (the zip crate adds the ZIP64 end records by itself).

use std::io::Write;
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// From this size a file's entry is written with ZIP64 sizes.
const ZIP64_FROM: u64 = 0xFFFF_FFFF;

pub struct ZipStream {
    writer: ZipWriter<std::fs::File>,
}

impl ZipStream {
    pub fn create(path: &Path) -> std::io::Result<Self> {
        Ok(Self { writer: ZipWriter::new(std::fs::File::create(path)?) })
    }

    /// Copies the file at `source` into the archive as `name`; returns its size.
    pub fn add_file(&mut self, name: &str, source: &Path) -> std::io::Result<u64> {
        let size = std::fs::metadata(source)?.len();
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(size >= ZIP64_FROM);
        self.writer.start_file(name, options).map_err(std::io::Error::other)?;
        let copied = std::io::copy(&mut std::fs::File::open(source)?, &mut self.writer)?;
        Ok(copied)
    }

    pub fn finish(self) -> std::io::Result<()> {
        let mut file = self.writer.finish().map_err(std::io::Error::other)?;
        file.flush()?;
        file.sync_all()
    }
}

/// A name that's safe inside an archive: forward slashes only, no leading
/// slash, no "." or ".." folders, no empty segments, no control characters.
pub fn safe_name(name: &str) -> String {
    let cleaned: String = name.chars().map(|character| if character == '\\' || character.is_control() { '_' } else { character }).collect();
    let segments: Vec<&str> = cleaned.split('/').filter(|segment| !segment.is_empty() && *segment != "." && *segment != "..").collect();
    if segments.is_empty() {
        "file".to_string()
    } else {
        segments.join("/")
    }
}

/// Names for the archive, each once: a repeat becomes "name (2).ext",
/// "name (3).ext"... (compared without case, as Windows and macOS do).
pub fn unique_names(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut result = Vec::new();
    for name in names {
        let name = safe_name(&name);
        let mut candidate = name.clone();
        let mut number = 2;
        while taken.contains(&candidate.to_lowercase()) {
            let (folder, file) = name.rfind('/').map_or(("", name.as_str()), |slash| name.split_at(slash + 1));
            let (base, extension) = crate::util::split_extension(file);
            candidate = if extension.is_empty() { format!("{folder}{file} ({number})") } else { format!("{folder}{base} ({number}).{extension}") };
            number += 1;
        }
        taken.insert(candidate.to_lowercase());
        result.push(candidate);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_each_file_once() {
        let names = unique_names(["a.png", "A.png", "a.png", "notes", "notes", "dir/a.png"].map(String::from));
        assert_eq!(names, ["a.png", "A (2).png", "a (3).png", "notes", "notes (2)", "dir/a.png"]);
        assert_eq!(safe_name("/../x\\y/./z"), "x_y/z");
        assert_eq!(safe_name(".."), "file");
    }

    fn write(folder: &Path, files: &[(&str, &[u8])]) -> std::path::PathBuf {
        let archive = folder.join("test.zip");
        let mut stream = ZipStream::create(&archive).unwrap();
        for (index, (name, data)) in files.iter().enumerate() {
            let source = folder.join(format!("source-{index}"));
            std::fs::write(&source, data).unwrap();
            assert_eq!(stream.add_file(name, &source).unwrap(), data.len() as u64);
        }
        stream.finish().unwrap();
        archive
    }

    #[test]
    fn writes_stored_entries_with_utf8_names() {
        let folder = std::env::temp_dir().join(format!("aktar-zip-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let archive = write(&folder, &[("Ekran görüntüsü.png", b"png bytes"), ("a.txt", b"hello"), ("a (2).txt", b"again")]);
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
        assert_eq!(zip.len(), 3);
        {
            let entry = zip.by_index(0).unwrap();
            assert_eq!(entry.name().unwrap(), "Ekran görüntüsü.png");
            assert_eq!(entry.compression(), CompressionMethod::Stored);
            assert_eq!(entry.size(), 9);
        }
        let mut text = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("a (2).txt").unwrap(), &mut text).unwrap();
        assert_eq!(text, "again");
        // The UTF-8 flag (general purpose bit 11) on the name that needs it.
        let bytes = std::fs::read(&archive).unwrap();
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        assert_ne!(flags & 0x0800, 0);
        // Checked by Info-ZIP where it's installed.
        if let Ok(output) = std::process::Command::new("unzip").arg("-t").arg(&archive).output() {
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn writes_zip64_entries_for_large_files() {
        // A small file written as if it were large: the ZIP64 extra field
        // (header 0x0001) is there and the archive still reads.
        let folder = std::env::temp_dir().join(format!("aktar-zip64-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let archive = folder.join("large.zip");
        let source = folder.join("source");
        std::fs::write(&source, b"data").unwrap();
        let mut writer = ZipWriter::new(std::fs::File::create(&archive).unwrap());
        writer.start_file("big.bin", SimpleFileOptions::default().compression_method(CompressionMethod::Stored).large_file(true)).unwrap();
        std::io::copy(&mut std::fs::File::open(&source).unwrap(), &mut writer).unwrap();
        writer.finish().unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let name_length = u16::from_le_bytes([bytes[26], bytes[27]]) as usize;
        let extra_length = u16::from_le_bytes([bytes[28], bytes[29]]) as usize;
        let extra = &bytes[30 + name_length..30 + name_length + extra_length];
        assert!(extra.len() >= 4 && u16::from_le_bytes([extra[0], extra[1]]) == 1, "ZIP64 extra field");
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
        assert_eq!(zip.by_index(0).unwrap().size(), 4);
        if let Ok(output) = std::process::Command::new("unzip").arg("-t").arg(&archive).output() {
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A real 4 GB+ entry from a sparse file. Writes over 4 GB to disk, so
    /// it's run by hand: `cargo test --lib zip_over_4_gb -- --ignored`.
    #[test]
    #[ignore]
    fn zip_over_4_gb() {
        let folder = std::env::temp_dir().join(format!("aktar-zip-big-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("sparse");
        std::fs::File::create(&source).unwrap().set_len(ZIP64_FROM + 10).unwrap();
        let archive = folder.join("big.zip");
        let mut stream = ZipStream::create(&archive).unwrap();
        stream.add_file("sparse.bin", &source).unwrap();
        stream.add_file("sparse 2.bin", &source).unwrap();
        stream.finish().unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
        assert_eq!(zip.by_index(1).unwrap().size(), ZIP64_FROM + 10);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
