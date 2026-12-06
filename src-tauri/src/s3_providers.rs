//! S3-compatible services offered under Other S3-Compatible: the Mac app's
//! docs/s3-providers.json, copied to docs/ in this repo. The form reads the
//! list itself (src/lib/s3Providers.ts); here it's only for the service's
//! name where a destination's provider is shown (the local API).

use serde::Deserialize;

pub(crate) const PROVIDERS_JSON: &str = include_str!("../../docs/s3-providers.json");

#[derive(Deserialize)]
struct File {
    providers: Vec<Provider>,
}

#[derive(Deserialize)]
struct Provider {
    id: String,
    name: String,
}

/// The service's name, when `id` is one of them.
pub fn name(id: &str) -> Option<String> {
    let file: File = serde_json::from_str(PROVIDERS_JSON).ok()?;
    file.providers.into_iter().find(|provider| provider.id == id).map(|provider| provider.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list() {
        assert_eq!(name("wasabi").as_deref(), Some("Wasabi"));
        assert_eq!(name("hetzner").as_deref(), Some("Hetzner Object Storage"));
        assert_eq!(name("nope"), None);
    }

    #[test]
    fn is_the_same_as_the_mac_apps() {
        let mac = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mac/docs/s3-providers.json");
        // Only where the Mac repo sits next to this one.
        if let Ok(mac) = std::fs::read_to_string(mac) {
            assert_eq!(mac, PROVIDERS_JSON, "copy mac/docs/s3-providers.json to docs/");
        }
    }
}
