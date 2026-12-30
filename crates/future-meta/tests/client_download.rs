#![cfg(feature = "download")]
use future_meta::authoring::{Contract, ContractFee, ContractSpec};

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use future_meta::{
    Client, ContractId, ContractSymbol, DownloadConfig, FeeArchive, FeeSpec, FutureMetaError,
    SCHEMA_VERSION, Timestamp, TradingDate, TradingStatus, load,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SYMBOL: &str = "SHFE.cu2607";
const TD_STR: &str = "2026-06-04";
const GENERATED_AT_V1: &str = "2026-06-04T12:00:00.123456+00:00";
const GENERATED_AT_V1_PLUS8: &str = "2026-06-04T20:00:00.123456+08:00";
const HISTORY_START_ISO: &str = "2026-06-04T00:00:00+08:00";

fn td(s: &str) -> TradingDate {
    TradingDate::parse(s).unwrap()
}

fn ts(s: &str) -> Timestamp {
    Timestamp::parse(s).unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn archive_bytes(open_fee_value: f64, last_change_date: &str, generated_at: &str) -> Vec<u8> {
    let start_date = td(TD_STR);
    let end_date = td(last_change_date);
    let first_instant = ts("2026-06-03T21:00:00+08:00");
    let mut fees = vec![
        ContractFee::builder(ContractId::new(1), start_date, first_instant)
            .buy_margin_percent(12.0)
            .sell_margin_percent(12.0)
            .open_fee(FeeSpec::cny_per_lot(open_fee_value).unwrap())
            .close_yesterday_fee(FeeSpec::cny_per_lot(open_fee_value).unwrap())
            .close_today_fee(FeeSpec::zero())
            .trading_status(TradingStatus::Trading)
            .maybe_trading_date_to(if end_date > start_date {
                Some(end_date)
            } else {
                None
            })
            .maybe_effective_to(if end_date > start_date {
                Some(ts("2026-06-04T21:00:00+08:00"))
            } else {
                None
            })
            .build(),
    ];
    if end_date > start_date {
        fees.push(
            ContractFee::builder(
                ContractId::new(1),
                end_date,
                ts("2026-06-04T21:00:00+08:00"),
            )
            .buy_margin_percent(14.0)
            .sell_margin_percent(14.0)
            .open_fee(FeeSpec::cny_per_lot(open_fee_value + 1.0).unwrap())
            .close_yesterday_fee(FeeSpec::cny_per_lot(open_fee_value + 1.0).unwrap())
            .close_today_fee(FeeSpec::zero())
            .trading_status(TradingStatus::Trading)
            .build(),
        );
    }
    let mut archive = FeeArchive::builder(
        ts(generated_at),
        start_date,
        end_date,
        ts("2026-06-03T21:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), ContractSymbol::parse(SYMBOL).unwrap())
            .listing_date(start_date)
            .build(),
    ])
    .specs(vec![
        ContractSpec::builder(ContractId::new(1), start_date, first_instant)
            .lot_size(5.0)
            .tick_size(10.0)
            .build(),
    ])
    .fees(fees)
    .build();
    archive.canonicalize();
    archive.encode().unwrap()
}

fn manifest_json(
    mirrors: &[String],
    body: &[u8],
    generated_at: &str,
    history_end: &str,
) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "schema_version": SCHEMA_VERSION,
        "data_version": generated_at,
        "generated_at": generated_at,
        "history_start": HISTORY_START_ISO,
        "history_end": history_end,
        "artifact": "latest.fmeta.zst",
        "sha256": sha256_hex(body),
        "size": body.len(),
        "mirrors": mirrors,
    }))
    .unwrap()
}

fn default_manifest(base: &str, body: &[u8]) -> Vec<u8> {
    manifest_json(
        &[format!("{base}/archive")],
        body,
        GENERATED_AT_V1,
        HISTORY_START_ISO,
    )
}

struct Reply {
    path: &'static str,
    status: u16,
    body: Vec<u8>,
    etag: Option<&'static str>,
    expected_etag: Option<&'static str>,
}

fn reply(
    path: &'static str,
    status: u16,
    body: Vec<u8>,
    etag: Option<&'static str>,
    expected_etag: Option<&'static str>,
) -> Reply {
    Reply {
        path,
        status,
        body,
        etag,
        expected_etag,
    }
}

struct KeepAliveServer {
    url: String,
    thread: JoinHandle<()>,
}

impl KeepAliveServer {
    fn start(plan: impl FnOnce(&str) -> Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let replies = plan(&base);
        let thread = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            for response in replies {
                let mut request = String::new();
                let n = reader.read_line(&mut request).unwrap();
                assert!(n > 0, "keep-alive connection closed unexpectedly");
                assert_eq!(request.trim(), format!("GET {} HTTP/1.1", response.path));
                let mut etag = None;
                loop {
                    let mut header = String::new();
                    assert!(reader.read_line(&mut header).unwrap() > 0);
                    if header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':')
                        && name.eq_ignore_ascii_case("if-none-match")
                    {
                        etag = Some(value.trim().to_owned());
                    }
                }
                assert_eq!(etag.as_deref(), response.expected_etag);
                write!(
                    socket,
                    "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: keep-alive\r\n",
                    response.status,
                    response.body.len()
                )
                .unwrap();
                if let Some(etag) = response.etag {
                    write!(socket, "ETag: {etag}\r\n").unwrap();
                }
                socket.write_all(b"\r\n").unwrap();
                socket.write_all(&response.body).unwrap();
                socket.flush().unwrap();
            }
        });
        Self {
            url: format!("{base}/manifest"),
            thread,
        }
    }

    fn config(&self, cache_dir: &Path) -> DownloadConfig {
        DownloadConfig::default()
            .with_manifest_url(&self.url)
            .with_cache_dir(cache_dir)
    }

    fn finish(self) {
        self.thread.join().unwrap();
    }
}

