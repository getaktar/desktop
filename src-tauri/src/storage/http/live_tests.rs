//! The custom uploader backend against scripts/custom-uploader-server.py:
//! multipart and binary uploads, links from JSON, text, XML and headers,
//! deleting through the deletion link, and how failures are reported. A
//! port of the Mac's `CustomUploaderIntegrationTests`.
//!
//! Runs only with AKTAR_TEST_UPLOADER_BASE and AKTAR_TEST_UPLOADER_TOKEN set
//! (and AKTAR_TEST_UPLOADER_DIR, the server's folder, optionally);
//! `scripts/test-custom-uploader.sh` starts the server and sets them.
//! Without them every test returns at once.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::*;
use crate::custom_uploader::Field;
use crate::storage::{Backend, PublicLinkCheck};

/// One test at a time: the test server's listen queue is short.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Setup {
    _serial: tokio::sync::MutexGuard<'static, ()>,
    base: String,
    token: String,
    server_dir: Option<PathBuf>,
    folder: PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

async fn setup() -> Option<Setup> {
    let base = std::env::var("AKTAR_TEST_UPLOADER_BASE").ok()?;
    let token = std::env::var("AKTAR_TEST_UPLOADER_TOKEN").ok()?;
    let folder = std::env::temp_dir().join(format!("aktar-uploader-tests-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).unwrap();
    Some(Setup { _serial: SERIAL.lock().await, base, token, server_dir: std::env::var("AKTAR_TEST_UPLOADER_DIR").ok().map(PathBuf::from), folder })
}

impl Setup {
    fn provider(&self, path: &str, change: impl FnOnce(&mut HttpUploader), token: Option<&str>) -> HttpUploaderProvider {
        let mut uploader = HttpUploader {
            headers: vec![Field::new("Authorization", "Bearer {token}")],
            url: "{json:data.url}".into(),
            deletion_url: Some("{json:delete}".into()),
            thumbnail_url: Some("{json:data.thumb}".into()),
            ..Default::default()
        };
        change(&mut uploader);
        let mut config = crate::sharex::new_destination("Uploader".into(), crate::destinations::ProviderPreset::CustomHttp);
        config.endpoint = format!("{}{path}", self.base);
        config.object_path_template = "{filename}.{ext}".into();
        config.http_uploader = Some(uploader);
        let credentials = StorageCredentials { secret_access_key: token.unwrap_or(&self.token).to_string(), ..Default::default() };
        HttpUploaderProvider::new(config, credentials)
    }

    fn file(&self, name: &str, bytes: usize) -> PathBuf {
        let path = self.folder.join(name);
        std::fs::write(&path, (0..bytes).map(|index| (index % 251) as u8).collect::<Vec<u8>>()).unwrap();
        path
    }
}

async fn get(url: &str) -> (Vec<u8>, u16) {
    let response = crate::http::client_builder().build().unwrap().get(url).send().await.unwrap();
    let status = response.status().as_u16();
    (response.bytes().await.unwrap().to_vec(), status)
}

async fn upload(provider: &HttpUploaderProvider, path: &Path, key: &str, content_type: &str) -> Result<UploadResult, StorageError> {
    provider.upload(path, key, content_type, Arc::new(Progress::default()), false).await
}

#[tokio::test]
async fn multipart_upload_link_fields_and_delete() {
    let Some(setup) = setup().await else { return };
    let source = setup.file("shot 1.png", 300_000);
    let provider = setup.provider(
        "/upload?src={basename}",
        |uploader| uploader.form_fields = vec![Field::new("album", "demo"), Field::new("name", "{filename}")],
        None,
    );
    let progress = Arc::new(Progress::default());
    let result = provider.upload(&source, "2026/shot 1.png", "image/png", progress.clone(), false).await.unwrap();
    assert!(result.public_url.starts_with(&format!("{}/f/", setup.base)), "{}", result.public_url);
    assert!(result.deletion_url.is_some());
    assert_eq!(result.thumbnail_url.as_deref(), Some(format!("{}?thumb=1", result.public_url).as_str()));
    assert_eq!(progress.fraction(), Some(1.0));
    let (data, status) = get(&result.public_url).await;
    assert_eq!(status, 200);
    assert_eq!(data, std::fs::read(&source).unwrap());

    let deletion = result.deletion_url.unwrap();
    provider.delete_link(&deletion).await.unwrap();
    assert_eq!(get(&result.public_url).await.1, 404);
    // Deleting again: 404 counts as done.
    provider.delete_link(&deletion).await.unwrap();
}

#[tokio::test]
async fn form_fields_query_and_filename_reach_the_server() {
    let Some(setup) = setup().await else { return };
    let source = setup.file("a.txt", 10);
    let provider = setup.provider(
        "/upload?src={basename}",
        |uploader| {
            uploader.form_fields = vec![Field::new("album", "demo"), Field::new("name", "{filename}")];
            uploader.query = vec![Field::new("ext", "{ext}")];
            // The whole answer, to look at what the server got.
            uploader.url = "{json:data.url}#{json:fields.album}/{json:fields.name}/{json:query.src}/{json:query.ext}/{json:data.mime}".into();
        },
        None,
    );
    let result = upload(&provider, &source, "x/a.txt", "text/plain").await.unwrap();
    assert_eq!(url::Url::parse(&result.public_url).unwrap().fragment(), Some("demo/a.txt/a/txt/text/plain"));
}

#[tokio::test]
async fn binary_put_with_text_answer() {
    let Some(setup) = setup().await else { return };
    let source = setup.file("clip.mov", 2000);
    let provider = setup.provider(
        "/raw/{filename}",
        |uploader| {
            uploader.method = "PUT".into();
            uploader.body = Body::Binary;
            uploader.url = String::new();
            uploader.deletion_url = None;
            uploader.thumbnail_url = None;
        },
        None,
    );
    let result = upload(&provider, &source, "clip.mov", "video/quicktime").await.unwrap();
    assert!(result.public_url.ends_with(".mov"), "{}", result.public_url);
    assert!(result.deletion_url.is_none());
    assert_eq!(get(&result.public_url).await.0.len(), 2000);
}

#[tokio::test]
async fn xml_and_header_answers() {
    let Some(setup) = setup().await else { return };
    let source = setup.file("p.jpg", 100);
    let xml = setup.provider(
        "/xml",
        |uploader| {
            uploader.url = "{xml:/rsp/image/url}".into();
            uploader.deletion_url = Some("{xml://delete}".into());
            uploader.thumbnail_url = None;
        },
        None,
    );
    let from_xml = upload(&xml, &source, "p.jpg", "image/jpeg").await.unwrap();
    assert!(from_xml.public_url.starts_with(&format!("{}/f/", setup.base)));
    assert!(from_xml.deletion_url.is_some());

    let header = setup.provider(
        "/header",
        |uploader| {
            uploader.url = "{header:location}".into();
            uploader.deletion_url = Some("{header:X-Delete}".into());
            uploader.delete_method = "DELETE".into();
            uploader.thumbnail_url = None;
        },
        None,
    );
    let from_header = upload(&header, &source, "p.jpg", "image/jpeg").await.unwrap();
    header.delete_link(from_header.deletion_url.as_deref().unwrap()).await.unwrap();
    assert_eq!(get(&from_header.public_url).await.1, 404);
}

#[tokio::test]
async fn failures() {
    let Some(setup) = setup().await else { return };
    let source = setup.file("f.png", 10);
    // A wrong token.
    let error = upload(&setup.provider("/upload", |_| {}, Some("wrong")), &source, "f.png", "image/png").await.unwrap_err().to_string();
    assert!(error.contains("401"), "{error}");
    // The server's own message.
    let error = upload(&setup.provider("/fail", |uploader| uploader.error_message = Some("{json:error}".into()), None), &source, "f.png", "image/png")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("quota exceeded"), "{error}");
    // A redirect isn't followed.
    let error = upload(&setup.provider("/redirect", |_| {}, None), &source, "f.png", "image/png").await.unwrap_err().to_string();
    assert!(error.contains("/upload"), "{error}");
    // An answer without a link, with the token masked in its start.
    let error = upload(&setup.provider("/upload", |uploader| uploader.url = "{json:nothing.here}".into(), None), &source, "f.png", "image/png")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("link"), "{error}");
    assert!(!error.contains(&setup.token));
}

