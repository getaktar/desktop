//! The object keys uploads are on their way to. A key is claimed before the
//! storage is asked whether it's free, so two uploads that need a name of
//! their own never get the same one while neither file is there yet.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::destinations::DestinationConfig;

#[derive(Default)]
pub struct KeyClaims {
    /// The job a storage's key belongs to, by (storage, key).
    owners: Mutex<HashMap<(String, String), String>>,
}

impl KeyClaims {
    /// The claims `job_id` makes at `destination`, given up when dropped:
    /// the upload ended or was cancelled.
    pub fn of<'a>(&'a self, job_id: &str, destination: &DestinationConfig) -> JobClaims<'a> {
        JobClaims { all: self, job_id: job_id.to_string(), storage: storage_id(destination) }
    }
}

/// Two destinations with the same one share their keys.
fn storage_id(destination: &DestinationConfig) -> String {
    [&format!("{:?}", destination.kind()), destination.account_id.as_deref().unwrap_or_default(), &destination.endpoint, &destination.bucket].join("\0")
}

pub struct JobClaims<'a> {
    all: &'a KeyClaims,
    job_id: String,
    storage: String,
}

impl JobClaims<'_> {
    /// False when another upload is going to `key`.
    pub fn claim(&self, key: &str) -> bool {
        let mut owners = self.all.owners.lock().unwrap();
        *owners.entry((self.storage.clone(), key.to_string())).or_insert_with(|| self.job_id.clone()) == self.job_id
    }
}

impl Drop for JobClaims<'_> {
    fn drop(&mut self) {
        // Never a panic while another one unwinds.
        if let Ok(mut owners) = self.all.owners.lock() {
            owners.retain(|_, owner| *owner != self.job_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(id: &str, bucket: &str) -> DestinationConfig {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "preset": "customS3", "endpoint": "https://s3.example.com", "region": "auto", "bucket": bucket,
            "publicBaseURL": "https://f.example.com", "objectPathTemplate": "{filename}", "forcePathStyle": true,
        }))
        .unwrap()
    }

    #[test]
    fn a_key_is_one_uploads_until_it_ends() {
        let claims = KeyClaims::default();
        let first = claims.of("1", &destination("A", "files"));
        // Another destination for the same bucket.
        let second = claims.of("2", &destination("B", "files"));
        let elsewhere = claims.of("3", &destination("C", "other"));
        assert!(first.claim("a.png"));
        assert!(first.claim("a.png"));
        assert!(!second.claim("a.png"));
        assert!(second.claim("a 2.png"));
        assert!(elsewhere.claim("a.png"));
        drop(elsewhere);
        assert!(!second.claim("a.png"));
        drop(first);
        assert!(second.claim("a.png"));
        drop(second);
        assert!(claims.owners.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn uploads_of_one_name_at_once_get_keys_of_their_own() {
        let folder = std::env::temp_dir().join(format!("aktar-claims-{}", crate::util::new_id()));
        std::fs::create_dir_all(folder.join("shots")).unwrap();
        std::fs::write(folder.join("shots/a.png"), b"x").unwrap();
        let mut config = destination("L", "");
        config.preset = serde_json::from_value(serde_json::json!("localFolder")).unwrap();
        config.endpoint = folder.to_string_lossy().into_owned();
        let storage = crate::storage::backend(&config, &Default::default()).unwrap();
        let all = KeyClaims::default();
        let jobs: Vec<JobClaims> = (0..6).map(|job| all.of(&job.to_string(), &config)).collect();
        let picked = jobs.iter().map(|job| crate::bucket::available_key_where(&storage, "a.png", "shots/", |key| job.claim(key)));
        let mut keys: Vec<String> = futures_util::future::join_all(picked).await.into_iter().map(Result::unwrap).collect();
        keys.sort();
        assert_eq!(keys, (2..8).map(|number| format!("shots/a {number}.png")).collect::<Vec<_>>());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
