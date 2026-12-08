//! Named API tokens (the Mac repo's docs/api-tokens.md): the token every
//! companion has used so far stays as **Default**, and the user can add one
//! token per client, with full or read-only access, and revoke each on its
//! own. The secrets live in the credential store (`credentials`), one item
//! holding a JSON array of the named tokens; the Default token keeps its own
//! item and format. Tokens are never synced, transferred or logged.

use std::collections::HashMap;

use base64::Engine as _;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use serde::{Deserialize, Serialize};

/// The name the Default token goes by (in the access log and `GET
/// /v1/tokens`); the UI shows it translated.
pub const DEFAULT_NAME: &str = "Default";
/// `lastUsedAt` is written at most this often per token.
const TOUCH_INTERVAL_MILLIS: i64 = 60_000;
const MAX_NAME_LENGTH: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Full,
    Read,
}

impl Access {
    /// Read-only tokens may only `GET` (and `HEAD`).
    pub fn allows(self, method: &str) -> bool {
        self == Access::Full || matches!(method, "GET" | "HEAD")
    }
}

/// A named token as stored: `{ "id", "name", "token", "access", "createdAt",
/// "lastUsedAt" }`, dates ISO 8601 UTC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiToken {
    pub id: String,
    pub name: String,
    pub token: String,
    pub access: Access,
    pub created_at: String,
    #[serde(default)]
    pub last_used_at: Option<String>,
}

/// A token without its secret: the list in Settings and `GET /v1/tokens`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    pub id: String,
    pub name: String,
    pub access: Access,
    pub created_at: Option<String>,
    pub last_used_at: Option<String>,
    pub is_default: bool,
}

/// Who sent a request, once its token checked out.
#[derive(Debug, Clone, PartialEq)]
pub struct Client {
    pub id: String,
    pub name: String,
    pub access: Access,
    pub is_default: bool,
}

/// The token's id: lowercase hex of SHA-256 over its UTF-8 bytes, the
/// first 16 characters. The Default token's is made the same way.
pub fn token_id(token: &str) -> String {
    let hash = <sha2::Sha256 as sha2::Digest>::digest(token.as_bytes());
    crate::util::hex(&hash)[..16].to_string()
}

