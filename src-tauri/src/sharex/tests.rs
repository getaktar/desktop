use super::*;

fn temp_folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("aktar-sharex-test-{name}-{}", crate::util::new_id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn no_dpapi(_: &[u8]) -> Option<Vec<u8>> {
    None
}

/// Stands in for DPAPI: "sealed" bytes are the plaintext reversed.
fn fake_dpapi(sealed: &[u8]) -> Option<Vec<u8>> {
    (sealed.first() == Some(&b'!')).then(|| sealed[1..].iter().rev().copied().collect())
}

fn fake_sealed(plain: &str) -> String {
    use base64::Engine;
    let mut sealed = vec![b'!'];
    sealed.extend(plain.bytes().rev());
    format!("$DPAPIEncrypted${}", base64::engine::general_purpose::STANDARD.encode(sealed))
}

#[test]
fn finds_the_personal_folder_in_sharex_order() {
    let root = temp_folder("places");
    let exe = root.join("Program Files").join("ShareX");
    let documents = root.join("Documents");
    std::fs::create_dir_all(&exe).unwrap();
    std::fs::write(exe.join("ShareX.exe"), b"").unwrap();
    std::fs::create_dir_all(documents.join("ShareX")).unwrap();
    let mut places = Places { exe_folders: vec![root.join("missing"), exe.clone()], registry_personal_path: None, documents: Some(documents.clone()), local_app_data: None };

    // Nothing set: Documents\ShareX.
    assert_eq!(personal_folder(&places), Some(documents.join("ShareX")));

    // PersonalPath.cfg in Documents\ShareX, relative to the exe's folder.
    std::fs::create_dir_all(exe.join("Custom")).unwrap();
    std::fs::write(documents.join("ShareX").join("PersonalPath.cfg"), "\u{feff}  Custom \r\n").unwrap();
    assert_eq!(personal_folder(&places), Some(exe.join("Custom")));

    // Next to the exe wins over Documents.
    let next_to_exe = root.join("Next");
    std::fs::create_dir_all(&next_to_exe).unwrap();
    std::fs::write(exe.join("PersonalPath.cfg"), next_to_exe.to_string_lossy().as_bytes()).unwrap();
    assert_eq!(personal_folder(&places), Some(next_to_exe.clone()));

    // The registry wins over PersonalPath.cfg.
    let registry = root.join("Registry");
    std::fs::create_dir_all(&registry).unwrap();
    places.registry_personal_path = Some(registry.to_string_lossy().into_owned());
    assert_eq!(personal_folder(&places), Some(registry));
    // ...and %MyDocuments% is expanded.
    places.registry_personal_path = Some("%MyDocuments%/ShareX".into());
    assert_eq!(personal_folder(&places), Some(PathBuf::from(format!("{}/ShareX", documents.to_string_lossy()))));

    // A portable install wins over everything.
    std::fs::write(exe.join("Portable"), b"").unwrap();
    assert_eq!(personal_folder(&places), None, "its ShareX folder doesn't exist yet");
    std::fs::create_dir_all(exe.join("ShareX")).unwrap();
    assert_eq!(personal_folder(&places), Some(exe.join("ShareX")));

    // No ShareX at all.
    let empty = Places { documents: Some(root.join("nowhere")), ..Places::default() };
    assert_eq!(personal_folder(&empty), None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn locates_the_settings_and_history() {
    let folder = temp_folder("locate");
    let places = Places::default();
    assert_eq!(locate(&folder, Some("DESKTOP-1"), &places), None);
    std::fs::write(folder.join("UploadersConfig.json"), "{}").unwrap();
    let located = locate(&folder, Some("DESKTOP-1"), &places).unwrap();
    assert_eq!(located.uploaders_config, folder.join("UploadersConfig.json"));
    assert_eq!(located.history, None);

    // The machine-specific file, lowercase and sanitized, when it's there.
    std::fs::write(folder.join("UploadersConfig-desktop-1.json"), "{}").unwrap();
    assert_eq!(locate(&folder, Some("DESKTOP-1"), &places).unwrap().uploaders_config, folder.join("UploadersConfig-desktop-1.json"));
    // ...unless ApplicationConfig turned it off.
    std::fs::write(folder.join("ApplicationConfig.json"), r#"{"UseMachineSpecificUploadersConfig": false}"#).unwrap();
    assert_eq!(locate(&folder, Some("DESKTOP-1"), &places).unwrap().uploaders_config, folder.join("UploadersConfig.json"));

    // CustomUploadersConfigPath, when that folder has the file.
    let custom = temp_folder("locate-custom");
    let config = format!("\u{feff}{{\"CustomUploadersConfigPath\": {}}}", serde_json::to_string(&custom.to_string_lossy()).unwrap());
    std::fs::write(folder.join("ApplicationConfig.json"), config).unwrap();
    assert_eq!(locate(&folder, Some("DESKTOP-1"), &places).unwrap().uploaders_config, folder.join("UploadersConfig-desktop-1.json"));
    std::fs::write(custom.join("UploadersConfig.json"), "{}").unwrap();
    assert_eq!(locate(&folder, None, &places).unwrap().uploaders_config, custom.join("UploadersConfig.json"));

    // History.db before History.json.
    std::fs::write(folder.join("History.json"), "").unwrap();
    assert_eq!(locate(&folder, None, &places).unwrap().history, Some(folder.join("History.json")));
    std::fs::write(folder.join("History.db"), "").unwrap();
    assert_eq!(locate(&folder, None, &places).unwrap().history, Some(folder.join("History.db")));
    std::fs::remove_dir_all(folder).unwrap();
    std::fs::remove_dir_all(custom).unwrap();
}

#[test]
fn sanitizes_machine_names() {
    assert_eq!(sanitize_file_name(" pc:1/a*b?\"<>|\\ "), "pc1ab");
    assert_eq!(sanitize_file_name("desktop-abc"), "desktop-abc");
}

#[test]
fn reads_secrets() {
    assert_eq!(read_secret(None, &no_dpapi), Secret::Missing);
    assert_eq!(read_secret(Some(&Value::String(String::new())), &no_dpapi), Secret::Missing);
    assert_eq!(read_secret(Some(&Value::String(" plain ".into())), &no_dpapi), Secret::Known("plain".into()));
    let sealed = Value::String(fake_sealed("s3cr3t"));
    assert_eq!(read_secret(Some(&sealed), &fake_dpapi), Secret::Known("s3cr3t".into()));
    assert_eq!(read_secret(Some(&sealed), &no_dpapi), Secret::Unreadable);
    assert_eq!(read_secret(Some(&Value::String("$DPAPIEncrypted$not base64!".into())), &fake_dpapi), Secret::Unreadable);
    // Never printed.
    assert_eq!(format!("{:?}", Secret::Known("s3cr3t".into())), "Known(..)");
}

#[test]
fn works_out_regions_like_sharex() {
    assert_eq!(region_from_endpoint("s3.amazonaws.com"), "us-east-1");
    assert_eq!(region_from_endpoint("s3.eu-west-1.amazonaws.com"), "eu-west-1");
    assert_eq!(region_from_endpoint("https://s3-ap-southeast-2.amazonaws.com/"), "ap-southeast-2");
    assert_eq!(region_from_endpoint("https://acc.r2.cloudflarestorage.com"), "us-east-1");
    assert_eq!(region_from_endpoint("minio.local:9000"), "us-east-1");
}

#[test]
fn converts_path_prefixes() {
    let ok = |prefix: &str| {
        let (template, dropped) = convert_prefix(prefix);
        assert!(dropped.is_empty(), "{prefix}: {dropped:?}");
        template
    };
    assert_eq!(ok("ShareX/%y/%mo"), "ShareX/{year}/{month}/{filename}.{ext}");
    assert_eq!(ok("/uploads/%y-%mo-%d/"), "uploads/{year}-{month}-{day}/{filename}.{ext}");
    assert_eq!(ok("%guid"), "{uuid}/{filename}.{ext}");
    assert_eq!(ok("img/%ra{10}_%rna{4}.%rx{8}/%rn"), "img/{random}_{random}.{random}/{random}/{filename}.{ext}");
    assert_eq!(ok("%ra"), "{random}/{filename}.{ext}");
    assert_eq!(ok(""), "{filename}.{ext}");
    assert_eq!(ok("//"), "{filename}.{ext}");

    let dropped = |prefix: &str| convert_prefix(prefix);
    assert_eq!(dropped("ShareX/%y/%h"), (DEFAULT_OBJECT_PATH_TEMPLATE.to_string(), vec!["%h".to_string()]));
    // Longest token first: %mon isn't %mo + "n", %yy isn't %y twice.
    assert_eq!(dropped("%mon/%yy/%mi").1, vec!["%mon", "%yy", "%mi"]);
    assert_eq!(dropped("%unix %pn").1, vec!["%unix", " ", "%pn"]);
    assert_eq!(dropped("%zz").1, vec!["%"]);
}

#[test]
fn reads_s3_settings() {
    let config = serde_json::json!({
        "AmazonS3Settings": {
            "AccessKeyID": "AKIA1",
            "SecretAccessKey": fake_sealed("secret1"),
            "Endpoint": "s3.eu-west-1.amazonaws.com",
            "Region": "",
            "UsePathStyle": false,
            "Bucket": "shots",
            "ObjectPrefix": "ShareX/%y/%mo",
            "UseCustomCNAME": false,
            "CustomDomain": "",
            "RemoveExtensionImage": true
        }
    });
    let parsed = parse_uploaders_config(&config.to_string(), &fake_dpapi).unwrap();
    assert_eq!(parsed.destinations.len(), 1);
    let s3 = &parsed.destinations[0];
    assert_eq!(s3.kind, UploaderKind::AmazonS3);
    assert_eq!(s3.config.name, "ShareX: shots");
    assert_eq!(s3.config.preset, ProviderPreset::AmazonS3);
    assert_eq!(s3.config.endpoint, "https://s3.eu-west-1.amazonaws.com");
    assert_eq!(s3.config.region, "eu-west-1");
    assert_eq!(s3.config.public_base_url, "https://s3.eu-west-1.amazonaws.com/shots");
    assert_eq!(s3.sharex_base_url.as_deref(), Some("https://s3.eu-west-1.amazonaws.com/shots"));
    assert_eq!(s3.config.object_path_template, "ShareX/{year}/{month}/{filename}.{ext}");
    assert_eq!(s3.access_key_id, "AKIA1");
    assert_eq!(s3.secret, Secret::Known("secret1".into()));
    assert_eq!(s3.notes.len(), 1, "{:?}", s3.notes);
    assert!(parsed.skipped.is_empty());

    // R2 with a custom domain.
    let r2 = serde_json::json!({ "AmazonS3Settings": {
        "AccessKeyID": "k", "SecretAccessKey": "plain", "Endpoint": "https://0123abcd.r2.cloudflarestorage.com/", "Bucket": "files",
        "UseCustomCNAME": true, "CustomDomain": "cdn.example.com/", "ObjectPrefix": "%h"
    }});
    let parsed = parse_uploaders_config(&r2.to_string(), &no_dpapi).unwrap();
    let r2 = &parsed.destinations[0];
    assert_eq!(r2.config.preset, ProviderPreset::CloudflareR2);
    assert_eq!(r2.config.account_id.as_deref(), Some("0123abcd"));
    assert_eq!(r2.config.region, "auto");
    assert_eq!(r2.config.endpoint, "https://0123abcd.r2.cloudflarestorage.com");
    assert_eq!(r2.config.public_base_url, "https://cdn.example.com");
    assert_eq!(r2.config.object_path_template, DEFAULT_OBJECT_PATH_TEMPLATE);
    assert_eq!(r2.secret, Secret::Known("plain".into()));
    assert_eq!(r2.notes.len(), 1);

    // ShareX syntax in the domain, a key from another PC.
    let syntax = serde_json::json!({ "AmazonS3Settings": {
        "AccessKeyID": "k", "SecretAccessKey": fake_sealed("x"), "Endpoint": "nyc3.digitaloceanspaces.com", "Bucket": "b",
        "UseCustomCNAME": true, "CustomDomain": "https://$prompt$.example.com", "UsePathStyle": true
    }});
    let parsed = parse_uploaders_config(&syntax.to_string(), &no_dpapi).unwrap();
    let spaces = &parsed.destinations[0];
    assert_eq!(spaces.config.preset, ProviderPreset::DigitalOceanSpaces);
    assert!(spaces.config.force_path_style);
    assert_eq!(spaces.config.public_base_url, "");
    assert_eq!(spaces.sharex_base_url, None);
    assert_eq!(spaces.secret, Secret::Unreadable);
    assert_eq!(spaces.notes.len(), 2);
    // ShareX's default prefix when it has none written.
    assert_eq!(spaces.config.object_path_template, "ShareX/{year}/{month}/{filename}.{ext}");

    // Not set up: nothing.
    let empty = serde_json::json!({ "AmazonS3Settings": { "ObjectPrefix": "ShareX/%y/%mo" } });
    assert!(parse_uploaders_config(&empty.to_string(), &no_dpapi).unwrap().destinations.is_empty());
    assert!(parse_uploaders_config("not json", &no_dpapi).is_err());
    assert!(parse_uploaders_config("[]", &no_dpapi).is_err());
}

#[test]
fn picks_presets() {
    assert_eq!(preset_for("acc.r2.cloudflarestorage.com"), ProviderPreset::CloudflareR2);
    assert_eq!(preset_for("s3.us-west-004.backblazeb2.com"), ProviderPreset::BackblazeB2);
    assert_eq!(preset_for("fra1.digitaloceanspaces.com"), ProviderPreset::DigitalOceanSpaces);
    assert_eq!(preset_for("s3.amazonaws.com"), ProviderPreset::AmazonS3);
    assert_eq!(preset_for("minio.example.com"), ProviderPreset::CustomS3);
    assert_eq!(preset_for("notamazonaws.com"), ProviderPreset::CustomS3);
    // ShareX's Amazon S3 uploader is S3 wherever it points, a WebDAV
    // server's host included.
    for host in ["cloud.example.com", "u123.your-storagebox.de", "localhost", ""] {
        assert_eq!(preset_for(host).kind(), crate::destinations::StorageKind::S3, "{host}");
    }
}

#[test]
fn reads_b2_settings() {
    let config = serde_json::json!({
        "B2ApplicationKeyId": "0041",
        "B2ApplicationKey": fake_sealed("K004"),
        "B2BucketName": "my-shots",
        "B2UploadPath": "ShareX/%y/%mo",
        "B2UseCustomUrl": false,
        "B2CustomUrl": "https://example.com"
    });
    let parsed = parse_uploaders_config(&config.to_string(), &fake_dpapi).unwrap();
    let mut b2 = parsed.destinations[0].clone();
    assert_eq!(b2.kind, UploaderKind::BackblazeB2);
    assert_eq!(b2.config.name, "ShareX: my-shots (B2)");
    assert_eq!(b2.config.preset, ProviderPreset::BackblazeB2);
    assert_eq!(b2.config.endpoint, "");
    assert_eq!(b2.secret, Secret::Known("K004".into()));
    let answer = serde_json::json!({ "accountId": "a", "apiInfo": { "storageApi": {
        "apiUrl": "https://api004.backblazeb2.com", "downloadUrl": "https://f004.backblazeb2.com", "s3ApiUrl": "https://s3.us-west-004.backblazeb2.com"
    }}});
    let authorization = parse_b2_authorization(&answer).unwrap();
    apply_b2_authorization(&mut b2, &authorization);
    assert_eq!(b2.config.endpoint, "https://s3.us-west-004.backblazeb2.com");
    assert_eq!(b2.config.region, "us-west-004");
    assert_eq!(b2.config.public_base_url, "https://f004.backblazeb2.com/file/my-shots");
    assert_eq!(b2.sharex_base_url.as_deref(), Some("https://f004.backblazeb2.com/file/my-shots"));
    assert_eq!(parse_b2_authorization(&serde_json::json!({ "apiInfo": {} })), None);

    // A custom URL stays, whatever Backblaze says.
    let custom = serde_json::json!({ "B2ApplicationKeyId": "1", "B2BucketName": "b", "B2UseCustomUrl": true, "B2CustomUrl": "files.example.com/" });
    let mut b2 = parse_uploaders_config(&custom.to_string(), &no_dpapi).unwrap().destinations[0].clone();
    assert_eq!(b2.config.public_base_url, "https://files.example.com");
    assert_eq!(b2.secret, Secret::Missing);
    apply_b2_authorization(&mut b2, &authorization);
    assert_eq!(b2.config.public_base_url, "https://files.example.com");

    // An endpoint typed in the review.
    apply_typed_endpoint(&mut b2, "s3.eu-central-003.backblazeb2.com/");
    assert_eq!(b2.config.endpoint, "https://s3.eu-central-003.backblazeb2.com");
    assert_eq!(b2.config.region, "eu-central-003");
}

#[test]
fn lists_what_is_skipped_and_reads_shorteners() {
    let config = serde_json::json!({
        "FTPAccountList": [{ "Name": "Home" }],
        "ImgurOAuth2Info": { "Client_ID": "x" },
        "DropboxOAuth2Info": null,
        "LocalhostAccountList": [],
        "OwnCloudHost": "",
        "CustomUploadersList": [
            {
                "Name": "My shortener",
                "DestinationType": "URLShortener",
                "RequestMethod": "POST",
                "RequestURL": "https://s.example.com/api/shorten",
                "Headers": { "Authorization": "Bearer abc123" },
                "Body": "JSON",
                "Data": "{\"url\":\"{input}\"}",
                "URL": "{json:link}"
            },
            { "Name": "My host", "DestinationType": "ImageUploader, FileUploader", "RequestURL": "https://up.example.com" },
            { "Name": "Flags", "DestinationType": 8, "RequestURL": "https://t.example.com/new?url={input}", "URL": "{json:short}" },
            { "Name": "Broken", "DestinationType": "URLShortener" }
        ]
    });
    let parsed = parse_uploaders_config(&config.to_string(), &no_dpapi).unwrap();
    let skipped: Vec<&str> = parsed.skipped.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(skipped, ["Home (FTP)", "My host", "Broken"]);
    assert_eq!(parsed.skipped[0].reason, "It has no server or user name.");
    // Imgur is a destination now, with the Client ID to enter.
    assert!(parsed.destinations.iter().any(|candidate| candidate.kind == UploaderKind::Imgur));
    assert_eq!(parsed.shorteners.len(), 2);
    let shortener = &parsed.shorteners[0];
    assert_eq!(shortener.review_id, "shortener-0");
    assert_eq!(shortener.import.name.as_deref(), Some("My shortener"));
    assert_eq!(shortener.import.host, "s.example.com");
    assert_eq!(shortener.import.token.as_deref(), Some("abc123"));
    assert_eq!(parsed.shorteners[1].review_id, "shortener-2");
}

#[test]
fn matches_history_urls_like_try_get_object_key() {
    let base = "https://s3.eu-west-1.amazonaws.com/shots";
    assert_eq!(object_key_under(base, "https://s3.eu-west-1.amazonaws.com/shots/ShareX/2026/11/a%20b.png").as_deref(), Some("ShareX/2026/11/a b.png"));
    assert_eq!(object_key_under(base, "HTTPS://S3.EU-WEST-1.AMAZONAWS.COM/shots/x.png").as_deref(), Some("x.png"));
    assert_eq!(object_key_under(base, "https://s3.eu-west-1.amazonaws.com:443/shots/x.png").as_deref(), Some("x.png"));
    assert_eq!(object_key_under(base, "http://s3.eu-west-1.amazonaws.com/shots/x.png"), None);
    assert_eq!(object_key_under(base, "https://s3.eu-west-1.amazonaws.com:8443/shots/x.png"), None);
    assert_eq!(object_key_under(base, "https://s3.eu-west-1.amazonaws.com/shotsx/x.png"), None);
    assert_eq!(object_key_under(base, "https://s3.eu-west-1.amazonaws.com/shots/"), None);
    assert_eq!(object_key_under(base, "https://i.imgur.com/abc.png"), None);
    assert_eq!(object_key_under("https://cdn.example.com/", "https://cdn.example.com/2026/%C3%A7.png").as_deref(), Some("2026/ç.png"));
    assert_eq!(object_key_under("https://cdn.example.com", "not a url"), None);
}

#[test]
fn reads_history_json_and_dates() {
    let older = "{\r\n  \"FileName\": \"a.png\",\r\n  \"DateTime\": \"2026-11-09T12:00:00.1234567+03:00\",\r\n  \"URL\": \"https://cdn.example.com/a.png\"\r\n},\r\n{\r\n  \"FileName\": \"b.txt\",\r\n  \"URL\": \"\"\r\n}";
    let entries = parse_history_json(older);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].file_name, "a.png");
    assert_eq!(entries[0].date_time, Some(1_794_214_800_123));
    assert_eq!(parse_history_json("[{\"URL\":\"https://x/y\"}]").len(), 1);
    assert!(parse_history_json("").is_empty());
    assert!(parse_history_json("{broken").is_empty());
    assert_eq!(parse_sharex_date("2026-11-09T09:00:00Z"), Some(1_794_214_800_000));
    assert!(parse_sharex_date("2026-11-09T09:00:00.5").is_some());
    assert_eq!(parse_sharex_date("yesterday"), None);
}

#[test]
fn reads_history_db_with_its_wal() {
    let folder = temp_folder("history");
    let path = folder.join("History.db");
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS History (Id INTEGER PRIMARY KEY AUTOINCREMENT, FileName TEXT, FilePath TEXT, DateTime TEXT, Type TEXT, Host TEXT, URL TEXT, ThumbnailURL TEXT, DeletionURL TEXT, ShortenedURL TEXT, Tags TEXT);
             INSERT INTO History (FileName, DateTime, URL, Tags) VALUES ('a.png', '2026-11-09T09:00:00.0000000Z', 'https://cdn.example.com/a.png', '{}');
             INSERT INTO History (FileName, DateTime, URL) VALUES ('none', '2026-11-09T09:00:00Z', NULL);",
        )
        .unwrap();
    // Still open (as when ShareX runs): the rows may be only in the -wal.
    let entries = read_history(&path).unwrap();
    assert_eq!(
        entries,
        vec![HistoryEntry {
            file_name: "a.png".into(),
            date_time: Some(1_794_214_800_000),
            url: "https://cdn.example.com/a.png".into(),
            host: String::new(),
            thumbnail_url: None,
            deletion_url: None,
        }]
    );
    drop(connection);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn reads_picked_files_and_backups() {
    let folder = temp_folder("picked");
    let json = folder.join("UploadersConfig.json");
    std::fs::write(&json, "\u{feff}{\"a\":1}").unwrap();
    assert_eq!(read_picked(&json).unwrap(), "{\"a\":1}");

    let backup = folder.join("ShareX-backup.sxb");
    {
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&backup).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("ApplicationConfig.json", options).unwrap();
        std::io::Write::write_all(&mut writer, b"{}").unwrap();
        writer.start_file("UploadersConfig.json", options).unwrap();
        std::io::Write::write_all(&mut writer, b"{\"b\":2}").unwrap();
        writer.finish().unwrap();
    }
    assert_eq!(read_picked(&backup).unwrap(), "{\"b\":2}");
    let not_zip = folder.join("other.sxb");
    std::fs::write(&not_zip, "nope").unwrap();
    assert!(read_picked(&not_zip).is_err());

    let big = folder.join("big.json");
    std::fs::write(&big, vec![b' '; MAX_CONFIG_BYTES as usize + 1]).unwrap();
    assert!(read_picked(&big).is_err());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn compares_endpoints() {
    assert_eq!(comparable_endpoint("https://S3.Example.com/"), "s3.example.com");
    assert_eq!(comparable_endpoint("s3.example.com"), "s3.example.com");
}

#[test]
fn imports_sftp_and_ftp_accounts() {
    // As ShareX writes them (FTPAccount.cs): enums as names, every
    // property, the password DPAPI-sealed.
    let config = serde_json::json!({
        "FTPAccountList": [
            {
                "Name": "Web server", "Protocol": "SFTP", "Host": "files.example.com", "Port": 2222, "Username": "deploy",
                "Password": fake_sealed("hunter2"), "IsActive": false, "SubFolderPath": "i/%y/%mo", "BrowserProtocol": "https",
                "HttpHomePath": "img.example.com/", "HttpHomePathAutoAddSubFolderPath": true, "HttpHomePathNoExtension": false,
                "FTPSEncryption": "Explicit", "FTPSCertificateLocation": "", "Keypath": null, "Passphrase": null
            },
            {
                "Name": "Box", "Protocol": 2, "Host": "u1.your-storagebox.de", "Port": 22, "Username": "u1",
                "Password": null, "SubFolderPath": "/home/www/shots", "BrowserProtocol": 0,
                "HttpHomePath": "", "HttpHomePathAutoAddSubFolderPath": false, "HttpHomePathNoExtension": true,
                "Keypath": "C:\\Users\\me\\.ssh\\id_ed25519", "Passphrase": fake_sealed("key words")
            },
            { "Name": "Old", "Protocol": "FTP", "Host": "ftp.example.com", "Port": 21, "Username": "me" },
            { "Name": "Secure", "Protocol": "FTPS", "Host": "ftp.example.com", "Port": 990, "Username": "me" },
            { "Name": "Empty", "Protocol": "SFTP", "Host": "", "Port": 22 }
        ]
    });
    let parsed = parse_uploaders_config(&config.to_string(), &fake_dpapi).unwrap();
    let skipped: Vec<&str> = parsed.skipped.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(skipped, ["Empty (SFTP)"]);
    assert_eq!(parsed.destinations.len(), 4);
    let old = &parsed.destinations[2];
    assert_eq!((old.kind, old.config.preset, old.config.endpoint.as_str()), (UploaderKind::Ftp, ProviderPreset::Ftp, "ftp.example.com"));
    // Explicit FTPS on 990 keeps its port.
    let secure = &parsed.destinations[3];
    assert_eq!((secure.config.preset, secure.config.endpoint.as_str(), secure.config.ftps_mode), (ProviderPreset::Ftps, "ftp.example.com:990", None));

    let web = &parsed.destinations[0];
    assert_eq!((web.kind, web.review_id.as_str()), (UploaderKind::Sftp, "sftp-0"));
    assert_eq!(web.config.preset, ProviderPreset::Sftp);
    assert_eq!(web.config.name, "ShareX: Web server");
    assert_eq!(web.config.endpoint, "files.example.com:2222");
    // The sub folder is in each key, as it is in ShareX's links.
    assert_eq!(web.config.bucket, "");
    assert_eq!(web.config.object_path_template, "i/{year}/{month}/{filename}.{ext}");
    assert_eq!(web.config.public_base_url, "https://img.example.com");
    assert_eq!(web.access_key_id, "deploy");
    assert_eq!(web.secret, Secret::Known("hunter2".into()));
    assert_eq!((web.key_path.as_deref(), web.key_passphrase.as_deref()), (None, None));
    assert!(web.notes.is_empty(), "{:?}", web.notes);
    // ShareX's history links are under the base, with the sub folder.
    let base = web.sharex_base_url.as_deref().unwrap();
    assert_eq!(object_key_under(base, "https://img.example.com/i/2026/11/shot.png").as_deref(), Some("i/2026/11/shot.png"));

    let box_account = &parsed.destinations[1];
    assert_eq!(box_account.config.endpoint, "u1.your-storagebox.de");
    // Without "auto add", the sub folder is the base folder and links are
    // the home (here the host, over http) plus the name.
    assert_eq!(box_account.config.bucket, "/home/www/shots");
    assert_eq!(box_account.config.object_path_template, "{filename}.{ext}");
    assert_eq!(box_account.config.public_base_url, "http://u1.your-storagebox.de");
    assert_eq!(box_account.secret, Secret::Missing, "read from the key file before the review");
    assert_eq!(box_account.key_path.as_deref(), Some("C:\\Users\\me\\.ssh\\id_ed25519"));
    assert_eq!(box_account.key_passphrase.as_deref(), Some("key words"));
    assert!(box_account.notes.iter().any(|note| note.contains("extensions")), "{:?}", box_account.notes);
}

#[test]
fn reads_sftp_links_and_folders_like_get_uri_path() {
    let candidate = |account: Value| sftp_candidate(&account, "A", 0, &no_dpapi).unwrap();
    // %host, "ftp." left off the host, an absolute sub folder in the key.
    let account = serde_json::json!({ "Host": "ftp.example.com", "Username": "me", "Password": "pw", "SubFolderPath": "/srv/%host/x", "HttpHomePath": "" });
    let found = candidate(account);
    assert_eq!(found.config.public_base_url, "http://example.com");
    assert_eq!(found.config.bucket, "/");
    assert_eq!(found.config.object_path_template, "srv/ftp.example.com/x/{filename}.{ext}");
    // Port 22 is left out, an IPv6 address is bracketed with another port.
    assert_eq!(sftp_endpoint("example.com", 22), "example.com");
    assert_eq!(sftp_endpoint("2001:db8::1", 2200), "[2001:db8::1]:2200");
    // A dated folder without "auto add": the fixed part is the folder.
    let found = candidate(serde_json::json!({ "Host": "h", "Username": "me", "SubFolderPath": "www/i/%y", "HttpHomePathAutoAddSubFolderPath": false, "HttpHomePath": "https://cdn.example.com/i/" }));
    assert_eq!(found.config.bucket, "www/i");
    assert_eq!(found.config.public_base_url, "https://cdn.example.com/i");
    assert_eq!(found.notes.len(), 1);
    // ShareX syntax or a query in the home path can't be a base URL.
    for home in ["%host/$prompt$", "example.com/view.php?file="] {
        let found = candidate(serde_json::json!({ "Host": "h", "Username": "me", "HttpHomePath": home, "BrowserProtocol": "https" }));
        assert_eq!(found.config.public_base_url, "", "{home}");
        assert!(found.sharex_base_url.is_none());
    }
    // Links over sftp:// aren't web links.
    let found = candidate(serde_json::json!({ "Host": "h", "Username": "me", "BrowserProtocol": "sftp" }));
    assert_eq!(found.config.public_base_url, "");
    // A passphrase only counts with a key file.
    let found = candidate(serde_json::json!({ "Host": "h", "Username": "me", "Password": "pw", "Passphrase": "x" }));
    assert_eq!(found.key_passphrase, None);
    // DPAPI for another user: the review asks for the password.
    let found = sftp_candidate(&serde_json::json!({ "Host": "h", "Username": "me", "Password": "$DPAPIEncrypted$AAAA" }), "A", 0, &no_dpapi).unwrap();
    assert_eq!(found.secret, Secret::Unreadable);
    assert!(found.notes.iter().any(|note| note.contains("password")));
}

#[test]
fn imports_owncloud_as_webdav() {
    let config = serde_json::json!({
        "OwnCloudHost": "cloud.example.com", "OwnCloudUsername": "me", "OwnCloudPassword": fake_sealed("app password"),
        "OwnCloudPath": "/ShareX/", "OwnCloudExpiryTime": 7, "OwnCloudCreateShare": false, "OwnCloudDirectLink": false,
        "OwnCloud81Compatibility": true, "OwnCloudUsePreviewLinks": false, "OwnCloudAppendFileNameToURL": false, "OwnCloudAutoExpire": false
    });
    let parsed = parse_uploaders_config(&config.to_string(), &fake_dpapi).unwrap();
    assert!(parsed.skipped.is_empty(), "{:?}", parsed.skipped);
    let cloud = &parsed.destinations[0];
    assert_eq!((cloud.kind, cloud.config.preset), (UploaderKind::OwnCloud, ProviderPreset::Webdav));
    assert_eq!(cloud.config.endpoint, "https://cloud.example.com/remote.php/webdav/ShareX");
    assert_eq!((cloud.config.bucket.as_str(), cloud.config.public_base_url.as_str()), ("", ""));
    assert_eq!(cloud.access_key_id, "me");
    assert_eq!(cloud.secret, Secret::Known("app password".into()));
    assert!(cloud.sharex_base_url.is_none(), "share links can't be matched to keys");
    assert_eq!(cloud.notes.len(), 1);
    // Plain http to another computer can't be used as it is.
    let insecure = serde_json::json!({ "OwnCloudHost": "http://nas.example.com/", "OwnCloudUsername": "me", "OwnCloudPassword": "pw", "OwnCloudPath": "" });
    let parsed = parse_uploaders_config(&insecure.to_string(), &no_dpapi).unwrap();
    assert_eq!(parsed.destinations[0].config.endpoint, "http://nas.example.com/remote.php/webdav");
    assert_eq!(parsed.destinations[0].notes.len(), 2);
    // Not set up: nothing.
    let empty = serde_json::json!({ "OwnCloudHost": "", "OwnCloudUsername": "", "OwnCloudPath": "/" });
    assert!(parse_uploaders_config(&empty.to_string(), &no_dpapi).unwrap().destinations.is_empty());
}

/// The Mac's `testCustomUploaderEntries`: by the uploader's name in Host,
/// or by the request URL's host; the key is the link's path.
#[test]
fn matches_custom_uploader_history() {
    let entry = |url: &str, host: &str, deletion: Option<&str>| HistoryEntry {
        file_name: String::new(),
        date_time: None,
        url: url.into(),
        host: host.into(),
        thumbnail_url: None,
        deletion_url: deletion.map(str::to_string),
    };
    let entries = [
        entry("https://files.catbox.moe/abc123.png", "Custom image uploader: catbox", None),
        entry("https://catbox.moe/x.png", "Other", Some("https://catbox.moe/d")),
        entry("https://elsewhere.com/c.png", "Custom image uploader: zipline", None),
    ];
    let matcher = HistoryMatcher::uploader("ShareX: catbox", "https://catbox.moe/user/api.php");
    let keys: Vec<Option<String>> = entries.iter().map(|entry| matcher.key(entry)).collect();
    assert_eq!(keys, [Some("abc123.png".to_string()), Some("x.png".to_string()), None]);
    assert_eq!(entries[1].deletion_url.as_deref(), Some("https://catbox.moe/d"));
    // Case doesn't matter; the path is decoded and trimmed of slashes.
    let decoded = entry("https://other.example/a%20b/c.png/", "custom FILE uploader: CATBOX", None);
    assert_eq!(matcher.key(&decoded).as_deref(), Some("a b/c.png"));
    // A name that only ends the same way isn't a match.
    assert_eq!(matcher.key(&entry("https://other.example/y.png", "Custom image uploader: notcatbox", None)), None);
}

#[test]
fn reads_custom_uploader_links_from_history_json() {
    let json = r#"[{"FileName":"a.png","Host":"Custom image uploader: catbox","URL":"https://files.catbox.moe/a.png","DeletionURL":"https://catbox.moe/d/1","ThumbnailURL":" "}]"#;
    let entries = parse_history_json(json);
    assert_eq!(entries[0].host, "Custom image uploader: catbox");
    assert_eq!(entries[0].deletion_url.as_deref(), Some("https://catbox.moe/d/1"));
    assert_eq!(entries[0].thumbnail_url, None);
}

#[test]
fn imports_ftp_and_ftps_accounts() {
    let config = serde_json::json!({
        "FTPAccountList": [
            {
                "Name": "Hosting", "Protocol": "FTP", "Host": "ftp.example.com", "Port": 21, "Username": "me",
                "Password": fake_sealed("pw"), "IsActive": true, "SubFolderPath": "public_html/i", "BrowserProtocol": "https",
                "HttpHomePath": "", "HttpHomePathAutoAddSubFolderPath": true, "FTPSEncryption": "Explicit", "FTPSCertificateLocation": ""
            },
            {
                "Name": "NAS", "Protocol": 1, "Host": "nas.local", "Port": 990, "Username": "me", "Password": "plain",
                "SubFolderPath": "/share/shots", "BrowserProtocol": 0, "HttpHomePath": "http://nas.local:8080/shots",
                "HttpHomePathAutoAddSubFolderPath": false, "FTPSEncryption": 1, "FTPSCertificateLocation": "C:\\certs\\me.pfx"
            },
            { "Name": "Odd port", "Protocol": "FTPS", "Host": "2001:db8::1", "Port": 2121, "Username": "u", "FTPSEncryption": "Implicit" }
        ]
    });
    let parsed = parse_uploaders_config(&config.to_string(), &fake_dpapi).unwrap();
    assert!(parsed.skipped.is_empty(), "{:?}", parsed.skipped);
    let hosting = &parsed.destinations[0];
    assert_eq!((hosting.kind, hosting.review_id.as_str(), hosting.config.preset), (UploaderKind::Ftp, "ftp-0", ProviderPreset::Ftp));
    assert_eq!(hosting.config.endpoint, "ftp.example.com");
    assert_eq!(hosting.config.object_path_template, "public_html/i/{filename}.{ext}");
    assert_eq!(hosting.config.public_base_url, "https://example.com");
    assert_eq!(hosting.secret, Secret::Known("pw".into()));
    assert_eq!(hosting.access_key_id, "me");
    assert!(hosting.notes.iter().any(|note| note == "Aktar uses passive mode."), "{:?}", hosting.notes);

    let nas = &parsed.destinations[1];
    assert_eq!(nas.config.preset, ProviderPreset::Ftps);
    assert_eq!(nas.config.ftps_mode, Some(crate::destinations::FtpsMode::Implicit));
    // 990 is implicit FTPS's own port.
    assert_eq!(nas.config.endpoint, "nas.local");
    assert_eq!(nas.config.bucket, "/share/shots");
    assert_eq!(nas.config.public_base_url, "http://nas.local:8080/shots");
    assert!(nas.notes.iter().any(|note| note == "Client certificates aren’t supported."), "{:?}", nas.notes);

    let odd = &parsed.destinations[2];
    assert_eq!(odd.config.endpoint, "[2001:db8::1]:2121");
    assert_eq!(odd.secret, Secret::Missing);
    assert!(odd.needs_secret());
    let mut saved = odd.config.clone();
    saved.sanitize();
    assert_eq!(saved.ftps_mode, Some(crate::destinations::FtpsMode::Implicit));
}

#[test]
fn imports_owncloud_with_shares_as_nextcloud() {
    let config = serde_json::json!({
        "OwnCloudHost": "https://example.com/nextcloud/", "OwnCloudUsername": "me@example.com", "OwnCloudPassword": fake_sealed("app password"),
        "OwnCloudPath": "/ShareX/", "OwnCloudExpiryTime": 7, "OwnCloudCreateShare": true, "OwnCloudDirectLink": true,
        "OwnCloud81Compatibility": true, "OwnCloudUsePreviewLinks": true, "OwnCloudAppendFileNameToURL": false, "OwnCloudAutoExpire": true
    });
    let parsed = parse_uploaders_config(&config.to_string(), &fake_dpapi).unwrap();
    let cloud = &parsed.destinations[0];
    assert_eq!((cloud.kind, cloud.config.preset), (UploaderKind::Nextcloud, ProviderPreset::Nextcloud));
    let settings = cloud.config.nextcloud.as_ref().unwrap();
    assert_eq!(settings.server, "https://example.com/nextcloud");
    assert_eq!(settings.folder, "ShareX");
    assert_eq!(settings.user_id, "");
    assert_eq!(settings.links, crate::destinations::NextcloudLinks::Download);
    assert_eq!(cloud.config.endpoint, "https://example.com/nextcloud/remote.php/dav/files/me@example.com/ShareX");
    assert_eq!(cloud.config.public_base_url, "");
    assert_eq!(cloud.access_key_id, "me@example.com");
    assert_eq!(cloud.secret, Secret::Known("app password".into()));
    let note = cloud.notes.iter().find(|note| note.starts_with("Not imported")).unwrap();
    assert!(note.contains("OwnCloudUsePreviewLinks") && note.contains("OwnCloudAutoExpire") && !note.contains("AppendFileName"), "{note}");
    // Share pages without the direct link.
    let page = serde_json::json!({ "OwnCloudHost": "cloud.example.com", "OwnCloudUsername": "me", "OwnCloudPassword": "pw", "OwnCloudPath": "", "OwnCloudCreateShare": true });
    let parsed = parse_uploaders_config(&page.to_string(), &no_dpapi).unwrap();
    let settings = parsed.destinations[0].config.nextcloud.clone().unwrap();
    assert_eq!((settings.links, settings.folder.as_str()), (crate::destinations::NextcloudLinks::Page, ""));
    assert!(parsed.destinations[0].notes.is_empty(), "{:?}", parsed.destinations[0].notes);
}

#[test]
fn imports_imgur_with_its_client_id_to_enter() {
    let anonymous = serde_json::json!({ "ImgurAccountType": "Anonymous", "ImgurDirectLink": true, "ImgurThumbnailType": null });
    let parsed = parse_uploaders_config(&anonymous.to_string(), &no_dpapi).unwrap();
    let imgur = &parsed.destinations[0];
    assert_eq!((imgur.kind, imgur.config.preset), (UploaderKind::Imgur, ProviderPreset::CustomHttp));
    assert_eq!(imgur.config.upload_provider.as_deref(), Some("imgur"));
    assert_eq!(imgur.config.endpoint, "https://api.imgur.com/3/image");
    let uploader = imgur.config.http_uploader.as_ref().unwrap();
    assert_eq!(uploader.file_field, "image");
    assert_eq!(uploader.headers[0].value, "Client-ID {token}");
    assert!(imgur.needs_secret());
    assert_eq!(imgur.notes, ["Enter your Imgur Client ID."]);
    // A signed-in account: uploads go up anonymously; page links, albums
    // and thumbnails are named.
    let user = serde_json::json!({
        "ImgurAccountType": 1, "ImgurOAuth2Info": { "Client_ID": "sharex" }, "ImgurDirectLink": false,
        "ImgurUploadSelectedAlbum": true, "ImgurThumbnailType": "Large_Thumbnail"
    });
    let parsed = parse_uploaders_config(&user.to_string(), &no_dpapi).unwrap();
    assert_eq!(parsed.destinations[0].notes.len(), 5, "{:?}", parsed.destinations[0].notes);
    // Not set up at all: nothing.
    assert!(parse_uploaders_config("{}", &no_dpapi).unwrap().destinations.is_empty());
}

#[test]
fn imports_shared_folders_as_local_folders() {
    let config = serde_json::json!({
        "LocalhostAccountList": [
            {
                "Name": "IIS", "LocalhostRoot": "C:\\inetpub\\wwwroot", "Port": 8080, "UserName": null, "Password": null,
                "SubFolderPath": "shots", "HttpHomePath": "files.example.com", "HttpHomePathAutoAddSubFolderPath": false,
                "HttpHomePathNoExtension": false
            },
            { "Name": "Plain", "LocalhostRoot": "D:\\Share", "Port": 0, "SubFolderPath": "%y", "HttpHomePath": "", "HttpHomePathAutoAddSubFolderPath": true },
            { "Name": "Nothing", "LocalhostRoot": "" }
        ]
    });
    let parsed = parse_uploaders_config(&config.to_string(), &no_dpapi).unwrap();
    assert_eq!(parsed.skipped.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(), ["Nothing"]);
    let iis = &parsed.destinations[0];
    assert_eq!((iis.kind, iis.config.preset), (UploaderKind::LocalFolder, ProviderPreset::LocalFolder));
    assert_eq!(iis.config.endpoint, "C:\\inetpub\\wwwroot\\shots");
    assert_eq!(iis.config.object_path_template, "{filename}.{ext}");
    assert_eq!(iis.config.public_base_url, "https://files.example.com:8080");
    assert!(!iis.needs_secret());
    let plain = &parsed.destinations[1];
    assert_eq!(plain.config.endpoint, "D:\\Share");
    assert_eq!(plain.config.object_path_template, "{year}/{filename}.{ext}");
    assert_eq!(plain.config.public_base_url, "");
    assert!(plain.sharex_base_url.is_none());
}