#[test]
fn download_config_defaults_and_builders_work() {
    let dir = Path::new("/tmp/custom-fm-cache");
    let cfg = DownloadConfig::default()
        .with_manifest_url("https://example.invalid/manifest.json")
        .with_cache_dir(dir)
        .with_timeout(Duration::from_secs(7));
    assert_eq!(cfg.manifest_url(), "https://example.invalid/manifest.json");
    assert_eq!(cfg.cache_dir(), dir);
    assert_eq!(cfg.timeout(), Duration::from_secs(7));

    let def = DownloadConfig::default();
    assert_eq!(
        def.manifest_url(),
        "https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json"
    );
    assert_eq!(def.timeout(), Duration::from_secs(20));
}

#[test]
fn keep_alive_304_and_unchanged_sha_preserve_handles_without_touching_disk() {
    let bytes = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let sha = sha256_hex(&bytes);
    let server = KeepAliveServer::start(|base| {
        vec![
            reply(
                "/manifest",
                200,
                default_manifest(base, &bytes),
                Some("\"v1\""),
                None,
            ),
            reply("/archive", 200, bytes.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &bytes),
                Some("\"v2\""),
                Some("\"v1\""),
            ),
            reply("/manifest", 304, vec![], Some("\"v3\""), Some("\"v2\"")),
            reply(
                "/manifest",
                200,
                default_manifest(base, &bytes),
                None,
                Some("\"v3\""),
            ),
            reply("/manifest", 200, default_manifest(base, &bytes), None, None),
        ]
    });
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let config = server.config(&cache);
    let client = Client::load(config.clone()).unwrap();
    assert_eq!(client.config(), &config);
    let handle = client.snapshot().resolve(SYMBOL).unwrap();
    assert!(cache.join(format!("{sha}.fmeta.zst")).is_file());

    fs::remove_dir_all(&cache).unwrap();
    assert!(client.refresh_snapshot().unwrap().is_none());
    assert!(client.refresh_snapshot().unwrap().is_none());
    assert!(!client.refresh().unwrap());
    assert!(!client.refresh().unwrap());
    assert!(!cache.exists());

    assert_eq!(client.snapshot().resolve(SYMBOL).unwrap(), handle);
    assert!(client.snapshot().get_on(handle, td(TD_STR)).is_ok());
    server.finish();
}

#[test]
fn checksum_and_length_mismatches_preserve_state_then_retry_succeeds() {
    let old = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let old_sha = sha256_hex(&old);
    let new = archive_bytes(2.0, TD_STR, GENERATED_AT_V1);
    let new_sha = sha256_hex(&new);
    let oversized = {
        let mut v = new.clone();
        v.push(0xAA);
        v
    };
    let server = KeepAliveServer::start(|base| {
        vec![
            reply(
                "/manifest",
                200,
                default_manifest(base, &old),
                Some("\"v1\""),
                None,
            ),
            reply("/archive", 200, old.clone(), None, None),
            // Same length, wrong bytes -> ChecksumMismatch
            reply(
                "/manifest",
                200,
                default_manifest(base, &new),
                Some("\"v2\""),
                Some("\"v1\""),
            ),
            reply("/archive", 200, vec![0xFF; new.len()], None, None),
            // Truncated body -> ChecksumMismatch
            reply(
                "/manifest",
                200,
                default_manifest(base, &new),
                Some("\"v2\""),
                Some("\"v1\""),
            ),
            reply("/archive", 200, new[..new.len() - 3].to_vec(), None, None),
            // Oversized body (> manifest.size) -> ChecksumMismatch
            reply(
                "/manifest",
                200,
                default_manifest(base, &new),
                Some("\"v2\""),
                Some("\"v1\""),
            ),
            reply("/archive", 200, oversized, None, None),
            // Valid retry -> succeeds
            reply(
                "/manifest",
                200,
                default_manifest(base, &new),
                Some("\"v2\""),
                Some("\"v1\""),
            ),
            reply("/archive", 200, new.clone(), None, None),
        ]
    });
    let temp = tempfile::tempdir().unwrap();
    let client = Client::load(server.config(temp.path())).unwrap();
    let previous = client.snapshot();
    let handle = previous.resolve(SYMBOL).unwrap();

    for _ in 0..3 {
        assert!(matches!(
            client.refresh(),
            Err(FutureMetaError::ChecksumMismatch { .. })
        ));
        assert!(temp.path().join(format!("{old_sha}.fmeta.zst")).is_file());
        assert!(!temp.path().join(format!("{new_sha}.fmeta.zst")).exists());
        assert!(client.snapshot().get_on(handle, td(TD_STR)).is_ok());
    }

    let installed = client.refresh_snapshot().unwrap().unwrap();
    assert_eq!(
        installed.resolve(SYMBOL).unwrap(),
        client.snapshot().resolve(SYMBOL).unwrap()
    );
    assert!(temp.path().join(format!("{new_sha}.fmeta.zst")).is_file());
    assert!(matches!(
        client.snapshot().get_on(handle, td(TD_STR)),
        Err(FutureMetaError::InvalidHandle { .. })
    ));
    assert!(previous.get_on(handle, td(TD_STR)).is_ok());
    assert_eq!(
        client
            .snapshot()
            .get_on(SYMBOL, td(TD_STR))
            .unwrap()
            .open_fee,
        FeeSpec::cny_per_lot(2.0).unwrap()
    );
    server.finish();
}

