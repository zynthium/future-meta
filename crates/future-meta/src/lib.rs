#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Offline domain model, validation, and Wire v5 encoding for Chinese futures fees, margins,
//! and contract specifications.
//!
//! Query types are exported from the crate root. Archive authoring lives in [`authoring`],
//! and operational validation and coverage live in [`ops`].
//!
//! The archive is not bundled with the crate, so the `download` feature is enabled by
//! default: `load_default` / `Client` fetch, verify, and cache the latest snapshot.
//! Set `default-features = false` for a pure-offline build (plus `features = ["update-state"]`
//! to parse `update-state.json` without HTTP/TLS).
//!
//! ```compile_fail
//! use future_meta::wire;
//! ```
//!
//! ```compile_fail
//! use future_meta::{authoring::Contract, ContractId, ContractSymbol};
//! let _ = Contract {
//!     id: ContractId::new(1),
//!     symbol: ContractSymbol::parse("SHFE.cu2701").unwrap(),
//!     listing_date: None,
//!     expiry_date: None,
//! };
//! ```
//!
//! ```compile_fail
//! use future_meta::Exchange;
//! fn exhaust(ex: Exchange) -> &'static str {
//!     match ex {
//!         Exchange::SHFE
//!         | Exchange::INE
//!         | Exchange::DCE
//!         | Exchange::CZCE
//!         | Exchange::GFEX
//!         | Exchange::CFFEX => "ok",
//!     }
//! }
//! ```

//! ```compile_fail
//! use future_meta::{ContractState, FutureMeta};
//! fn copy_state(state: ContractState) -> ContractState { ContractState { ..state } }
//! ```
//!
//! ```compile_fail
//! use future_meta::{ContractInfo, FutureMeta};
//! fn copy_info(info: ContractInfo) -> ContractInfo { ContractInfo { ..info } }
//! ```
//!
//! ```compile_fail
//! use future_meta::Contract;
//! ```
//!
//! ```compile_fail
//! use future_meta::query;
//! ```
//!
//! ```compile_fail
//! use future_meta::download;
//! ```

#[cfg(feature = "download")]
mod download;
mod error;
mod model;
pub mod ops;
mod query;
mod symbol;
mod time;
mod wire;

#[cfg(feature = "download")]
pub use crate::download::{Client, DownloadConfig, load, load_default};
pub use crate::error::{
    ErrorCode, FutureMetaError, InvalidArchiveError, ParseDateError, ParseSymbolError,
    ParseTimestampError, TemporalQuery, VersionKind,
};
pub use crate::model::{FeeArchive, FeeLeg, FeeSpec, TradingStatus};
pub use crate::query::{
    ContractHandle, ContractInfo, ContractState, ContractTarget, Cursors, FutureMeta,
    PreparedContract, ProductTarget, RebindOutcome, TradingDayCursors, UnmappedSlot,
};
pub use crate::symbol::{ContractId, ContractSymbol, Exchange, NonContractKind, ProductSymbol};
pub use crate::time::{Timestamp, TradingDate};

/// Wire schema version supported by this crate (`5`).
pub const SCHEMA_VERSION: u32 = 5;

/// Crate version exported for diagnostics and compatibility checks.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Common types and entry points for querying immutable snapshots.
pub mod prelude {
    #[cfg(feature = "download")]
    pub use crate::download::{Client, DownloadConfig, load, load_default};
    pub use crate::{
        ContractHandle, ContractId, ContractInfo, ContractState, ContractSymbol, ErrorCode,
        Exchange, FeeLeg, FeeSpec, FutureMeta, FutureMetaError, ProductSymbol, Timestamp,
        TradingDate, TradingStatus,
    };
}

/// Domain records and builders for authoring archives.
pub mod authoring {
    pub use crate::model::{
        Contract, ContractBuilder, ContractFee, ContractFeeBuilder, ContractSpec,
        ContractSpecBuilder, FeeArchive, FeeArchiveBuilder,
    };
}
