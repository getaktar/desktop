use super::*;
use listing::*;

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

#[test]
fn reads_servers() {
    assert_eq!(parse_endpoint("files.example.com").unwrap(), ("files.example.com".into(), None));
    assert_eq!(parse_endpoint(" ftp.example.com:2121 ").unwrap(), ("ftp.example.com".into(), Some(2121)));
    assert_eq!(parse_endpoint("ftp://host/public_html").unwrap(), ("host".into(), None));
    assert_eq!(parse_endpoint("FTPS://host:990").unwrap(), ("host".into(), Some(990)));
    assert_eq!(parse_endpoint("ftpes://host").unwrap(), ("host".into(), None));
    assert_eq!(parse_endpoint("[2001:db8::1]:2121").unwrap(), ("2001:db8::1".into(), Some(2121)));
    assert_eq!(parse_endpoint("[::1]").unwrap(), ("::1".into(), None));
    assert_eq!(parse_endpoint("2001:db8::1").unwrap(), ("2001:db8::1".into(), None));
    for bad in ["", "  ", "host:0", "host:99999", "host:abc", "me@host", "[::1]x", "ho st"] {
        assert_eq!(parse_endpoint(bad), Err(Error::InvalidEndpoint), "{bad}");
    }
    assert_eq!(display_host("host", 21, 21), "host");
    assert_eq!(display_host("host", 990, 990), "host");
    assert_eq!(display_host("host", 2121, 21), "host:2121");
    assert_eq!(display_host("::1", 2121, 21), "[::1]:2121");
}

#[test]
fn picks_the_port_for_the_mode() {
    let client = |endpoint: &str, tls| Client::new(ClientConfig { endpoint: endpoint.into(), tls, ..Default::default() }).unwrap();
    assert_eq!(client("host", TlsMode::None).port(), 21);
    assert_eq!(client("host", TlsMode::Explicit).port(), 21);
    assert_eq!(client("host", TlsMode::Implicit).port(), 990);
    assert_eq!(client("host:2990", TlsMode::Implicit).port(), 2990);
    assert_eq!(client("host:2990", TlsMode::Implicit).display_host(), "host:2990");
    assert_eq!(client("host", TlsMode::Implicit).display_host(), "host");
}

#[test]
fn maps_keys_to_paths_under_the_folder() {
    assert_eq!(normalize_folder("").unwrap(), "");
    assert_eq!(normalize_folder("~/").unwrap(), "");
    assert_eq!(normalize_folder("/").unwrap(), "/");
    assert_eq!(normalize_folder("/public_html/files/").unwrap(), "/public_html/files");
    assert_eq!(normalize_folder("files//x/./").unwrap(), "files/x");
    assert_eq!(normalize_folder("/a/../b"), Err(Error::FolderHasParent));
    assert!(matches!(normalize_folder("a\nb"), Err(Error::InvalidName(_))));

    assert_eq!(remote_path("", "").unwrap(), ".");
    assert_eq!(remote_path("", "a/b.png").unwrap(), "a/b.png");
    assert_eq!(remote_path("/", "a.png").unwrap(), "/a.png");
    assert_eq!(remote_path("/srv", "a/b c.png").unwrap(), "/srv/a/b c.png");
    assert_eq!(remote_path("/srv", "çay/über ü.png").unwrap(), "/srv/çay/über ü.png");
    assert_eq!(remote_path("/srv", "").unwrap(), "/srv");
    for bad in ["../x", "a/../../x", "a/b\nDELE x", "a\r", "a\0b"] {
        assert!(matches!(remote_path("/srv", bad), Err(Error::InvalidName(_))), "{bad:?}");
    }
}

#[test]
fn finds_the_folders_to_make_and_names_part_files() {
    assert_eq!(parent_folders("/srv", "/srv/a/b/c.txt"), vec!["/srv/a", "/srv/a/b"]);
    assert_eq!(parent_folders("", "a/b/c.txt"), vec!["a", "a/b"]);
    assert_eq!(parent_folders("/", "/a/c.txt"), vec!["/a"]);
    assert!(parent_folders("/srv", "/srv/c.txt").is_empty());

    assert_eq!(part_path("/srv/a/b.png"), "/srv/a/.b.png.aktar-part");
    assert_eq!(part_path("b.png"), ".b.png.aktar-part");
    assert!(is_part_file(".b.png.aktar-part"));
    assert!(!is_part_file(".aktar-part"));
    assert!(!is_part_file("b.png.aktar-part"));

    assert_eq!(folder_prefix("/a/b"), "a/b/");
    assert_eq!(folder_prefix(""), "");
}

#[test]
fn passive_connections_go_to_the_control_peer() {
    let peer: SocketAddr = "203.0.113.5:21".parse().unwrap();
    // A server behind NAT announcing its private address.
    assert_eq!(passive_target(peer, "10.0.0.1:30001".parse().unwrap()), "203.0.113.5:30001".parse().unwrap());
    // A server pointing elsewhere can't move the data connection.
    assert_eq!(passive_target(peer, "198.51.100.9:40000".parse().unwrap()), "203.0.113.5:40000".parse().unwrap());
    let peer: SocketAddr = "[2001:db8::5]:21".parse().unwrap();
    assert_eq!(passive_target(peer, "[2001:db8::5]:50000".parse().unwrap()), "[2001:db8::5]:50000".parse().unwrap());
}

