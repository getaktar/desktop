//! Secrets (Access Key ID, Secret Access Key, session token, the Cloudflare
//! and link shortener tokens, the local API token, the VirusTotal API key
//! and Aktar Edge keys) live only in Windows Credential Manager (the Secret Service on
//! Linux), never in the JSON config or the SQLite history.

use serde::{Deserialize, Serialize};

use crate::t;

const CREDENTIALS_SERVICE: &str = "com.getaktar.windows.credentials";
const LOCAL_API_SERVICE: &str = "com.getaktar.windows.local-api";
const LOCAL_API_ACCOUNT: &str = "token";
/// The named tokens, a JSON array (`local_api::tokens`).
const LOCAL_API_TOKENS_ACCOUNT: &str = "tokens";
/// History sync's data key, group and epoch (never the passphrase).
const SYNC_SERVICE: &str = "com.getaktar.windows.sync";
const SYNC_ACCOUNT: &str = "key";
/// The VirusTotal API key received files are checked with.
const VIRUS_TOTAL_SERVICE: &str = "com.getaktar.windows.virustotal";
const VIRUS_TOTAL_ACCOUNT: &str = "apiKey";
/// Aktar Edge keys (the Mac repo's docs/aktar-edge.md, "The edge key"):
/// one item per destination, user = the destination's id.
const EDGE_SERVICE: &str = "com.getaktar.windows.edge";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    #[serde(default)]
    pub session_token: Option<String>,
    /// A Cloudflare API token that can purge the destination's zone cache,
    /// for replaced files; see `cloudflare`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_token: Option<String>,
    /// The API key, signature or token of the destination's link shortener
    /// (`DestinationConfig::short_links`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_link_token: Option<String>,
    /// SFTP: the passphrase of an encrypted private key in
    /// `secret_access_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_passphrase: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[cfg_attr(not(target_os = "linux"), error("{}", t!("No credentials found in Credential Manager for this destination.")))]
    #[cfg_attr(target_os = "linux", error("{}", t!("No credentials found in the system keyring for this destination.")))]
    NotFound,
    /// The Secret Service is locked and its unlock prompt was dismissed
    /// (a desktop that logged in without a password leaves it locked).
    #[cfg(target_os = "linux")]
    #[error("{}", t!("The system keyring is locked. Unlock it with your login password when it asks, then try again."))]
    Locked,
    #[cfg_attr(not(target_os = "linux"), error("{}", t!("Credential Manager error ({0}).", .0)))]
    #[cfg_attr(target_os = "linux", error("{}", t!("System keyring error ({0}).", .0)))]
    Store(String),
}

impl From<keyring_core::Error> for CredentialError {
    fn from(error: keyring_core::Error) -> Self {
        match error {
            keyring_core::Error::NoEntry => CredentialError::NotFound,
            #[cfg(target_os = "linux")]
            keyring_core::Error::NoStorageAccess(_) => CredentialError::Locked,
            other => CredentialError::Store(other.to_string()),
        }
    }
}

fn entry(service: &str, account: &str) -> Result<keyring_core::Entry, CredentialError> {
    Ok(keyring_core::Entry::new_in_store(&store()?, service, account)?)
}

/// The platform's credential store, set up as keyring 3 had it, so what
/// earlier versions saved is found under the same names: on Windows a
/// generic credential named `{account}.{service}`, on Linux a Secret
/// Service item with `service` and `username` attributes. A store per
/// entry, so on Linux each request opens its own D-Bus connection as
/// before, and a keyring that wasn't there yet is found on the next try.
fn store() -> keyring_core::Result<std::sync::Arc<keyring_core::CredentialStore>> {
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new()?;
    #[cfg(target_os = "linux")]
    let store = dbus_secret_service_keyring_store::Store::new()?;
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new()?;
    Ok(store)
}

/// The most one entry holds: Credential Manager caps a secret at 2560
/// bytes, which an RSA private key (SFTP) can pass.
const ENTRY_LIMIT: usize = 2400;

/// The entry that holds part `index` (from 1) of a destination's
/// credentials when they don't fit in one.
fn chunk_account(account: &str, index: usize) -> String {
    format!("{account}#{index}")
}