/// A new named token: `akt_` and 32 random bytes as base64url without
/// padding (43 characters).
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    format!("akt_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// Reads the stored array; an entry that doesn't decode, or whose secret
/// is empty, is skipped rather than losing the rest.
pub fn decode_stored(data: &[u8]) -> Vec<ApiToken> {
    let Ok(values) = serde_json::from_slice::<Vec<serde_json::Value>>(data) else { return Vec::new() };
    values
        .into_iter()
        .filter_map(|value| serde_json::from_value::<ApiToken>(value).ok())
        .filter(|token| !token.token.is_empty())
        .map(|mut token| {
            token.id = token_id(&token.token);
            token
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct Tokens {
    pub default: String,
    pub named: Vec<ApiToken>,
    /// When Default was last used, kept in settings (it has no stored item
    /// of its own beyond the secret).
    pub default_last_used: Option<String>,
    /// When each token's `lastUsedAt` was last written, by id.
    written: HashMap<String, i64>,
}

impl Tokens {
    pub fn new(default: String, named: Vec<ApiToken>, default_last_used: Option<String>) -> Self {
        Self { default, named, default_last_used, written: HashMap::new() }
    }

    /// The client whose token `candidate` is, compared in constant time
    /// with each one.
    pub fn authenticate(&self, candidate: &str) -> Option<Client> {
        let mut found = None;
        if !self.default.is_empty() && constant_time_equals(candidate.as_bytes(), self.default.as_bytes()) {
            found = Some(Client { id: token_id(&self.default), name: DEFAULT_NAME.into(), access: Access::Full, is_default: true });
        }
        for token in &self.named {
            if constant_time_equals(candidate.as_bytes(), token.token.as_bytes()) && found.is_none() {
                found = Some(Client { id: token.id.clone(), name: token.name.clone(), access: token.access, is_default: false });
            }
        }
        found
    }

    /// The secret `/v1/hello` keys its proof with: the token `client`
    /// names, else the Default token. An unknown id isn't reported as such.
    pub fn hello_key(&self, client: Option<&str>) -> &str {
        client
            .and_then(|id| self.named.iter().find(|token| token.id == id.trim().to_ascii_lowercase()))
            .map_or(self.default.as_str(), |token| token.token.as_str())
    }

    /// Default first, then the named tokens in the order they were made.
    pub fn list(&self) -> Vec<TokenInfo> {
        let mut list = Vec::with_capacity(self.named.len() + 1);
        if !self.default.is_empty() {
            list.push(TokenInfo {
                id: token_id(&self.default),
                name: DEFAULT_NAME.into(),
                access: Access::Full,
                created_at: None,
                last_used_at: self.default_last_used.clone(),
                is_default: true,
            });
        }
        list.extend(self.named.iter().map(|token| TokenInfo {
            id: token.id.clone(),
            name: token.name.clone(),
            access: token.access,
            created_at: Some(token.created_at.clone()),
            last_used_at: token.last_used_at.clone(),
            is_default: false,
        }));
        list
    }

    /// Notes that `client` was used at `now`; true when that's worth
    /// writing (the first use, or a minute after the last write).
    pub fn touch(&mut self, client: &Client, now: i64) -> bool {
        if self.written.get(&client.id).is_some_and(|written| now - written < TOUCH_INTERVAL_MILLIS) {
            return false;
        }
        let date = crate::util::iso8601(now);
        if client.is_default {
            if token_id(&self.default) != client.id {
                return false;
            }
            self.default_last_used = Some(date);
        } else {
            let Some(token) = self.named.iter_mut().find(|token| token.id == client.id) else { return false };
            token.last_used_at = Some(date);
        }
        self.written.insert(client.id.clone(), now);
        true
    }
}

/// The trimmed name, or why it can't be used: 1 to 60 characters and not
/// the name of another token (Default included), case ignored.
pub fn check_name(name: &str, tokens: &[ApiToken]) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(crate::t!("Enter a name for the token."));
    }
    if name.chars().count() > MAX_NAME_LENGTH {
        return Err(crate::t!("Use a name of at most 60 characters."));
    }
    let taken = name.eq_ignore_ascii_case(DEFAULT_NAME) || tokens.iter().any(|token| token.name.to_lowercase() == name.to_lowercase());
    if taken {
        return Err(crate::t!("A token with this name already exists."));
    }
    Ok(name.to_string())
}

fn constant_time_equals(lhs: &[u8], rhs: &[u8]) -> bool {
    if lhs.len() != rhs.len() {
        return false;
    }
    lhs.iter().zip(rhs).fold(0u8, |difference, (a, b)| difference | (a ^ b)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str, access: Access) -> ApiToken {
        let token = new_token();
        ApiToken { id: token_id(&token), name: name.into(), token, access, created_at: "2026-12-08T10:00:00Z".into(), last_used_at: None }
    }

    #[test]
    fn makes_tokens_in_the_spec_format() {
        let token = new_token();
        assert!(token.starts_with("akt_"));
        assert_eq!(token.len(), 4 + 43);
        assert!(token[4..].bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'));
        assert_ne!(new_token(), token);
        // SHA-256("secret") = 2bb80d537b1da3e3...
        assert_eq!(token_id("secret"), "2bb80d537b1da3e3");
        assert_eq!(token_id("secret").len(), 16);
    }

    #[test]
    fn checks_names() {
        let tokens = vec![named("Raycast", Access::Full)];
        assert_eq!(check_name("  Obsidian  ", &tokens).unwrap(), "Obsidian");
        assert!(check_name("   ", &tokens).is_err());
        assert!(check_name(&"a".repeat(61), &tokens).is_err());
        assert!(check_name(&"ş".repeat(60), &tokens).is_ok());
        assert!(check_name("raycast", &tokens).is_err());
        assert!(check_name("default", &tokens).is_err());
    }

    #[test]
    fn authenticates_each_token() {
        let read = named("Script", Access::Read);
        let tokens = Tokens::new("defaulttoken".into(), vec![read.clone()], None);
        let default = tokens.authenticate("defaulttoken").unwrap();
        assert!(default.is_default);
        assert_eq!(default.access, Access::Full);
        assert_eq!(default.name, "Default");
        let client = tokens.authenticate(&read.token).unwrap();
        assert_eq!(client.id, read.id);
        assert_eq!(client.access, Access::Read);
        assert!(tokens.authenticate("nope").is_none());
        assert!(tokens.authenticate("").is_none());
        assert!(Access::Read.allows("GET") && Access::Read.allows("HEAD"));
        assert!(!Access::Read.allows("POST") && !Access::Read.allows("DELETE") && !Access::Read.allows("PATCH"));
        assert!(Access::Full.allows("DELETE"));
    }

    #[test]
    fn says_hello_with_the_named_token() {
        let obsidian = named("Obsidian", Access::Full);
        let tokens = Tokens::new("defaulttoken".into(), vec![obsidian.clone()], None);
        assert_eq!(tokens.hello_key(None), "defaulttoken");
        assert_eq!(tokens.hello_key(Some(&obsidian.id)), obsidian.token);
        assert_eq!(tokens.hello_key(Some(&obsidian.id.to_uppercase())), obsidian.token);
        assert_eq!(tokens.hello_key(Some("0123456789abcdef")), "defaulttoken");
    }

    #[test]
    fn lists_default_first_without_secrets() {
        let cli = named("CLI", Access::Read);
        let tokens = Tokens::new("defaulttoken".into(), vec![cli.clone()], None);
        let list = tokens.list();
        assert_eq!(list.len(), 2);
        assert!(list[0].is_default);
        assert_eq!(list[0].id, token_id("defaulttoken"));
        assert_eq!(list[1].name, "CLI");
        let json = serde_json::to_string(&list).unwrap();
        assert!(!json.contains(&cli.token) && !json.contains("defaulttoken"));
        assert!(json.contains(r#""access":"read""#) && json.contains(r#""isDefault":true"#));
    }

    #[test]
    fn writes_last_used_at_most_once_a_minute() {
        let cli = named("CLI", Access::Full);
        let mut tokens = Tokens::new("defaulttoken".into(), vec![cli.clone()], None);
        let client = tokens.authenticate(&cli.token).unwrap();
        assert!(tokens.touch(&client, 1_000_000));
        assert!(!tokens.touch(&client, 1_030_000));
        assert!(tokens.touch(&client, 1_061_000));
        assert_eq!(tokens.named[0].last_used_at.as_deref(), Some(crate::util::iso8601(1_061_000).as_str()));
        let default = tokens.authenticate("defaulttoken").unwrap();
        assert!(tokens.touch(&default, 1_000_000));
        assert!(tokens.default_last_used.is_some());
    }

    #[test]
    fn reads_the_stored_array_leniently() {
        let cli = named("CLI", Access::Read);
        let mut stored = serde_json::to_value(vec![cli.clone()]).unwrap();
        stored.as_array_mut().unwrap().push(serde_json::json!({ "name": "broken" }));
        let decoded = decode_stored(stored.to_string().as_bytes());
        assert_eq!(decoded, vec![cli]);
        assert!(decode_stored(b"not json").is_empty());
        let json = serde_json::to_value(&decoded).unwrap();
        assert_eq!(json[0]["access"], "read");
        assert!(json[0].get("createdAt").is_some() && json[0].get("lastUsedAt").is_some());
    }
}
