//! Shared archive and contract data models.

use serde::{Deserialize, Serialize};

/// Current archive schema version.
pub const SCHEMA_VERSION: u32 = 4;

/// Original materialized format including a separate intraday opening fee.
pub const INTRADAY_SCHEMA_VERSION: u32 = 3;

/// Archive version with specifications but no separate intraday opening fee.
pub const SPEC_SCHEMA_VERSION: u32 = 2;

/// Legacy archive version that stores only one static specification per contract.
pub const LEGACY_SCHEMA_VERSION: u32 = 1;

/// Published artifact manifest metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Schema version used by the artifact.
    pub schema_version: u32,
    /// Logical data version for cache invalidation.
    pub data_version: String,
    /// Generation timestamp.
    pub generated_at: String,
    /// Earliest date covered by the artifact.
    pub history_start: String,
    /// Latest date covered by the artifact.
    pub history_end: String,
    /// Latest approved fee-rule effective timestamp, when provided by the
    /// publisher. Older manifests omit this field.
    #[serde(default)]
    pub fee_effective_from: Option<String>,
    /// Artifact path or URL.
    pub artifact: String,
    /// SHA-256 checksum of the artifact bytes.
    pub sha256: String,
    /// Artifact size in bytes.
    pub size: u64,
    /// Alternate artifact URLs.
    pub mirrors: Vec<String>,
}

/// Version 1 fee archive payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeArchiveV1 {
    /// Schema version used by this archive.
    pub schema_version: u32,
    /// Generation timestamp.
    pub generated_at: String,
    /// Earliest date covered by this archive.
    pub history_start: String,
    /// Latest date covered by this archive.
    pub history_end: String,
    /// Contract metadata table.
    pub contracts: Vec<Contract>,
    /// Fee records over time.
    pub fee_versions: Vec<LegacyContractFee>,
}

/// Version 2 fee archive payload with time-versioned contract specifications.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeArchiveV2 {
    /// Schema version used by this archive.
    pub schema_version: u32,
    /// Generation timestamp.
    pub generated_at: String,
    /// Earliest date covered by this archive.
    pub history_start: String,
    /// Latest date covered by this archive.
    pub history_end: String,
    /// Contract metadata table containing the latest known specification.
    pub contracts: Vec<Contract>,
    /// Contract lot/tick specifications over time.
    pub contract_spec_versions: Vec<ContractSpecVersion>,
    /// Fee records over time.
    pub fee_versions: Vec<LegacyContractFee>,
}

/// Materialized query payload including intraday opening fees.
///
/// The type and fields are retained from schema 3. Schema 4 uses private compact
/// wire records and expands them back into this model when decoded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeArchiveV3 {
    /// Schema version used by this archive.
    pub schema_version: u32,
    /// Generation timestamp.
    pub generated_at: String,
    /// Earliest date covered by this archive.
    pub history_start: String,
    /// Latest date covered by this archive.
    pub history_end: String,
    /// Contract metadata table containing the latest known specification.
    pub contracts: Vec<Contract>,
    /// Contract lot/tick specifications over time.
    pub contract_spec_versions: Vec<ContractSpecVersion>,
    /// Fee records over time.
    pub fee_versions: Vec<ContractFee>,
}

impl From<FeeArchiveV1> for FeeArchiveV3 {
    fn from(archive: FeeArchiveV1) -> Self {
        let contract_spec_versions = archive
            .contracts
            .iter()
            .map(|contract| ContractSpecVersion {
                contract_id: contract.id,
                lot_size: contract.lot_size,
                tick_size: contract.tick_size,
                valid_from: archive.history_start.clone(),
                valid_to: None,
            })
            .collect();
        Self {
            schema_version: SCHEMA_VERSION,
            generated_at: archive.generated_at,
            history_start: archive.history_start,
            history_end: archive.history_end,
            contracts: archive.contracts,
            contract_spec_versions,
            fee_versions: archive.fee_versions.into_iter().map(Into::into).collect(),
        }
    }
}

/// Futures contract metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contract {
    /// Stable numeric id inside the archive.
    pub id: u32,
    /// TqSdk-style contract symbol.
    pub symbol: String,
    /// Listing date when known.
    pub listing_date: Option<String>,
    /// Expiry date when known.
    pub expiry_date: Option<String>,
    /// Number of units per lot.
    pub lot_size: f64,
    /// Minimum price tick.
    pub tick_size: f64,
    /// Whether the contract is currently active.
    pub active: bool,
}

impl Contract {
    /// Monetary value of one minimum price movement for one lot.
    ///
    /// This value is derived from contract metadata and is therefore not
    /// stored separately in the archive.
    #[must_use]
    #[inline]
    pub const fn tick_value(&self) -> f64 {
        self.lot_size * self.tick_size
    }
}