#[test]
fn reads_dates() {
    assert_eq!(unix_millis(1970, 1, 1, 0, 0, 0), Some(0));
    assert_eq!(unix_millis(2026, 12, 6, 10, 15, 0), Some(1_796_552_100_000));
    assert_eq!(unix_millis(2000, 2, 29, 0, 0, 0), Some(951_782_400_000));
    assert_eq!(unix_millis(2026, 13, 1, 0, 0, 0), None);
    assert_eq!(year_month(1_796_552_100_000), (2026, 12));
    assert_eq!(year_month(951_782_400_000), (2000, 2));
    assert_eq!(parse_timeval("20261206101500"), Some(1_796_552_100_000));
    assert_eq!(parse_timeval("20261206101500.25"), Some(1_796_552_100_250));
    assert_eq!(parse_timeval("2026120610150"), None);
    assert_eq!(reply_text("213 20261206101500"), "20261206101500");
    assert_eq!(reply_text("213-1234"), "1234");
    assert_eq!(reply_text("1234"), "1234");
}

#[test]
fn reads_mlsd_facts() {
    let entry = mlsd_entry("type=file;size=1234;modify=20261206101500;perm=adfrw; a b.png").unwrap();
    assert_eq!(entry, Entry { name: "a b.png".into(), is_folder: false, size: 1234, last_modified: Some(1_796_552_100_000) });
    let entry = mlsd_entry("Type=dir;Modify=20261206101500.123;UNIX.mode=0755; images").unwrap();
    assert!(entry.is_folder);
    assert_eq!(entry.size, 0);
    assert_eq!(entry.last_modified, Some(1_796_552_100_123));
    assert_eq!(mlsd_entry("type=cdir;modify=20261206101500; ."), None);
    assert_eq!(mlsd_entry("type=pdir;modify=20261206101500; .."), None);
    assert!(!mlsd_entry("type=OS.unix=symlink;size=5; link").unwrap().is_folder);
    assert_eq!(mlsd_entry("type=OS.unix=slink:/x;size=5; link").unwrap().name, "link");
    assert!(mlsd_entry("sizd=4096;type=dir; d").unwrap().is_folder);
    assert_eq!(mlsd_entry("garbage"), None);
    // An MLST answer names the path.
    let facts = parse_facts("type=file;size=21;modify=20261206101500; /base/x y.txt").unwrap();
    assert_eq!(facts.name, "/base/x y.txt");
    assert_eq!(facts.size, Some(21));
    assert!(!facts.is_folder());
}

#[test]
fn reads_unix_list_lines() {
    let now = unix_millis(2026, 12, 6, 12, 0, 0).unwrap();
    // GNU ls, as vsftpd and ProFTPD send it.
    let entry = list_entry("-rw-r--r--    1 1000     1000         1234 Dec 05 13:46 a  b.png", now).unwrap();
    assert_eq!(entry, Entry { name: "a  b.png".into(), is_folder: false, size: 1234, last_modified: unix_millis(2026, 12, 5, 13, 46, 0) });
    // A date "ahead" of now is last year's.
    let entry = list_entry("-rw-r--r-- 1 u g 10 Dec 25 08:00 old.txt", now).unwrap();
    assert_eq!(entry.last_modified, unix_millis(2025, 12, 25, 8, 0, 0));
    // With a year instead of a time.
    let entry = list_entry("-rw-r--r-- 1 user group 99 Mar  3  2024 older.txt", now).unwrap();
    assert_eq!(entry.last_modified, unix_millis(2024, 3, 3, 0, 0, 0));
    let entry = list_entry("drwxr-xr-x 2 user group 4096 Nov  5 13:46 images", now).unwrap();
    assert!(entry.is_folder);
    assert_eq!(entry.size, 0);
    // BusyBox, with numeric owners and wide columns.
    let entry = list_entry("-rw-r--r--    1 0        0              12 Jan  1 00:00 çay.txt", now).unwrap();
    assert_eq!((entry.name.as_str(), entry.size), ("çay.txt", 12));
    // Without a group (some NAS servers).
    let entry = list_entry("-rw-r--r-- 1 ftp 512 Oct 10 10:10 nogroup.bin", now).unwrap();
    assert_eq!((entry.name.as_str(), entry.size), ("nogroup.bin", 512));
    // A name that looks like a date.
    let entry = list_entry("-rw-r--r-- 1 u g 7 Jun  1  2025 Jan 2 2020.txt", now).unwrap();
    assert_eq!(entry.name, "Jan 2 2020.txt");
    let entry = list_entry("lrwxrwxrwx 1 u g 11 Jun  1  2025 current -> releases/9", now).unwrap();
    assert_eq!(entry.name, "current");
    assert_eq!(list_entry("total 12", now), None);
    assert_eq!(list_entry("drwxr-xr-x 2 u g 4096 Nov  5 13:46 .", now), None);
    assert_eq!(list_entry("", now), None);
}

#[test]
fn reads_dos_list_lines() {
    let entry = list_entry("12-06-26  01:23PM       <DIR>          My Folder", 0).unwrap();
    assert_eq!(entry, Entry { name: "My Folder".into(), is_folder: true, size: 0, last_modified: unix_millis(2026, 12, 6, 13, 23, 0) });
    let entry = list_entry("12-06-2026  12:05AM              1,234 file name.txt", 0).unwrap();
    assert_eq!(entry, Entry { name: "file name.txt".into(), is_folder: false, size: 1234, last_modified: unix_millis(2026, 12, 6, 0, 5, 0) });
    let entry = list_entry("03-15-99  23:59                 7 a.txt", 0).unwrap();
    assert_eq!(entry.last_modified, unix_millis(1999, 3, 15, 23, 59, 0));
    let entry = list_entry("12/06/2026  01:23 PM    <DIR>          x", 0).unwrap();
    assert!(entry.is_folder);
    assert_eq!(entry.last_modified, unix_millis(2026, 12, 6, 13, 23, 0));
}

