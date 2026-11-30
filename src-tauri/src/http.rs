//! The reqwest clients for everything that isn't the S3 SDK: WebDAV,
//! webhooks, link shorteners, Cloudflare, remote downloads and the checks
//! made with plain requests.
//!
//! reqwest 0.13 would bring aws-lc-rs (which needs CMake and NASM to build
//! on Windows) and trust the operating system's certificate store. The
//! clients here keep what the app has always had: rustls with ring, and
//! Mozilla's root certificates built in, so a link works the same on every
//! computer.

use std::sync::{Once, OnceLock};

/// A client builder with the app's TLS setup. Every client starts here:
/// `reqwest::Client::builder()` on its own panics without a crypto
/// provider, which this installs.
pub fn client_builder() -> reqwest::ClientBuilder {
    install_crypto_provider();
    reqwest::Client::builder().tls_certs_only(root_certificates().iter().cloned())
}

/// A client with the defaults, where `reqwest::Client::new()` would do.
#[cfg(test)]
pub fn client() -> reqwest::Client {
    client_builder().build().expect("the default HTTP client builds")
}

/// Makes ring the process's rustls provider unless one is set already
/// (Tauri and the updater set ring too, when they get there first).
fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
    });
}

/// Mozilla's root certificates, as the webpki-roots crate has them.
fn root_certificates() -> &'static [reqwest::Certificate] {
    static ROOTS: OnceLock<Vec<reqwest::Certificate>> = OnceLock::new();
    ROOTS.get_or_init(|| {
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .filter_map(|certificate| reqwest::Certificate::from_der(certificate).ok())
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_client_with_the_built_in_roots() {
        assert!(root_certificates().len() > 100);
        assert!(client_builder().build().is_ok());
    }

    /// Over the network: `cargo test http -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn reaches_an_https_site() {
        let response = client().get("https://getaktar.com/").send().await.unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        // A certificate no root signed is refused.
        assert!(client().get("https://self-signed.badssl.com/").send().await.is_err());
    }
}