/// Lot and tick specification for one contract over a validity interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractSpecVersion {
    /// Contract id from the contract table.
    pub contract_id: u32,
    /// Number of units per lot.
    pub lot_size: f64,
    /// Minimum price tick.
    pub tick_size: f64,
    /// Inclusive first timestamp this specification is valid.
    pub valid_from: String,
    /// Exclusive end timestamp; `None` means open-ended/current.
    pub valid_to: Option<String>,
}

impl ContractSpecVersion {
    /// Monetary value of one minimum price movement for one lot.
    #[must_use]
    #[inline]
    pub const fn tick_value(&self) -> f64 {
        self.lot_size * self.tick_size
    }
}

/// Fee row in schema 1 and 2 archives, retained for binary compatibility.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LegacyContractFee {
    /// Contract id from the contract table.
    pub contract_id: u32,
    /// Hash identifying the normalized fee rule.
    pub rule_hash: String,
    /// Long-side margin rate when known.
    pub buy_margin_rate: Option<f64>,
    /// Short-side margin rate when known.
    pub sell_margin_rate: Option<f64>,
    /// Open position fee.
    pub open_fee: FeeSpec,
    /// Close yesterday position fee.
    pub close_yesterday_fee: FeeSpec,
    /// Close today position fee.
    pub close_today_fee: FeeSpec,
    /// Trading status reported by the source.
    pub trading_status: TradingStatus,
    /// Whether this record refers to the main contract.
    pub is_main_contract: bool,
    /// Source update timestamp when provided.
    pub source_updated_at: Option<String>,
    /// Inclusive first date this rule is valid.
    pub valid_from: String,
    /// Exclusive end date this rule is valid; `None` means open-ended/current.
    pub valid_to: Option<String>,
}

/// Fee rule for a contract over a validity interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractFee {
    /// Contract id from the contract table.
    pub contract_id: u32,
    /// Hash identifying the normalized fee rule.
    pub rule_hash: String,
    /// Long-side margin rate when known.
    pub buy_margin_rate: Option<f64>,
    /// Short-side margin rate when known.
    pub sell_margin_rate: Option<f64>,
    /// Open position fee.
    pub open_fee: FeeSpec,
    /// Close yesterday position fee.
    pub close_yesterday_fee: FeeSpec,
    /// Close today position fee.
    pub close_today_fee: FeeSpec,
    /// Intraday opening fee; `None` means the source did not publish it.
    pub intraday_open_fee: Option<FeeSpec>,
    /// Trading status reported by the source.
    pub trading_status: TradingStatus,
    /// Whether this record refers to the main contract.
    pub is_main_contract: bool,
    /// Source update timestamp when provided.
    pub source_updated_at: Option<String>,
    /// Inclusive first date this rule is valid.
    pub valid_from: String,
    /// Exclusive end date this rule is valid; `None` means open-ended/current.
    pub valid_to: Option<String>,
}

/// Trading availability status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TradingStatus {
    /// The contract is trading.
    Trading,
    /// The contract is not trading.
    NotTrading,
    /// The source did not provide a known status.
    Unknown,
}

/// Parsed fee specification with original text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeSpec {
    /// Parsed fee unit.
    pub kind: FeeKind,
    /// Parsed numeric value when available.
    pub value: Option<f64>,
    /// Trimmed source text when meaningful.
    pub raw_text: Option<String>,
}

/// Supported fee units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum FeeKind {
    /// Fixed CNY amount per lot.
    CnyPerLot,
    /// Turnover rate expressed per ten thousand.
    TurnoverRatePerTenThousand,
    /// Explicitly zero fee.
    Zero,
    /// Unknown or unsupported fee text.
    Unknown,
}

impl From<LegacyContractFee> for ContractFee {
    fn from(row: LegacyContractFee) -> Self {
        Self {
            contract_id: row.contract_id,
            rule_hash: row.rule_hash,
            buy_margin_rate: row.buy_margin_rate,
            sell_margin_rate: row.sell_margin_rate,
            open_fee: row.open_fee,
            close_yesterday_fee: row.close_yesterday_fee,
            close_today_fee: row.close_today_fee,
            trading_status: row.trading_status,
            is_main_contract: row.is_main_contract,
            source_updated_at: row.source_updated_at,
            valid_from: row.valid_from,
            valid_to: row.valid_to,
            intraday_open_fee: None,
        }
    }
}

impl From<FeeArchiveV2> for FeeArchiveV3 {
    fn from(archive: FeeArchiveV2) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            generated_at: archive.generated_at,
            history_start: archive.history_start,
            history_end: archive.history_end,
            contracts: archive.contracts,
            contract_spec_versions: archive.contract_spec_versions,
            fee_versions: archive.fee_versions.into_iter().map(Into::into).collect(),
        }
    }
}