#[test]
fn reads_features() {
    let features = ServerFeatures::from_feat(["MLST", "EPSV", "UTF8", "SIZE", "MDTM"]);
    assert_eq!(features, ServerFeatures { mlst: true, epsv: true, utf8: true });
    assert!(ServerFeatures::from_feat(["mlsd"]).mlst);
    assert_eq!(ServerFeatures::from_feat(Vec::<&str>::new()), ServerFeatures::default());
    // rclone's, with a blank line.
    let answer = "211-Extensions supported:\r\n UTF8\r\n EPRT\r\n MLST Type*;Modify*;Size*;\r\n CLNT\r\n EPSV\r\n\r\n211 End\r\n";
    assert_eq!(ServerFeatures::from_feat_answer(answer), ServerFeatures { mlst: true, epsv: true, utf8: true });
    assert_eq!(ServerFeatures::from_feat_answer("211 No features\r\n"), ServerFeatures::default());
}

#[test]
fn prints_fingerprints() {
    // SHA-256 of "abc".
    assert_eq!(certificate_fingerprint(b"abc"), "SHA256:ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0");
    assert_eq!(normalize_fingerprint(" SHA256:abc "), Some("SHA256:abc".into()));
    assert_eq!(normalize_fingerprint("abc="), Some("SHA256:abc".into()));
    assert_eq!(normalize_fingerprint("  "), None);
}

#[test]
fn applies_the_trust_rule() {
    let pinned = "SHA256:pinned";
    let fails = || Err(CertificateIssue::UnknownIssuer);
    // The stored certificate: accepted, the system isn't asked.
    assert_eq!(trust_rule(Some(pinned), pinned, || panic!("asked the system")), Ok(Trusted::Pinned));
    assert_eq!(trust_rule(Some("pinned"), pinned, || panic!("asked the system")), Ok(Trusted::Pinned));
    // Another certificate the system accepts (moved to Let's Encrypt).
    assert_eq!(trust_rule(Some(pinned), "SHA256:other", || Ok(())), Ok(Trusted::System));
    // Another certificate the system refuses.
    assert_eq!(trust_rule(Some(pinned), "SHA256:other", fails), Err(CertificateIssue::UnknownIssuer));
    // None stored.
    assert_eq!(trust_rule(None, "SHA256:other", || Ok(())), Ok(Trusted::System));
    assert_eq!(trust_rule(None, "SHA256:other", || Err(CertificateIssue::Expired)), Err(CertificateIssue::Expired));
}

#[test]
fn names_certificate_issues() {
    use rustls::CertificateError as C;
    let issue = |error| CertificateIssue::from_rustls(&rustls::Error::InvalidCertificate(error));
    assert_eq!(issue(C::UnknownIssuer), CertificateIssue::UnknownIssuer);
    assert_eq!(issue(C::NotValidForName), CertificateIssue::WrongName);
    assert_eq!(issue(C::Expired), CertificateIssue::Expired);
    assert_eq!(issue(C::NotValidYet), CertificateIssue::NotYetValid);
    assert_eq!(issue(C::Revoked), CertificateIssue::Revoked);
    assert!(matches!(issue(C::BadSignature), CertificateIssue::Other(_)));
}

#[test]
fn sorts_errors() {
    for retried in [
        Error::Dropped("x".into()),
        Error::ServerTimeout,
        Error::Refused { host: "h".into() },
        Error::Timeout { host: "h".into() },
        Error::TooManyConnections,
        Error::DataConnection { announced: None, used: None },
        Error::ServerAnswered { code: 421, message: String::new() },
        Error::ServerAnswered { code: 426, message: String::new() },
        Error::ServerAnswered { code: 450, message: String::new() },
        Error::ServerAnswered { code: 451, message: String::new() },
    ] {
        assert!(retried.is_retryable(), "{retried:?}");
    }
    for not in [
        Error::AuthFailed,
        Error::PermissionDenied,
        Error::OutOfSpace,
        Error::NoTls,
        Error::FolderNotFound("/x".into()),
        Error::CertificateUntrusted { seen: "s".into(), issue: CertificateIssue::UnknownIssuer },
        Error::ServerAnswered { code: 553, message: String::new() },
        Error::ServerAnswered { code: 500, message: String::new() },
        Error::Cancelled,
    ] {
        assert!(!not.is_retryable(), "{not:?}");
    }
}

#[test]
fn clients_refuse_what_cant_be_right() {
    let config = |endpoint: &str, folder: &str| ClientConfig { endpoint: endpoint.into(), folder: folder.into(), user: "u".into(), secret: "p".into(), ..Default::default() };
    assert!(matches!(Client::new(config("", "/x")), Err(Error::InvalidEndpoint)));
    assert!(matches!(Client::new(config("h", "/x/../y")), Err(Error::FolderHasParent)));
    let client = Client::new(config("h", "/x/")).unwrap();
    assert_eq!(client.base(), "/x");
    assert!(matches!(client.path("a/../b"), Err(Error::InvalidName(_))));
    // A fingerprint means nothing for plain FTP, so it doesn't split the pool.
    let with = Client::new(ClientConfig { cert_fingerprint: Some("SHA256:x".into()), ..config("h", "/x") }).unwrap();
    assert_eq!(with.pool_key(), client.pool_key());
    let other = Client::new(ClientConfig { secret: "other".into(), ..config("h", "/x") }).unwrap();
    assert_ne!(other.pool_key(), client.pool_key());
    let tls = Client::new(ClientConfig { tls: TlsMode::Explicit, ..config("h", "/x") }).unwrap();
    assert_ne!(tls.pool_key(), client.pool_key());
}

