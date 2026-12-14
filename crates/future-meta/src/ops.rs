//! Snapshot diagnostics, archive validation, and separately checked source coverage.

pub use crate::error::ContractCandidate;
use crate::{ContractTarget, FutureMeta, FutureMetaError, Timestamp, TradingDate};
use std::collections::HashSet;
use std::path::Path;

/// Metadata of a validated query snapshot.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotDiagnostics {
    /// Schema version.
    pub schema_version: u32,
    /// Archive sha256.
    pub archive_sha256: Option<[u8; 32]>,
    /// Handle token.
    pub handle_token: u64,
    /// Contract count.
    pub contract_count: usize,
    /// Generated at.
    pub generated_at: Timestamp,
    /// History start.
    pub history_start: TradingDate,
    /// History start instant.
    pub history_start_instant: Timestamp,
    /// Last fee change date.
    pub last_fee_change_date: TradingDate,
}
impl SnapshotDiagnostics {
    /// Compressed source SHA-256 in lowercase hexadecimal.
    #[must_use]
    pub fn archive_sha256_hex(&self) -> Option<String> {
        self.archive_sha256
            .as_ref()
            .map(crate::wire::format_sha256_hex)
    }
}
/// Metadata of a validated compressed archive.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSummary {
    /// Schema version.
    pub schema_version: u32,
    /// Archive sha256.
    pub archive_sha256: [u8; 32],
    /// Contract count.
    pub contract_count: usize,
    /// Generated at.
    pub generated_at: Timestamp,
    /// History start.
    pub history_start: TradingDate,
    /// History start instant.
    pub history_start_instant: Timestamp,
    /// Last fee change date.
    pub last_fee_change_date: TradingDate,
}
impl ArchiveSummary {
    /// Compressed source SHA-256 in lowercase hexadecimal.
    #[must_use]
    pub fn archive_sha256_hex(&self) -> String {
        crate::wire::format_sha256_hex(&self.archive_sha256)
    }
}
fn summary(meta: &FutureMeta) -> ArchiveSummary {
    let d = meta.diagnostics();
    ArchiveSummary {
        schema_version: d.schema_version,
        archive_sha256: d.archive_sha256.expect("decoded source digest"),
        contract_count: d.contract_count,
        generated_at: d.generated_at,
        history_start: d.history_start,
        history_start_instant: d.history_start_instant,
        last_fee_change_date: d.last_fee_change_date,
    }
}
/// Decode, validate, and summarize compressed archive bytes.
/// # Errors
/// Returns framing, schema, or archive validation errors.
pub fn validate_archive_bytes(bytes: &[u8]) -> Result<ArchiveSummary, FutureMetaError> {
    Ok(summary(&FutureMeta::from_encoded_bytes(bytes)?))
}
/// Stream-decode, validate, and summarize a compressed archive file.
/// # Errors
/// Returns I/O, framing, schema, or archive validation errors.
pub fn validate_archive_file(path: impl AsRef<Path>) -> Result<ArchiveSummary, FutureMetaError> {
    Ok(summary(&FutureMeta::from_encoded_file(path)?))
}