#[test]
#[allow(clippy::too_many_lines)]
fn mirror_failover_and_immediate_abort_after_verified_sha() {
    let bytes = archive_bytes(1.5, TD_STR, GENERATED_AT_V1);
    let m1_hits = Arc::new(AtomicUsize::new(0));
    let m2_hits = Arc::new(AtomicUsize::new(0));
    let m1_hits_srv = Arc::clone(&m1_hits);
    let m2_hits_srv = Arc::clone(&m2_hits);
    let bytes_srv = bytes.clone();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let base_srv = base.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let corrupt_payload = b"corrupt zstd payload".to_vec();
    let corrupt_srv = corrupt_payload.clone();
    let mismatch_payload = archive_bytes(9.0, TD_STR, "2026-06-04T13:00:00+00:00");
    let mismatch_srv = mismatch_payload.clone();

    let server_thread = thread::spawn(move || {
        while !stop_srv.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                break;
            };
            if stop_srv.load(Ordering::SeqCst) {
                break;
            }
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
            let (status, body) = match path {
                "/manifest-failover" => (
                    200,
                    manifest_json(
                        &[format!("{base_srv}/m1-bad"), format!("{base_srv}/m2-good")],
                        &bytes_srv,
                        GENERATED_AT_V1,
                        HISTORY_START_ISO,
                    ),
                ),
                "/m1-bad" => {
                    m1_hits_srv.fetch_add(1, Ordering::SeqCst);
                    (503, b"upstream down".to_vec())
                }
                "/m2-good" | "/corrupt-2" | "/mismatch-2" => {
                    m2_hits_srv.fetch_add(1, Ordering::SeqCst);
                    (200, bytes_srv.clone())
                }
                "/manifest-corrupt-sha-ok" => (
                    200,
                    manifest_json(
                        &[
                            format!("{base_srv}/corrupt-1"),
                            format!("{base_srv}/corrupt-2"),
                        ],
                        &corrupt_srv,
                        GENERATED_AT_V1,
                        HISTORY_START_ISO,
                    ),
                ),
                "/corrupt-1" => {
                    m1_hits_srv.fetch_add(1, Ordering::SeqCst);
                    (200, corrupt_srv.clone())
                }
                "/manifest-mismatch-sha-ok" => (
                    200,
                    manifest_json(
                        &[
                            format!("{base_srv}/mismatch-1"),
                            format!("{base_srv}/mismatch-2"),
                        ],
                        &mismatch_srv,
                        GENERATED_AT_V1,
                        HISTORY_START_ISO,
                    ),
                ),
                "/mismatch-1" => {
                    m1_hits_srv.fetch_add(1, Ordering::SeqCst);
                    (200, mismatch_srv.clone())
                }
                _ => (404, vec![]),
            };
            let _ = write!(
                sock,
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(&body);
            let _ = sock.flush();
        }
    });

    // Case 1: mirror 1 returns HTTP 503 -> falls over to mirror 2 and succeeds
    let tmp1 = tempfile::tempdir().unwrap();
    let cfg1 = DownloadConfig::default()
        .with_manifest_url(format!("{base}/manifest-failover"))
        .with_cache_dir(tmp1.path());
    let meta = load(cfg1).unwrap();
    assert_eq!(meta.diagnostics().contract_count, 1);
    assert_eq!(m1_hits.load(Ordering::SeqCst), 1);
    assert_eq!(m2_hits.load(Ordering::SeqCst), 1);

    // Case 2: mirror 1 matches exact length + SHA-256 yet fails decode -> MUST NOT hit mirror 2!
    m1_hits.store(0, Ordering::SeqCst);
    m2_hits.store(0, Ordering::SeqCst);
    let tmp2 = tempfile::tempdir().unwrap();
    let cfg2 = DownloadConfig::default()
        .with_manifest_url(format!("{base}/manifest-corrupt-sha-ok"))
        .with_cache_dir(tmp2.path());
    let err = Client::load(cfg2).unwrap_err();
    assert!(
        matches!(err, FutureMetaError::CorruptArchive(_)),
        "got {err:?}"
    );
    assert_eq!(m1_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        m2_hits.load(Ordering::SeqCst),
        0,
        "must not try second mirror after verified SHA fails decode"
    );

    // Case 3: mirror 1 matches length + SHA-256 + valid v5, but disagrees with manifest -> InvalidManifest, MUST NOT hit mirror 2!
    m1_hits.store(0, Ordering::SeqCst);
    m2_hits.store(0, Ordering::SeqCst);
    let tmp3 = tempfile::tempdir().unwrap();
    let cfg3 = DownloadConfig::default()
        .with_manifest_url(format!("{base}/manifest-mismatch-sha-ok"))
        .with_cache_dir(tmp3.path());
    let err3 = Client::load(cfg3).unwrap_err();
    assert!(
        matches!(err3, FutureMetaError::InvalidManifest(_)),
        "got {err3:?}"
    );
    assert_eq!(m1_hits.load(Ordering::SeqCst), 1);
    assert_eq!(m2_hits.load(Ordering::SeqCst), 0);

    stop.store(true, Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(base.strip_prefix("http://").unwrap());
    server_thread.join().unwrap();
}