pub fn save(credentials: &StorageCredentials, destination_id: &str) -> Result<(), CredentialError> {
    let json = serde_json::to_vec(credentials).map_err(|error| CredentialError::Store(error.to_string()))?;
    save_chunked(CREDENTIALS_SERVICE, destination_id, &json)
}

/// Raw UTF-8 bytes: Credential Manager caps a secret at 2560 bytes, and
/// storing it as a password (UTF-16) would halve the room a long STS
/// session token needs. What doesn't fit (a long private key, many API
/// tokens) goes in numbered entries next to it, and the entry itself says
/// how many: the JSON is the same, only split.
fn save_chunked(service: &str, account: &str, json: &[u8]) -> Result<(), CredentialError> {
    let chunks: Vec<&[u8]> = if json.len() > ENTRY_LIMIT { json.chunks(ENTRY_LIMIT).collect() } else { Vec::new() };
    for (index, chunk) in chunks.iter().enumerate() {
        entry(service, &chunk_account(account, index + 1))?.set_secret(chunk)?;
    }
    if chunks.is_empty() {
        entry(service, account)?.set_secret(json)?;
    } else {
        let index = serde_json::json!({ "aktarChunks": chunks.len() });
        entry(service, account)?.set_secret(index.to_string().as_bytes())?;
    }
    delete_chunks(service, account, chunks.len() + 1);
    Ok(())
}

/// Removes the numbered entries from `from` on.
fn delete_chunks(service: &str, account: &str, from: usize) {
    for index in from.. {
        let Ok(entry) = entry(service, &chunk_account(account, index)) else { return };
        if entry.delete_credential().is_err() {
            return;
        }
    }
}

fn load_chunked(service: &str, account: &str) -> Result<Vec<u8>, CredentialError> {
    let json = entry(service, account)?.get_secret()?;
    Ok(match chunk_count(&json) {
        None => json,
        Some(count) => {
            let mut joined = Vec::new();
            for index in 1..=count {
                joined.extend(entry(service, &chunk_account(account, index))?.get_secret()?);
            }
            joined
        }
    })
}

pub fn load(destination_id: &str) -> Result<StorageCredentials, CredentialError> {
    let json = load_chunked(CREDENTIALS_SERVICE, destination_id)?;
    serde_json::from_slice(&json).map_err(|error| CredentialError::Store(error.to_string()))
}

/// How many numbered entries hold the credentials, when the entry is the
/// index `save` writes for ones that don't fit.
fn chunk_count(json: &[u8]) -> Option<usize> {
    let value: serde_json::Value = serde_json::from_slice(json).ok()?;
    let count = value.as_object().filter(|object| object.len() == 1)?.get("aktarChunks")?.as_u64()?;
    usize::try_from(count).ok().filter(|count| (1..=64).contains(count))
}

pub fn delete(destination_id: &str) -> Result<(), CredentialError> {
    delete_chunks(CREDENTIALS_SERVICE, destination_id, 1);
    match entry(CREDENTIALS_SERVICE, destination_id)?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The local API's named tokens (the Mac repo's docs/api-tokens.md): one