/// Coverage of the requested date relative to retained and checked history.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageDateStatus {
    /// Date precedes retained history.
    BeforeHistory {
        /// Earliest retained trading date.
        history_start: TradingDate,
    },
    /// Date is within checked history.
    Covered,
    /// Date is newer than the complete official check.
    BeyondCheckedThrough {
        /// Last completely checked trading date.
        checked_through: TradingDate,
    },
}
/// Official verification status for one contract and date.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverageReport {
    /// Date coverage.
    pub date_status: CoverageDateStatus,
    /// Expiry uses an explicitly labelled assumption.
    pub assumed_expiry: bool,
    /// Identity has no observed official parameters.
    pub without_observations: bool,
    /// Whether the checkpoint digest matches the snapshot, when known.
    pub archive_matches: Option<bool>,
}
impl CoverageReport {
    /// All checks, observations, and snapshot identity are verified.
    #[must_use]
    pub const fn is_fully_verified(&self) -> bool {
        matches!(self.date_status, CoverageDateStatus::Covered)
            && !self.assumed_expiry
            && !self.without_observations
            && matches!(self.archive_matches, Some(true))
    }
}
/// Independent operational verification checkpoint; never changes a snapshot.
#[derive(Debug, Clone)]
pub struct UpdateState {
    schema: u32,
    archive_sha256: [u8; 32],
    checked_through: TradingDate,
    last_success_at: Option<Timestamp>,
    specs_approved_through: Option<TradingDate>,
    assumed_expiry: HashSet<String>,
    without_observations: HashSet<String>,
}
impl UpdateState {
    /// Checkpoint schema version.
    #[must_use]
    pub const fn schema(&self) -> u32 {
        self.schema
    }
    /// Referenced compressed archive digest.
    #[must_use]
    pub const fn archive_sha256(&self) -> [u8; 32] {
        self.archive_sha256
    }
    /// Referenced archive digest in lowercase hexadecimal.
    #[must_use]
    pub fn archive_sha256_hex(&self) -> String {
        crate::wire::format_sha256_hex(&self.archive_sha256)
    }
    /// Complete six-exchange daily verification boundary.
    #[must_use]
    pub const fn checked_through(&self) -> TradingDate {
        self.checked_through
    }
    /// Last successful daily check.
    #[must_use]
    pub const fn last_success_at(&self) -> Option<Timestamp> {
        self.last_success_at
    }
    /// Static specifications approval boundary.
    #[must_use]
    pub const fn specs_approved_through(&self) -> Option<TradingDate> {
        self.specs_approved_through
    }
    /// Compare source identity when the snapshot was decoded from compressed bytes.
    #[must_use]
    pub fn matches_snapshot(&self, meta: &FutureMeta) -> Option<bool> {
        meta.diagnostics()
            .archive_sha256
            .map(|sha| sha == self.archive_sha256)
    }
    /// Whether the daily check reaches this date (independent of retained history).
    #[must_use]
    pub fn is_date_covered(&self, date: TradingDate) -> bool {
        date <= self.checked_through
    }
    fn report(
        &self,
        symbol: &str,
        listing: Option<TradingDate>,
        date: TradingDate,
        history_start: Option<TradingDate>,
        archive_matches: Option<bool>,
    ) -> CoverageReport {
        let key = listing.map(|d| format!("{symbol}@{d}"));
        CoverageReport {
            date_status: if history_start.is_some_and(|start| date < start) {
                CoverageDateStatus::BeforeHistory {
                    history_start: history_start.expect("checked some"),
                }
            } else if date > self.checked_through {
                CoverageDateStatus::BeyondCheckedThrough {
                    checked_through: self.checked_through,
                }
            } else {
                CoverageDateStatus::Covered
            },
            assumed_expiry: key
                .as_ref()
                .is_some_and(|k| self.assumed_expiry.contains(k)),
            without_observations: key
                .as_ref()
                .is_some_and(|k| self.without_observations.contains(k)),
            archive_matches,
        }
    }
    /// Inspect target identity and checkpoint coverage, including before retained history.
    ///
    /// For multi-generation symbols on a non-active date (e.g. before listing), pass a
    /// resolved [`crate::ContractHandle`] so the generation is unambiguous.
    ///
    /// # Errors
    /// Returns target parsing, identity, handle, or generation resolution errors.
    pub fn check(
        &self,
        meta: &FutureMeta,
        target: impl ContractTarget,
        date: TradingDate,
    ) -> Result<CoverageReport, FutureMetaError> {
        let c = meta.coverage_contract(target, date)?;
        Ok(self.report(
            c.symbol.as_str(),
            c.listing_date,
            date,
            Some(meta.history_start()),
            self.matches_snapshot(meta),
        ))
    }
    /// Read and parse a checkpoint file.
    /// # Errors
    /// Returns I/O or `InvalidUpdateState` errors.
    #[cfg(any(feature = "download", feature = "update-state"))]
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, FutureMetaError> {
        Self::from_json_bytes(&std::fs::read(path)?)
    }
    /// Parse schema 2, ignoring unknown operational fields.
    /// # Errors
    /// Returns `InvalidUpdateState` on any structural or format error.
    #[cfg(any(feature = "download", feature = "update-state"))]
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, FutureMetaError> {
        parse_update_state(bytes).map_err(|e| FutureMetaError::invalid_update_state(e.to_string()))
    }
}

#[cfg(any(feature = "download", feature = "update-state"))]
fn parse_update_state(
    bytes: &[u8],
) -> Result<UpdateState, Box<dyn std::error::Error + Send + Sync>> {
    use serde::Deserialize;
    use std::collections::HashMap;
    #[derive(Deserialize)]
    struct Exceptions {
        assumed_expiry: HashMap<String, String>,
        without_observations: HashSet<String>,
    }
    #[derive(Deserialize)]
    struct Specifications {
        approved_through: Option<TradingDate>,
    }
    #[derive(Deserialize, Default)]
    struct Sources {
        specifications: Option<Specifications>,
    }
    #[derive(Deserialize)]
    struct Raw {
        schema: u32,
        archive_sha256: String,
        checked_through: HashMap<String, TradingDate>,
        last_success_at: Option<Timestamp>,
        exceptions: Exceptions,
        #[serde(default)]
        source_versions: Sources,
    }
    let raw: Raw = serde_json::from_slice(bytes)?;
    if raw.schema != 2 {
        return Err("checkpoint schema must be 2".into());
    }
    if raw.archive_sha256.len() != 64
        || !raw
            .archive_sha256
            .bytes()
            .all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
    {
        return Err("archive_sha256 must be 64 lowercase hex characters".into());
    }
    let mut archive_sha256 = [0; 32];
    for (i, byte) in archive_sha256.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&raw.archive_sha256[i * 2..i * 2 + 2], 16)?;
    }
    if raw.checked_through.len() != 6 {
        return Err("checked_through must contain exactly the six exchanges".into());
    }
    let checked_through = *raw
        .checked_through
        .get("CFFEX")
        .ok_or("missing CFFEX checkpoint")?;
    for exchange in ["CFFEX", "CZCE", "DCE", "GFEX", "INE", "SHFE"] {
        if raw.checked_through.get(exchange) != Some(&checked_through) {
            return Err("all six exchanges must have identical checked_through dates".into());
        }
    }
    Ok(UpdateState {
        schema: raw.schema,
        archive_sha256,
        checked_through,
        last_success_at: raw.last_success_at,
        specs_approved_through: raw
            .source_versions
            .specifications
            .and_then(|s| s.approved_through),
        assumed_expiry: raw.exceptions.assumed_expiry.into_keys().collect(),
        without_observations: raw.exceptions.without_observations,
    })
}
