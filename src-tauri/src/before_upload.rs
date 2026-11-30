//! A destination's Before Upload script (the Mac app's
//! docs/destination-automation.md, "Before upload"): run on a copy of each
//! file before anything else happens to it, so it can change the file, give
//! it another name, or stop the upload.
//!
//! - Arguments: the copy's path, the file's name, the destination's name
//!   (also `AKTAR_FILE`, `AKTAR_FILENAME`, `AKTAR_DESTINATION`), and the same
//!   as JSON on standard input.
//! - Exit 0: the upload goes on with the copy as the script left it; the
//!   first line it prints, when there is one, is the new name.
//! - Any other exit, or no answer within `TIMEOUT`: the upload stops, with
//!   the last line of standard error as the reason.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;

use crate::destinations::DestinationConfig;
use crate::t;

pub const TIMEOUT: Duration = Duration::from_secs(30);

/// The copy to upload, its folder (removed once the upload is done with
/// it), and the name it goes by.
pub struct Hooked {
    pub path: PathBuf,
    pub folder: PathBuf,
    pub filename: String,
}

/// The name the upload goes by: the first non-empty line the script
/// printed, when it's a plain file name, keeping the extension when the new
/// name has none. Anything else keeps `original`.
pub fn new_name(output: &str, original: &str) -> String {
    let Some(line) = output.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return original.to_string();
    };
    let forbidden = |c: char| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0') || c.is_control();
    if line == "." || line == ".." || line.starts_with('.') || line.chars().count() > 255 || line.chars().any(forbidden) {
        return original.to_string();
    }
    let original_extension = crate::util::split_extension(original).1;
    if crate::util::split_extension(line).1.is_empty() && !original_extension.is_empty() {
        return format!("{line}.{original_extension}");
    }
    line.to_string()
}

/// The last non-empty line of standard error, shortened.
pub fn reason(error_output: &str) -> Option<String> {
    let line = error_output.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    Some(if line.chars().count() > 200 { format!("{}…", line.chars().take(200).collect::<String>()) } else { line.to_string() })
}

fn script_name(script: &str) -> &str {
    crate::util::last_component(script)
}

fn stopped(script: &str, reason: Option<String>) -> String {
    match reason {
        Some(reason) => t!("“{0}” stopped the upload: {1}", script_name(script), reason),
        None => t!("“{0}” stopped the upload.", script_name(script)),
    }
}

