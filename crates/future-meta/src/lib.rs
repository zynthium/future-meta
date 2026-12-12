//! Shared data types and high-performance client APIs for future-meta.
//!
//! The usual starting point is [`FutureMeta`]: build it from a decoded
//! archive (or, with the `download` feature, from the published manifest)
//! and query fee rules as of a trading day or timestamp.
//!
//! ```rust
//! use future_meta::model::{Contract, FeeArchiveV1, FeeKind, FeeSpec, TradingStatus};
//! use future_meta::{FutureMeta, LegacyContractFee};
//!
//! let fee = FeeSpec {
//!     kind: FeeKind::CnyPerLot,
//!     value: Some(0.1),
//!     raw_text: None,
//! };
//! let archive = FeeArchiveV1 {
//!     schema_version: future_meta::LEGACY_SCHEMA_VERSION,
//!     generated_at: "2026-06-04T12:00:00+08:00".to_owned(),
//!     history_start: "2026-06-04T12:00:00+08:00".to_owned(),
//!     history_end: "2026-06-04T12:00:00+08:00".to_owned(),
//!     contracts: vec![Contract {
//!         id: 1,
//!         symbol: "SHFE.cu2601".to_owned(),
//!         listing_date: None,
//!         expiry_date: None,
//!         lot_size: 5.0,
//!         tick_size: 10.0,
//!         active: true,
//!     }],
//!     fee_versions: vec![LegacyContractFee {
//!         contract_id: 1,
//!         rule_hash: "abc".to_owned(),
//!         buy_margin_rate: Some(12.0),
//!         sell_margin_rate: Some(12.0),
//!         open_fee: fee.clone(),
//!         close_yesterday_fee: fee.clone(),
//!         close_today_fee: fee,
//!         trading_status: TradingStatus::Trading,
//!         is_main_contract: true,
//!         source_updated_at: None,
//!         valid_from: "2026-06-04T12:00:00+08:00".to_owned(),
//!         valid_to: None,
//!     }],
//! };
//!
//! let meta = FutureMeta::from_archive(archive).unwrap();
//! let fee = meta
//!     .contract_fee_asof("SHFE.cu2601", "2026-06-04T12:00:00+08:00")
//!     .unwrap();
//! assert_eq!(fee.open_fee.value, Some(0.1));
//! ```

pub mod archive;
mod compact_archive;
#[cfg(feature = "download")]
pub mod download;
pub mod error;
#[allow(dead_code)]
pub(crate) mod fee;
pub mod model;
pub mod query;
pub mod symbol;

pub use crate::archive::{ArchivePayload, decode_archive_bytes, encode_archive_bytes, sha256_hex};
#[cfg(feature = "download")]
pub use crate::download::{DownloadClient, DownloadConfig, load_or_fetch};
pub use crate::error::{AsOfError, FutureMetaError};
pub use crate::model::{
    Contract, ContractFee, ContractSpecVersion, FeeArchiveV1, FeeArchiveV2, FeeArchiveV3, FeeKind,
    FeeSpec, INTRADAY_SCHEMA_VERSION, LEGACY_SCHEMA_VERSION, LegacyContractFee, Manifest,
    SCHEMA_VERSION, SPEC_SCHEMA_VERSION, TradingStatus,
};
pub use crate::query::{
    ContractHandle, FutureMeta, PreparedFee, PreparedFeeBook, PreparedFeeCursors, TradingDayMeta,
};
pub use crate::symbol::{
    ParsedSymbol, SymbolKind, derive_underlying_symbol, normalize_futures_symbol, parse_symbol,
};
/// Trading-date type used by the `*_on` and trading-day query APIs.
pub use time::Date;
/// Timestamp type used by the `*_at` query APIs.
pub use time::OffsetDateTime;

/// Crate version exported for clients and compatibility checks.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