#[test]
#[allow(clippy::too_many_lines)]
fn manifest_validation_error_mapping_and_utc_instant_equivalence() {
    let bytes = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);

    // Zero timeout -> Download error before any network I/O
    let tmp0 = tempfile::tempdir().unwrap();
    let zero_cfg = DownloadConfig::default()
        .with_manifest_url("http://127.0.0.1:1/manifest")
        .with_cache_dir(tmp0.path())
        .with_timeout(Duration::ZERO);
    assert!(matches!(
        Client::load(zero_cfg),
        Err(FutureMetaError::Download(_))
    ));

    let server = KeepAliveServer::start(|base| {
        let valid: Value = serde_json::from_slice(&default_manifest(base, &bytes)).unwrap();

        let mut v4 = valid.clone();
        v4["schema_version"] = json!(4);
        v4["fee_effective_from"] = json!(HISTORY_START_ISO);
        v4.as_object_mut().unwrap().remove("mirrors");

        let mut v6 = valid.clone();
        v6["schema_version"] = json!(6);

        let mut bad_sha = valid.clone();
        bad_sha["sha256"] = json!(sha256_hex(&bytes).to_ascii_uppercase());

        let mut zero_size = valid.clone();
        zero_size["size"] = json!(0);

        let mut huge_size = valid.clone();
        huge_size["size"] = json!(64 * 1024 * 1024 + 1);

        let mut empty_mirrors = valid.clone();
        empty_mirrors["mirrors"] = json!([]);

        let mut bad_scheme = valid.clone();
        bad_scheme["mirrors"] = json!(["ftp://example.invalid/latest.fmeta.zst"]);

        let mut bad_artifact = valid.clone();
        bad_artifact["artifact"] = json!("../latest.fmeta.zst");

        let mut mismatch_gen = valid.clone();
        mismatch_gen["generated_at"] = json!("2026-06-04T12:00:01+00:00");

        let mut mismatch_start = valid.clone();
        mismatch_start["history_start"] = json!("2026-06-03T00:00:00+08:00");

        let mut mismatch_end = valid.clone();
        mismatch_end["history_end"] = json!("2026-06-05T00:00:00+08:00");

        // Valid manifest expressed in +08:00 instead of +00:00 (same instant!)
        let mut plus8_valid = valid.clone();
        plus8_valid["generated_at"] = json!(GENERATED_AT_V1_PLUS8);

        vec![
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&plus8_valid).unwrap(),
                Some("\"v1\""),
                None,
            ),
            reply("/archive", 200, bytes.clone(), None, None),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&v4).unwrap(),
                Some("\"v4\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&v6).unwrap(),
                Some("\"v6\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                b"{not json".to_vec(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&bad_sha).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&zero_size).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&huge_size).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&empty_mirrors).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&bad_scheme).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&bad_artifact).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&mismatch_gen).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&mismatch_start).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply(
                "/manifest",
                200,
                serde_json::to_vec(&mismatch_end).unwrap(),
                Some("\"bad\""),
                Some("\"v1\""),
            ),
            reply("/manifest", 304, vec![], None, Some("\"v1\"")),
        ]
    });

    let temp = tempfile::tempdir().unwrap();
    let client = Client::load(server.config(temp.path())).unwrap();
    let handle = client.snapshot().resolve(SYMBOL).unwrap();

    // v4 and v6 -> UnsupportedSchemaVersion
    assert!(matches!(
        client.refresh(),
        Err(FutureMetaError::UnsupportedSchemaVersion {
            found: 4,
            supported: 5
        })
    ));
    assert!(matches!(
        client.refresh(),
        Err(FutureMetaError::UnsupportedSchemaVersion {
            found: 6,
            supported: 5
        })
    ));

    // All invalid manifests (including mismatch with unchanged SHA!) -> InvalidManifest
    for idx in 0..10 {
        let err = client.refresh().unwrap_err();
        if idx == 0 {
            use std::error::Error;
            assert!(
                err.source()
                    .unwrap()
                    .downcast_ref::<serde_json::Error>()
                    .is_some()
            );
        }
        assert!(
            matches!(err, FutureMetaError::InvalidManifest(_)),
            "case #{idx} expected InvalidManifest, got {err:?}"
        );
    }

    assert!(!client.refresh().unwrap());
    assert!(client.snapshot().get_on(handle, td(TD_STR)).is_ok());
    server.finish();
}

#[test]
fn manifest_request_failure_preserves_operation_context() {
    use std::error::Error as _;
    // Bind then drop a listener so the port refuses connections.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let tmp = tempfile::tempdir().unwrap();
    let cfg = DownloadConfig::default()
        .with_manifest_url(format!("http://{addr}/manifest"))
        .with_cache_dir(tmp.path())
        .with_timeout(Duration::from_secs(5));
    let err = Client::load(cfg).unwrap_err();
    assert!(matches!(err, FutureMetaError::Download(_)), "got {err:?}");
    assert!(
        err.to_string().contains("manifest request failed"),
        "got: {err}"
    );
    // The operation context stays reachable through the typed source chain.
    let mut source = err.source();
    let mut found_context = false;
    while let Some(current) = source {
        if current.to_string().contains("manifest request failed") {
            found_context = true;
        }
        source = current.source();
    }
    assert!(found_context);
}

fn read_http_request_headers(sock: &std::net::TcpStream) -> bool {
    let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(cloned) = sock.try_clone() else {
        return false;
    };
    let mut reader = BufReader::new(cloned);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return false;
    }
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
            break;
        }
    }
    true
}