#[tokio::test]
async fn cancel_tokens_stop_what_they_guard() {
    let token = CancelToken::new();
    token.cancel();
    assert_eq!(cancellable(Some(&token), async { Ok(1) }).await, Err(Error::Cancelled));
    let token = Arc::new(CancelToken::new());
    let cancelling = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancelling.cancel();
    });
    let result: Result<()> = cancellable(Some(&token), std::future::pending()).await;
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(cancellable(None, async { Ok(2) }).await, Ok(2));
}

/// Against `rclone serve ftp` (plain, and explicit FTPS with a self-signed
/// certificate made by `openssl`), ignored by default: `cargo test --
/// --ignored` starts its own servers (rclone and openssl have to be
/// installed; a test is skipped without them).
mod live {
    use super::*;
    use std::path::PathBuf;

    struct Server {
        child: std::process::Child,
        port: u16,
        directory: PathBuf,
        /// The served folder on this computer; the destination folder is
        /// `/base` in it.
        local: PathBuf,
        /// The certificate's fingerprint, for FTPS.
        fingerprint: Option<String>,
        tls: TlsMode,
        /// The destination folder, as a client is given it.
        folder: String,
        /// The Docker container, for vsftpd.
        container: Option<String>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            if std::thread::panicking() {
                if let Ok(log) = std::fs::read_to_string(self.directory.join("data/vsftpd.log")) {
                    eprintln!("vsftpd log:\n{log}");
                }
            }
            if let Some(container) = &self.container {
                let _ = std::process::Command::new("docker").args(["rm", "-f", container]).output();
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn installed(program: &str) -> bool {
        std::process::Command::new("which").arg(program).output().is_ok_and(|output| output.status.success())
    }

    /// A self-signed certificate for `localhost` and 127.0.0.1, its key, and
    /// its fingerprint.
    fn self_signed(directory: &Path) -> Option<(PathBuf, PathBuf, String)> {
        self_signed_as(directory, false)
    }

    /// `cn_only`: an X.509 v3 CA certificate for another name, with no
    /// subjectAltName, as OpenSSL 3's `req -x509` makes them (the default
    /// one is a v1 certificate for `localhost`).
    fn self_signed_as(directory: &Path, cn_only: bool) -> Option<(PathBuf, PathBuf, String)> {
        let cert = directory.join("cert.pem");
        let key = directory.join("key.pem");
        let status = std::process::Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2"])
            .args(if cn_only { ["-subj", "/CN=ftp.example.test", "-addext", "basicConstraints=critical,CA:TRUE"].as_slice() } else { ["-subj", "/CN=localhost"].as_slice() })
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        let pem = std::fs::read_to_string(&cert).ok()?;
        let body: String = pem.lines().filter(|line| !line.starts_with("-----")).collect();
        let der = <base64ct::Base64 as base64ct::Encoding>::decode_vec(&body).ok()?;
        Some((cert, key, certificate_fingerprint(&der)))
    }

    /// pyftpdlib's explicit FTPS server (`AUTH TLS`, TLS required on the
    /// control and data connections).
    const PYFTPDLIB_SERVER: &str = r#"
import sys
from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import TLS_FTPHandler
from pyftpdlib.servers import FTPServer
root, port, cert, key, passive = sys.argv[1:6]
authorizer = DummyAuthorizer()
authorizer.add_user("u", "p", root, perm="elradfmwMT")
handler = TLS_FTPHandler
handler.certfile = cert
handler.keyfile = key
handler.authorizer = authorizer
handler.tls_control_required = True
handler.tls_data_required = True
handler.passive_ports = range(int(passive), int(passive) + 10)
FTPServer(("127.0.0.1", int(port)), handler).serve_forever()
"#;

    /// The Python with pyftpdlib and pyOpenSSL: `AKTAR_TEST_FTP_PYTHON`, or
    /// `python3` when it has them.
    fn pyftpdlib_python() -> Option<String> {
        let python = std::env::var("AKTAR_TEST_FTP_PYTHON").unwrap_or_else(|_| "python3".into());
        let works = std::process::Command::new(&python)
            .args(["-c", "import pyftpdlib, OpenSSL"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        works.then_some(python)
    }

    /// `rclone serve ftp` for plain FTP, and with `--cert` for implicit
    /// FTPS (that's what rclone serves with a certificate); pyftpdlib for
    /// explicit FTPS. `pasv_ip`: the address rclone announces in `PASV`
    /// answers.
    async fn start(tls: TlsMode, pasv_ip: Option<&str>) -> Option<Server> {
        start_with(tls, pasv_ip, false).await
    }

    async fn start_with(tls: TlsMode, pasv_ip: Option<&str>, cn_only: bool) -> Option<Server> {
        let python = match tls {
            TlsMode::Explicit => match pyftpdlib_python() {
                Some(python) => Some(python),
                None => {
                    eprintln!("pyftpdlib and pyOpenSSL aren't installed (set AKTAR_TEST_FTP_PYTHON); skipped");
                    return None;
                }
            },
            _ => None,
        };
        if (python.is_none() && !installed("rclone")) || (tls != TlsMode::None && !installed("openssl")) {
            eprintln!("rclone or openssl isn't installed; skipped");
            return None;
        }
        let directory = std::env::temp_dir().join(format!("aktar-ftp-core-live-{}", new_id()));
        std::fs::create_dir_all(directory.join("served/base")).unwrap();
        let directory = directory.canonicalize().unwrap();
        let port = free_port();
        let passive = 40000 + (port % 2000) * 10;
        let mut fingerprint = None;
        let mut command = if let Some(python) = &python {
            let (cert, key, print) = self_signed_as(&directory, cn_only)?;
            fingerprint = Some(print);
            let script = directory.join("server.py");
            std::fs::write(&script, PYFTPDLIB_SERVER).unwrap();
            let mut command = std::process::Command::new(python);
            command.arg(script).arg(directory.join("served")).arg(port.to_string()).arg(cert).arg(key).arg(passive.to_string());
            command
        } else {
            let mut command = std::process::Command::new("rclone");
            command
                .args(["serve", "ftp"])
                .arg(directory.join("served"))
                .args(["--addr", &format!("127.0.0.1:{port}"), "--user", "u", "--pass", "p"])
                .args(["--passive-port", &format!("{passive}-{}", passive + 9)]);
            if let Some(ip) = pasv_ip {
                command.args(["--public-ip", ip]);
            }
            if tls == TlsMode::Implicit {
                let (cert, key, print) = self_signed_as(&directory, cn_only)?;
                command.arg("--cert").arg(cert).arg("--key").arg(key);
                fingerprint = Some(print);
            }
            command
        };
        let child = command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().ok()?;
        let mut up = false;
        for _ in 0..100 {
            if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(up, "the FTP server didn't start on {port}");
        Some(Server { child, port, local: directory.join("served/base"), directory, fingerprint, tls, folder: "/base".into(), container: None })
    }

    /// vsftpd 3 in Docker (Alpine), opt-in with `AKTAR_TEST_DOCKER=1`:
    /// FTPS only, `require_ssl_reuse=YES` (its default: data connections
    /// must resume the control connection's TLS session), a private
    /// `pasv_address` (a server behind NAT), and no `MLSD` (vsftpd has
    /// none, so listings are `LIST`).
    async fn start_vsftpd(tls: TlsMode) -> Option<Server> {
        if std::env::var("AKTAR_TEST_DOCKER").as_deref() != Ok("1") {
            eprintln!("AKTAR_TEST_DOCKER isn't 1; skipped");
            return None;
        }
        if !installed("docker") || !installed("openssl") {
            eprintln!("docker or openssl isn't installed; skipped");
            return None;
        }
        let directory = std::env::temp_dir().join(format!("aktar-ftp-core-vsftpd-{}", new_id()));
        std::fs::create_dir_all(directory.join("data/base")).unwrap();
        let directory = directory.canonicalize().unwrap();
        let data = directory.join("data");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(data.join("base"), std::fs::Permissions::from_mode(0o777)).unwrap();
        }
        let (cert, key, fingerprint) = self_signed(&data)?;
        let _ = (cert, key);
        let port = free_port();
        let passive = 41000 + (port % 1000) * 10;
        std::fs::write(
            data.join("vsftpd.conf"),
            format!(
                "listen=YES\nbackground=NO\nseccomp_sandbox=NO\nanonymous_enable=NO\nlocal_enable=YES\nwrite_enable=YES\nlocal_umask=022\n\
                 pasv_enable=YES\npasv_min_port={passive}\npasv_max_port={}\npasv_address=10.255.255.1\n\
                 ssl_enable=YES\nimplicit_ssl={}\nforce_local_logins_ssl=YES\nforce_local_data_ssl=YES\nrequire_ssl_reuse=YES\n\
                 rsa_cert_file=/data/cert.pem\nrsa_private_key_file=/data/key.pem\nlisten_port=21\n\
                 xferlog_enable=YES\nlog_ftp_protocol=YES\ndebug_ssl=YES\nvsftpd_log_file=/data/vsftpd.log\n",
                passive + 9,
                if tls == TlsMode::Implicit { "YES" } else { "NO" }
            ),
        )
        .unwrap();
        let container = format!("aktar-vsftpd-{}", new_id());
        let log = directory.join("log.txt");
        let child = std::process::Command::new("docker")
            .args(["run", "--rm", "--init", "--name", &container, "-p", &format!("127.0.0.1:{port}:21"), "-p"])
            .arg(format!("127.0.0.1:{passive}-{}:{passive}-{}", passive + 9, passive + 9))
            .arg("-v")
            .arg(format!("{}:/data", data.display()))
            .args([
                "alpine:3",
                "sh",
                "-c",
                "apk add --no-cache vsftpd >/dev/null && adduser -D -h /data u 2>/dev/null; echo u:p | chpasswd >/dev/null && echo READY && vsftpd /data/vsftpd.conf",
            ])
            .stdout(std::fs::File::create(&log).unwrap())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut server = Server { child, port, local: data.join("base"), directory, fingerprint: Some(fingerprint), tls, folder: "/data/base".into(), container: Some(container) };
        for _ in 0..1200 {
            if std::fs::read_to_string(&log).is_ok_and(|text| text.contains("READY")) {
                // Docker's published ports take a moment longer.
                for _ in 0..50 {
                    if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                        if tls == TlsMode::Implicit {
                            return Some(server);
                        }
                        let mut greeting = [0u8; 3];
                        if matches!(tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut greeting)).await, Ok(Ok(_))) && &greeting == b"220" {
                            return Some(server);
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                panic!("vsftpd didn't answer");
            }
            if let Ok(Some(_)) = server.child.try_wait() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("vsftpd didn't start");
    }

    impl Server {
        fn config(&self) -> ClientConfig {
            ClientConfig {
                endpoint: format!("127.0.0.1:{}", self.port),
                folder: self.folder.clone(),
                user: "u".into(),
                secret: "p".into(),
                tls: self.tls,
                cert_fingerprint: self.fingerprint.clone(),
            }
        }

        fn client(&self) -> Client {
            Client::new(self.config()).unwrap()
        }
    }

    #[derive(Default)]
    struct Counted {
        total: std::sync::atomic::AtomicU64,
        sent: std::sync::atomic::AtomicU64,
    }

    impl Progress for Counted {
        fn start(&self, total: u64) {
            self.total.store(total, Ordering::SeqCst);
            self.sent.store(0, Ordering::SeqCst);
        }

        fn advance(&self, bytes: u64) {
            self.sent.fetch_add(bytes, Ordering::SeqCst);
        }
    }

    fn names_in(folder: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
        let mut names: Vec<String> = entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    async fn round_trip(server: &Server, client: &Client) {
        let TestOutcome::Connected(session) = client.test_connection().await.unwrap() else { panic!("certificate") };
        assert!(session.writable, "{:?}", session.write_error);
        assert_eq!(session.encryption.is_some(), server.tls != TlsMode::None);
        assert!(session.passive.as_ref().is_some_and(|passive| !passive.failed));
        assert!(server.local.join(&session.test_key).exists());
        let test_key = session.test_key.clone();
        session.finish().await;
        assert!(!server.local.join(&test_key).exists());

        // Upload, with progress, into new folders; names with spaces and UTF-8.
        let local = server.directory.join("photo.png");
        let content: Vec<u8> = (0..700_000u32).map(|index| (index % 251) as u8).collect();
        std::fs::write(&local, &content).unwrap();
        let progress = Arc::new(Counted::default());
        let key = "2026/12/çay ve şeker.png";
        let size = client.upload(&local, key, Some(progress.clone()), false, None).await.unwrap();
        assert_eq!(size, 700_000);
        assert_eq!(progress.sent.load(Ordering::SeqCst), 700_000);
        assert_eq!(std::fs::read(server.local.join(key)).unwrap(), content);
        assert_eq!(names_in(&server.local.join("2026/12")), vec!["çay ve şeker.png"]);

        // Binary, not ASCII: line endings survive.
        client.put_bytes("text/crlf.txt", b"a\nb\r\nc\n").await.unwrap();
        assert_eq!(std::fs::read(server.local.join("text/crlf.txt")).unwrap(), b"a\nb\r\nc\n");

        let info = client.info(key).await.unwrap().unwrap();
        assert_eq!(info.size, 700_000);
        assert!(info.last_modified.is_some());
        assert_eq!(client.info("2026/missing.png").await.unwrap(), None);
        assert_eq!(client.info("2026/12/").await.unwrap(), None);

        let (data, _) = client.get_small("text/crlf.txt", 1024).await.unwrap().unwrap();
        assert_eq!(data, b"a\nb\r\nc\n");
        assert_eq!(client.get_small("nope.txt", 1024).await.unwrap(), None);
        assert_eq!(client.get_small(key, 1000).await, Err(Error::TooLarge));

        let downloaded = server.directory.join("downloaded.png");
        assert!(client.download(key, &downloaded, u64::MAX, None).await.unwrap());
        assert_eq!(std::fs::read(&downloaded).unwrap(), content);
        assert!(!client.download("nope.png", &downloaded, u64::MAX, None).await.unwrap());

        let mut listed = client.list("2026/").await.unwrap();
        listed.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_folder && listed[0].name == "12");
        let listed = client.list("2026/12").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].name.as_str(), listed[0].size, listed[0].is_folder), ("çay ve şeker.png", 700_000, false));
        let missing = client.list("no/such/").await;
        assert!(matches!(missing, Err(Error::FolderNotFound(_))), "{missing:?}");

        // Only if new; the same name again replaces.
        assert_eq!(client.upload(&local, key, None, true, None).await, Err(Error::AlreadyExists));
        std::fs::write(&local, b"second").unwrap();
        client.upload(&local, key, None, false, None).await.unwrap();
        assert_eq!(std::fs::read(server.local.join(key)).unwrap(), b"second");

        client.copy(key, "copies/copy.png").await.unwrap();
        assert_eq!(std::fs::read(server.local.join("copies/copy.png")).unwrap(), b"second");
        client.rename("copies/copy.png", "moved/here.png").await.unwrap();
        assert!(!server.local.join("copies/copy.png").exists());
        assert_eq!(std::fs::read(server.local.join("moved/here.png")).unwrap(), b"second");
        // Renaming over a file replaces it.
        client.put_bytes("moved/other.png", b"other").await.unwrap();
        client.rename("moved/other.png", "moved/here.png").await.unwrap();
        assert_eq!(std::fs::read(server.local.join("moved/here.png")).unwrap(), b"other");

        client.create_folder("made/deep/").await.unwrap();
        assert!(server.local.join("made/deep").is_dir());

        client.delete(key).await.unwrap();
        assert!(!server.local.join(key).exists());
        client.delete(key).await.unwrap();
        // A folder goes only when empty.
        client.delete("moved/").await.unwrap();
        assert!(server.local.join("moved").is_dir());
        client.delete("moved/here.png").await.unwrap();
        client.delete("moved/").await.unwrap();
        assert!(!server.local.join("moved").exists());
        client.delete("").await.unwrap();
        assert!(server.local.is_dir());

        // No part files anywhere.
        fn walk(folder: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().to_string_lossy().into_owned();
                if entry.path().is_dir() {
                    walk(&entry.path(), found);
                } else if is_part_file(&name) {
                    found.push(name);
                }
            }
        }
        let mut parts = Vec::new();
        walk(&server.local, &mut parts);
        assert!(parts.is_empty(), "{parts:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn ftp_round_trip() {
        let Some(server) = start(TlsMode::None, None).await else { return };
        round_trip(&server, &server.client()).await;
    }

    /// `PASV` answers naming another address (a server behind NAT) and
    /// `LIST` instead of `MLSD`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn ftp_round_trip_with_pasv_behind_nat_and_list() {
        let Some(server) = start(TlsMode::None, Some("10.255.255.1")).await else { return };
        let client = server.client().with_quirks(Quirks { pasv_only: true, no_mlst: true });
        let TestOutcome::Connected(session) = client.test_connection().await.unwrap() else { panic!() };
        let passive = session.passive.clone().unwrap();
        assert!(passive.announced.as_deref().unwrap().starts_with("10.255.255.1:"), "{passive:?}");
        assert!(passive.used.as_deref().unwrap().starts_with("127.0.0.1:"), "{passive:?}");
        session.finish().await;
        round_trip(&server, &client).await;
    }