/// Runs `script` on a copy of `path`.
pub async fn run(script: &str, path: &Path, filename: &str, destination: &DestinationConfig) -> Result<Hooked, String> {
    if !Path::new(script).is_file() {
        return Err(stopped(script, Some(t!("The script isn’t there any more."))));
    }
    let folder = std::env::temp_dir().join(format!("aktar-before-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let copy = folder.join(filename);
    if let Err(error) = std::fs::copy(path, &copy) {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(error.to_string());
    }
    match execute(script, &copy, filename, destination).await {
        Ok(printed) if copy.is_file() => Ok(Hooked { path: copy, folder, filename: new_name(&printed, filename) }),
        Ok(_) => {
            let _ = std::fs::remove_dir_all(&folder);
            Err(stopped(script, Some(t!("The file was gone after the script ran."))))
        }
        Err(reason) => {
            let _ = std::fs::remove_dir_all(&folder);
            Err(stopped(script, reason))
        }
    }
}

/// What the script printed, or why it stopped the upload.
async fn execute(script: &str, copy: &Path, filename: &str, destination: &DestinationConfig) -> Result<String, Option<String>> {
    let extension = crate::util::split_extension(script_name(script)).1.to_ascii_lowercase();
    let mut command = match extension.as_str() {
        "ps1" => {
            let mut command = tokio::process::Command::new("powershell");
            command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script]);
            command
        }
        #[cfg(unix)]
        "sh" => {
            let mut command = tokio::process::Command::new("sh");
            command.arg(script);
            command
        }
        _ => tokio::process::Command::new(script),
    };
    let copy_path = copy.to_string_lossy().to_string();
    // PowerShell's -File reads an argument starting with "-" as a parameter
    // name; such a value is still in the variables and the JSON.
    let safe = |value: &str| if extension == "ps1" && value.starts_with('-') { String::new() } else { value.to_string() };
    command
        .args([safe(&copy_path), safe(filename), safe(&destination.name)])
        .env("AKTAR_FILE", &copy_path)
        .env("AKTAR_FILENAME", filename)
        .env("AKTAR_DESTINATION", &destination.name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::watched::platform::hide_console(&mut command);
    let mut child = command.spawn().map_err(|error| Some(error.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let payload = serde_json::json!({
            "event": "beforeUpload",
            "file": { "path": copy_path, "name": filename, "size": std::fs::metadata(copy).map(|m| m.len()).unwrap_or(0) },
            "destination": { "id": destination.id, "name": destination.name },
        });
        let _ = stdin.write_all(payload.to_string().as_bytes()).await;
    }
    let output = match tokio::time::timeout(TIMEOUT, child.wait_with_output()).await {
        Err(_) => return Err(Some(t!("It took longer than 30 seconds."))),
        Ok(result) => result.map_err(|error| Some(error.to_string()))?,
    };
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let detail = reason(&String::from_utf8_lossy(&output.stderr));
        Err(detail.or_else(|| output.status.code().map(|code| t!("It exited with code {0}.", code))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_new_name() {
        assert_eq!(new_name("", "a.png"), "a.png");
        assert_eq!(new_name("\n  report-2026.pdf  \nmore", "a.pdf"), "report-2026.pdf");
        assert_eq!(new_name("shot", "a.png"), "shot.png");
        assert_eq!(new_name("shot.webp", "a.png"), "shot.webp");
        for bad in ["../x.png", "a/b.png", "C:\\x.png", ".hidden", "..", "a:b", "a|b.png"] {
            assert_eq!(new_name(bad, "a.png"), "a.png", "{bad}");
        }
        assert_eq!(new_name(&"x".repeat(300), "a.png"), "a.png");
    }

    #[test]
    fn reads_the_reason() {
        assert_eq!(reason(" \n"), None);
        assert_eq!(reason("warning: x\nblocked: contains a token\n").as_deref(), Some("blocked: contains a token"));
        assert_eq!(reason(&"y".repeat(250)).map(|r| r.chars().count()), Some(201));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_script_that_renames_changes_or_stops() {
        let folder = std::env::temp_dir().join(format!("aktar-before-test-{}", crate::util::new_id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("in.txt");
        std::fs::write(&file, "hello").unwrap();
        let destination: DestinationConfig = serde_json::from_value(serde_json::json!({
            "id": "A", "name": "Docs", "preset": "minIO", "endpoint": "https://e.example.com", "region": "", "bucket": "b",
            "publicBaseURL": "https://p.example.com", "objectPathTemplate": "{uuid}.{ext}", "forcePathStyle": false,
        }))
        .unwrap();
        let rename = folder.join("rename.sh");
        std::fs::write(&rename, "#!/bin/sh\nprintf 'HELLO' > \"$1\"\necho renamed\n").unwrap();
        let hooked = run(rename.to_str().unwrap(), &file, "in.txt", &destination).await.unwrap();
        assert_eq!(hooked.filename, "renamed.txt");
        assert_eq!(std::fs::read_to_string(&hooked.path).unwrap(), "HELLO");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello", "the original stays as it was");
        let _ = std::fs::remove_dir_all(&hooked.folder);

        let stop = folder.join("stop.sh");
        std::fs::write(&stop, "#!/bin/sh\necho 'has a secret' >&2\nexit 3\n").unwrap();
        let error = run(stop.to_str().unwrap(), &file, "in.txt", &destination).await.err().unwrap();
        assert!(error.contains("stop.sh") && error.contains("has a secret"), "{error}");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
