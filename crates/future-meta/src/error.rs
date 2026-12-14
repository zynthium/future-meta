//! Typed errors for parsing, validation, decoding, and querying `future-meta` archives.

use std::error::Error;
use std::fmt;

use thiserror::Error;

use crate::model::{FeeLeg, FeeSpec};
use crate::symbol::{ContractId, ContractSymbol, NonContractKind, ProductSymbol};
use crate::time::{Timestamp, TradingDate};

/// A concrete historical generation matching an ambiguous symbol.
#[non_exhaustive]
#[derive(Clone, Eq, PartialEq, Debug)]
pub struct ContractCandidate {
    /// Permanent contract identity.
    pub contract_id: ContractId,
    /// First trading date.
    pub listing_date: TradingDate,
    /// Last trading date.
    pub expiry_date: TradingDate,
}

/// Granularity of a temporal lookup that triggered an error.
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TemporalQuery {
    /// Query evaluated on an exchange trading date.
    Date(TradingDate),
    /// Query evaluated at an exact UTC/UTC+08:00 instant.
    Instant(Timestamp),
}

/// Reason a symbol string failed parsing as a concrete contract or product.
#[non_exhaustive]
#[derive(Clone, Eq, PartialEq, Debug, Error)]
pub enum ParseSymbolError {
    /// Input string was empty.
    #[error("symbol is empty")]
    Empty,
    /// Exchange prefix is not one of the six supported Chinese futures exchanges.
    #[error("unknown exchange `{0}`")]
    UnknownExchange(String),
    /// Input represents a recognized non-contract symbol (`KQ.*`, option, or spread).
    #[error("symbol `{raw}` is `{kind}`, expected concrete futures contract")]
    NotConcreteContract {
        /// Original symbol string passed to the parser.
        raw: String,
        /// Classification of the rejected non-contract symbol.
        kind: NonContractKind,
    },
    /// Symbol structure or characters are invalid.
    #[error("malformed symbol `{raw}`: {reason}")]
    Malformed {
        /// Original malformed input string.
        raw: String,
        /// Short static explanation of the syntax failure.
        reason: &'static str,
    },
}

/// Axis of a version record within a contract timeline.
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum VersionKind {
    /// Contract multiplier and minimum tick specification (`ContractSpec`).
    Spec,
    /// Margin rates, transaction fees, and trading status (`ContractFee`).
    Fee,
}