/// item holding the JSON array, next to the Default token. None stored is
/// an empty list.
pub fn load_api_tokens() -> Result<Vec<crate::local_api::ApiToken>, CredentialError> {
    match load_chunked(LOCAL_API_SERVICE, LOCAL_API_TOKENS_ACCOUNT) {
        Ok(json) => Ok(crate::local_api::decode_stored_tokens(&json)),
        Err(CredentialError::NotFound) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

pub fn save_api_tokens(tokens: &[crate::local_api::ApiToken]) -> Result<(), CredentialError> {
    let json = serde_json::to_vec(tokens).map_err(|error| CredentialError::Store(error.to_string()))?;
    save_chunked(LOCAL_API_SERVICE, LOCAL_API_TOKENS_ACCOUNT, &json)
}

pub fn load_api_token() -> Option<String> {
    entry(LOCAL_API_SERVICE, LOCAL_API_ACCOUNT)
        .ok()?
        .get_password()
        .ok()
        .filter(|token| !token.is_empty())
}

pub fn save_api_token(token: &str) {
    if let Ok(entry) = entry(LOCAL_API_SERVICE, LOCAL_API_ACCOUNT) {
        let _ = entry.set_password(token);
    }
}

/// History sync's key (docs/history-sync.md, "Keys"): only on this
/// device, in Credential Manager or the Secret Service.
pub fn save_sync_key(grant: &crate::sync::SyncGrant) -> Result<(), CredentialError> {
    let json = serde_json::to_vec(grant).map_err(|error| CredentialError::Store(error.to_string()))?;
    entry(SYNC_SERVICE, SYNC_ACCOUNT)?.set_secret(&json)?;
    Ok(())
}

pub fn load_sync_key() -> Option<crate::sync::SyncGrant> {
    let secret = entry(SYNC_SERVICE, SYNC_ACCOUNT).ok()?.get_secret().ok()?;
    serde_json::from_slice(&secret).ok()
}

/// The VirusTotal API key (Settings, Requests), only on this device.
pub fn load_virus_total_key() -> Option<String> {
    entry(VIRUS_TOTAL_SERVICE, VIRUS_TOTAL_ACCOUNT).ok()?.get_password().ok().filter(|key| !key.trim().is_empty())
}

/// Saves the key; an empty one removes it.
pub fn save_virus_total_key(key: &str) -> Result<(), CredentialError> {
    let entry = entry(VIRUS_TOTAL_SERVICE, VIRUS_TOTAL_ACCOUNT)?;
    let key = key.trim();
    if key.is_empty() {
        return match entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(error) => Err(error.into()),
        };
    }
    entry.set_password(key)?;
    Ok(())
}

/// The destination's Aktar Edge key, or none when it has none here.
pub fn load_edge_key(destination_id: &str) -> Option<String> {
    entry(EDGE_SERVICE, destination_id).ok()?.get_password().ok().filter(|key| !key.is_empty())
}

pub fn save_edge_key(destination_id: &str, key: &str) -> Result<(), CredentialError> {
    entry(EDGE_SERVICE, destination_id)?.set_password(key)?;
    Ok(())
}

pub fn delete_edge_key(destination_id: &str) -> Result<(), CredentialError> {
    match entry(EDGE_SERVICE, destination_id)?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn delete_sync_key() -> Result<(), CredentialError> {
    match entry(SYNC_SERVICE, SYNC_ACCOUNT)?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Credential Manager still names an entry `{account}.{service}`, so
    /// what keyring 3 saved is found.
    #[cfg(windows)]
    #[test]
    fn keeps_the_credential_manager_names() {
        let service = "com.getaktar.windows.test";
        let account = format!("aktar-test-{}", crate::util::new_id());
        let stored = entry(service, &account).unwrap();
        stored.set_secret(b"secret").unwrap();
        let listed = std::process::Command::new("cmdkey").arg(format!("/list:{account}.{service}")).output().unwrap();
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        let read = entry(service, &account).unwrap().get_secret();
        stored.delete_credential().unwrap();
        assert!(listed.contains(&format!("Target: {account}.{service}")), "{listed}");
        assert_eq!(read.unwrap(), b"secret");
        assert!(matches!(stored.get_secret(), Err(keyring_core::Error::NoEntry)));
        assert!(matches!(stored.delete_credential(), Err(keyring_core::Error::NoEntry)));
    }

    #[test]
    fn tells_a_split_entry_from_credentials() {
        assert_eq!(chunk_count(br#"{"aktarChunks":2}"#), Some(2));
        assert_eq!(chunk_count(br#"{"aktarChunks":0}"#), None);
        assert_eq!(chunk_count(br#"{"aktarChunks":2,"accessKeyId":"a"}"#), None);
        assert_eq!(chunk_count(br#"{"accessKeyId":"a","secretAccessKey":"b"}"#), None);
        assert_eq!(chunk_count(b"not json"), None);
        // A 4096-bit RSA key doesn't fit in one entry; split and joined it's
        // the same JSON.
        let credentials = StorageCredentials { access_key_id: "me".into(), secret_access_key: "k".repeat(3400), ..Default::default() };
        let json = serde_json::to_vec(&credentials).unwrap();
        assert!(json.len() > ENTRY_LIMIT);
        let joined: Vec<u8> = json.chunks(ENTRY_LIMIT).flatten().copied().collect();
        assert_eq!(joined, json);
    }
}