#[test]
fn initial_304_and_timeouts_return_download_error() {
    let server = KeepAliveServer::start(|_| vec![reply("/manifest", 304, vec![], None, None)]);
    let tmp = tempfile::tempdir().unwrap();
    assert!(matches!(
        Client::load(server.config(tmp.path())),
        Err(FutureMetaError::Download(_))
    ));
    server.finish();

    // Header stall -> Download
    let hdr_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let hdr_addr = hdr_listener.local_addr().unwrap();
    let hdr_done = Arc::new(AtomicBool::new(false));
    let hdr_done_srv = Arc::clone(&hdr_done);
    let hdr_thread = thread::spawn(move || {
        if let Ok((_sock, _)) = hdr_listener.accept() {
            for _ in 0..120 {
                if hdr_done_srv.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
    });
    let tmp_hdr = tempfile::tempdir().unwrap();
    let cfg_hdr = DownloadConfig::default()
        .with_manifest_url(format!("http://{hdr_addr}/manifest"))
        .with_cache_dir(tmp_hdr.path())
        .with_timeout(Duration::from_millis(400));
    assert!(matches!(
        Client::load(cfg_hdr),
        Err(FutureMetaError::Download(_))
    ));
    hdr_done.store(true, Ordering::Relaxed);
    hdr_thread.join().unwrap();

    // Mid-body stall on archive -> Download (not Io!)
    let body_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let body_addr = body_listener.local_addr().unwrap();
    let payload = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let body_done = Arc::new(AtomicBool::new(false));
    let body_done_srv = Arc::clone(&body_done);
    let archive_hit = Arc::new(AtomicBool::new(false));
    let archive_hit_srv = Arc::clone(&archive_hit);
    let body_thread = thread::spawn(move || {
        let base = format!("http://{body_addr}");
        let Ok((mut sock, _)) = body_listener.accept() else {
            return;
        };
        if !read_http_request_headers(&sock) {
            return;
        }
        let m = default_manifest(&base, &payload);
        if write!(
            sock,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            m.len()
        )
        .is_err()
            || sock.write_all(&m).is_err()
            || sock.flush().is_err()
        {
            return;
        }
        drop(sock);

        let Ok((mut sock2, _)) = body_listener.accept() else {
            return;
        };
        if !read_http_request_headers(&sock2) {
            return;
        }
        archive_hit_srv.store(true, Ordering::Relaxed);
        let _ = write!(
            sock2,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = sock2.write_all(&payload[..10]);
        let _ = sock2.flush();
        // Stall until the client times out (see the 5s timeout below); the
        // generous cap only bounds a leaked server thread if the client dies.
        for _ in 0..1200 {
            if body_done_srv.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
    });
    let tmp_body = tempfile::tempdir().unwrap();
    let cfg_body = DownloadConfig::default()
        .with_manifest_url(format!("http://{body_addr}/manifest"))
        .with_cache_dir(tmp_body.path())
        // Generous versus the 25ms stall poll: under parallel test load a
        // 1s budget could expire on the manifest exchange before the
        // archive request is even dispatched, racing `archive_hit`.
        .with_timeout(Duration::from_millis(5000));
    assert!(matches!(
        Client::load(cfg_body),
        Err(FutureMetaError::Download(_))
    ));
    body_done.store(true, Ordering::Relaxed);
    body_thread.join().unwrap();
    assert!(archive_hit.load(Ordering::Relaxed));
}

#[test]
fn cache_hit_and_corrupt_cache_repair_and_blocked_target_recovery() {
    let old = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let old_sha = sha256_hex(&old);
    let new = archive_bytes(2.0, TD_STR, GENERATED_AT_V1);
    let new_sha = sha256_hex(&new);

    // 1. Valid cache hit avoids downloading archive
    let s1 = KeepAliveServer::start(|base| {
        vec![reply(
            "/manifest",
            200,
            default_manifest(base, &old),
            None,
            None,
        )]
    });
    let tmp1 = tempfile::tempdir().unwrap();
    fs::write(tmp1.path().join(format!("{old_sha}.fmeta.zst")), &old).unwrap();
    let m1 = load(s1.config(tmp1.path())).unwrap();
    assert_eq!(
        m1.get_on(SYMBOL, td(TD_STR)).unwrap().open_fee,
        FeeSpec::cny_per_lot(1.0).unwrap()
    );
    s1.finish();

    // 2. Corrupt file under <sha>.fmeta.zst is detected, re-downloaded, and repaired
    let s2 = KeepAliveServer::start(|base| {
        vec![
            reply(
                "/manifest",
                200,
                default_manifest(base, &old),
                Some("\"v1\""),
                None,
            ),
            reply("/archive", 200, old.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &new),
                Some("\"v2\""),
                Some("\"v1\""),
            ),
            reply("/archive", 200, new.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &new),
                Some("\"v2\""),
                Some("\"v1\""),
            ),
            reply("/archive", 200, new.clone(), None, None),
        ]
    });
    let tmp2 = tempfile::tempdir().unwrap();
    let old_path = tmp2.path().join(format!("{old_sha}.fmeta.zst"));
    fs::write(&old_path, b"corrupt cached bytes").unwrap();
    let client = Client::load(s2.config(tmp2.path())).unwrap();
    assert_eq!(fs::read(&old_path).unwrap(), old);
    let handle = client.snapshot().resolve(SYMBOL).unwrap();

    // 3. Blocked target path (directory at <new_sha>.fmeta.zst) -> Io, preserves old snapshot
    let new_path = tmp2.path().join(format!("{new_sha}.fmeta.zst"));
    fs::create_dir(&new_path).unwrap();
    assert!(matches!(client.refresh(), Err(FutureMetaError::Io(_))));
    assert!(client.snapshot().get_on(handle, td(TD_STR)).is_ok());
    assert_eq!(fs::read(&old_path).unwrap(), old);

    fs::remove_dir(&new_path).unwrap();
    assert!(client.refresh().unwrap());
    assert_eq!(fs::read(&new_path).unwrap(), new);
    s2.finish();
}

#[test]
fn cache_gc_retains_two_respects_user_files_locks_and_corrupt_registry() {
    let a = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let b = archive_bytes(2.0, TD_STR, GENERATED_AT_V1);
    let c = archive_bytes(3.0, TD_STR, GENERATED_AT_V1);
    let d = archive_bytes(4.0, TD_STR, GENERATED_AT_V1);
    let sha_a = sha256_hex(&a);
    let sha_b = sha256_hex(&b);
    let sha_c = sha256_hex(&c);
    let sha_d = sha256_hex(&d);

    let server = KeepAliveServer::start(|base| {
        vec![
            reply(
                "/manifest",
                200,
                default_manifest(base, &a),
                Some("\"a\""),
                None,
            ),
            reply("/archive", 200, a.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &b),
                Some("\"b\""),
                Some("\"a\""),
            ),
            reply("/archive", 200, b.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &c),
                Some("\"c\""),
                Some("\"b\""),
            ),
            reply("/archive", 200, c.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &d),
                Some("\"d\""),
                Some("\"c\""),
            ),
            reply("/archive", 200, d.clone(), None, None),
        ]
    });

    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path();

    // Unrelated user files and unregistered .fmeta.zst must NEVER be deleted
    let user_note = cache.join("notes.txt");
    let user_tmp = cache.join("user.tmp");
    let unregistered_fmeta = cache.join(format!("{}.fmeta.zst", "0".repeat(64)));
    fs::write(&user_note, b"keep me").unwrap();
    fs::write(&user_tmp, b"keep tmp").unwrap();
    fs::write(&unregistered_fmeta, b"unregistered").unwrap();

    // SDK-named orphaned .tmp (unlocked) and active .tmp (locked)
    let stale_sdk_tmp = cache.join(format!("{sha_a}.999999.1.tmp"));
    let active_sdk_tmp = cache.join(format!("{sha_b}.999999.2.tmp"));
    fs::write(&stale_sdk_tmp, b"orphan").unwrap();
    let active_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&active_sdk_tmp)
        .unwrap();
    active_file.try_lock().unwrap();

    let client = Client::load(server.config(cache)).unwrap();
    assert!(
        !stale_sdk_tmp.exists(),
        "unlocked SDK temp file must be cleaned"
    );
    assert!(
        active_sdk_tmp.exists(),
        "locked SDK temp file must stay intact"
    );
    assert!(user_note.exists() && user_tmp.exists() && unregistered_fmeta.exists());

    // Release active lock so next refresh cleans it
    drop(active_file);

    assert!(client.refresh().unwrap()); // B installed: keeps A and B
    assert!(!active_sdk_tmp.exists());
    assert!(cache.join(format!("{sha_a}.fmeta.zst")).is_file());
    assert!(cache.join(format!("{sha_b}.fmeta.zst")).is_file());

    // C installed within same second: keeps B and C, deletes A
    assert!(client.refresh().unwrap());
    assert!(!cache.join(format!("{sha_a}.fmeta.zst")).exists());
    assert!(cache.join(format!("{sha_b}.fmeta.zst")).is_file());
    assert!(cache.join(format!("{sha_c}.fmeta.zst")).is_file());

    // Corrupt .registry.json before D: MUST NOT delete B or C, and must rebuild registry
    fs::write(cache.join(".registry.json"), b"{corrupt").unwrap();
    assert!(client.refresh().unwrap());
    assert!(cache.join(format!("{sha_b}.fmeta.zst")).is_file());
    assert!(cache.join(format!("{sha_c}.fmeta.zst")).is_file());
    assert!(cache.join(format!("{sha_d}.fmeta.zst")).is_file());
    assert!(user_note.exists() && user_tmp.exists() && unregistered_fmeta.exists());

    let reg: Value =
        serde_json::from_slice(&fs::read(cache.join(".registry.json")).unwrap()).unwrap();
    assert_eq!(reg["entries"].as_array().unwrap().len(), 1);
    assert_eq!(reg["entries"][0]["sha256"], sha_d);
    server.finish();
}