/// Structural invariant violation reported by [`crate::FeeArchive::validate`].
#[non_exhaustive]
#[derive(Clone, Eq, PartialEq, Debug, Error)]
pub enum InvalidArchiveError {
    /// Two contract entries share the same [`ContractId`].
    #[error("duplicate contract id {0}")]
    DuplicateContractId(ContractId),
    /// Multiple contract IDs sharing one symbol lack disjoint closed date and instant spans.
    #[error("conflicting contract identities for symbol `{symbol}`")]
    ConflictingIdentity {
        /// Conflicting concrete contract symbol.
        symbol: ContractSymbol,
    },
    /// A spec or fee record references a [`ContractId`] absent from `contracts`.
    #[error("version references unknown contract id {0}")]
    UnknownContractId(ContractId),
    /// Contract `listing_date` exceeds `expiry_date`, or `E 21:00+08:00` overflows [`Timestamp`].
    #[error("invalid lifecycle bounds for contract {contract}")]
    InvalidLifecycle {
        /// Contract whose lifecycle bounds are invalid.
        contract: ContractId,
    },
    /// Numeric parameter (`lot_size`, `tick_size`, or margin rate) is out of range or non-finite.
    #[error("invalid numeric field `{field}` for contract {contract}")]
    InvalidNumber {
        /// Contract owning the offending field.
        contract: ContractId,
        /// Field name carrying the invalid value.
        field: &'static str,
    },
    /// A [`FeeSpec`] is non-canonical (e.g., `0.0` stored under a valued variant or negative/NaN).
    #[error("non-canonical FeeSpec in leg `{leg}` for contract {contract}")]
    NonCanonicalFeeSpec {
        /// Contract owning the non-canonical fee leg.
        contract: ContractId,
        /// Fee leg containing the non-canonical value.
        leg: FeeLeg,
    },
    /// A date-indexed business boundary contains subsecond precision.
    #[error("subsecond business boundary in field `{field}` (contract {contract:?})")]
    SubsecondTimestamp {
        /// Contract owning the field, or `None` for archive-level `history_start_instant`.
        contract: Option<ContractId>,
        /// Field name containing non-zero subseconds.
        field: &'static str,
    },
    /// Archive `history_start` / `last_fee_change_date` disagree with `fees`, or `fees` is empty.
    #[error("invalid archive history_start / last_fee_change_date range")]
    InvalidHistoryRange,
    /// `history_start_instant` violates the earliest fee boundary derivation or a fee version starts before it.
    #[error("invalid history_start_instant or fee effective_from precedes it")]
    InvalidHistoryStartInstant,
    /// A version range has mismatched open/closed endpoints, reversed bounds, or excessive drift.
    #[error("invalid version range ({kind}) for contract {contract}")]
    InvalidVersionRange {
        /// Contract owning the invalid range.
        contract: ContractId,
        /// Whether the violation occurred on `Spec` or `Fee`.
        kind: VersionKind,
    },
    /// Consecutive versions for a contract overlap or are reversed on one or both axes.
    #[error("overlapping or cross-axis reversed versions ({kind}) for contract {contract}")]
    OverlappingVersions {
        /// Contract owning the overlapping versions.
        contract: ContractId,
        /// Whether the conflict occurred on `Spec` or `Fee`.
        kind: VersionKind,
    },
    /// A fee interval is not seamlessly covered on both date and instant axes by contract specs.
    #[error("fee version not fully covered by spec versions for contract {contract}")]
    MissingSpecCoverage {
        /// Contract missing continuous spec coverage.
        contract: ContractId,
    },
    /// Array is not sorted in canonical Schema 5 order (`canonicalize()` required).
    #[error("non-canonical array order for field `{field}`")]
    NonCanonicalOrder {
        /// Name of the unsorted archive array (`contracts`, `specs`, or `fees`).
        field: &'static str,
    },
    /// Version interval extends before `listing_date` or violates known `expiry_date` capping.
    #[error("version outside contract lifecycle ({kind}) for contract {contract}")]
    OutsideLifecycle {
        /// Contract whose lifecycle bounds were violated.
        contract: ContractId,
        /// Whether the violation occurred on `Spec` or `Fee`.
        kind: VersionKind,
    },
    /// Contract has no specification versions.
    #[error("contract {contract} has no specification versions")]
    MissingSpec {
        /// Contract lacking specification versions.
        contract: ContractId,
    },
    /// Contract lacks fee versions even though it is not pending post-checkpoint listing.
    #[error("contract {contract} has no fee versions and is not pending post-checkpoint listing")]
    MissingFee {
        /// Contract lacking required fee versions.
        contract: ContractId,
    },
}

/// Stable machine-readable category of a [`FutureMetaError`].
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum ErrorCode {
    /// The `PARSE_SYMBOL` error category.
    ParseSymbol,
    /// The `UNKNOWN_CONTRACT` error category.
    UnknownContract,
    /// The `AMBIGUOUS_CONTRACT` error category.
    AmbiguousContract,
    /// The `INVALID_HANDLE` error category.
    InvalidHandle,
    /// The `INVALID_FEE_SLOT` error category.
    InvalidFeeSlot,
    /// The `UNKNOWN_PRODUCT` error category.
    UnknownProduct,
    /// The `NO_VERSION_AT` error category.
    NoVersionAt,
    /// The `BEFORE_HISTORY` error category.
    BeforeHistory,
    /// The `NON_MONOTONIC_TIMESTAMP` error category.
    NonMonotonicTimestamp,
    /// The `NON_MONOTONIC_TRADING_DATE` error category.
    NonMonotonicTradingDate,
    /// The `UNSUPPORTED_FEE_RULE` error category.
    UnsupportedFeeRule,
    /// The `INVALID_ARCHIVE` error category.
    InvalidArchive,
    /// The `CORRUPT_ARCHIVE` error category.
    CorruptArchive,
    /// The `UNSUPPORTED_SCHEMA_VERSION` error category.
    UnsupportedSchemaVersion,
    /// The `INVALID_TIMESTAMP` error category.
    InvalidTimestamp,
    /// The `INVALID_TRADING_DATE` error category.
    InvalidTradingDate,
    /// The `INVALID_MANIFEST` error category.
    InvalidManifest,
    /// The `CHECKSUM_MISMATCH` error category.
    ChecksumMismatch,
    /// The `DOWNLOAD` error category.
    Download,
    /// The `IO` error category.
    Io,
    /// An unmapped cursor slot.
    UnmappedSlot,
    /// Invalid operational update state.
    InvalidUpdateState,
}

