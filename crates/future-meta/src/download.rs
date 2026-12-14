//! Synchronous archive download, manifest verification, thread-safe refresh client, and
//! content-addressed multi-process cache.

use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::SCHEMA_VERSION;
use crate::error::FutureMetaError;
use crate::query::FutureMeta;
use crate::time::{Timestamp, TradingDate};

const DEFAULT_MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_REDIRECTS: u32 = 10;
const CACHE_LOCK_FILE: &str = ".cache.lock";
const CACHE_REGISTRY_FILE: &str = ".registry.json";

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

type Result<T> = std::result::Result<T, FutureMetaError>;

/// Transport error carrying operation context while preserving the typed source chain.
#[derive(Debug)]
struct ContextError {
    context: String,
    source: Box<dyn Error + Send + Sync>,
}

impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.context, self.source)
    }
}

impl Error for ContextError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.source.as_ref())
    }
}

fn download_with_context(
    err: impl Error + Send + Sync + 'static,
    context: impl Into<String>,
) -> FutureMetaError {
    FutureMetaError::Download(Box::new(ContextError {
        context: context.into(),
        source: Box::new(err),
    }))
}

/// Download and content-addressed disk cache configuration.
///
/// The default reads `FUTURE_META_CACHE_DIR` on each construction. A non-empty value
/// is used as the cache path; an unset or empty value uses `std::env::temp_dir()`
/// joined with `future-meta-cache`. [`Self::with_cache_dir`] overrides either default.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DownloadConfig {
    manifest_url: String,
    cache_dir: PathBuf,
    timeout: Duration,
    update_state_url: Option<String>,
}

impl Default for DownloadConfig {
    /// Read `FUTURE_META_CACHE_DIR`, falling back to the system temporary cache directory.
    fn default() -> Self {
        let cache_dir = std::env::var_os("FUTURE_META_CACHE_DIR")
            .filter(|val| !val.is_empty())
            .map_or_else(
                || std::env::temp_dir().join("future-meta-cache"),
                PathBuf::from,
            );
        Self {
            manifest_url: DEFAULT_MANIFEST_URL.to_owned(),
            cache_dir,
            timeout: DEFAULT_TIMEOUT,
            update_state_url: None,
        }
    }
}

impl DownloadConfig {
    /// Override the remote manifest JSON URL.
    #[must_use]
    pub fn with_manifest_url(mut self, url: impl Into<String>) -> Self {
        self.manifest_url = url.into();
        self
    }

    /// Override the local directory used for content-addressed archive caching.
    #[must_use]
    pub fn with_cache_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cache_dir = dir.into();
        self
    }

    /// Override the per-operation global HTTP timeout.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Configured manifest URL.
    #[must_use]
    pub fn manifest_url(&self) -> &str {
        &self.manifest_url
    }

    /// Configured cache directory.
    #[must_use]
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Configured global HTTP timeout.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }
    /// Override the remote update-state JSON URL.
    #[must_use]
    pub fn with_update_state_url(mut self, url: impl Into<String>) -> Self {
        self.update_state_url = Some(url.into());
        self
    }
    /// Configured update-state URL, if explicitly supplied.
    #[must_use]
    pub fn update_state_url(&self) -> Option<&str> {
        self.update_state_url.as_deref()
    }
    /// Effective update-state URL used by [`Client::fetch_update_state`]: either the explicit
    /// override or derived from a `.../manifest.json` manifest URL (ignoring query/fragment
    /// and trailing slashes).
    #[must_use]
    pub fn effective_update_state_url(&self) -> Option<String> {
        if let Some(url) = &self.update_state_url {
            return Some(url.clone());
        }
        let base = self
            .manifest_url
            .split(['?', '#'])
            .next()
            .unwrap_or(&self.manifest_url)
            .trim_end_matches('/');
        base.strip_suffix("/manifest.json")
            .map(|prefix| format!("{prefix}/update-state.json"))
    }
}

/// Synchronously fetch/verify the manifest and archive (reusing disk cache when valid) and return
/// a ready-to-query [`FutureMeta`] snapshot.
///
/// # Errors
///
/// Returns [`FutureMetaError::Download`], [`FutureMetaError::UnsupportedSchemaVersion`],
/// [`FutureMetaError::InvalidManifest`], [`FutureMetaError::ChecksumMismatch`],
/// [`FutureMetaError::CorruptArchive`], [`FutureMetaError::InvalidArchive`], or
/// [`FutureMetaError::Io`].
pub fn load(config: DownloadConfig) -> Result<FutureMeta> {
    Ok(Client::load(config)?.snapshot())
}