    /// rclone serves implicit FTPS with `--cert`, but refuses `PROT P`, so
    /// its data connections would be in clear: the certificate check and
    /// the refusal are what's tested here (vsftpd covers the rest).
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn implicit_ftps_certificate_trust_and_prot_p_refusal() {
        let Some(server) = start(TlsMode::Implicit, None).await else { return };
        let fingerprint = server.fingerprint.clone().unwrap();
        let unpinned = Client::new(ClientConfig { cert_fingerprint: None, ..server.config() }).unwrap();
        match unpinned.test_connection().await.unwrap() {
            TestOutcome::CertificateUntrusted { stored: None, seen, .. } => assert_eq!(seen, fingerprint),
            _ => panic!("trusted a self-signed certificate"),
        }
        assert!(matches!(unpinned.put_bytes("x.txt", b"x").await, Err(Error::CertificateUntrusted { .. })));
        let client = server.client();
        assert!(matches!(client.test_connection().await, Err(Error::NoTls)));
        assert_eq!(client.put_bytes("x.txt", b"x").await, Err(Error::NoTls));
        assert!(names_in(&server.local).is_empty());
    }

    /// A self-signed CA certificate for another name without a
    /// subjectAltName: shown for trust like any other, and accepted once
    /// pinned.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn explicit_ftps_trusts_a_cn_only_certificate() {
        let Some(server) = start_with(TlsMode::Explicit, None, true).await else { return };
        certificate_trust(&server).await;
        round_trip(&server, &server.client()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn implicit_ftps_shows_a_cn_only_certificate() {
        let Some(server) = start_with(TlsMode::Implicit, None, true).await else { return };
        let fingerprint = server.fingerprint.clone().unwrap();
        let unpinned = Client::new(ClientConfig { cert_fingerprint: None, ..server.config() }).unwrap();
        match unpinned.test_connection().await {
            Ok(TestOutcome::CertificateUntrusted { stored: None, seen, .. }) => assert_eq!(seen, fingerprint),
            Ok(TestOutcome::Connected(_)) => panic!("trusted a self-signed certificate"),
            other => panic!("{:?}", other.err()),
        }
        // Pinned, the handshake goes through (rclone then refuses PROT P).
        assert!(matches!(server.client().test_connection().await, Err(Error::NoTls)));
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn explicit_ftps_round_trip_and_certificate_trust() {
        let Some(server) = start(TlsMode::Explicit, None).await else { return };
        certificate_trust(&server).await;
        round_trip(&server, &server.client()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn vsftpd_explicit_ftps_with_session_reuse() {
        let Some(server) = start_vsftpd(TlsMode::Explicit).await else { return };
        certificate_trust(&server).await;
        round_trip(&server, &server.client()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn vsftpd_implicit_ftps_with_session_reuse_and_pasv_behind_nat() {
        let Some(server) = start_vsftpd(TlsMode::Implicit).await else { return };
        certificate_trust(&server).await;
        let client = server.client().with_quirks(Quirks { pasv_only: true, no_mlst: false });
        let TestOutcome::Connected(session) = client.test_connection().await.unwrap() else { panic!() };
        let passive = session.passive.clone().unwrap();
        assert!(passive.announced.as_deref().unwrap().starts_with("10.255.255.1:"), "{passive:?}");
        session.finish().await;
        round_trip(&server, &client).await;
    }

    /// Test Connection shows an untrusted certificate, uploads don't trust
    /// it, a changed one is refused, and the stored one works.
    async fn certificate_trust(server: &Server) {
        let fingerprint = server.fingerprint.clone().unwrap();

        // No fingerprint stored: Test Connection shows the certificate.
        let unpinned = Client::new(ClientConfig { cert_fingerprint: None, ..server.config() }).unwrap();
        match unpinned.test_connection().await.unwrap() {
            TestOutcome::CertificateUntrusted { stored: None, seen, issue } => {
                assert_eq!(seen, fingerprint);
                assert!(matches!(issue, CertificateIssue::UnknownIssuer | CertificateIssue::Other(_)), "{issue:?}");
            }
            _ => panic!("trusted a self-signed certificate"),
        }
        // Uploads never trust it on their own.
        assert!(matches!(unpinned.put_bytes("x.txt", b"x").await, Err(Error::CertificateUntrusted { .. })));
        assert!(names_in(&server.local).is_empty());

        // Another certificate stored: it has changed.
        let other = certificate_fingerprint(b"another certificate");
        let changed = Client::new(ClientConfig { cert_fingerprint: Some(other.clone()), ..server.config() }).unwrap();
        match changed.test_connection().await.unwrap() {
            TestOutcome::CertificateUntrusted { stored: Some(stored), seen, .. } => {
                assert_eq!(stored, other);
                assert_eq!(seen, fingerprint);
            }
            _ => panic!("took a changed certificate"),
        }
        assert!(matches!(changed.put_bytes("x.txt", b"x").await, Err(Error::CertificateChanged { .. })));

        // Trusted: everything works, over TLS (data connections too).
        let client = server.client();
        let TestOutcome::Connected(session) = client.test_connection().await.unwrap() else { panic!() };
        assert!(session.certificate_pinned);
        assert_eq!(session.certificate_fingerprint.as_deref(), Some(fingerprint.as_str()));
        assert!(session.encryption.as_deref().unwrap().starts_with("TLS 1."), "{:?}", session.encryption);
        assert!(session.writable, "{:?}", session.write_error);
        session.finish().await;
    }

    /// An `ftps` destination on a server without TLS fails before anything
    /// is sent in clear; plain FTP to a server that also offers TLS works.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn ftps_never_falls_back_to_plain() {
        let Some(plain) = start(TlsMode::None, None).await else { return };
        let client = Client::new(ClientConfig { tls: TlsMode::Explicit, ..plain.config() }).unwrap();
        assert!(matches!(client.test_connection().await, Err(Error::NoTls)));
        assert_eq!(client.put_bytes("x.txt", b"x").await, Err(Error::NoTls));
        assert!(names_in(&plain.local).is_empty());
        // Implicit TLS against a plain server: the handshake fails.
        let implicit = Client::new(ClientConfig { tls: TlsMode::Implicit, ..plain.config() }).unwrap();
        assert!(implicit.put_bytes("x.txt", b"x").await.is_err());
        assert!(names_in(&plain.local).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn sign_in_and_folder_errors() {
        let Some(server) = start(TlsMode::None, None).await else { return };
        let wrong = Client::new(ClientConfig { secret: "wrong".into(), ..server.config() }).unwrap();
        assert!(matches!(wrong.test_connection().await, Err(Error::AuthFailed)));
        assert_eq!(wrong.put_bytes("x.txt", b"x").await, Err(Error::AuthFailed));
        let missing = Client::new(ClientConfig { folder: "/nope".into(), ..server.config() }).unwrap();
        assert!(matches!(missing.test_connection().await, Err(Error::FolderNotFound(path)) if path == "/nope"));
        let refused = Client::new(ClientConfig { endpoint: format!("127.0.0.1:{}", free_port()), ..server.config() }).unwrap();
        assert!(matches!(refused.info("x").await, Err(Error::Refused { .. })));
        let unknown = Client::new(ClientConfig { endpoint: "aktar-no-such-host.invalid".into(), ..server.config() }).unwrap();
        assert!(matches!(unknown.info("x").await, Err(Error::HostNotFound { .. })));
    }

    /// At most two connections; others wait. Idle ones are reused; a
    /// cancelled upload leaves no part file.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn pool_reuse_and_cancel() {
        let Some(server) = start(TlsMode::None, None).await else { return };
        let client = Arc::new(server.client());
        let mut tasks = Vec::new();
        for index in 0..6 {
            let client = client.clone();
            tasks.push(tokio::spawn(async move { client.put_bytes(&format!("many/{index}.txt"), format!("file {index}").as_bytes()).await }));
        }
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        assert_eq!(names_in(&server.local.join("many")).len(), 6);
        let idle = pool().lock().unwrap().get(&client.pool_key()).map(|slot| slot.idle.len()).unwrap();
        assert!((1..=MAX_CONNECTIONS).contains(&idle), "{idle}");

        // A big upload, cancelled while it's sent.
        let big = server.directory.join("big.bin");
        std::fs::write(&big, vec![7u8; 200 * 1024 * 1024]).unwrap();
        let token = Arc::new(CancelToken::new());
        let cancelling = token.clone();
        let progress = Arc::new(Counted::default());
        let watched = progress.clone();
        tokio::spawn(async move {
            while watched.sent.load(Ordering::SeqCst) < 2 * 1024 * 1024 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            cancelling.cancel();
        });
        let result = client.upload(&big, "big/big.bin", Some(progress.clone()), false, Some(&token)).await;
        assert_eq!(result, Err(Error::Cancelled));
        let mut gone = false;
        for _ in 0..100 {
            if names_in(&server.local.join("big")).is_empty() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "{:?}", names_in(&server.local.join("big")));

        // Pooled connections the server dropped: a fresh one is made.
        drop_pooled_connections();
        client.put_bytes("after.txt", b"after").await.unwrap();
        assert!(server.local.join("after.txt").exists());
        close_pooled_connections().await;
    }
}