impl ErrorCode {
    /// Stable uppercase error identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ParseSymbol => "PARSE_SYMBOL",
            Self::UnknownContract => "UNKNOWN_CONTRACT",
            Self::AmbiguousContract => "AMBIGUOUS_CONTRACT",
            Self::InvalidHandle => "INVALID_HANDLE",
            Self::InvalidFeeSlot => "INVALID_FEE_SLOT",
            Self::UnknownProduct => "UNKNOWN_PRODUCT",
            Self::NoVersionAt => "NO_VERSION_AT",
            Self::BeforeHistory => "BEFORE_HISTORY",
            Self::NonMonotonicTimestamp => "NON_MONOTONIC_TIMESTAMP",
            Self::NonMonotonicTradingDate => "NON_MONOTONIC_TRADING_DATE",
            Self::UnsupportedFeeRule => "UNSUPPORTED_FEE_RULE",
            Self::InvalidArchive => "INVALID_ARCHIVE",
            Self::CorruptArchive => "CORRUPT_ARCHIVE",
            Self::UnsupportedSchemaVersion => "UNSUPPORTED_SCHEMA_VERSION",
            Self::InvalidTimestamp => "INVALID_TIMESTAMP",
            Self::InvalidTradingDate => "INVALID_TRADING_DATE",
            Self::InvalidManifest => "INVALID_MANIFEST",
            Self::ChecksumMismatch => "CHECKSUM_MISMATCH",
            Self::Download => "DOWNLOAD",
            Self::Io => "IO",
            Self::UnmappedSlot => "UNMAPPED_SLOT",
            Self::InvalidUpdateState => "INVALID_UPDATE_STATE",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Top-level error returned by `future-meta` operations.
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum FutureMetaError {
    /// Symbol parsing failed.
    #[error(transparent)]
    ParseSymbol(#[from] ParseSymbolError),
    /// Concrete contract symbol does not exist in the archive.
    #[error("unknown contract `{0}`")]
    UnknownContract(ContractSymbol),
    /// Symbol matches multiple distinct contract identities in the archive; use `resolve_on`.
    #[error("ambiguous contract symbol `{symbol}` matches multiple identities")]
    AmbiguousContract {
        /// Ambiguous symbol shared by multiple historical/future deliveries.
        symbol: ContractSymbol,
        /// Historical generations in lifecycle order.
        candidates: Box<[ContractCandidate]>,
    },
    /// Supplied contract handle is invalid or belongs to a different snapshot.
    #[error("invalid contract handle")]
    InvalidHandle {
        /// Token issued by the original snapshot.
        handle_token: u64,
        /// Token of the target snapshot.
        current_token: u64,
        /// Permanent identity.
        contract_id: ContractId,
        /// Symbol if present in the target snapshot.
        symbol: Option<Box<str>>,
    },
    /// Slot has no mapped contract.
    #[error("unmapped cursor slot {slot}")]
    UnmappedSlot {
        /// Slot index.
        slot: usize,
        /// Original permanent identity if known.
        contract_id: Option<ContractId>,
        /// Original symbol if known.
        symbol: Option<Box<str>>,
    },
    /// Invalid operational state.
    #[cfg(any(feature = "download", feature = "update-state"))]
    #[error("invalid update state: {0}")]
    InvalidUpdateState(#[source] Box<dyn Error + Send + Sync>),
    /// Cursor slot index is out of bounds.
    #[error("invalid fee slot {0}")]
    InvalidFeeSlot(usize),
    /// Product symbol does not match any contract in the archive.
    #[error("unknown product `{0}`")]
    UnknownProduct(ProductSymbol),
    /// No active version covers the requested trading date or instant.
    #[error("no version at {when} for `{symbol}` (contract {contract_id:?})")]
    NoVersionAt {
        /// Matched contract ID when disambiguated, or `None` if no generation covered `when`.
        contract_id: Option<ContractId>,
        /// Queried contract symbol.
        symbol: ContractSymbol,
        /// Date or instant queried.
        when: TemporalQuery,
    },
    /// Query requested a date or instant preceding the archive's lower history boundary.
    #[error(
        "requested {requested} precedes history_start={history_start} / {history_start_instant}"
    )]
    BeforeHistory {
        /// Requested date or instant.
        requested: TemporalQuery,
        /// Earliest retained fee trading date.
        history_start: TradingDate,
        /// Global lower instant boundary.
        history_start_instant: Timestamp,
    },
    /// Cursor advancement received a timestamp earlier than its previous position.
    #[error("non-monotonic cursor timestamp: requested {requested} < previous {previous}")]
    NonMonotonicTimestamp {
        /// Timestamp currently held by the cursor state.
        previous: Timestamp,
        /// Earlier timestamp passed to `advance_to` / `advance_and_get`.
        requested: Timestamp,
    },
    /// Trading-day cursor advancement received a date earlier than its previous position.
    #[error("non-monotonic cursor trading date: requested {requested} < previous {previous}")]
    NonMonotonicTradingDate {
        /// Trading date currently held by the cursor state.
        previous: TradingDate,
        /// Earlier trading date passed to `advance_to` / `advance_and_get`.
        requested: TradingDate,
    },
    /// A published fee rule is `Unknown` and cannot be prepared numerically.
    #[error("unsupported fee rule on contract {contract_id} (`{symbol}`), leg {leg}: {spec:?}")]
    UnsupportedFeeRule {
        /// Contract ID owning the unknown leg.
        contract_id: ContractId,
        /// Contract symbol owning the unknown leg.
        symbol: ContractSymbol,
        /// Specific fee leg that could not be compiled.
        leg: FeeLeg,
        /// Raw `FeeSpec::Unknown` value.
        spec: FeeSpec,
    },
    /// Archive failed one of the 13 domain invariants during validation, encoding, or loading.
    #[error(transparent)]
    InvalidArchive(#[from] InvalidArchiveError),
    /// Binary wire framing or compressed archive payload is corrupt or malformed.
    #[error("corrupt archive: {0}")]
    CorruptArchive(#[source] Box<dyn Error + Send + Sync>),
    /// Archive or manifest wire schema version is unsupported by schema 5.
    #[error("unsupported schema version {found}; supported {supported}")]
    UnsupportedSchemaVersion {
        /// Schema version found in the archive or manifest.
        found: u32,
        /// Schema version supported by this crate (`5`).
        supported: u32,
    },
    /// Timestamp string or integer seconds could not be converted into a [`Timestamp`].
    #[error("invalid timestamp: {0}")]
    InvalidTimestamp(#[from] ParseTimestampError),
    /// Date string or calendar components could not be converted into a [`TradingDate`].
    #[error("invalid trading date: {0}")]
    InvalidTradingDate(#[from] ParseDateError),
    /// Remote manifest JSON failed structural or metadata consistency checks.
    #[cfg(feature = "download")]
    #[error("invalid manifest: {0}")]
    InvalidManifest(#[source] Box<dyn Error + Send + Sync>),
    /// Downloaded artifact length or SHA-256 digest did not match the manifest.
    #[cfg(feature = "download")]
    #[error("checksum mismatch for {path}: expected {expected}, actual {actual}")]
    ChecksumMismatch {
        /// Artifact identifier or URL path.
        path: String,
        /// Expected SHA-256 digest or byte size description.
        expected: String,
        /// Actual SHA-256 digest or byte size observed.
        actual: String,
    },
    /// Synchronous HTTP download, mirror retrieval, or remote validation failed.
    #[cfg(feature = "download")]
    #[error("download failed: {0}")]
    Download(#[source] Box<dyn Error + Send + Sync>),
    /// Local filesystem I/O error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl FutureMetaError {
    /// Stable machine-readable error category.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::ParseSymbol(_) => ErrorCode::ParseSymbol,
            Self::UnknownContract(_) => ErrorCode::UnknownContract,
            Self::AmbiguousContract { .. } => ErrorCode::AmbiguousContract,
            Self::InvalidHandle { .. } => ErrorCode::InvalidHandle,
            Self::UnmappedSlot { .. } => ErrorCode::UnmappedSlot,
            #[cfg(any(feature = "download", feature = "update-state"))]
            Self::InvalidUpdateState(_) => ErrorCode::InvalidUpdateState,
            Self::InvalidFeeSlot(_) => ErrorCode::InvalidFeeSlot,
            Self::UnknownProduct(_) => ErrorCode::UnknownProduct,
            Self::NoVersionAt { .. } => ErrorCode::NoVersionAt,
            Self::BeforeHistory { .. } => ErrorCode::BeforeHistory,
            Self::NonMonotonicTimestamp { .. } => ErrorCode::NonMonotonicTimestamp,
            Self::NonMonotonicTradingDate { .. } => ErrorCode::NonMonotonicTradingDate,
            Self::UnsupportedFeeRule { .. } => ErrorCode::UnsupportedFeeRule,
            Self::InvalidArchive(_) => ErrorCode::InvalidArchive,
            Self::CorruptArchive(_) => ErrorCode::CorruptArchive,
            Self::UnsupportedSchemaVersion { .. } => ErrorCode::UnsupportedSchemaVersion,
            Self::InvalidTimestamp(_) => ErrorCode::InvalidTimestamp,
            Self::InvalidTradingDate(_) => ErrorCode::InvalidTradingDate,
            #[cfg(feature = "download")]
            Self::InvalidManifest(_) => ErrorCode::InvalidManifest,
            #[cfg(feature = "download")]
            Self::ChecksumMismatch { .. } => ErrorCode::ChecksumMismatch,
            #[cfg(feature = "download")]
            Self::Download(_) => ErrorCode::Download,
            Self::Io(_) => ErrorCode::Io,
        }
    }

    #[cfg(any(feature = "download", feature = "update-state"))]
    pub(crate) fn invalid_update_state(msg: impl Into<String>) -> Self {
        Self::InvalidUpdateState(msg.into().into())
    }

    pub(crate) fn corrupt(msg: impl Into<String>) -> Self {
        Self::CorruptArchive(msg.into().into())
    }

    pub(crate) fn invalid_timestamp(msg: impl Into<String>) -> Self {
        Self::InvalidTimestamp(ParseTimestampError(msg.into()))
    }

    pub(crate) fn invalid_trading_date(msg: impl Into<String>) -> Self {
        Self::InvalidTradingDate(ParseDateError(msg.into()))
    }

    #[cfg(feature = "download")]
    pub(crate) fn invalid_manifest(msg: impl Into<String>) -> Self {
        Self::InvalidManifest(msg.into().into())
    }

    #[cfg(feature = "download")]
    pub(crate) fn download(msg: impl Into<String>) -> Self {
        Self::Download(msg.into().into())
    }
}

/// A trading date could not be parsed or represented.
#[derive(Clone, Eq, PartialEq, Debug, Error)]
#[error("{0}")]
pub struct ParseDateError(pub(crate) String);

/// A timestamp could not be parsed or represented.
#[derive(Clone, Eq, PartialEq, Debug, Error)]
#[error("{0}")]
pub struct ParseTimestampError(pub(crate) String);

impl fmt::Display for TemporalQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Date(value) => value.fmt(f),
            Self::Instant(value) => value.fmt(f),
        }
    }
}
impl fmt::Display for VersionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Spec => "spec",
            Self::Fee => "fee",
        })
    }
}