#[test]
fn cache_skips_gc_when_directory_lock_is_held() {
    let a = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let b = archive_bytes(2.0, TD_STR, GENERATED_AT_V1);
    let c = archive_bytes(3.0, TD_STR, GENERATED_AT_V1);
    let sha_a = sha256_hex(&a);
    let sha_b = sha256_hex(&b);
    let sha_c = sha256_hex(&c);

    let server = KeepAliveServer::start(|base| {
        vec![
            reply(
                "/manifest",
                200,
                default_manifest(base, &a),
                Some("\"a\""),
                None,
            ),
            reply("/archive", 200, a.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &b),
                Some("\"b\""),
                Some("\"a\""),
            ),
            reply("/archive", 200, b.clone(), None, None),
            reply(
                "/manifest",
                200,
                default_manifest(base, &c),
                Some("\"c\""),
                Some("\"b\""),
            ),
            reply("/archive", 200, c.clone(), None, None),
        ]
    });
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path();
    let client = Client::load(server.config(cache)).unwrap();
    assert!(client.refresh().unwrap());

    // Hold .cache.lock externally during C install -> GC skipped without failing refresh
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(cache.join(".cache.lock"))
        .unwrap();
    // Acquire with a bounded retry: under parallel test load the lock may be
    // momentarily held by a concurrent cache operation in this process.
    let mut acquired = false;
    for _ in 0..500 {
        if lock_file.try_lock().is_ok() {
            acquired = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(acquired, ".cache.lock should become available");
    assert!(client.refresh().unwrap());
    drop(lock_file);

    assert!(cache.join(format!("{sha_a}.fmeta.zst")).is_file());
    assert!(cache.join(format!("{sha_b}.fmeta.zst")).is_file());
    assert!(cache.join(format!("{sha_c}.fmeta.zst")).is_file());
    server.finish();
}

#[test]
#[allow(clippy::too_many_lines)]
fn concurrent_arc_client_readers_and_multiprocess_cache_race() {
    let v1 = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let v2 = archive_bytes(3.0, "2026-06-05", "2026-06-05T12:00:00+00:00");
    let v2_sha = sha256_hex(&v2);
    let phase = Arc::new(AtomicUsize::new(1));
    let phase_srv = Arc::clone(&phase);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let base_srv = base.clone();
    let v1_srv = v1.clone();
    let v2_srv = v2.clone();
    let srv_thread = thread::spawn(move || {
        while !stop_srv.load(Ordering::SeqCst) {
            let Ok((mut sock, _)) = listener.accept() else {
                break;
            };
            if stop_srv.load(Ordering::SeqCst) {
                break;
            }
            let mut r = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            if r.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
            }
            let req_path = line.split_whitespace().nth(1).unwrap_or("/");
            let p = phase_srv.load(Ordering::SeqCst);
            let (status, body) = match req_path {
                "/manifest" if p == 1 => (
                    200,
                    manifest_json(
                        &[format!("{base_srv}/v1")],
                        &v1_srv,
                        GENERATED_AT_V1,
                        HISTORY_START_ISO,
                    ),
                ),
                "/manifest" => (
                    200,
                    manifest_json(
                        &[format!("{base_srv}/v2")],
                        &v2_srv,
                        "2026-06-05T12:00:00+00:00",
                        "2026-06-05T00:00:00+08:00",
                    ),
                ),
                "/v1" => (200, v1_srv.clone()),
                "/v2" => (200, v2_srv.clone()),
                _ => (404, vec![]),
            };
            let _ = write!(
                sock,
                "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = sock.write_all(&body);
            let _ = sock.flush();
        }
    });

    let tmp = tempfile::tempdir().unwrap();
    let cfg = DownloadConfig::default()
        .with_manifest_url(format!("{base}/manifest"))
        .with_cache_dir(tmp.path());
    let client = Arc::new(Client::load(cfg.clone()).unwrap());
    let snap1 = client.snapshot();
    let h1 = snap1.resolve(SYMBOL).unwrap();
    let mut cur1 = snap1
        .cursors([h1], ts("2026-06-04T09:00:00+08:00"))
        .unwrap();

    // Concurrent snapshot readers while refreshing
    let reader_done = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::new();
    for _ in 0..4 {
        let c = Arc::clone(&client);
        let d = Arc::clone(&reader_done);
        readers.push(thread::spawn(move || {
            let mut saw_v2 = false;
            while !d.load(Ordering::SeqCst) {
                let s = c.snapshot();
                let fee = s.get_on(SYMBOL, td(TD_STR)).unwrap();
                if fee.open_fee == FeeSpec::cny_per_lot(1.0).unwrap() {
                    assert!(!saw_v2, "snapshot regressed from v2 back to v1");
                } else if fee.open_fee == FeeSpec::cny_per_lot(3.0).unwrap() {
                    saw_v2 = true;
                } else {
                    panic!(
                        "unexpected open_fee during concurrent refresh: {:?}",
                        fee.open_fee
                    );
                }
            }
        }));
    }

    phase.store(2, Ordering::SeqCst);
    assert!(client.refresh().unwrap());
    reader_done.store(true, Ordering::SeqCst);
    for r in readers {
        r.join().unwrap();
    }

    // Old snapshot & cursors remain valid independently; old handle rejected on new snapshot
    assert_eq!(
        cur1.advance_and_get(0, ts("2026-06-04T09:05:00+08:00"))
            .unwrap()
            .open_amount(70_000.0, 2.0),
        2.0
    );
    assert!(matches!(
        client.snapshot().get_on(h1, td(TD_STR)),
        Err(FutureMetaError::InvalidHandle { .. })
    ));
    assert_eq!(
        client
            .snapshot()
            .get_on(SYMBOL, td("2026-06-05"))
            .unwrap()
            .open_fee,
        FeeSpec::cny_per_lot(4.0).unwrap()
    );

    // Multi-process concurrent install race into same fresh cache dir
    let race_cache = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let manifest_url = format!("{base}/manifest");
    let mut children = Vec::new();
    for _ in 0..4 {
        children.push(
            Command::new(&exe)
                .arg("--exact")
                .arg("multiprocess_cache_child")
                .arg("--nocapture")
                .env("FUTURE_META_CACHE_CHILD", "1")
                .env("FUTURE_META_CHILD_URL", &manifest_url)
                .env("FUTURE_META_CHILD_CACHE", race_cache.path())
                .spawn()
                .unwrap(),
        );
    }
    for ch in children {
        let out = ch.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(
        race_cache
            .path()
            .join(format!("{v2_sha}.fmeta.zst"))
            .is_file()
    );
    let leftover_tmp = fs::read_dir(race_cache.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name().to_str().is_some_and(|n| {
                Path::new(n)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
            })
        })
        .count();
    assert_eq!(leftover_tmp, 0);

    stop.store(true, Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(base.strip_prefix("http://").unwrap());
    srv_thread.join().unwrap();
}

#[test]
fn multiprocess_cache_child() {
    if std::env::var_os("FUTURE_META_CACHE_CHILD").is_none() {
        return;
    }
    let url = std::env::var("FUTURE_META_CHILD_URL").unwrap();
    let cache = std::env::var("FUTURE_META_CHILD_CACHE").unwrap();
    let meta = load(
        DownloadConfig::default()
            .with_manifest_url(url)
            .with_cache_dir(cache),
    )
    .unwrap();
    assert_eq!(
        meta.get_on(SYMBOL, td("2026-06-05")).unwrap().open_fee,
        FeeSpec::cny_per_lot(4.0).unwrap()
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn follows_local_302_redirects_and_respects_proxy_env() {
    let payload = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);

    // 1. Multi-hop 302 redirect for both manifest and archive
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let base_srv = base.clone();
    let payload_srv = payload.clone();
    let redir_thread = thread::spawn(move || {
        for _ in 0..4 {
            let (mut sock, _) = listener.accept().unwrap();
            let mut r = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h == "\r\n" {
                    break;
                }
            }
            let path = line.split_whitespace().nth(1).unwrap_or("/");
            match path {
                "/m1" => {
                    write!(
                        sock,
                        "HTTP/1.1 302 Found\r\nLocation: /m2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                }
                "/m2" => {
                    let body = manifest_json(
                        &[format!("{base_srv}/a1")],
                        &payload_srv,
                        GENERATED_AT_V1,
                        HISTORY_START_ISO,
                    );
                    write!(
                        sock,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    sock.write_all(&body).unwrap();
                }
                "/a1" => {
                    write!(
                        sock,
                        "HTTP/1.1 302 Found\r\nLocation: /a2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                }
                _ => {
                    write!(
                        sock,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload_srv.len()
                    )
                    .unwrap();
                    sock.write_all(&payload_srv).unwrap();
                }
            }
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let meta = load(
        DownloadConfig::default()
            .with_manifest_url(format!("{base}/m1"))
            .with_cache_dir(tmp.path()),
    )
    .unwrap();
    assert_eq!(meta.diagnostics().contract_count, 1);
    redir_thread.join().unwrap();

    // 2. Proxy routing + NO_PROXY bypass in isolated child processes
    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let payload_proxy = payload.clone();
    let proxy_thread = thread::spawn(move || {
        // Two proxied requests (manifest, then archive): accept either standard
        // plain-HTTP proxy forwarding (ureq >= 3.6.1) or CONNECT tunnel (ureq <= 3.6.0).
        for step in 0..2 {
            let (mut sock, _) = proxy_listener.accept().unwrap();
            let mut r = BufReader::new(sock.try_clone().unwrap());
            let mut first_line = String::new();
            r.read_line(&mut first_line).unwrap();
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h == "\r\n" {
                    break;
                }
            }
            let expected_path = if step == 0 { "/manifest" } else { "/archive" };
            let expected_abs = format!("GET http://proxy.invalid{expected_path} ");
            let expected_rel = format!("GET {expected_path} ");
            if first_line.starts_with("CONNECT proxy.invalid:80 ") {
                write!(sock, "HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
                sock.flush().unwrap();

                let mut req_line = String::new();
                r.read_line(&mut req_line).unwrap();
                assert!(
                    req_line.starts_with(&expected_rel),
                    "unexpected tunnelled request line: {req_line:?}"
                );
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h == "\r\n" {
                        break;
                    }
                }
            } else {
                assert!(
                    first_line.starts_with(&expected_abs),
                    "unexpected proxy request line: {first_line:?}"
                );
            }
            let body = if step == 0 {
                manifest_json(
                    &["http://proxy.invalid/archive".to_owned()],
                    &payload_proxy,
                    GENERATED_AT_V1,
                    HISTORY_START_ISO,
                )
            } else {
                payload_proxy.clone()
            };
            write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            sock.write_all(&body).unwrap();
            sock.flush().unwrap();
        }
    });

    let exe = std::env::current_exe().unwrap();
    let tmp_proxy = tempfile::tempdir().unwrap();
    let out1 = Command::new(&exe)
        .arg("--exact")
        .arg("proxy_child_entrypoint")
        .arg("--nocapture")
        .env("FUTURE_META_PROXY_CHILD", "1")
        .env("FUTURE_META_CHILD_URL", "http://proxy.invalid/manifest")
        .env("FUTURE_META_CHILD_CACHE", tmp_proxy.path())
        .env("HTTP_PROXY", format!("http://{proxy_addr}"))
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("http_proxy")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();
    assert!(
        out1.status.success(),
        "proxy routed child failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    proxy_thread.join().unwrap();

    // Direct bypass with NO_PROXY=127.0.0.1
    let direct_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let direct_addr = direct_listener.local_addr().unwrap();
    let direct_thread = thread::spawn(move || {
        let base_d = format!("http://{direct_addr}");
        for step in 0..2 {
            let (mut sock, _) = direct_listener.accept().unwrap();
            let mut r = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h == "\r\n" {
                    break;
                }
            }
            let body = if step == 0 {
                default_manifest(&base_d, &payload)
            } else {
                payload.clone()
            };
            write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            sock.write_all(&body).unwrap();
        }
    });
    let tmp_direct = tempfile::tempdir().unwrap();
    let out2 = Command::new(&exe)
        .arg("--exact")
        .arg("proxy_child_entrypoint")
        .arg("--nocapture")
        .env("FUTURE_META_PROXY_CHILD", "1")
        .env(
            "FUTURE_META_CHILD_URL",
            format!("http://{direct_addr}/manifest"),
        )
        .env("FUTURE_META_CHILD_CACHE", tmp_direct.path())
        .env("HTTP_PROXY", format!("http://{proxy_addr}"))
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("http_proxy")
        .env_remove("no_proxy")
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "NO_PROXY child failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    direct_thread.join().unwrap();
}

#[test]
fn proxy_child_entrypoint() {
    if std::env::var_os("FUTURE_META_PROXY_CHILD").is_none() {
        return;
    }
    let url = std::env::var("FUTURE_META_CHILD_URL").unwrap();
    let cache = std::env::var("FUTURE_META_CHILD_CACHE").unwrap();
    let meta = load(
        DownloadConfig::default()
            .with_manifest_url(url)
            .with_cache_dir(cache),
    )
    .unwrap();
    assert_eq!(meta.diagnostics().contract_count, 1);
}

#[test]
fn update_state_conditional_cache_does_not_replace_snapshot() {
    let bytes = archive_bytes(1.0, TD_STR, GENERATED_AT_V1);
    let state=serde_json::to_vec(&json!({"schema":2,"archive_sha256":sha256_hex(&bytes),"checked_through":{"CFFEX":TD_STR,"CZCE":TD_STR,"DCE":TD_STR,"GFEX":TD_STR,"INE":TD_STR,"SHFE":TD_STR},"exceptions":{"assumed_expiry":{},"without_observations":[]}})).unwrap();
    let server = KeepAliveServer::start(|base| {
        vec![
            reply("/manifest", 200, default_manifest(base, &bytes), None, None),
            reply("/archive", 200, bytes.clone(), None, None),
            reply("/update-state.json", 200, state, Some("\"s1\""), None),
            reply(
                "/update-state.json",
                304,
                vec![],
                Some("\"s2\""),
                Some("\"s1\""),
            ),
            reply("/update-state.json", 304, vec![], None, Some("\"s2\"")),
            reply(
                "/update-state.json",
                200,
                b"{}".to_vec(),
                None,
                Some("\"s2\""),
            ),
        ]
    });
    let dir = tempfile::tempdir().unwrap();
    let config = server
        .config(dir.path())
        .with_update_state_url(server.url.replace("/manifest", "/update-state.json"));
    assert!(config.update_state_url().is_some());
    assert_eq!(
        config.effective_update_state_url().as_deref(),
        config.update_state_url()
    );
    let default_cfg = DownloadConfig::default();
    assert!(default_cfg.update_state_url().is_none());
    assert!(
        default_cfg
            .effective_update_state_url()
            .as_deref()
            .is_some_and(|u| u.ends_with("/update-state.json"))
    );
    let query_cfg = DownloadConfig::default()
        .with_manifest_url("https://example.invalid/data/manifest.json/?v=1#top");
    assert_eq!(
        query_cfg.effective_update_state_url().as_deref(),
        Some("https://example.invalid/data/update-state.json")
    );
    let custom_cfg = DownloadConfig::default().with_manifest_url("https://example.invalid/custom");
    assert_eq!(custom_cfg.effective_update_state_url(), None);
    let client = Client::load(config).unwrap();
    let before = client.snapshot().diagnostics();
    for _ in 0..3 {
        let state = client.fetch_update_state().unwrap();
        assert_eq!(state.matches_snapshot(&client.snapshot()), Some(true));
        assert_eq!(client.snapshot().diagnostics(), before);
    }
    assert_eq!(
        client.fetch_update_state().unwrap_err().code(),
        future_meta::ErrorCode::InvalidUpdateState
    );
    assert_eq!(client.snapshot().diagnostics(), before);
    server.finish();
}
