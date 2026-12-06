//! FTPS: the certificate check and the TLS connector suppaftp uses for the
//! control connection and every data connection.
//!
//! The server's certificate is checked against the system's roots and the
//! host name (rustls-platform-verifier). One that fails is trusted on
//! first use, like an SSH host key, but only through Test Connection: the
//! app shows its fingerprint (`SHA256:` + unpadded base64 of the SHA-256
//! of the leaf certificate's DER) and saving keeps it. After that the
//! saved certificate is accepted whatever its name, issuer or dates, and
//! another certificate only when the system accepts it.
//!
//! Data connections use the control connection's rustls `ClientConfig`
//! (the same connector), so they can resume its TLS session from the
//! config's session store, which vsftpd (`require_ssl_reuse`) and
//! FileZilla Server ask for.

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use base64ct::{Base64Unpadded, Encoding};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use suppaftp::tokio::{AsyncRustlsStream, AsyncTlsConnector};
use suppaftp::{FtpError, FtpResult};
use tokio::net::TcpStream;

use crate::CONNECT_TIMEOUT;

/// Why the system didn't accept a certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateIssue {
    /// Self-signed, or signed by an issuer this device doesn't trust.
    UnknownIssuer,
    /// Made for another host name.
    WrongName,
    Expired,
    NotYetValid,
    Revoked,
    /// Anything else, as rustls words it.
    Other(String),
}

impl std::fmt::Display for CertificateIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownIssuer => write!(f, "it's self-signed or its issuer isn't trusted"),
            Self::WrongName => write!(f, "it's for another server name"),
            Self::Expired => write!(f, "it has expired"),
            Self::NotYetValid => write!(f, "it isn't valid yet"),
            Self::Revoked => write!(f, "it has been revoked"),
            Self::Other(message) => write!(f, "{message}"),
        }
    }
}

impl CertificateIssue {
    /// Whether a platform verifier's own error text means "no trusted root".
    fn reads_as_untrusted(text: &str) -> bool {
        let text = text.to_ascii_lowercase();
        ["not trusted", "-67843", "untrustedroot", "untrusted root", "0x800b0109", "unknownissuer", "unknown issuer"].iter().any(|needle| text.contains(needle))
    }

    pub fn from_rustls(error: &rustls::Error) -> Self {
        match error {
            rustls::Error::InvalidCertificate(error) => match error {
                CertificateError::UnknownIssuer => Self::UnknownIssuer,
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => Self::WrongName,
                CertificateError::Expired | CertificateError::ExpiredContext { .. } => Self::Expired,
                CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => Self::NotYetValid,
                CertificateError::Revoked => Self::Revoked,
                // The platform verifiers report a missing trust anchor as
                // their own error (macOS: "certificate is not trusted",
                // errSecNotTrusted -67843; Windows: CERT_E_UNTRUSTEDROOT),
                // which is the self-signed case people need to recognise.
                other if Self::reads_as_untrusted(&format!("{other:?}")) => Self::UnknownIssuer,
                other => Self::Other(format!("{other:?}")),
            },
            other => Self::Other(other.to_string()),
        }
    }
}

/// `SHA256:` and the unpadded base64 of the SHA-256 of a certificate's
/// DER, as SSH host key fingerprints are written.
pub fn certificate_fingerprint(der: &[u8]) -> String {
    format!("SHA256:{}", Base64Unpadded::encode_string(&Sha256::digest(der)))
}

/// A stored fingerprint as it's compared: trimmed, with `SHA256:` in
/// front (a bare base64 one is taken too). None when it's empty.
pub fn normalize_fingerprint(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let body = text.strip_prefix("SHA256:").or_else(|| text.strip_prefix("sha256:")).unwrap_or(text).trim_end_matches('=');
    Some(format!("SHA256:{body}"))
}

/// How a certificate was accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trusted {
    /// It's the stored one (the system wasn't asked).
    Pinned,
    /// The system accepts it.
    System,
}

/// The trust rule. The stored certificate is accepted as it is; any other
/// only when `system` (the system's check) accepts it, and then the stored
/// fingerprint stays as it was.
pub fn trust_rule(stored: Option<&str>, seen: &str, system: impl FnOnce() -> Result<(), CertificateIssue>) -> Result<Trusted, CertificateIssue> {
    if stored.and_then(normalize_fingerprint).is_some_and(|stored| stored == seen) {
        return Ok(Trusted::Pinned);
    }
    system().map(|()| Trusted::System)
}

/// What one connection's TLS saw: the server's certificate and what the
/// check said, and the protocol of the control connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsSeen {
    /// The leaf certificate's fingerprint.
    pub fingerprint: Option<String>,
    /// Why the system refused it (whether or not it was pinned).
    pub issue: Option<CertificateIssue>,
    /// It was accepted as the stored certificate.
    pub pinned: bool,
    /// "TLS 1.3" or "TLS 1.2", of the control connection.
    pub protocol: Option<String>,
}