/// Load a verified snapshot using the default manifest URL and cache directory.
///
/// # Errors
/// Returns manifest, checksum, archive, download, or cache I/O errors.
pub fn load_default() -> Result<FutureMeta> {
    load(DownloadConfig::default())
}

#[derive(Debug)]
struct RefreshState {
    sha256: String,
    etag: Option<String>,
}

/// Thread-safe synchronous client holding the active immutable [`FutureMeta`] snapshot and
/// supporting conditional `ETag` / SHA-256 refreshes without blocking concurrent readers.
///
/// Wrap in `Arc<Client>` when sharing across threads (`Client` is `Send + Sync` and deliberately
/// does not implement `Clone`).
///
/// ```compile_fail
/// use future_meta::Client;
/// fn assert_not_clone<T: Clone>() {}
/// fn main() {
///     assert_not_clone::<Client>();
/// }
/// ```
#[derive(Debug)]
pub struct Client {
    config: DownloadConfig,
    agent: ureq::Agent,
    refresh_lock: Mutex<RefreshState>,
    snapshot: RwLock<FutureMeta>,
    update_state_lock: Mutex<Option<CachedUpdateState>>,
}

impl Client {
    /// Configuration used to load and refresh this client.
    #[must_use]
    pub const fn config(&self) -> &DownloadConfig {
        &self.config
    }

    /// Synchronously load the initial verified [`FutureMeta`] snapshot using remote manifest and
    /// content-addressed disk cache.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::Download`] (including when `timeout == Duration::ZERO` or an
    /// unexpected initial `304`), [`FutureMetaError::UnsupportedSchemaVersion`],
    /// [`FutureMetaError::InvalidManifest`], [`FutureMetaError::ChecksumMismatch`],
    /// [`FutureMetaError::CorruptArchive`], [`FutureMetaError::InvalidArchive`], or
    /// [`FutureMetaError::Io`].
    pub fn load(config: DownloadConfig) -> Result<Self> {
        if config.timeout.is_zero() {
            return Err(FutureMetaError::download(
                "download timeout must be greater than zero",
            ));
        }
        let agent = build_agent(config.timeout);
        let ManifestFetch::Updated { manifest, etag } =
            fetch_manifest(&agent, &config.manifest_url, None)?
        else {
            return Err(FutureMetaError::download(
                "initial manifest request returned 304 Not Modified without validator",
            ));
        };
        let meta = load_or_download_archive(&agent, &config.cache_dir, &manifest)?;
        Ok(Self {
            config,
            agent,
            refresh_lock: Mutex::new(RefreshState {
                sha256: manifest.sha256,
                etag,
            }),
            snapshot: RwLock::new(meta),
            update_state_lock: Mutex::new(None),
        })
    }