#[tokio::test]
async fn connection_uploads_and_deletes_the_test_file() {
    let Some(setup) = setup().await else { return };
    let result = setup.provider("/upload", |_| {}, None).test_connection().await.unwrap();
    assert!(result.writable);
    assert_eq!(result.public_link, Some(PublicLinkCheck::Reachable));
    assert!(!result.test_file_stays);
    let link = result.uploaded_link.unwrap();
    if let Some(server_dir) = &setup.server_dir {
        let name = link.rsplit('/').next().unwrap();
        assert!(!server_dir.join(name).exists());
    }
    // Without a deletion link the test file stays.
    let stays = setup.provider("/upload", |uploader| uploader.deletion_url = None, None).test_connection().await.unwrap();
    assert!(stays.test_file_stays);
}

#[tokio::test]
async fn key_operations_are_refused() {
    let Some(setup) = setup().await else { return };
    let provider = setup.provider("/upload", |_| {}, None);
    let config = provider.config().clone();
    let backend = crate::storage::backend(&config, &StorageCredentials { secret_access_key: setup.token.clone(), ..Default::default() }).unwrap();
    assert!(matches!(backend, Backend::Http(_)));
    assert!(matches!(backend.object_exists("a").await, Err(StorageError::Unsupported)));
    assert!(matches!(backend.delete("a").await, Err(StorageError::Unsupported)));
    assert!(matches!(backend.list("", None).await, Err(StorageError::Unsupported)));
    assert!(matches!(backend.copy("a", "b").await, Err(StorageError::Unsupported)));
    assert!(!config.capabilities().keys);
    assert!(!config.uses_trash());
}
