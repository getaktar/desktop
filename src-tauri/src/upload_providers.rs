//! Services that are a custom uploader with a fixed request (the Mac
//! repo's docs/upload-providers.json, copied to docs/ in this repo; see
//! docs/more-destinations.md, "Upload provider list"). A destination made
//! from one is a plain custom uploader with `upload_provider` set to the
//! service's id, so adding a service is data, not code. The form reads the
//! list itself (src/lib/uploadProviders.ts); here it's for imports, the
//! provider's name and the types it takes.

use serde::Deserialize;

use crate::custom_uploader::HttpUploader;

const PROVIDERS_JSON: &str = include_str!("../../docs/upload-providers.json");

#[derive(Deserialize)]
struct File {
    providers: Vec<Provider>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub http_uploader: HttpUploader,
    /// MIME types it takes (`image/*`); empty takes anything.
    #[serde(default)]
    pub accepts: Vec<String>,
    #[serde(default)]
    pub max_bytes: Option<u64>,
}

pub fn all() -> Vec<Provider> {
    serde_json::from_str::<File>(PROVIDERS_JSON).map(|file| file.providers).unwrap_or_default()
}

/// The provider with this id, when this version knows it.
pub fn find(id: &str) -> Option<Provider> {
    all().into_iter().find(|provider| provider.id == id)
}

/// Imgur's endpoint and request, for imports.
pub fn imgur_destination_parts() -> (String, HttpUploader) {
    let provider = find("imgur").expect("docs/upload-providers.json lists imgur");
    (provider.endpoint, provider.http_uploader)
}

impl Provider {
    /// Why a file was refused: "Imgur takes only images." for a list of
    /// images, else the general words.
    pub fn refusal(&self) -> String {
        if self.accepts.iter().all(|accepted| accepted == "image/*") {
            crate::t!("{0} takes only images.", self.name)
        } else {
            crate::t!("{0} doesn’t take this type of file.", self.name)
        }
    }

    /// Whether a file of this MIME type may be sent.
    pub fn accepts(&self, mime: &str) -> bool {
        self.accepts.is_empty()
            || self.accepts.iter().any(|accepted| match accepted.strip_suffix("/*") {
                Some(family) => mime.split('/').next().is_some_and(|own| own.eq_ignore_ascii_case(family)),
                None => accepted.eq_ignore_ascii_case(mime),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list() {
        let imgur = find("imgur").unwrap();
        assert_eq!(imgur.name, "Imgur");
        assert_eq!(imgur.http_uploader.file_field, "image");
        assert_eq!(imgur.http_uploader.headers[0].value, "Client-ID {token}");
        assert_eq!(imgur.http_uploader.delete_method, "DELETE");
        assert!(imgur.http_uploader.problem().is_none());
        assert!(imgur.accepts("image/png") && !imgur.accepts("video/mp4"));
        assert_eq!(imgur.refusal(), "Imgur takes only images.");
        assert!(find("nope").is_none());
    }

    #[test]
    fn is_the_same_as_the_mac_apps() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/upload-providers.json");
        // Only where the Mac repo sits next to this one and has the list.
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, PROVIDERS_JSON, "copy mac/docs/upload-providers.json to docs/");
        }
    }
}