    /// Return a cheap `Arc`-cloned immutable [`FutureMeta`] snapshot without blocking on I/O.
    ///
    /// Never fails and never panics (recovers cleanly if any prior writer poisoned the lock).
    #[must_use]
    pub fn snapshot(&self) -> FutureMeta {
        self.snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Serially check the remote manifest and atomically swap [`Client::snapshot`] if the archive
    /// SHA-256 changed.
    ///
    /// Returns `Ok(true)` when a new verified snapshot was installed, `Ok(false)` on HTTP `304` or
    /// unchanged validated manifest SHA-256, and `Err(...)` while preserving the existing snapshot,
    /// SHA-256, and `ETag` validator.
    ///
    /// # Errors
    ///
    /// Returns manifest, checksum, archive, download, or cache I/O errors without modifying the
    /// active snapshot or validator state.
    pub fn refresh(&self) -> Result<bool> {
        Ok(self.refresh_snapshot()?.is_some())
    }

    /// Refresh and return the newly installed snapshot, or `None` when unchanged.
    ///
    /// # Errors
    /// Returns manifest, checksum, download, archive, or I/O errors without replacing the snapshot.
    pub fn refresh_snapshot(&self) -> Result<Option<FutureMeta>> {
        let mut state = self
            .refresh_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let fetched = fetch_manifest(
            &self.agent,
            &self.config.manifest_url,
            state.etag.as_deref(),
        )?;
        let (manifest, new_etag) = match fetched {
            ManifestFetch::NotModified { etag } => {
                if let Some(tag) = etag {
                    state.etag = Some(tag);
                }
                return Ok(None);
            }
            ManifestFetch::Updated { manifest, etag } => (manifest, etag),
        };

        if manifest.sha256 == state.sha256 {
            let current = self.snapshot();
            verify_archive_matches_manifest(&current, &manifest)?;
            state.etag = new_etag;
            return Ok(None);
        }

        let new_meta = load_or_download_archive(&self.agent, &self.config.cache_dir, &manifest)?;
        {
            let mut guard = self
                .snapshot
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = new_meta.clone();
        }
        state.sha256 = manifest.sha256;
        state.etag = new_etag;
        Ok(Some(new_meta))
    }
    /// Fetch and cache the operational update-state checkpoint without changing the snapshot.
    /// # Errors
    /// Returns download, parse, or I/O errors.
    pub fn fetch_update_state(&self) -> Result<crate::ops::UpdateState> {
        let url = self.config.effective_update_state_url().ok_or_else(|| {
            FutureMetaError::download("configure update-state URL with with_update_state_url")
        })?;
        let mut cache = self
            .update_state_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut req = self.agent.get(&url);
        if let Some(cached) = cache.as_ref().and_then(|c| c.etag.as_deref()) {
            req = req.header("If-None-Match", cached);
        }
        let mut res = req
            .call()
            .map_err(|e| download_with_context(e, "update-state request failed"))?;
        let etag = extract_etag(&res);
        match res.status().as_u16() {
            304 => {
                drain_empty_body(&mut res)?;
                if let Some(cached) = cache.as_mut()
                    && let Some(etag) = etag
                {
                    cached.etag = Some(etag);
                }
                cache.as_ref().map(|c| c.state.clone()).ok_or_else(|| {
                    FutureMetaError::download("update-state returned 304 without cached state")
                })
            }
            200 => {
                let body = read_body_capped(&mut res, MAX_MANIFEST_BYTES)
                    .map_err(|e| download_with_context(e, "update-state body error"))?;
                let state = crate::ops::UpdateState::from_json_bytes(&body)?;
                *cache = Some(CachedUpdateState {
                    etag,
                    state: state.clone(),
                });
                Ok(state)
            }
            status => Err(FutureMetaError::download(format!(
                "unexpected update-state HTTP status {status}"
            ))),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedUpdateState {
    etag: Option<String>,
    state: crate::ops::UpdateState,
}

#[derive(Deserialize)]
struct RawManifest {
    #[allow(dead_code)]
    schema_version: u32,
    data_version: String,
    generated_at: String,
    history_start: String,
    history_end: String,
    artifact: String,
    sha256: String,
    size: u64,
    mirrors: Vec<String>,
}

#[derive(Debug)]
struct ValidManifest {
    generated_at: Timestamp,
    history_start: TradingDate,
    history_end: TradingDate,
    sha256: String,
    size: usize,
    mirrors: Vec<String>,
}

enum ManifestFetch {
    NotModified {
        etag: Option<String>,
    },
    Updated {
        manifest: ValidManifest,
        etag: Option<String>,
    },
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    let crypto = {
        #[allow(deprecated)]
        {
            Arc::new(rustls::crypto::ring::default_provider())
        }
    };
    let tls_config = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(crypto)
        .build();
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(MAX_REDIRECTS)
        .http_status_as_error(false)
        .proxy(ureq::Proxy::try_from_env())
        .tls_config(tls_config)
        .build()
        .into()
}

fn fetch_manifest(
    agent: &ureq::Agent,
    url: &str,
    if_none_match: Option<&str>,
) -> Result<ManifestFetch> {
    let mut req = agent.get(url);
    if let Some(etag) = if_none_match {
        req = req.header("If-None-Match", etag);
    }
    let mut res = req
        .call()
        .map_err(|err| download_with_context(err, "manifest request failed"))?;
    let status = res.status().as_u16();
    let etag = extract_etag(&res);

    if status == 304 {
        drain_empty_body(&mut res)?;
        if if_none_match.is_none() {
            return Err(FutureMetaError::download(
                "unexpected 304 Not Modified without validator",
            ));
        }
        return Ok(ManifestFetch::NotModified { etag });
    }
    if status != 200 {
        return Err(FutureMetaError::download(format!(
            "unexpected manifest HTTP status {status}"
        )));
    }

    let body = read_body_capped(&mut res, MAX_MANIFEST_BYTES)
        .map_err(|err| download_with_context(err, "manifest body error"))?;
    let manifest = parse_and_validate_manifest(&body)?;
    Ok(ManifestFetch::Updated { manifest, etag })
}

fn extract_etag(res: &ureq::http::Response<ureq::Body>) -> Option<String> {
    res.headers()
        .get("etag")
        .and_then(|val| val.to_str().ok())
        .map(ToOwned::to_owned)
}

fn drain_empty_body(res: &mut ureq::http::Response<ureq::Body>) -> Result<()> {
    let mut buf = [0_u8; 64];
    let mut reader = res.body_mut().as_reader().take(65);
    let n = reader
        .read(&mut buf)
        .map_err(|err| download_with_context(err, "failed draining 304 body"))?;
    if n > 0 {
        return Err(FutureMetaError::download(
            "unexpected non-empty body on 304 Not Modified",
        ));
    }
    Ok(())
}

fn read_body_capped(
    res: &mut ureq::http::Response<ureq::Body>,
    max_bytes: usize,
) -> io::Result<Vec<u8>> {
    let limit = max_bytes
        .checked_add(1)
        .ok_or_else(|| io::Error::other("body limit overflow"))?;
    let limit_u64 = u64::try_from(limit).map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    res.body_mut()
        .as_reader()
        .take(limit_u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::other(format!(
            "response exceeded {max_bytes} byte limit"
        )));
    }
    Ok(bytes)
}

fn parse_and_validate_manifest(bytes: &[u8]) -> Result<ValidManifest> {
    let val: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|err| FutureMetaError::InvalidManifest(err.into()))?;
    let obj = val
        .as_object()
        .ok_or_else(|| FutureMetaError::invalid_manifest("manifest root must be a JSON object"))?;
    let sv_val = obj
        .get("schema_version")
        .ok_or_else(|| FutureMetaError::invalid_manifest("missing `schema_version`"))?;
    let sv_u64 = sv_val
        .as_u64()
        .ok_or_else(|| FutureMetaError::invalid_manifest("`schema_version` must be an integer"))?;
    let sv = u32::try_from(sv_u64)
        .map_err(|_| FutureMetaError::invalid_manifest("`schema_version` exceeds u32 range"))?;
    if sv != SCHEMA_VERSION {
        return Err(FutureMetaError::UnsupportedSchemaVersion {
            found: sv,
            supported: SCHEMA_VERSION,
        });
    }

    let raw: RawManifest =
        serde_json::from_value(val).map_err(|err| FutureMetaError::InvalidManifest(err.into()))?;

    if raw.data_version.trim().is_empty() {
        return Err(FutureMetaError::invalid_manifest("empty `data_version`"));
    }
    let generated_at = Timestamp::parse(&raw.generated_at)
        .map_err(|err| FutureMetaError::InvalidManifest(err.into()))?;
    let history_start = parse_manifest_trading_date("history_start", &raw.history_start)?;
    let history_end = parse_manifest_trading_date("history_end", &raw.history_end)?;

    validate_safe_artifact_name(&raw.artifact)?;
    if !is_valid_sha256_hex(&raw.sha256) {
        return Err(FutureMetaError::invalid_manifest(
            "`sha256` must be 64 lowercase hex characters",
        ));
    }
    if raw.size == 0 || raw.size > MAX_ARCHIVE_BYTES as u64 {
        return Err(FutureMetaError::invalid_manifest(format!(
            "manifest `size` {} out of 1..={MAX_ARCHIVE_BYTES} range",
            raw.size
        )));
    }
    let size = usize::try_from(raw.size)
        .map_err(|_| FutureMetaError::invalid_manifest("manifest `size` exceeds usize"))?;

    if raw.mirrors.is_empty() {
        return Err(FutureMetaError::invalid_manifest("empty `mirrors` list"));
    }
    for mirror in &raw.mirrors {
        validate_mirror_url(mirror)?;
    }

    Ok(ValidManifest {
        generated_at,
        history_start,
        history_end,
        sha256: raw.sha256,
        size,
        mirrors: raw.mirrors,
    })
}

fn parse_manifest_trading_date(field: &str, raw: &str) -> Result<TradingDate> {
    let date_part = raw.strip_suffix("T00:00:00+08:00").ok_or_else(|| {
        FutureMetaError::invalid_manifest(format!(
            "`{field}` must use YYYY-MM-DDT00:00:00+08:00 format, got {raw:?}"
        ))
    })?;
    TradingDate::parse(date_part).map_err(|err| FutureMetaError::InvalidManifest(err.into()))
}

fn validate_safe_artifact_name(artifact: &str) -> Result<()> {
    if artifact.is_empty() || artifact.contains('/') || artifact.contains('\\') {
        return Err(FutureMetaError::invalid_manifest(format!(
            "invalid artifact filename {artifact:?}"
        )));
    }
    let mut comps = Path::new(artifact).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(FutureMetaError::invalid_manifest(format!(
            "invalid artifact path component {artifact:?}"
        ))),
    }
}

fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_mirror_url(url: &str) -> Result<()> {
    if url.trim() != url || url.is_empty() {
        return Err(FutureMetaError::invalid_manifest(format!(
            "invalid mirror URL {url:?}"
        )));
    }
    let parsed: Uri = url
        .parse::<Uri>()
        .map_err(|err| FutureMetaError::InvalidManifest(err.into()))?;
    let scheme_ok = matches!(parsed.scheme_str(), Some("http" | "https"));
    let host_ok = parsed.authority().is_some_and(|a| !a.host().is_empty());
    if !scheme_ok || !host_ok {
        return Err(FutureMetaError::invalid_manifest(format!(
            "mirror URL must use http:// or https:// with host: {url:?}"
        )));
    }
    Ok(())
}

fn load_or_download_archive(
    agent: &ureq::Agent,
    cache_dir: &Path,
    manifest: &ValidManifest,
) -> Result<FutureMeta> {
    if let Some(meta) = try_load_cached_archive(cache_dir, manifest)? {
        maintain_cache_registry(cache_dir, &manifest.sha256);
        return Ok(meta);
    }

    let mut last_mirror_err: Option<FutureMetaError> = None;
    for mirror in &manifest.mirrors {
        let bytes = match download_verified_mirror_bytes(agent, mirror, manifest) {
            Ok(bytes) => bytes,
            Err(err) => {
                last_mirror_err = Some(err);
                continue;
            }
        };
        // Once length AND SHA-256 match, decode/consistency/cache errors abort immediately without
        // falling back to remaining mirrors.
        let meta = FutureMeta::from_encoded_bytes(&bytes)?;
        verify_archive_matches_manifest(&meta, manifest)?;
        install_cached_archive(cache_dir, manifest, &bytes)?;
        maintain_cache_registry(cache_dir, &manifest.sha256);
        return Ok(meta);
    }

    Err(last_mirror_err.unwrap_or_else(|| FutureMetaError::download("all archive mirrors failed")))
}

fn cache_artifact_path(cache_dir: &Path, sha256: &str) -> PathBuf {
    cache_dir.join(format!("{sha256}.fmeta.zst"))
}

fn try_load_cached_archive(
    cache_dir: &Path,
    manifest: &ValidManifest,
) -> Result<Option<FutureMeta>> {
    let path = cache_artifact_path(cache_dir, &manifest.sha256);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Ok(None),
    };