/// The system's verifier, made once (on Linux it reads the native roots).
fn platform_verifier() -> Result<Arc<rustls_platform_verifier::Verifier>, String> {
    static VERIFIER: OnceLock<Result<Arc<rustls_platform_verifier::Verifier>, String>> = OnceLock::new();
    VERIFIER
        .get_or_init(|| rustls_platform_verifier::Verifier::new(provider()).map(Arc::new).map_err(|error| error.to_string()))
        .clone()
}

/// ring, not aws-lc-rs (which needs CMake and NASM on Windows). rustls
/// 0.23.48 marks ring's provider deprecated for its lack of post-quantum
/// key exchange; FTP servers don't offer that either.
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    #[allow(deprecated)]
    PROVIDER.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())).clone()
}

/// The system check wrapped with the stored fingerprint.
#[derive(Debug)]
struct TrustVerifier {
    system: Arc<rustls_platform_verifier::Verifier>,
    stored: Option<String>,
    seen: Arc<Mutex<TlsSeen>>,
}

impl ServerCertVerifier for TrustVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fingerprint = certificate_fingerprint(end_entity.as_ref());
        let mut system_error = None;
        let decided = trust_rule(self.stored.as_deref(), &fingerprint, || {
            self.system.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now).map(|_| ()).map_err(|error| {
                let issue = CertificateIssue::from_rustls(&error);
                system_error = Some(error);
                issue
            })
        });
        let mut seen = self.seen.lock().unwrap();
        seen.fingerprint = Some(fingerprint);
        match decided {
            Ok(trusted) => {
                seen.pinned = trusted == Trusted::Pinned;
                seen.issue = None;
                Ok(ServerCertVerified::assertion())
            }
            Err(issue) => {
                seen.pinned = false;
                seen.issue = Some(issue);
                Err(system_error.unwrap_or(rustls::Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure)))
            }
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &provider().signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &provider().signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider().signature_verification_algorithms.supported_schemes()
    }
}

/// suppaftp's TLS connector for one FTP connection: its control connection
/// and its data connections share the rustls config, so its session store.
pub(crate) struct Connector {
    connector: tokio_rustls::TlsConnector,
    pub(crate) seen: Arc<Mutex<TlsSeen>>,
}

impl std::fmt::Debug for Connector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Connector")
    }
}

impl Connector {
    /// With `stored`, the fingerprint of the certificate trusted on first
    /// use, if any.
    pub(crate) fn new(stored: Option<&str>) -> Result<Self, String> {
        let seen = Arc::new(Mutex::new(TlsSeen::default()));
        let verifier = TrustVerifier { system: platform_verifier()?, stored: stored.and_then(normalize_fingerprint), seen: seen.clone() };
        let config = rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|error| error.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        Ok(Self { connector: tokio_rustls::TlsConnector::from(Arc::new(config)), seen })
    }
}

/// A shared handle, so the connection keeps a way to read what was seen.
pub(crate) struct SharedConnector(pub(crate) Arc<Connector>);

impl std::fmt::Debug for SharedConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SharedConnector")
    }
}

#[async_trait]
impl AsyncTlsConnector for SharedConnector {
    type Stream = AsyncRustlsStream;

    async fn connect(&self, domain: &str, stream: TcpStream) -> FtpResult<Self::Stream> {
        let name = ServerName::try_from(domain.to_string()).map_err(|error| FtpError::SecureError(error.to_string()))?;
        let stream = match tokio::time::timeout(CONNECT_TIMEOUT, self.0.connector.connect(name, stream)).await {
            Err(_) => return Err(FtpError::ConnectionError(std::io::Error::new(std::io::ErrorKind::TimedOut, "the TLS handshake took too long"))),
            Ok(Err(error)) => return Err(FtpError::SecureError(error.to_string())),
            Ok(Ok(stream)) => stream,
        };
        {
            let mut seen = self.0.seen.lock().unwrap();
            if seen.protocol.is_none() {
                seen.protocol = stream.get_ref().1.protocol_version().map(|version| match version {
                    rustls::ProtocolVersion::TLSv1_3 => "TLS 1.3".to_string(),
                    rustls::ProtocolVersion::TLSv1_2 => "TLS 1.2".to_string(),
                    other => format!("{other:?}"),
                });
            }
        }
        Ok(AsyncRustlsStream::from(stream))
    }
}

#[cfg(test)]
mod untrusted_text_tests {
    use super::*;

    #[test]
    fn platform_untrusted_errors_read_as_unknown_issuer() {
        let mac = rustls::Error::InvalidCertificate(CertificateError::Other(rustls::OtherError(std::sync::Arc::new(std::io::Error::other(
            "\"mac.aktar.test\" certificate is not trusted: -67843",
        )))));
        assert!(matches!(CertificateIssue::from_rustls(&mac), CertificateIssue::UnknownIssuer));
        let windows = rustls::Error::InvalidCertificate(CertificateError::Other(rustls::OtherError(std::sync::Arc::new(std::io::Error::other(
            "CERT_E_UNTRUSTEDROOT (0x800B0109)",
        )))));
        assert!(matches!(CertificateIssue::from_rustls(&windows), CertificateIssue::UnknownIssuer));
        let other = rustls::Error::InvalidCertificate(CertificateError::BadSignature);
        assert!(matches!(CertificateIssue::from_rustls(&other), CertificateIssue::Other(_)));
    }
}
