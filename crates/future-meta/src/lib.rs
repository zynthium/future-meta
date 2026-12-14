#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Offline domain model, validation, and Wire v5 encoding for Chinese futures fees, margins,
//! and contract specifications.
//!
//! All internal modules are private; public types and error enums are exported directly from the
//! crate root.
//!
//! ```compile_fail
//! use future_meta::wire;
//! ```
//!
//! ```compile_fail
//! use future_meta::{Contract, ContractId, ContractSymbol};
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
mod query;
mod symbol;
mod time;
mod wire;

#[cfg(feature = "download")]
pub use crate::download::{Client, DownloadConfig, load};
pub use crate::error::{
    FutureMetaError, InvalidArchiveError, ParseDateError, ParseSymbolError, ParseTimestampError,
    TemporalQuery, VersionKind,
};
pub use crate::model::{
    Contract, ContractBuilder, ContractFee, ContractFeeBuilder, ContractSpec, ContractSpecBuilder,
    FeeArchive, FeeArchiveBuilder, FeeLeg, FeeSpec, TradingStatus,
};
pub use crate::query::{ContractHandle, FeeCursors, FutureMeta, PreparedFee, TradingDayCursors};
pub use crate::symbol::{ContractId, ContractSymbol, Exchange, NonContractKind, ProductSymbol};
pub use crate::time::{Timestamp, TradingDate};

/// Wire schema version supported by this crate (`5`).
pub const SCHEMA_VERSION: u32 = 5;

/// Crate version exported for diagnostics and compatibility checks.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