    let Ok(bytes) = read_exact_size_from_file(file, manifest.size) else {
        return Ok(None);
    };
    if bytes.len() != manifest.size || sha256_hex(&bytes) != manifest.sha256 {
        return Ok(None);
    }
    let meta = FutureMeta::from_encoded_bytes(&bytes)?;
    verify_archive_matches_manifest(&meta, manifest)?;
    Ok(Some(meta))
}

fn read_exact_size_from_file(file: File, expected_size: usize) -> io::Result<Vec<u8>> {
    let limit = expected_size
        .checked_add(1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "size + 1 overflow"))?;
    let limit_u64 =
        u64::try_from(limit).map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    let mut bytes = Vec::with_capacity(expected_size);
    file.take(limit_u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn download_verified_mirror_bytes(
    agent: &ureq::Agent,
    mirror_url: &str,
    manifest: &ValidManifest,
) -> Result<Vec<u8>> {
    let mut res = agent
        .get(mirror_url)
        .call()
        .map_err(|err| download_with_context(err, format!("mirror `{mirror_url}` failed")))?;
    let status = res.status().as_u16();
    if status != 200 {
        return Err(FutureMetaError::download(format!(
            "mirror `{mirror_url}` returned HTTP {status}"
        )));
    }
    let limit = manifest
        .size
        .checked_add(1)
        .ok_or_else(|| FutureMetaError::invalid_manifest("manifest size + 1 overflow"))?;
    let limit_u64 =
        u64::try_from(limit).map_err(|err| FutureMetaError::InvalidManifest(err.into()))?;
    let mut bytes = Vec::with_capacity(manifest.size);
    res.body_mut()
        .as_reader()
        .take(limit_u64)
        .read_to_end(&mut bytes)
        .map_err(|err| {
            download_with_context(err, format!("mirror `{mirror_url}` body read failed"))
        })?;
    if bytes.len() != manifest.size {
        return Err(FutureMetaError::ChecksumMismatch {
            path: mirror_url.to_owned(),
            expected: format!("{} bytes", manifest.size),
            actual: format!("{} bytes", bytes.len()),
        });
    }
    let actual_sha = sha256_hex(&bytes);
    if actual_sha != manifest.sha256 {
        return Err(FutureMetaError::ChecksumMismatch {
            path: mirror_url.to_owned(),
            expected: manifest.sha256.clone(),
            actual: actual_sha,
        });
    }
    Ok(bytes)
}

fn verify_archive_matches_manifest(meta: &FutureMeta, manifest: &ValidManifest) -> Result<()> {
    if meta.generated_at() != manifest.generated_at {
        return Err(FutureMetaError::invalid_manifest(format!(
            "manifest generated_at ({}) disagrees with archive ({})",
            manifest.generated_at,
            meta.generated_at()
        )));
    }
    if meta.history_start() != manifest.history_start {
        return Err(FutureMetaError::invalid_manifest(format!(
            "manifest history_start ({}) disagrees with archive ({})",
            manifest.history_start,
            meta.history_start()
        )));
    }
    if meta.last_fee_change_date() != manifest.history_end {
        return Err(FutureMetaError::invalid_manifest(format!(
            "manifest history_end ({}) disagrees with archive last_fee_change_date ({})",
            manifest.history_end,
            meta.last_fee_change_date()
        )));
    }
    Ok(())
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

fn create_unique_temp(cache_dir: &Path, prefix: &str) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    loop {
        let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = cache_dir.join(format!("{prefix}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
}

fn install_cached_archive(cache_dir: &Path, manifest: &ValidManifest, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(cache_dir)?;
    let final_path = cache_artifact_path(cache_dir, &manifest.sha256);
    let (tmp_path, mut tmp_file) = create_unique_temp(cache_dir, &manifest.sha256)?;
    if let Err(err) = tmp_file.try_lock() {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(io::Error::other(format!("temp file lock failed: {err}")).into());
    }

    let write_res = tmp_file.write_all(bytes).and_then(|()| tmp_file.flush());
    if let Err(err) = write_res {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    #[cfg(not(unix))]
    drop(tmp_file);

    let rename_res = fs::rename(&tmp_path, &final_path);
    #[cfg(unix)]
    drop(tmp_file);

    match rename_res {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if is_valid_cached_file(&final_path, manifest) {
                let _ = fs::remove_file(&tmp_path);
                return Ok(());
            }
            if final_path.is_file() && fs::remove_file(&final_path).is_ok() {
                if fs::rename(&tmp_path, &final_path).is_ok() {
                    return Ok(());
                }
                if is_valid_cached_file(&final_path, manifest) {
                    let _ = fs::remove_file(&tmp_path);
                    return Ok(());
                }
            }
            let _ = fs::remove_file(&tmp_path);
            Err(FutureMetaError::Io(first_err))
        }
    }
}

fn is_valid_cached_file(path: &Path, manifest: &ValidManifest) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(bytes) = read_exact_size_from_file(file, manifest.size) else {
        return false;
    };
    bytes.len() == manifest.size && sha256_hex(&bytes) == manifest.sha256
}

#[derive(Clone, Serialize, Deserialize)]
struct RegistryEntry {
    sha256: String,
    last_used_unix_secs: u64,
}

#[derive(Serialize, Deserialize)]
struct CacheRegistry {
    entries: Vec<RegistryEntry>,
}

fn maintain_cache_registry(cache_dir: &Path, current_sha256: &str) {
    if fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let lock_path = cache_dir.join(CACHE_LOCK_FILE);
    let Ok(lock_file) = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    else {
        return;
    };
    if lock_file.try_lock().is_err() {
        return;
    }

    clean_orphaned_temp_files(cache_dir);

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let current_entry = RegistryEntry {
        sha256: current_sha256.to_owned(),
        last_used_unix_secs: now_secs,
    };

    let registry_path = cache_dir.join(CACHE_REGISTRY_FILE);
    let new_entries = match read_valid_registry(&registry_path) {
        Some(entries) => prune_registered_packages(cache_dir, entries, current_entry),
        None => vec![current_entry],
    };

    let _ = write_registry_atomically(
        cache_dir,
        &registry_path,
        &CacheRegistry {
            entries: new_entries,
        },
    );
    drop(lock_file);
}

fn read_valid_registry(registry_path: &Path) -> Option<Vec<RegistryEntry>> {
    let bytes = fs::read(registry_path).ok()?;
    let reg: CacheRegistry = serde_json::from_slice(&bytes).ok()?;
    if !reg
        .entries
        .iter()
        .all(|entry| is_valid_sha256_hex(&entry.sha256))
    {
        return None;
    }
    Some(reg.entries)
}

fn prune_registered_packages(
    cache_dir: &Path,
    entries: Vec<RegistryEntry>,
    current_entry: RegistryEntry,
) -> Vec<RegistryEntry> {
    let mut others: Vec<(usize, RegistryEntry)> = entries
        .into_iter()
        .enumerate()
        .filter(|(_, entry)| entry.sha256 != current_entry.sha256)
        .collect();
    others.sort_by(|(idx_a, a), (idx_b, b)| {
        b.last_used_unix_secs
            .cmp(&a.last_used_unix_secs)
            .then_with(|| idx_b.cmp(idx_a))
    });

    let mut kept_other: Option<RegistryEntry> = None;
    for (_, entry) in others {
        let artifact = cache_artifact_path(cache_dir, &entry.sha256);
        if kept_other.is_none() && artifact.is_file() {
            kept_other = Some(entry);
        } else {
            let _ = fs::remove_file(artifact);
        }
    }

    let mut out = Vec::with_capacity(2);
    if let Some(other) = kept_other {
        out.push(other);
    }
    out.push(current_entry);
    out
}

fn write_registry_atomically(
    cache_dir: &Path,
    registry_path: &Path,
    registry: &CacheRegistry,
) -> io::Result<()> {
    let encoded = serde_json::to_vec(registry).map_err(io::Error::other)?;
    let (tmp_path, mut tmp_file) = create_unique_temp(cache_dir, ".registry")?;
    if let Err(err) = tmp_file.try_lock() {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(io::Error::other(err));
    }
    if let Err(err) = tmp_file.write_all(&encoded).and_then(|()| tmp_file.flush()) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    #[cfg(not(unix))]
    drop(tmp_file);
    let res = fs::rename(&tmp_path, registry_path);
    #[cfg(unix)]
    drop(tmp_file);
    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

fn clean_orphaned_temp_files(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if !is_sdk_temp_filename(&name) {
            continue;
        }
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        if file.try_lock().is_err() {
            continue;
        }
        #[cfg(unix)]
        {
            let _ = fs::remove_file(&path);
            drop(file);
        }
        #[cfg(not(unix))]
        {
            drop(file);
            let _ = fs::remove_file(&path);
        }
    }
}

fn is_sdk_temp_filename(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix(".registry.") {
        let mut parts = rest.split('.');
        return matches!(
            (parts.next(), parts.next(), parts.next(), parts.next()),
            (Some(pid), Some(seq), Some("tmp"), None)
                if !pid.is_empty()
                    && pid.bytes().all(|b| b.is_ascii_digit())
                    && !seq.is_empty()
                    && seq.bytes().all(|b| b.is_ascii_digit())
        );
    }
    let mut parts = name.split('.');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(sha), Some(pid), Some(seq), Some("tmp"), None)
            if is_valid_sha256_hex(sha)
                && !pid.is_empty()
                && pid.bytes().all(|b| b.is_ascii_digit())
                && !seq.is_empty()
                && seq.bytes().all(|b| b.is_ascii_digit())
    )
}

// Compile-time guarantee that `Client` is Send + Sync.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Client>();
};