#[cfg(test)]
mod error_code_tests {
    use super::*;

    #[test]
    fn stable_identifiers_and_display() {
        let cases = [
            (ErrorCode::ParseSymbol, "PARSE_SYMBOL"),
            (ErrorCode::UnknownContract, "UNKNOWN_CONTRACT"),
            (ErrorCode::AmbiguousContract, "AMBIGUOUS_CONTRACT"),
            (ErrorCode::InvalidHandle, "INVALID_HANDLE"),
            (ErrorCode::InvalidFeeSlot, "INVALID_FEE_SLOT"),
            (ErrorCode::UnknownProduct, "UNKNOWN_PRODUCT"),
            (ErrorCode::NoVersionAt, "NO_VERSION_AT"),
            (ErrorCode::BeforeHistory, "BEFORE_HISTORY"),
            (ErrorCode::NonMonotonicTimestamp, "NON_MONOTONIC_TIMESTAMP"),
            (
                ErrorCode::NonMonotonicTradingDate,
                "NON_MONOTONIC_TRADING_DATE",
            ),
            (ErrorCode::UnsupportedFeeRule, "UNSUPPORTED_FEE_RULE"),
            (ErrorCode::InvalidArchive, "INVALID_ARCHIVE"),
            (ErrorCode::CorruptArchive, "CORRUPT_ARCHIVE"),
            (
                ErrorCode::UnsupportedSchemaVersion,
                "UNSUPPORTED_SCHEMA_VERSION",
            ),
            (ErrorCode::InvalidTimestamp, "INVALID_TIMESTAMP"),
            (ErrorCode::InvalidTradingDate, "INVALID_TRADING_DATE"),
            (ErrorCode::InvalidManifest, "INVALID_MANIFEST"),
            (ErrorCode::ChecksumMismatch, "CHECKSUM_MISMATCH"),
            (ErrorCode::Download, "DOWNLOAD"),
            (ErrorCode::Io, "IO"),
            (ErrorCode::UnmappedSlot, "UNMAPPED_SLOT"),
            (ErrorCode::InvalidUpdateState, "INVALID_UPDATE_STATE"),
        ];
        for (code, text) in cases {
            assert_eq!(code.as_str(), text);
            assert_eq!(code.to_string(), text);
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn error_categories() {
        let symbol = ContractSymbol::parse("SHFE.cu2701").unwrap();
        let date = TradingDate::parse("2026-01-05").unwrap();
        let at = Timestamp::parse("2026-01-05T00:00:00+08:00").unwrap();
        let cases = [
            (
                FutureMetaError::ParseSymbol(ContractSymbol::parse("bad").unwrap_err()),
                ErrorCode::ParseSymbol,
            ),
            (
                FutureMetaError::UnknownContract(symbol.clone()),
                ErrorCode::UnknownContract,
            ),
            (
                FutureMetaError::AmbiguousContract {
                    symbol: symbol.clone(),
                    candidates: Box::new([]),
                },
                ErrorCode::AmbiguousContract,
            ),
            (
                FutureMetaError::InvalidHandle {
                    handle_token: 0,
                    current_token: 1,
                    contract_id: ContractId::new(1),
                    symbol: None,
                },
                ErrorCode::InvalidHandle,
            ),
            (
                FutureMetaError::InvalidFeeSlot(0),
                ErrorCode::InvalidFeeSlot,
            ),
            (
                FutureMetaError::UnknownProduct(ProductSymbol::parse("SHFE.cu").unwrap()),
                ErrorCode::UnknownProduct,
            ),
            (
                FutureMetaError::NoVersionAt {
                    contract_id: None,
                    symbol: symbol.clone(),
                    when: TemporalQuery::Date(date),
                },
                ErrorCode::NoVersionAt,
            ),
            (
                FutureMetaError::BeforeHistory {
                    requested: TemporalQuery::Date(date),
                    history_start: date,
                    history_start_instant: at,
                },
                ErrorCode::BeforeHistory,
            ),
            (
                FutureMetaError::NonMonotonicTimestamp {
                    previous: at,
                    requested: at,
                },
                ErrorCode::NonMonotonicTimestamp,
            ),
            (
                FutureMetaError::NonMonotonicTradingDate {
                    previous: date,
                    requested: date,
                },
                ErrorCode::NonMonotonicTradingDate,
            ),
            (
                FutureMetaError::UnsupportedFeeRule {
                    contract_id: ContractId::new(1),
                    symbol,
                    leg: FeeLeg::Open,
                    spec: FeeSpec::Unknown { raw_text: None },
                },
                ErrorCode::UnsupportedFeeRule,
            ),
            (
                FutureMetaError::InvalidArchive(InvalidArchiveError::InvalidNumber {
                    contract: ContractId::new(1),
                    field: "buy_margin_percent",
                }),
                ErrorCode::InvalidArchive,
            ),
            (
                FutureMetaError::UnmappedSlot {
                    slot: 0,
                    contract_id: None,
                    symbol: None,
                },
                ErrorCode::UnmappedSlot,
            ),
            #[cfg(any(feature = "download", feature = "update-state"))]
            (
                FutureMetaError::invalid_update_state("bad"),
                ErrorCode::InvalidUpdateState,
            ),
            (FutureMetaError::corrupt("bad"), ErrorCode::CorruptArchive),
            (
                FutureMetaError::UnsupportedSchemaVersion {
                    found: 0,
                    supported: 5,
                },
                ErrorCode::UnsupportedSchemaVersion,
            ),
            (
                FutureMetaError::invalid_timestamp("bad"),
                ErrorCode::InvalidTimestamp,
            ),
            (
                FutureMetaError::invalid_trading_date("bad"),
                ErrorCode::InvalidTradingDate,
            ),
            (
                FutureMetaError::Io(std::io::Error::other("bad")),
                ErrorCode::Io,
            ),
            #[cfg(feature = "download")]
            (
                FutureMetaError::invalid_manifest("bad"),
                ErrorCode::InvalidManifest,
            ),
            #[cfg(feature = "download")]
            (FutureMetaError::download("bad"), ErrorCode::Download),
            #[cfg(feature = "download")]
            (
                FutureMetaError::ChecksumMismatch {
                    path: String::new(),
                    expected: String::new(),
                    actual: String::new(),
                },
                ErrorCode::ChecksumMismatch,
            ),
        ];
        for (error, code) in cases {
            assert_eq!(error.code(), code);
        }
    }
}
