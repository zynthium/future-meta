//! Indexed read-only query engine, batch coefficient compiler, and owned `Cursors` state machine.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{FutureMetaError, TemporalQuery};
use crate::model::{
    Contract, ContractFee, ContractSpec, FeeArchive, FeeLeg, FeeSpec, TradingStatus,
};
use crate::symbol::{ContractId, ContractSymbol, Exchange, ProductSymbol};
use crate::time::{Timestamp, TradingDate};

static NEXT_HANDLE_TOKEN: AtomicU64 = AtomicU64::new(1);

fn alloc_handle_token() -> u64 {
    NEXT_HANDLE_TOKEN.fetch_add(1, Ordering::Relaxed)
}

const fn exchange_idx(exchange: Exchange) -> usize {
    match exchange {
        Exchange::SHFE => 0,
        Exchange::INE => 1,
        Exchange::DCE => 2,
        Exchange::CZCE => 3,
        Exchange::GFEX => 4,
        Exchange::CFFEX => 5,
    }
}

/// Snapshot-scoped handle bound to a single resolved contract identity.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ContractHandle {
    token: u64,
    index: usize,
    contract_id: ContractId,
}

impl ContractHandle {
    /// Permanent [`ContractId`] referenced by this handle.
    #[must_use]
    pub const fn contract_id(self) -> ContractId {
        self.contract_id
    }
}

mod private {
    use super::{ContractHandle, FutureMetaError, ProductSymbol};

    pub trait Sealed {
        fn handle(&self) -> Option<ContractHandle> {
            None
        }
        fn symbol(&self) -> &str {
            unreachable!("handle target")
        }
    }

    pub trait ProductSealed {
        fn product(self) -> Result<ProductSymbol, FutureMetaError>;
    }
}

/// A snapshot handle or concrete contract symbol accepted by contract queries.
/// Implemented only for handles, borrowed handles, and borrowed string or symbol values.
pub trait ContractTarget: private::Sealed + Copy {}

/// A product symbol or borrowed string accepted by product queries.
pub trait ProductTarget: private::Sealed + private::ProductSealed {}

impl private::Sealed for &ProductSymbol {}

impl private::Sealed for ContractHandle {
    fn handle(&self) -> Option<ContractHandle> {
        Some(*self)
    }
}
impl ContractTarget for ContractHandle {}
impl private::Sealed for &ContractHandle {
    fn handle(&self) -> Option<ContractHandle> {
        Some(**self)
    }
}
impl ContractTarget for &ContractHandle {}
impl private::Sealed for &str {
    fn symbol(&self) -> &str {
        self
    }
}
impl ContractTarget for &str {}
impl private::Sealed for &String {
    fn symbol(&self) -> &str {
        self.as_ref()
    }
}
impl ContractTarget for &String {}
impl private::Sealed for &ContractSymbol {
    fn symbol(&self) -> &str {
        self.as_ref()
    }
}
impl ContractTarget for &ContractSymbol {}
impl private::ProductSealed for &str {
    fn product(self) -> Result<ProductSymbol, FutureMetaError> {
        Ok(ProductSymbol::parse(self)?)
    }
}
impl ProductTarget for &str {}
impl private::ProductSealed for &String {
    fn product(self) -> Result<ProductSymbol, FutureMetaError> {
        Ok(ProductSymbol::parse(self)?)
    }
}
impl ProductTarget for &String {}
impl private::ProductSealed for &ProductSymbol {
    fn product(self) -> Result<ProductSymbol, FutureMetaError> {
        Ok(self.clone())
    }
}
impl ProductTarget for &ProductSymbol {}
impl private::Sealed for ProductSymbol {}
impl private::ProductSealed for ProductSymbol {
    fn product(self) -> Result<ProductSymbol, FutureMetaError> {
        Ok(self)
    }
}
impl ProductTarget for ProductSymbol {}

/// Static contract identity and lifecycle metadata independent of any fee or specification version.
///
/// Derived `PartialEq`, `Eq`, and `Hash` include `handle` (which carries a snapshot-scoped token),
/// so metadata from two different snapshots compares unequal even for the same contract;
/// compare `contract_id` or business fields across snapshots.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContractInfo {
    /// Permanent unique contract identity.
    pub contract_id: ContractId,
    /// Snapshot-scoped handle bound to this contract identity.
    pub handle: ContractHandle,
    /// Canonical `EXCHANGE.local` concrete futures symbol.
    pub symbol: ContractSymbol,
    /// First tradable exchange trading date when known.
    pub listing_date: Option<TradingDate>,
    /// Last tradable exchange trading date when known.
    pub expiry_date: Option<TradingDate>,
}

impl ContractInfo {
    /// Owning exchange.
    #[must_use]
    pub fn exchange(&self) -> Exchange {
        self.symbol.exchange()
    }

    /// Product shared by ordinary and monthly-average contracts.
    #[must_use]
    pub fn product(&self) -> ProductSymbol {
        self.symbol.product()
    }

    /// Whether this symbol is a DCE monthly-average (`F`) futures contract.
    #[must_use]
    pub fn is_monthly_average(&self) -> bool {
        self.symbol.is_monthly_average()
    }

    /// Boundary-only lifecycle check: `None` leaves that end unbounded and only excludes dates
    /// outside known `[listing_date, expiry_date]` bounds.
    #[must_use]
    pub fn is_active_on(&self, date: TradingDate) -> bool {
        self.listing_date.is_none_or(|l| date >= l) && self.expiry_date.is_none_or(|e| date <= e)
    }
}

fn contract_info(handle: ContractHandle, contract: &Contract) -> ContractInfo {
    ContractInfo {
        contract_id: contract.id,
        handle,
        symbol: contract.symbol.clone(),
        listing_date: contract.listing_date,
        expiry_date: contract.expiry_date,
    }
}

/// Owned contract state at a joint fee and specification interval.
///
/// Derived `PartialEq` includes `handle` (which carries a snapshot-scoped token),
/// so states from two different snapshots compare unequal even for the same contract
/// and date; compare business fields or [`PreparedContract`] across snapshots.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct ContractState {
    /// Contract id.
    pub contract_id: ContractId,
    /// Handle.
    pub handle: ContractHandle,
    /// Symbol.
    pub symbol: ContractSymbol,
    /// Trading status.
    pub trading_status: TradingStatus,
    /// Listing date.
    pub listing_date: Option<TradingDate>,
    /// Expiry date.
    pub expiry_date: Option<TradingDate>,
    /// Lot size.
    pub lot_size: f64,
    /// Tick size.
    pub tick_size: f64,
    /// Buy margin percent.
    pub buy_margin_percent: f64,
    /// Sell margin percent.
    pub sell_margin_percent: f64,
    /// Open fee.
    pub open_fee: FeeSpec,
    /// Close yesterday fee.
    pub close_yesterday_fee: FeeSpec,
    /// Close today fee.
    pub close_today_fee: FeeSpec,
    /// Intraday open fee.
    pub intraday_open_fee: Option<FeeSpec>,
    /// Trading date from.
    pub trading_date_from: TradingDate,
    /// Trading date to.
    pub trading_date_to: Option<TradingDate>,
    /// Effective from.
    pub effective_from: Timestamp,
    /// Effective to.
    pub effective_to: Option<Timestamp>,
}

/// Normalize IEEE 754 `-0.0` to `+0.0` so `FeeSpec::Zero` (and zero-lot calculations)
/// always return positive zero regardless of operand signs.
#[inline]
fn pos_zero(x: f64) -> f64 {
    x + 0.0
}

impl ContractState {
    /// Owning exchange.
    #[must_use]
    pub fn exchange(&self) -> Exchange {
        self.symbol.exchange()
    }
    /// Product shared by ordinary and monthly-average contracts.
    #[must_use]
    pub fn product(&self) -> ProductSymbol {
        self.symbol.product()
    }
    /// Value of one tick per lot.
    #[must_use]
    pub const fn tick_value(&self) -> f64 {
        self.lot_size * self.tick_size
    }
    /// Buy margin decimal ratio.
    #[must_use]
    pub const fn buy_margin_ratio(&self) -> f64 {
        self.buy_margin_percent / 100.0
    }
    /// Sell margin decimal ratio.
    #[must_use]
    pub const fn sell_margin_ratio(&self) -> f64 {
        self.sell_margin_percent / 100.0
    }
    /// Buy margin amount.
    #[must_use]
    pub fn buy_margin_amount(&self, price: f64, lots: f64) -> f64 {
        lots * price * self.lot_size * self.buy_margin_ratio()
    }
    /// Sell margin amount.
    #[must_use]
    pub fn sell_margin_amount(&self, price: f64, lots: f64) -> f64 {
        lots * price * self.lot_size * self.sell_margin_ratio()
    }
    fn amount(
        &self,
        leg: FeeLeg,
        spec: &FeeSpec,
        price: f64,
        lots: f64,
    ) -> Result<f64, FutureMetaError> {
        let (fixed, rate) =
            compile_leg_values(self.contract_id, &self.symbol, self.lot_size, leg, spec)?;
        Ok(pos_zero(lots * (fixed + rate * price)))
    }
    /// Compute the open fee.
    /// # Errors
    /// Returns `UnsupportedFeeRule` for an unknown fee.
    pub fn open_amount(&self, price: f64, lots: f64) -> Result<f64, FutureMetaError> {
        self.amount(FeeLeg::Open, &self.open_fee, price, lots)
    }
    /// Compute the close yesterday fee.
    /// # Errors
    /// Returns `UnsupportedFeeRule` for an unknown fee.
    pub fn close_yesterday_amount(&self, price: f64, lots: f64) -> Result<f64, FutureMetaError> {
        self.amount(
            FeeLeg::CloseYesterday,
            &self.close_yesterday_fee,
            price,
            lots,
        )
    }
    /// Compute the close today fee.
    /// # Errors
    /// Returns `UnsupportedFeeRule` for an unknown fee.
    pub fn close_today_amount(&self, price: f64, lots: f64) -> Result<f64, FutureMetaError> {
        self.amount(FeeLeg::CloseToday, &self.close_today_fee, price, lots)
    }
    /// Separately published intraday fee.
    /// # Errors
    /// Returns `UnsupportedFeeRule` for an unknown fee.
    pub fn intraday_open_amount(
        &self,
        price: f64,
        lots: f64,
    ) -> Result<Option<f64>, FutureMetaError> {
        self.intraday_open_fee
            .as_ref()
            .map(|spec| self.amount(FeeLeg::IntradayOpen, spec, price, lots))
            .transpose()
    }
    /// Intraday fee with ordinary opening fee as fallback.
    /// # Errors
    /// Returns `UnsupportedFeeRule` for an unknown applicable fee.
    pub fn effective_intraday_open_amount(
        &self,
        price: f64,
        lots: f64,
    ) -> Result<f64, FutureMetaError> {
        match self.intraday_open_amount(price, lots)? {
            Some(v) => Ok(v),
            None => self.open_amount(price, lots),
        }
    }
    /// Compile all fee legs for repeated arithmetic.
    /// # Errors
    /// Returns `UnsupportedFeeRule` for any unknown fee leg.
    pub fn prepare(&self) -> Result<PreparedContract, FutureMetaError> {
        let (o, or) = compile_leg_values(
            self.contract_id,
            &self.symbol,
            self.lot_size,
            FeeLeg::Open,
            &self.open_fee,
        )?;
        let (cy, cyr) = compile_leg_values(
            self.contract_id,
            &self.symbol,
            self.lot_size,
            FeeLeg::CloseYesterday,
            &self.close_yesterday_fee,
        )?;
        let (ct, ctr) = compile_leg_values(
            self.contract_id,
            &self.symbol,
            self.lot_size,
            FeeLeg::CloseToday,
            &self.close_today_fee,
        )?;
        let intraday_open = self
            .intraday_open_fee
            .as_ref()
            .map(|s| {
                compile_leg_values(
                    self.contract_id,
                    &self.symbol,
                    self.lot_size,
                    FeeLeg::IntradayOpen,
                    s,
                )
            })
            .transpose()?;
        Ok(PreparedContract {
            contract_id: self.contract_id,
            lot_size: self.lot_size,
            tick_size: self.tick_size,
            buy_margin_ratio: self.buy_margin_ratio(),
            sell_margin_ratio: self.sell_margin_ratio(),
            trading_status: self.trading_status,
            open_fixed_per_lot: o,
            open_price_rate: or,
            close_yesterday_fixed_per_lot: cy,
            close_yesterday_price_rate: cyr,
            close_today_fixed_per_lot: ct,
            close_today_price_rate: ctr,
            intraday_open,
        })
    }
}
fn contract_state(
    handle: ContractHandle,
    contract: &Contract,
    fee: &ContractFee,
    spec: &ContractSpec,
) -> ContractState {
    ContractState {
        contract_id: contract.id,
        handle,
        symbol: contract.symbol.clone(),
        trading_status: fee.trading_status,
        listing_date: contract.listing_date,
        expiry_date: contract.expiry_date,
        lot_size: spec.lot_size,
        tick_size: spec.tick_size,
        buy_margin_percent: fee.buy_margin_percent.expect("validated margin"),
        sell_margin_percent: fee.sell_margin_percent.expect("validated margin"),
        open_fee: fee.open_fee.clone(),
        close_yesterday_fee: fee.close_yesterday_fee.clone(),
        close_today_fee: fee.close_today_fee.clone(),
        intraday_open_fee: fee.intraday_open_fee.clone(),
        trading_date_from: fee.trading_date.max(spec.trading_date),
        trading_date_to: min_opt_date(fee.trading_date_to, spec.trading_date_to),
        effective_from: fee.effective_from.max(spec.effective_from),
        effective_to: min_opt_ts(fee.effective_to, spec.effective_to),
    }
}

/// Owned, pre-compiled numeric fee, margin, and specification snapshot ready for tick-level arithmetic.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct PreparedContract {
    contract_id: ContractId,
    lot_size: f64,
    tick_size: f64,
    buy_margin_ratio: f64,
    sell_margin_ratio: f64,
    trading_status: TradingStatus,
    open_fixed_per_lot: f64,
    open_price_rate: f64,
    close_yesterday_fixed_per_lot: f64,
    close_yesterday_price_rate: f64,
    close_today_fixed_per_lot: f64,
    close_today_price_rate: f64,
    intraday_open: Option<(f64, f64)>,
}

impl PreparedContract {
    /// Permanent contract identity.
    #[must_use]
    pub const fn contract_id(&self) -> ContractId {
        self.contract_id
    }

    /// Contract lot multiplier in effect for this fee snapshot.
    #[must_use]
    #[inline]
    pub const fn lot_size(&self) -> f64 {
        self.lot_size
    }

    /// Minimum price increment for this snapshot.
    #[must_use]
    #[inline]
    pub const fn tick_size(&self) -> f64 {
        self.tick_size
    }

    /// Price value per minimum tick for one contract.
    #[must_use]
    #[inline]
    pub const fn tick_value(&self) -> f64 {
        self.lot_size * self.tick_size
    }

    /// Official trading status for this snapshot.
    #[must_use]
    #[inline]
    pub const fn trading_status(&self) -> TradingStatus {
        self.trading_status
    }

    /// Buy margin as a decimal ratio in `0.0..=1.0` (for example, `0.08` for 8%).
    /// Unlike [`ContractState::buy_margin_percent`], this is not a percentage in `0.0..=100.0`.
    #[must_use]
    #[inline]
    pub const fn buy_margin_ratio(&self) -> f64 {
        self.buy_margin_ratio
    }

    /// Sell margin as a decimal ratio in `0.0..=1.0` (for example, `0.08` for 8%).
    /// Unlike [`ContractState::sell_margin_percent`], this is not a percentage in `0.0..=100.0`.
    #[must_use]
    #[inline]
    pub const fn sell_margin_ratio(&self) -> f64 {
        self.sell_margin_ratio
    }

    /// Estimated buy margin amount for `lots` contracts at `price`.
    #[must_use]
    #[inline]
    pub fn buy_margin_amount(&self, price: f64, lots: f64) -> f64 {
        lots * price * self.lot_size * self.buy_margin_ratio
    }

    /// Estimated sell margin amount for `lots` contracts at `price`.
    #[must_use]
    #[inline]
    pub fn sell_margin_amount(&self, price: f64, lots: f64) -> f64 {
        lots * price * self.lot_size * self.sell_margin_ratio
    }

    /// Transaction fee amount for opening `lots` contracts at `price`.
    #[must_use]
    #[inline]
    pub fn open_amount(&self, price: f64, lots: f64) -> f64 {
        pos_zero(lots * (self.open_fixed_per_lot + self.open_price_rate * price))
    }

    /// Transaction fee amount for closing `lots` historical/yesterday contracts at `price`.
    #[must_use]
    #[inline]
    pub fn close_yesterday_amount(&self, price: f64, lots: f64) -> f64 {
        pos_zero(
            lots * (self.close_yesterday_fixed_per_lot + self.close_yesterday_price_rate * price),
        )
    }

    /// Transaction fee amount for closing `lots` intraday/today contracts at `price`.
    #[must_use]
    #[inline]
    pub fn close_today_amount(&self, price: f64, lots: f64) -> f64 {
        pos_zero(lots * (self.close_today_fixed_per_lot + self.close_today_price_rate * price))
    }

    /// Separately published intraday open fee (`Some(0.0)` for known zero).
    /// This replaces, rather than adds to, the ordinary open fee. `None` means callers
    /// should use the ordinary open fee; [`Self::effective_intraday_open_amount`] does so.
    #[must_use]
    #[inline]
    pub fn intraday_open_amount(&self, price: f64, lots: f64) -> Option<f64> {
        self.intraday_open.map(|(fixed_per_lot, price_rate)| {
            pos_zero(lots * (fixed_per_lot + price_rate * price))
        })
    }
    /// Intraday open fee, falling back to the ordinary open fee when not separately published.
    /// A separately published intraday fee replaces, rather than adds to, the ordinary fee.
    #[must_use]
    #[inline]
    pub fn effective_intraday_open_amount(&self, price: f64, lots: f64) -> f64 {
        self.intraday_open_amount(price, lots)
            .unwrap_or_else(|| self.open_amount(price, lots))
    }
}

trait TimedVersion {
    fn trading_date_days(&self) -> i32;
    fn trading_date_to_days(&self) -> i32;
    fn effective_from_nanos(&self) -> i64;
    fn effective_to_nanos(&self) -> i64;
    fn has_end(&self) -> bool;
}

#[derive(Copy, Clone, Debug)]
struct VersionKey {
    effective_from_nanos: i64,
    effective_to_nanos: i64,
    trading_date: TradingDate,
    trading_date_to: Option<TradingDate>,
    has_end: bool,
}

impl VersionKey {
    fn from_spec(s: &ContractSpec) -> Self {
        Self {
            effective_from_nanos: s.effective_from.unix_nanos(),
            effective_to_nanos: s.effective_to.map_or(0, Timestamp::unix_nanos),
            trading_date: s.trading_date,
            trading_date_to: s.trading_date_to,
            has_end: s.effective_to.is_some(),
        }
    }

    fn from_fee(f: &ContractFee) -> Self {
        Self {
            effective_from_nanos: f.effective_from.unix_nanos(),
            effective_to_nanos: f.effective_to.map_or(0, Timestamp::unix_nanos),
            trading_date: f.trading_date,
            trading_date_to: f.trading_date_to,
            has_end: f.effective_to.is_some(),
        }
    }
}

impl TimedVersion for VersionKey {
    #[inline]
    fn trading_date_days(&self) -> i32 {
        self.trading_date.epoch_days()
    }

    #[inline]
    fn trading_date_to_days(&self) -> i32 {
        self.trading_date_to.map_or(0, TradingDate::epoch_days)
    }

    #[inline]
    fn effective_from_nanos(&self) -> i64 {
        self.effective_from_nanos
    }

    #[inline]
    fn effective_to_nanos(&self) -> i64 {
        self.effective_to_nanos
    }

    #[inline]
    fn has_end(&self) -> bool {
        self.has_end
    }
}

#[inline]
fn find_on<T: TimedVersion>(versions: &[T], date: TradingDate) -> Option<usize> {
    let d = date.epoch_days();
    if versions.is_empty() {
        return None;
    }
    if versions.len() == 1 {
        let v = &versions[0];
        return (v.trading_date_days() <= d && (!v.has_end() || d < v.trading_date_to_days()))
            .then_some(0);
    }
    let pos = versions.partition_point(|v| v.trading_date_days() <= d);
    if pos == 0 {
        return None;
    }
    let idx = pos - 1;
    let v = &versions[idx];
    (!v.has_end() || d < v.trading_date_to_days()).then_some(idx)
}

#[inline]
fn find_at<T: TimedVersion>(versions: &[T], at: Timestamp) -> Option<usize> {
    let ns = at.unix_nanos();
    if versions.is_empty() {
        return None;
    }
    if versions.len() == 1 {
        let v = &versions[0];
        return (v.effective_from_nanos() <= ns && (!v.has_end() || ns < v.effective_to_nanos()))
            .then_some(0);
    }
    let pos = versions.partition_point(|v| v.effective_from_nanos() <= ns);
    if pos == 0 {
        return None;
    }
    let idx = pos - 1;
    let v = &versions[idx];
    (!v.has_end() || ns < v.effective_to_nanos()).then_some(idx)
}

#[inline]
fn locate_at<T: TimedVersion>(versions: &[T], at_nanos: i64) -> (Option<usize>, Option<Timestamp>) {
    if versions.is_empty() {
        return (None, None);
    }
    if versions.len() == 1 {
        let v = &versions[0];
        let from = v.effective_from_nanos();
        if at_nanos < from {
            return (None, Some(Timestamp::from_unix_nanos(from)));
        }
        if !v.has_end() {
            return (Some(0), None);
        }
        let to = v.effective_to_nanos();
        if at_nanos < to {
            return (Some(0), Some(Timestamp::from_unix_nanos(to)));
        }
        return (None, None);
    }
    let pos = versions.partition_point(|v| v.effective_from_nanos() <= at_nanos);
    if pos == 0 {
        return (
            None,
            Some(Timestamp::from_unix_nanos(
                versions[0].effective_from_nanos(),
            )),
        );
    }
    let idx = pos - 1;
    let cur = &versions[idx];
    if !cur.has_end() {
        return (Some(idx), None);
    }
    let to = cur.effective_to_nanos();
    if at_nanos < to {
        return (Some(idx), Some(Timestamp::from_unix_nanos(to)));
    }
    let next_start = versions
        .get(pos)
        .map(|n| Timestamp::from_unix_nanos(n.effective_from_nanos()));
    (None, next_start)
}

#[derive(Debug)]
enum SymbolHandles {
    Single(ContractHandle),
    Multi(Vec<ContractHandle>),
}

#[derive(Debug)]
struct Storage {
    archive: FeeArchive,
    archive_sha256: Option<[u8; 32]>,
    handles_by_symbol: HashMap<String, SymbolHandles>,
    handles_by_product: [HashMap<String, Vec<ContractHandle>>; 6],
    spec_keys: Vec<VersionKey>,
    fee_keys: Vec<VersionKey>,
    spec_ranges_by_contract: Vec<(usize, usize)>,
    fee_ranges_by_contract: Vec<(usize, usize)>,
}

/// Thread-safe, zero-copy-clonable synchronous query engine over a validated Schema 5 [`FeeArchive`].
#[derive(Clone, Debug)]
pub struct FutureMeta {
    storage: Arc<Storage>,
    token: u64,
}

impl FutureMeta {
    /// Validate an in-memory [`FeeArchive`] and build its query indexes.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidArchive`] when `archive` violates any Schema 5 invariant.
    pub fn from_archive(archive: FeeArchive) -> Result<Self, FutureMetaError> {
        archive.validate()?;
        Ok(Self::from_validated_archive(archive, None))
    }

    /// Decode Wire v5 bytes, validate once, and build its query indexes.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::UnsupportedSchemaVersion`],
    /// [`FutureMetaError::CorruptArchive`], or [`FutureMetaError::InvalidArchive`].
    pub fn from_encoded_bytes(bytes: &[u8]) -> Result<Self, FutureMetaError> {
        let archive = FeeArchive::decode(bytes)?;
        Ok(Self::from_validated_archive(
            archive,
            Some(crate::wire::sha256_bytes(bytes)),
        ))
    }

    /// Stream-decode a compressed Wire v5 file under the 64 MiB decompression guard, validate once,
    /// and build its query indexes.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::Io`], [`FutureMetaError::UnsupportedSchemaVersion`],
    /// [`FutureMetaError::CorruptArchive`], or [`FutureMetaError::InvalidArchive`].
    pub fn from_encoded_file(path: impl AsRef<Path>) -> Result<Self, FutureMetaError> {
        let file = File::open(path)?;
        Self::from_reader(BufReader::new(file))
    }

    /// Decode a compressed Wire v5 stream, validate it, and build query indexes.
    ///
    /// # Errors
    /// Returns the same framing, schema, and validation errors as [`FeeArchive::decode_reader`].
    pub fn from_reader<R: std::io::Read>(reader: R) -> Result<Self, FutureMetaError> {
        let (archive, sha) = crate::wire::decode_reader_with_sha256(reader)?;
        Ok(Self::from_validated_archive(archive, Some(sha)))
    }

    fn from_validated_archive(archive: FeeArchive, archive_sha256: Option<[u8; 32]>) -> Self {
        let token = alloc_handle_token();
        let contract_count = archive.contracts.len();

        let mut handles_by_symbol: HashMap<String, SymbolHandles> =
            HashMap::with_capacity(contract_count);
        let mut handles_by_product: [HashMap<String, Vec<ContractHandle>>; 6] =
            std::array::from_fn(|_| HashMap::new());

        for (index, c) in archive.contracts.iter().enumerate() {
            let handle = ContractHandle {
                token,
                index,
                contract_id: c.id,
            };
            match handles_by_symbol.get_mut(c.symbol.as_str()) {
                None => {
                    handles_by_symbol
                        .insert(c.symbol.as_str().to_owned(), SymbolHandles::Single(handle));
                }
                Some(entry) => match entry {
                    SymbolHandles::Single(prev) => {
                        let first = *prev;
                        *entry = SymbolHandles::Multi(vec![first, handle]);
                    }
                    SymbolHandles::Multi(vec) => vec.push(handle),
                },
            }

            let ex_i = exchange_idx(c.symbol.exchange());
            let local = c.symbol.local();
            let plen = local
                .char_indices()
                .find_map(|(i, ch)| ch.is_ascii_digit().then_some(i))
                .unwrap_or(local.len());
            let code = &local[..plen];
            if let Some(bucket) = handles_by_product[ex_i].get_mut(code) {
                bucket.push(handle);
            } else {
                handles_by_product[ex_i].insert(code.to_owned(), vec![handle]);
            }
        }

        for entry in handles_by_symbol.values_mut() {
            if let SymbolHandles::Multi(list) = entry {
                list.sort_by_key(|h| {
                    let c = &archive.contracts[h.index];
                    (c.listing_date, c.expiry_date, c.id)
                });
            }
        }

        let spec_keys: Vec<VersionKey> = archive.specs.iter().map(VersionKey::from_spec).collect();
        let fee_keys: Vec<VersionKey> = archive.fees.iter().map(VersionKey::from_fee).collect();

        let spec_ranges_by_contract =
            build_sorted_ranges(&archive.contracts, &archive.specs, |s| s.contract_id);
        let fee_ranges_by_contract =
            build_sorted_ranges(&archive.contracts, &archive.fees, |f| f.contract_id);

        Self {
            storage: Arc::new(Storage {
                archive,
                archive_sha256,
                handles_by_symbol,
                handles_by_product,
                spec_keys,
                fee_keys,
                spec_ranges_by_contract,
                fee_ranges_by_contract,
            }),
            token,
        }
    }

    /// Resolve a unique concrete contract symbol across the snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::ParseSymbol`] on syntax/non-contract error,
    /// [`FutureMetaError::UnknownContract`] if absent, or
    /// [`FutureMetaError::AmbiguousContract`] when multiple generations share the symbol.
    pub fn resolve(&self, symbol: impl AsRef<str>) -> Result<ContractHandle, FutureMetaError> {
        let raw = symbol.as_ref();
        match self.storage.handles_by_symbol.get(raw) {
            Some(SymbolHandles::Single(handle)) => Ok(*handle),
            Some(SymbolHandles::Multi(list)) => Err(FutureMetaError::AmbiguousContract {
                symbol: self.storage.archive.contracts[list[0].index].symbol.clone(),
                candidates: list
                    .iter()
                    .map(|h| {
                        let c = &self.storage.archive.contracts[h.index];
                        crate::error::ContractCandidate {
                            contract_id: c.id,
                            listing_date: lifecycle_dates(c).0,
                            expiry_date: lifecycle_dates(c).1,
                        }
                    })
                    .collect(),
            }),
            None => {
                let parsed = ContractSymbol::parse(raw)?;
                Err(FutureMetaError::UnknownContract(parsed))
            }
        }
    }

    fn handle_for_id(&self, id: ContractId) -> ContractHandle {
        self.resolve_id(id).expect("validated contract identity")
    }

    /// Resolve a permanent contract ID within this snapshot.
    #[must_use]
    pub fn resolve_id(&self, contract_id: ContractId) -> Option<ContractHandle> {
        self.storage
            .archive
            .contracts
            .binary_search_by_key(&contract_id, |c| c.id)
            .ok()
            .map(|index| ContractHandle {
                token: self.token,
                index,
                contract_id,
            })
    }

    /// Resolve the concrete contract generation active on `date` (`listing_date..=expiry_date`).
    ///
    /// # Errors
    ///
    /// Checks symbol validity (`ParseSymbol` / `UnknownContract`), then `date >= history_start`
    /// (`BeforeHistory`), then matches an active contract lifecycle (`NoVersionAt`).
    pub fn resolve_on(
        &self,
        symbol: impl AsRef<str>,
        date: TradingDate,
    ) -> Result<ContractHandle, FutureMetaError> {
        let raw = symbol.as_ref();
        let Some(entry) = self.storage.handles_by_symbol.get(raw) else {
            let parsed = ContractSymbol::parse(raw)?;
            return Err(FutureMetaError::UnknownContract(parsed));
        };
        self.check_date_lower_bound(date)?;
        match entry {
            SymbolHandles::Single(handle) => {
                if self.storage.archive.contracts[handle.index].is_active_on(date) {
                    return Ok(*handle);
                }
                Err(FutureMetaError::NoVersionAt {
                    contract_id: None,
                    symbol: self.storage.archive.contracts[handle.index].symbol.clone(),
                    when: TemporalQuery::Date(date),
                })
            }
            SymbolHandles::Multi(list) => {
                for &handle in list {
                    if self.storage.archive.contracts[handle.index].is_active_on(date) {
                        return Ok(handle);
                    }
                }
                Err(FutureMetaError::NoVersionAt {
                    contract_id: None,
                    symbol: self.storage.archive.contracts[list[0].index].symbol.clone(),
                    when: TemporalQuery::Date(date),
                })
            }
        }
    }

    /// Retrieve internal contract record for a handle or unique symbol.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`] if `handle` does not belong to this snapshot.
    fn contract_record(&self, target: impl ContractTarget) -> Result<&Contract, FutureMetaError> {
        let handle = match target.handle() {
            Some(handle) => handle,
            None => self.resolve(target.symbol())?,
        };
        self.validate_handle(handle)?;
        Ok(&self.storage.archive.contracts[handle.index])
    }

    /// Query static contract identity and lifecycle metadata without requiring a fee-covered date.
    ///
    /// Works for active, pending-listing (no fee versions yet), `NotTrading`, and expired contracts.
    /// For a multi-generation symbol string, returns [`FutureMetaError::AmbiguousContract`]; pass a
    /// [`ContractHandle`] resolved via [`Self::resolve_on`] or [`Self::resolve_id`] to select a
    /// generation.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`], [`FutureMetaError::ParseSymbol`],
    /// [`FutureMetaError::UnknownContract`], or [`FutureMetaError::AmbiguousContract`].
    pub fn contract(&self, target: impl ContractTarget) -> Result<ContractInfo, FutureMetaError> {
        let handle = match target.handle() {
            Some(handle) => {
                self.validate_handle(handle)?;
                handle
            }
            None => self.resolve(target.symbol())?,
        };
        Ok(contract_info(
            handle,
            &self.storage.archive.contracts[handle.index],
        ))
    }

    /// Return static metadata for all contracts in this snapshot in ascending [`ContractId`] order,
    /// including contracts that are not yet listed, suspended, or expired on any given date.
    #[must_use]
    pub fn contracts(&self) -> Vec<ContractInfo> {
        self.storage
            .archive
            .contracts
            .iter()
            .enumerate()
            .map(|(index, c)| {
                let handle = ContractHandle {
                    token: self.token,
                    index,
                    contract_id: c.id,
                };
                contract_info(handle, c)
            })
            .collect()
    }

    /// Earliest fee trading date retained in the archive.
    #[must_use]
    pub fn history_start(&self) -> TradingDate {
        self.storage.archive.history_start
    }

    /// Latest starting trading date across retained fee versions (NOT an exchange verification date).
    #[must_use]
    pub fn last_fee_change_date(&self) -> TradingDate {
        self.storage.archive.last_fee_change_date
    }

    /// Global lower timestamp boundary for instant queries and `Cursors`.
    #[must_use]
    pub fn history_start_instant(&self) -> Timestamp {
        self.storage.archive.history_start_instant
    }

    /// Archive generation timestamp retaining full subsecond precision.
    #[must_use]
    pub fn generated_at(&self) -> Timestamp {
        self.storage.archive.generated_at
    }

    /// Look up the [`ContractFee`] rule active on `date` for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`], [`FutureMetaError::BeforeHistory`], or
    /// [`FutureMetaError::NoVersionAt`].
    #[inline]
    fn fee_on(
        &self,
        target: impl ContractTarget,
        date: TradingDate,
    ) -> Result<&ContractFee, FutureMetaError> {
        let handle = match target.handle() {
            Some(handle) => handle,
            None => self.resolve_on(target.symbol(), date)?,
        };
        let contract = self.contract_record(handle)?;
        self.check_date_lower_bound(date)?;
        let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
        find_on(&self.storage.fee_keys[start..end], date)
            .map(|local| &self.storage.archive.fees[start + local])
            .ok_or_else(|| FutureMetaError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Date(date),
            })
    }

    /// Look up the [`ContractFee`] version active at instant `at` for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`], [`FutureMetaError::BeforeHistory`], or
    /// [`FutureMetaError::NoVersionAt`].
    #[inline]
    fn fee_at(
        &self,
        target: impl ContractTarget,
        at: Timestamp,
    ) -> Result<&ContractFee, FutureMetaError> {
        let Some(handle) = target.handle() else {
            return self.fee_at_symbol(target.symbol(), at);
        };
        let contract = self.contract_record(handle)?;
        self.check_instant_lower_bound(at)?;
        let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
        find_at(&self.storage.fee_keys[start..end], at)
            .map(|local| &self.storage.archive.fees[start + local])
            .ok_or_else(|| FutureMetaError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Instant(at),
            })
    }

    /// Look up the [`ContractFee`] active at exact instant `at` directly across generations of `symbol`.
    ///
    /// # Errors
    ///
    /// Checks symbol validity (`ParseSymbol` / `UnknownContract`), then `at >= history_start_instant`
    /// (`BeforeHistory`), then searches fee instant intervals across generations (`NoVersionAt`).
    fn fee_at_symbol(
        &self,
        symbol: impl AsRef<str>,
        at: Timestamp,
    ) -> Result<&ContractFee, FutureMetaError> {
        let raw = symbol.as_ref();
        let Some(entry) = self.storage.handles_by_symbol.get(raw) else {
            let parsed = ContractSymbol::parse(raw)?;
            return Err(FutureMetaError::UnknownContract(parsed));
        };
        self.check_instant_lower_bound(at)?;
        match entry {
            SymbolHandles::Single(handle) => {
                let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
                if let Some(local) = find_at(&self.storage.fee_keys[start..end], at) {
                    return Ok(&self.storage.archive.fees[start + local]);
                }
                Err(FutureMetaError::NoVersionAt {
                    contract_id: None,
                    symbol: self.storage.archive.contracts[handle.index].symbol.clone(),
                    when: TemporalQuery::Instant(at),
                })
            }
            SymbolHandles::Multi(list) => {
                for &handle in list {
                    let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
                    if let Some(local) = find_at(&self.storage.fee_keys[start..end], at) {
                        return Ok(&self.storage.archive.fees[start + local]);
                    }
                }
                Err(FutureMetaError::NoVersionAt {
                    contract_id: None,
                    symbol: self.storage.archive.contracts[list[0].index].symbol.clone(),
                    when: TemporalQuery::Instant(at),
                })
            }
        }
    }

    /// Look up the [`ContractSpec`] version active at instant `at` for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`], [`FutureMetaError::BeforeHistory`], or
    /// [`FutureMetaError::NoVersionAt`].
    #[inline]
    fn spec_at(
        &self,
        target: impl ContractTarget,
        at: Timestamp,
    ) -> Result<&ContractSpec, FutureMetaError> {
        let Some(handle) = target.handle() else {
            let fee = self.fee_at_symbol(target.symbol(), at)?;
            return self.spec_at(
                self.resolve_id(fee.contract_id)
                    .expect("validated contract"),
                at,
            );
        };
        let contract = self.contract_record(handle)?;
        self.check_instant_lower_bound(at)?;
        let (start, end) = self.storage.spec_ranges_by_contract[handle.index];
        find_at(&self.storage.spec_keys[start..end], at)
            .map(|local| &self.storage.archive.specs[start + local])
            .ok_or_else(|| FutureMetaError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Instant(at),
            })
    }

    /// Look up the [`ContractSpec`] active on trading date `date` for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`], [`FutureMetaError::BeforeHistory`], or
    /// [`FutureMetaError::NoVersionAt`].
    #[inline]
    fn spec_on(
        &self,
        target: impl ContractTarget,
        date: TradingDate,
    ) -> Result<&ContractSpec, FutureMetaError> {
        let handle = match target.handle() {
            Some(handle) => handle,
            None => self.resolve_on(target.symbol(), date)?,
        };
        let contract = self.contract_record(handle)?;
        self.check_date_lower_bound(date)?;
        let (start, end) = self.storage.spec_ranges_by_contract[handle.index];
        find_on(&self.storage.spec_keys[start..end], date)
            .map(|local| &self.storage.archive.specs[start + local])
            .ok_or_else(|| FutureMetaError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Date(date),
            })
    }

    /// Borrow canonical ascending fee history; pending listings may have no fees yet.
    ///
    /// # Errors
    /// Returns [`FutureMetaError::InvalidHandle`] for a foreign handle.
    #[inline]
    fn fee_history(&self, target: impl ContractTarget) -> Result<&[ContractFee], FutureMetaError> {
        let handle = match target.handle() {
            Some(handle) => handle,
            None => self.resolve(target.symbol())?,
        };
        self.validate_handle(handle)?;
        let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
        Ok(&self.storage.archive.fees[start..end])
    }

    /// Borrow canonical ascending specification history.
    ///
    /// # Errors
    /// Returns [`FutureMetaError::InvalidHandle`] for a foreign handle.
    #[inline]
    fn spec_history(
        &self,
        target: impl ContractTarget,
    ) -> Result<&[ContractSpec], FutureMetaError> {
        let handle = match target.handle() {
            Some(handle) => handle,
            None => self.resolve(target.symbol())?,
        };
        self.validate_handle(handle)?;
        let (start, end) = self.storage.spec_ranges_by_contract[handle.index];
        Ok(&self.storage.archive.specs[start..end])
    }

    /// Remap a permanent contract identity into this snapshot, if it still exists.
    #[must_use]
    pub fn remap_handle(&self, old: ContractHandle) -> Option<ContractHandle> {
        if old.token == self.token && self.validate_handle(old).is_ok() {
            Some(old)
        } else {
            self.resolve_id(old.contract_id())
        }
    }

    /// Remap handles in caller order, preserving missing identities as `None`.
    #[must_use]
    pub fn remap_handles(&self, olds: &[ContractHandle]) -> Vec<Option<ContractHandle>> {
        olds.iter().map(|&old| self.remap_handle(old)).collect()
    }

    /// Return handles for all contracts in this snapshot in ascending [`ContractId`] order,
    /// including contracts that are not yet listed, suspended, or expired on any given date.
    #[must_use]
    pub fn handles(&self) -> Vec<ContractHandle> {
        self.storage
            .archive
            .contracts
            .iter()
            .enumerate()
            .map(|(index, c)| ContractHandle {
                token: self.token,
                index,
                contract_id: c.id,
            })
            .collect()
    }

    /// Query fee and specification on a trading date for the same contract generation.
    ///
    /// # Errors
    /// Returns target, lower-bound, or version coverage errors.
    pub fn get_on(
        &self,
        target: impl ContractTarget,
        date: TradingDate,
    ) -> Result<ContractState, FutureMetaError> {
        let handle = match target.handle() {
            Some(handle) => handle,
            None => self.resolve_on(target.symbol(), date)?,
        };
        let contract = self.contract_record(handle)?;
        self.check_date_lower_bound(date)?;
        Ok(contract_state(
            handle,
            contract,
            self.fee_on(handle, date)?,
            self.spec_on(handle, date)?,
        ))
    }

    /// Query fee and specification at an instant for the generation covering the fee.
    ///
    /// # Errors
    /// Returns target, lower-bound, or version coverage errors.
    pub fn get_at(
        &self,
        target: impl ContractTarget,
        at: Timestamp,
    ) -> Result<ContractState, FutureMetaError> {
        let handle = if let Some(handle) = target.handle() {
            handle
        } else {
            let fee = self.fee_at_symbol(target.symbol(), at)?;
            self.handle_for_id(fee.contract_id)
        };
        let contract = self.contract_record(handle)?;
        self.check_instant_lower_bound(at)?;
        Ok(contract_state(
            handle,
            contract,
            self.fee_at(handle, at)?,
            self.spec_at(handle, at)?,
        ))
    }

    /// Describe this snapshot and its compressed source digest, when available.
    #[must_use]
    pub fn diagnostics(&self) -> crate::ops::SnapshotDiagnostics {
        crate::ops::SnapshotDiagnostics {
            schema_version: crate::SCHEMA_VERSION,
            archive_sha256: self.storage.archive_sha256,
            handle_token: self.token,
            contract_count: self.storage.archive.contracts.len(),
            generated_at: self.generated_at(),
            history_start: self.history_start(),
            history_start_instant: self.history_start_instant(),
            last_fee_change_date: self.last_fee_change_date(),
        }
    }
    /// Return every joint fee/specification interval for one identity.
    /// # Errors
    /// Returns target validation or ambiguity errors.
    pub fn history(
        &self,
        target: impl ContractTarget,
    ) -> Result<Vec<ContractState>, FutureMetaError> {
        let handle = match target.handle() {
            Some(h) => h,
            None => self.resolve(target.symbol())?,
        };
        let contract = self.contract_record(handle)?;
        let fees = self.fee_history(handle)?;
        let specs = self.spec_history(handle)?;
        let (mut f, mut s) = (0, 0);
        let mut out = Vec::new();
        while f < fees.len() && s < specs.len() {
            let state = contract_state(handle, contract, &fees[f], &specs[s]);
            if state
                .trading_date_to
                .is_none_or(|end| state.trading_date_from < end)
                && state
                    .effective_to
                    .is_none_or(|end| state.effective_from < end)
            {
                out.push(state);
            }
            match (fees[f].effective_to, specs[s].effective_to) {
                (Some(a), Some(b)) if a < b => f += 1,
                (Some(a), Some(b)) if b < a => s += 1,
                (Some(_), None) => f += 1,
                (None, Some(_)) => s += 1,
                (Some(_), Some(_)) => {
                    f += 1;
                    s += 1;
                }
                (None, None) => break,
            }
        }
        Ok(out)
    }
    fn state_for_index_on(&self, index: usize, date: TradingDate) -> Option<ContractState> {
        let contract = &self.storage.archive.contracts[index];
        if !contract.is_active_on(date) {
            return None;
        }
        let (f_start, f_end) = self.storage.fee_ranges_by_contract[index];
        let fee_local = find_on(&self.storage.fee_keys[f_start..f_end], date)?;
        let fee = &self.storage.archive.fees[f_start + fee_local];
        if fee.trading_status == TradingStatus::NotTrading {
            return None;
        }
        let (s_start, s_end) = self.storage.spec_ranges_by_contract[index];
        let spec_local = find_on(&self.storage.spec_keys[s_start..s_end], date)?;
        let spec = &self.storage.archive.specs[s_start + spec_local];
        let handle = ContractHandle {
            token: self.token,
            index,
            contract_id: contract.id,
        };
        Some(contract_state(handle, contract, fee, spec))
    }

    fn state_for_index_at(&self, index: usize, at: Timestamp) -> Option<ContractState> {
        let contract = &self.storage.archive.contracts[index];
        let (f_start, f_end) = self.storage.fee_ranges_by_contract[index];
        let fee_local = find_at(&self.storage.fee_keys[f_start..f_end], at)?;
        let fee = &self.storage.archive.fees[f_start + fee_local];
        if fee.trading_status == TradingStatus::NotTrading {
            return None;
        }
        let (s_start, s_end) = self.storage.spec_ranges_by_contract[index];
        let spec_local = find_at(&self.storage.spec_keys[s_start..s_end], at)?;
        let spec = &self.storage.archive.specs[s_start + spec_local];
        let handle = ContractHandle {
            token: self.token,
            index,
            contract_id: contract.id,
        };
        Some(contract_state(handle, contract, fee, spec))
    }

    /// Return all tradable, fee-covered contracts on a trading date in identity order.
    /// # Errors
    /// Returns `BeforeHistory` before the archive boundary.
    pub fn all_on(&self, date: TradingDate) -> Result<Vec<ContractState>, FutureMetaError> {
        self.check_date_lower_bound(date)?;
        Ok((0..self.storage.archive.contracts.len())
            .filter_map(|index| self.state_for_index_on(index, date))
            .collect())
    }
    /// Return all tradable, fee-covered contracts at an instant in identity order.
    /// # Errors
    /// Returns `BeforeHistory` before the archive boundary.
    pub fn all_at(&self, at: Timestamp) -> Result<Vec<ContractState>, FutureMetaError> {
        self.check_instant_lower_bound(at)?;
        Ok((0..self.storage.archive.contracts.len())
            .filter_map(|index| self.state_for_index_at(index, at))
            .collect())
    }
    fn product_handles(
        &self,
        product: impl ProductTarget,
    ) -> Result<&[ContractHandle], FutureMetaError> {
        let product = product.product()?;
        self.storage.handles_by_product[exchange_idx(product.exchange())]
            .get(product.code())
            .map(Vec::as_slice)
            .ok_or(FutureMetaError::UnknownProduct(product))
    }
    /// Return tradable contracts for a product on a trading date.
    /// # Errors
    /// Returns `ParseSymbol`, `UnknownProduct`, then `BeforeHistory` in that order.
    pub fn product_on(
        &self,
        product: impl ProductTarget,
        date: TradingDate,
    ) -> Result<Vec<ContractState>, FutureMetaError> {
        let handles = self.product_handles(product)?;
        self.check_date_lower_bound(date)?;
        Ok(handles
            .iter()
            .filter_map(|h| self.state_for_index_on(h.index, date))
            .collect())
    }
    /// Return tradable contracts for a product at an instant.
    /// # Errors
    /// Returns `ParseSymbol`, `UnknownProduct`, then `BeforeHistory` in that order.
    pub fn product_at(
        &self,
        product: impl ProductTarget,
        at: Timestamp,
    ) -> Result<Vec<ContractState>, FutureMetaError> {
        let handles = self.product_handles(product)?;
        self.check_instant_lower_bound(at)?;
        Ok(handles
            .iter()
            .filter_map(|h| self.state_for_index_at(h.index, at))
            .collect())
    }
    pub(crate) fn coverage_contract(
        &self,
        target: impl ContractTarget,
        date: TradingDate,
    ) -> Result<&Contract, FutureMetaError> {
        if let Some(h) = target.handle() {
            return self.contract_record(h);
        }
        match self.storage.handles_by_symbol.get(target.symbol()) {
            Some(SymbolHandles::Single(h)) => self.contract_record(*h),
            Some(SymbolHandles::Multi(list)) => list
                .iter()
                .find(|h| self.storage.archive.contracts[h.index].is_active_on(date))
                .map(|h| &self.storage.archive.contracts[h.index])
                .ok_or_else(|| FutureMetaError::NoVersionAt {
                    contract_id: None,
                    symbol: self.storage.archive.contracts[list[0].index].symbol.clone(),
                    when: TemporalQuery::Date(date),
                }),
            None => Err(FutureMetaError::UnknownContract(ContractSymbol::parse(
                target.symbol(),
            )?)),
        }
    }

    /// Construct an owned [`Cursors`] state machine initialized at instant `start`.
    ///
    /// # Errors
    ///
    /// Validates all handles first ([`FutureMetaError::InvalidHandle`]), then checks
    /// `start >= self.history_start_instant()` ([`FutureMetaError::BeforeHistory`]). Slots lacking
    /// coverage or carrying unknown rules at `start` still construct cleanly and isolate errors
    /// per slot.
    pub fn cursors<I, H>(&self, handles: I, start: Timestamp) -> Result<Cursors, FutureMetaError>
    where
        I: IntoIterator<Item = H>,
        H: Into<Option<ContractHandle>>,
    {
        let handles: Vec<Option<ContractHandle>> = handles.into_iter().map(Into::into).collect();
        for &handle in handles.iter().flatten() {
            self.validate_handle(handle)?;
        }
        self.check_instant_lower_bound(start)?;
        let len = handles.len();
        let mut slots = Vec::with_capacity(len);
        let mut slot_next_change = Vec::with_capacity(len);
        let mut next_change: Option<Timestamp> = None;

        for &handle in &handles {
            let (state, snc) = handle.map_or((CursorSlotState::Unmapped, None), |h| {
                compute_slot_at(self, h, start)
            });
            if let Some(t) = snc {
                next_change = Some(next_change.map_or(t, |cur| cur.min(t)));
            }
            slots.push(state);
            slot_next_change.push(snc);
        }

        Ok(Cursors {
            meta: self.clone(),
            unmapped: vec![None; handles.len()],
            handles,
            slot_next_change,
            slots,
            last: start,
            next_change,
        })
    }

    /// Construct owned trading-date cursors, isolating missing or unknown rules per slot.
    ///
    /// # Errors
    /// Validates every handle before checking the archive's lower trading-date boundary.
    pub fn trading_day_cursors<I, H>(
        &self,
        handles: I,
        start: TradingDate,
    ) -> Result<TradingDayCursors, FutureMetaError>
    where
        I: IntoIterator<Item = H>,
        H: Into<Option<ContractHandle>>,
    {
        let handles: Vec<Option<ContractHandle>> = handles.into_iter().map(Into::into).collect();
        for &handle in handles.iter().flatten() {
            self.validate_handle(handle)?;
        }
        self.check_date_lower_bound(start)?;
        let len = handles.len();
        let mut slots = Vec::with_capacity(len);
        let mut slot_next_change = Vec::with_capacity(len);
        let mut next_change: Option<TradingDate> = None;

        for &handle in &handles {
            let (state, snc) = handle.map_or((CursorSlotState::Unmapped, None), |h| {
                compute_slot_on(self, h, start)
            });
            if let Some(t) = snc {
                next_change = Some(next_change.map_or(t, |cur| cur.min(t)));
            }
            slots.push(state);
            slot_next_change.push(snc);
        }

        Ok(TradingDayCursors {
            meta: self.clone(),
            unmapped: vec![None; handles.len()],
            handles,
            slot_next_change,
            slots,
            last: start,
            next_change,
        })
    }
    /// Verify in O(1) that `handle` belongs to this snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`] if `handle` was issued by a different snapshot.
    #[inline]
    pub fn validate_handle(&self, handle: ContractHandle) -> Result<(), FutureMetaError> {
        let valid = self
            .storage
            .archive
            .contracts
            .get(handle.index)
            .is_some_and(|c| handle.token == self.token && c.id == handle.contract_id);
        if valid {
            Ok(())
        } else {
            Err(FutureMetaError::InvalidHandle {
                handle_token: handle.token,
                current_token: self.token,
                contract_id: handle.contract_id,
                symbol: self.resolve_id(handle.contract_id).map(|h| {
                    self.storage.archive.contracts[h.index]
                        .symbol
                        .as_str()
                        .into()
                }),
            })
        }
    }

    #[inline]
    fn check_date_lower_bound(&self, date: TradingDate) -> Result<(), FutureMetaError> {
        if date < self.storage.archive.history_start {
            return Err(FutureMetaError::BeforeHistory {
                requested: TemporalQuery::Date(date),
                history_start: self.storage.archive.history_start,
                history_start_instant: self.storage.archive.history_start_instant,
            });
        }
        Ok(())
    }

    #[inline]
    fn check_instant_lower_bound(&self, at: Timestamp) -> Result<(), FutureMetaError> {
        if at < self.storage.archive.history_start_instant {
            return Err(FutureMetaError::BeforeHistory {
                requested: TemporalQuery::Instant(at),
                history_start: self.storage.archive.history_start,
                history_start_instant: self.storage.archive.history_start_instant,
            });
        }
        Ok(())
    }
}

#[derive(Copy, Clone, Debug)]
enum CursorSlotState {
    Prepared(PreparedContract),
    NoVersion,
    UnsupportedRule { leg: FeeLeg, fee_idx: usize },
    Unmapped,
}

/// An unresolved cursor slot, with its original identity when known.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmappedSlot {
    /// Caller slot index.
    pub slot: usize,
    /// Original permanent identity.
    pub contract_id: Option<ContractId>,
    /// Original symbol.
    pub symbol: Option<Box<str>>,
}
/// Rebound cursors and all unresolved identities.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct RebindOutcome<C> {
    /// New cursor table.
    pub cursors: C,
    /// Slots missing in the new snapshot.
    pub unmapped: Vec<UnmappedSlot>,
}
impl<C> RebindOutcome<C> {
    /// Whether any slot could not be mapped.
    #[must_use]
    pub fn has_unmapped(&self) -> bool {
        !self.unmapped.is_empty()
    }
}
fn unmapped_error(slot: usize, metadata: Option<&UnmappedSlot>) -> FutureMetaError {
    FutureMetaError::UnmappedSlot {
        slot,
        contract_id: metadata.and_then(|m| m.contract_id),
        symbol: metadata.and_then(|m| m.symbol.clone()),
    }
}

/// Owned, monotonic cursor table tracking both fee and spec transitions per slot.
#[derive(Clone, Debug)]
pub struct Cursors {
    meta: FutureMeta,
    handles: Vec<Option<ContractHandle>>,
    unmapped: Vec<Option<UnmappedSlot>>,
    slot_next_change: Vec<Option<Timestamp>>,
    slots: Vec<CursorSlotState>,
    last: Timestamp,
    next_change: Option<Timestamp>,
}

impl Cursors {
    /// Advance forward, or evaluate an earlier instant without changing cursor state.
    /// # Errors
    /// Returns slot, lower-bound, coverage, or unsupported-rule errors.
    pub fn get_or_peek(
        &mut self,
        slot: usize,
        at: Timestamp,
    ) -> Result<PreparedContract, FutureMetaError> {
        if slot >= self.len() {
            return Err(FutureMetaError::InvalidFeeSlot(slot));
        }
        if at >= self.last {
            self.advance_to(at)?;
            return self.current(slot).copied();
        }
        self.meta.check_instant_lower_bound(at)?;
        let handle =
            self.handles[slot].ok_or_else(|| unmapped_error(slot, self.unmapped[slot].as_ref()))?;
        let contract = &self.meta.storage.archive.contracts[handle.index];
        let (f_start, f_end) = self.meta.storage.fee_ranges_by_contract[handle.index];
        let fee_local =
            find_at(&self.meta.storage.fee_keys[f_start..f_end], at).ok_or_else(|| {
                FutureMetaError::NoVersionAt {
                    contract_id: Some(contract.id),
                    symbol: contract.symbol.clone(),
                    when: TemporalQuery::Instant(at),
                }
            })?;
        let (s_start, s_end) = self.meta.storage.spec_ranges_by_contract[handle.index];
        let spec_local =
            find_at(&self.meta.storage.spec_keys[s_start..s_end], at).ok_or_else(|| {
                FutureMetaError::NoVersionAt {
                    contract_id: Some(contract.id),
                    symbol: contract.symbol.clone(),
                    when: TemporalQuery::Instant(at),
                }
            })?;
        compile_prepared_fee(
            contract,
            &self.meta.storage.archive.specs[s_start + spec_local],
            &self.meta.storage.archive.fees[f_start + fee_local],
        )
    }

    /// Rebind every slot to a new snapshot while preserving identity and position.
    /// # Errors
    /// Returns `BeforeHistory` if the new snapshot starts after this position.
    pub fn rebind_to(&self, new_meta: &FutureMeta) -> Result<RebindOutcome<Self>, FutureMetaError> {
        new_meta.check_instant_lower_bound(self.last)?;
        let mut unmapped = Vec::new();
        let mut metadata = Vec::with_capacity(self.len());
        let handles = self
            .handles
            .iter()
            .enumerate()
            .map(|(slot, handle)| {
                let old = self.unmapped[slot].clone().unwrap_or_else(|| UnmappedSlot {
                    slot,
                    contract_id: handle.map(ContractHandle::contract_id),
                    symbol: handle.map(|h| {
                        self.meta.storage.archive.contracts[h.index]
                            .symbol
                            .as_str()
                            .into()
                    }),
                });
                let mapped = handle
                    .and_then(|h| new_meta.remap_handle(h))
                    .or_else(|| old.contract_id.and_then(|id| new_meta.resolve_id(id)));
                if mapped.is_none() {
                    unmapped.push(old.clone());
                    metadata.push(Some(old));
                } else {
                    metadata.push(None);
                }
                mapped
            })
            .collect::<Vec<_>>();
        let mut cursors = new_meta.cursors(handles, self.last)?;
        cursors.unmapped = metadata;
        Ok(RebindOutcome { cursors, unmapped })
    }

    /// Copy all prepared slots in caller order, retaining per-slot errors.
    #[must_use]
    pub fn current_all(&self) -> Vec<Result<PreparedContract, FutureMetaError>> {
        (0..self.len())
            .map(|slot| self.current(slot).copied())
            .collect()
    }

    /// Advance all slots and copy their results.
    ///
    /// # Errors
    /// Returns a monotonicity error without changing state for an earlier position.
    pub fn advance_and_get_all(
        &mut self,
        at: Timestamp,
    ) -> Result<Vec<Result<PreparedContract, FutureMetaError>>, FutureMetaError> {
        self.advance_to(at)?;
        Ok(self.current_all())
    }

    /// Current cursor timestamp, including the initial position before advancement.
    #[must_use]
    pub const fn position(&self) -> Timestamp {
        self.last
    }

    /// Contract handles in caller slot order.
    #[must_use]
    pub fn handles(&self) -> &[Option<ContractHandle>] {
        &self.handles
    }

    /// Monotonically advance all slots to `at`, skipping slot rebuilds when `at < next_change`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::NonMonotonicTimestamp`] without modifying cursor state when
    /// `at < last`.
    #[inline]
    pub fn advance_to(&mut self, at: Timestamp) -> Result<(), FutureMetaError> {
        if at < self.last {
            return Err(FutureMetaError::NonMonotonicTimestamp {
                previous: self.last,
                requested: at,
            });
        }
        if self.next_change.is_none_or(|nc| at < nc) {
            self.last = at;
            return Ok(());
        }
        self.advance_slow(at);
        Ok(())
    }

    #[cold]
    fn advance_slow(&mut self, at: Timestamp) {
        self.last = at;
        let mut global_nc: Option<Timestamp> = None;
        for i in 0..self.handles.len() {
            if self.slot_next_change[i].is_some_and(|snc| at >= snc) {
                let (state, snc) = compute_slot_at(
                    &self.meta,
                    self.handles[i].expect("mapped changing slot"),
                    at,
                );
                self.slots[i] = state;
                self.slot_next_change[i] = snc;
            }
            if let Some(snc) = self.slot_next_change[i] {
                global_nc = Some(global_nc.map_or(snc, |cur| cur.min(snc)));
            }
        }
        self.next_change = global_nc;
    }

    /// Advance cursor position to `at` and return the prepared coefficients for `slot`.
    ///
    /// Checks `slot < len()` before `at >= last`; once both succeed, `at` is committed even if
    /// `slot` currently yields `NoVersionAt` or `UnsupportedFeeRule`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidFeeSlot`],
    /// [`FutureMetaError::NonMonotonicTimestamp`], [`FutureMetaError::NoVersionAt`], or
    /// [`FutureMetaError::UnsupportedFeeRule`].
    #[inline]
    pub fn advance_and_get(
        &mut self,
        slot: usize,
        at: Timestamp,
    ) -> Result<&PreparedContract, FutureMetaError> {
        if slot >= self.slots.len() {
            return Err(FutureMetaError::InvalidFeeSlot(slot));
        }
        self.advance_to(at)?;
        self.current(slot)
    }

    /// Borrow the prepared coefficients currently cached at `slot`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidFeeSlot`], [`FutureMetaError::NoVersionAt`], or
    /// [`FutureMetaError::UnsupportedFeeRule`].
    #[inline]
    pub fn current(&self, slot: usize) -> Result<&PreparedContract, FutureMetaError> {
        let Some(state) = self.slots.get(slot) else {
            return Err(FutureMetaError::InvalidFeeSlot(slot));
        };
        match state {
            CursorSlotState::Prepared(pf) => Ok(pf),
            CursorSlotState::NoVersion
            | CursorSlotState::UnsupportedRule { .. }
            | CursorSlotState::Unmapped => self.current_error(slot, *state),
        }
    }

    #[cold]
    fn current_error(
        &self,
        slot: usize,
        state: CursorSlotState,
    ) -> Result<&PreparedContract, FutureMetaError> {
        if matches!(state, CursorSlotState::Unmapped) {
            return Err(unmapped_error(slot, self.unmapped[slot].as_ref()));
        }
        let contract =
            &self.meta.storage.archive.contracts[self.handles[slot].expect("mapped slot").index];
        match state {
            CursorSlotState::NoVersion => Err(FutureMetaError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Instant(self.last),
            }),
            CursorSlotState::UnsupportedRule { leg, fee_idx } => {
                let fee = &self.meta.storage.archive.fees[fee_idx];
                let spec = fee_leg_spec(fee, leg);
                Err(FutureMetaError::UnsupportedFeeRule {
                    contract_id: contract.id,
                    symbol: contract.symbol.clone(),
                    leg,
                    spec: spec.clone(),
                })
            }
            CursorSlotState::Prepared(_) | CursorSlotState::Unmapped => {
                unreachable!("handled above")
            }
        }
    }

    /// Earliest instant strictly greater than the current position where any slot changes fee or
    /// spec state (`None` when all slots remain constant forever).
    #[must_use]
    pub const fn next_change(&self) -> Option<Timestamp> {
        self.next_change
    }

    /// Number of handle slots tracked by this cursor table.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether this cursor table contains zero slots.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Owned, monotonic trading-date cursor table tracking both fee and spec transitions per slot.
#[derive(Clone, Debug)]
pub struct TradingDayCursors {
    meta: FutureMeta,
    handles: Vec<Option<ContractHandle>>,
    unmapped: Vec<Option<UnmappedSlot>>,
    slot_next_change: Vec<Option<TradingDate>>,
    slots: Vec<CursorSlotState>,
    last: TradingDate,
    next_change: Option<TradingDate>,
}

impl TradingDayCursors {
    /// Rebind every slot to a new snapshot while preserving identity and position.
    /// # Errors
    /// Returns `BeforeHistory` if the new snapshot starts after this position.
    pub fn rebind_to(&self, new_meta: &FutureMeta) -> Result<RebindOutcome<Self>, FutureMetaError> {
        new_meta.check_date_lower_bound(self.last)?;
        let mut unmapped = Vec::new();
        let mut metadata = Vec::with_capacity(self.len());
        let handles = self
            .handles
            .iter()
            .enumerate()
            .map(|(slot, handle)| {
                let old = self.unmapped[slot].clone().unwrap_or_else(|| UnmappedSlot {
                    slot,
                    contract_id: handle.map(ContractHandle::contract_id),
                    symbol: handle.map(|h| {
                        self.meta.storage.archive.contracts[h.index]
                            .symbol
                            .as_str()
                            .into()
                    }),
                });
                let mapped = handle
                    .and_then(|h| new_meta.remap_handle(h))
                    .or_else(|| old.contract_id.and_then(|id| new_meta.resolve_id(id)));
                if mapped.is_none() {
                    unmapped.push(old.clone());
                    metadata.push(Some(old));
                } else {
                    metadata.push(None);
                }
                mapped
            })
            .collect::<Vec<_>>();
        let mut cursors = new_meta.trading_day_cursors(handles, self.last)?;
        cursors.unmapped = metadata;
        Ok(RebindOutcome { cursors, unmapped })
    }

    /// Copy all prepared slots in caller order, retaining per-slot errors.
    #[must_use]
    pub fn current_all(&self) -> Vec<Result<PreparedContract, FutureMetaError>> {
        (0..self.len())
            .map(|slot| self.current(slot).copied())
            .collect()
    }

    /// Advance all slots and copy their results.
    ///
    /// # Errors
    /// Returns a monotonicity error without changing state for an earlier position.
    pub fn advance_and_get_all(
        &mut self,
        at: TradingDate,
    ) -> Result<Vec<Result<PreparedContract, FutureMetaError>>, FutureMetaError> {
        self.advance_to(at)?;
        Ok(self.current_all())
    }

    /// Current cursor trading date, including the initial position before advancement.
    #[must_use]
    pub const fn position(&self) -> TradingDate {
        self.last
    }

    /// Contract handles in caller slot order.
    #[must_use]
    pub fn handles(&self) -> &[Option<ContractHandle>] {
        &self.handles
    }

    /// Monotonically advance all slots to `at`, skipping slot rebuilds when `at < next_change`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::NonMonotonicTradingDate`] without modifying cursor state when
    /// `at < last`.
    #[inline]
    pub fn advance_to(&mut self, at: TradingDate) -> Result<(), FutureMetaError> {
        if at < self.last {
            return Err(FutureMetaError::NonMonotonicTradingDate {
                previous: self.last,
                requested: at,
            });
        }
        if self.next_change.is_none_or(|nc| at < nc) {
            self.last = at;
            return Ok(());
        }
        self.advance_slow(at);
        Ok(())
    }

    #[cold]
    fn advance_slow(&mut self, at: TradingDate) {
        self.last = at;
        let mut global_nc: Option<TradingDate> = None;
        for i in 0..self.handles.len() {
            if self.slot_next_change[i].is_some_and(|snc| at >= snc) {
                let (state, snc) = compute_slot_on(
                    &self.meta,
                    self.handles[i].expect("mapped changing slot"),
                    at,
                );
                self.slots[i] = state;
                self.slot_next_change[i] = snc;
            }
            if let Some(snc) = self.slot_next_change[i] {
                global_nc = Some(global_nc.map_or(snc, |cur| cur.min(snc)));
            }
        }
        self.next_change = global_nc;
    }

    /// Advance cursor position to `at` and return the prepared coefficients for `slot`.
    ///
    /// Checks `slot < len()` before `at >= last`; once both succeed, `at` is committed even if
    /// `slot` currently yields `NoVersionAt` or `UnsupportedFeeRule`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidFeeSlot`],
    /// [`FutureMetaError::NonMonotonicTradingDate`], [`FutureMetaError::NoVersionAt`], or
    /// [`FutureMetaError::UnsupportedFeeRule`].
    #[inline]
    pub fn advance_and_get(
        &mut self,
        slot: usize,
        at: TradingDate,
    ) -> Result<&PreparedContract, FutureMetaError> {
        if slot >= self.slots.len() {
            return Err(FutureMetaError::InvalidFeeSlot(slot));
        }
        self.advance_to(at)?;
        self.current(slot)
    }

    /// Borrow the prepared coefficients currently cached at `slot`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidFeeSlot`], [`FutureMetaError::NoVersionAt`], or
    /// [`FutureMetaError::UnsupportedFeeRule`].
    #[inline]
    pub fn current(&self, slot: usize) -> Result<&PreparedContract, FutureMetaError> {
        let Some(state) = self.slots.get(slot) else {
            return Err(FutureMetaError::InvalidFeeSlot(slot));
        };
        match state {
            CursorSlotState::Prepared(pf) => Ok(pf),
            CursorSlotState::NoVersion
            | CursorSlotState::UnsupportedRule { .. }
            | CursorSlotState::Unmapped => self.current_error(slot, *state),
        }
    }

    #[cold]
    fn current_error(
        &self,
        slot: usize,
        state: CursorSlotState,
    ) -> Result<&PreparedContract, FutureMetaError> {
        if matches!(state, CursorSlotState::Unmapped) {
            return Err(unmapped_error(slot, self.unmapped[slot].as_ref()));
        }
        let contract =
            &self.meta.storage.archive.contracts[self.handles[slot].expect("mapped slot").index];
        match state {
            CursorSlotState::NoVersion => Err(FutureMetaError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Date(self.last),
            }),
            CursorSlotState::UnsupportedRule { leg, fee_idx } => {
                let fee = &self.meta.storage.archive.fees[fee_idx];
                let spec = fee_leg_spec(fee, leg);
                Err(FutureMetaError::UnsupportedFeeRule {
                    contract_id: contract.id,
                    symbol: contract.symbol.clone(),
                    leg,
                    spec: spec.clone(),
                })
            }
            CursorSlotState::Prepared(_) | CursorSlotState::Unmapped => {
                unreachable!("handled above")
            }
        }
    }

    /// Earliest trading date strictly greater than the current position where any slot changes fee or
    /// spec state (`None` when all slots remain constant forever).
    #[must_use]
    pub const fn next_change(&self) -> Option<TradingDate> {
        self.next_change
    }

    /// Number of handle slots tracked by this cursor table.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether this cursor table contains zero slots.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

fn fee_leg_spec(fee: &ContractFee, leg: FeeLeg) -> &FeeSpec {
    match leg {
        FeeLeg::Open => &fee.open_fee,
        FeeLeg::CloseYesterday => &fee.close_yesterday_fee,
        FeeLeg::CloseToday => &fee.close_today_fee,
        FeeLeg::IntradayOpen => {
            let Some(spec) = fee.intraday_open_fee.as_ref() else {
                unreachable!("IntradayOpen UnsupportedRule always refers to Some(FeeSpec)");
            };
            spec
        }
    }
}

#[inline]
fn min_opt_ts(a: Option<Timestamp>, b: Option<Timestamp>) -> Option<Timestamp> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

#[inline]
fn min_opt_date(a: Option<TradingDate>, b: Option<TradingDate>) -> Option<TradingDate> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn locate_on(versions: &[VersionKey], date: TradingDate) -> (Option<usize>, Option<TradingDate>) {
    let pos = versions.partition_point(|v| v.trading_date <= date);
    if pos == 0 {
        return (None, versions.first().map(|v| v.trading_date));
    }
    let idx = pos - 1;
    let cur = &versions[idx];
    match cur.trading_date_to {
        None => (Some(idx), None),
        Some(to) if date < to => (Some(idx), Some(to)),
        Some(_) => (None, versions.get(pos).map(|v| v.trading_date)),
    }
}

fn compute_slot_at(
    meta: &FutureMeta,
    handle: ContractHandle,
    at: Timestamp,
) -> (CursorSlotState, Option<Timestamp>) {
    let at_ns = at.unix_nanos();
    let (f_start, f_end) = meta.storage.fee_ranges_by_contract[handle.index];
    let (s_start, s_end) = meta.storage.spec_ranges_by_contract[handle.index];
    let (fee_hit, fee_nc) = locate_at(&meta.storage.fee_keys[f_start..f_end], at_ns);
    let (spec_hit, spec_nc) = locate_at(&meta.storage.spec_keys[s_start..s_end], at_ns);
    let slot_nc = min_opt_ts(fee_nc, spec_nc);

    let state = match (fee_hit, spec_hit) {
        (Some(fl), Some(sl)) => {
            let fee_idx = f_start + fl;
            let spec_idx = s_start + sl;
            let contract = &meta.storage.archive.contracts[handle.index];
            let fee = &meta.storage.archive.fees[fee_idx];
            let spec = &meta.storage.archive.specs[spec_idx];
            match compile_prepared_fee(contract, spec, fee) {
                Ok(pf) => CursorSlotState::Prepared(pf),
                Err(FutureMetaError::UnsupportedFeeRule { leg, .. }) => {
                    CursorSlotState::UnsupportedRule { leg, fee_idx }
                }
                Err(_) => CursorSlotState::NoVersion,
            }
        }
        _ => CursorSlotState::NoVersion,
    };

    (state, slot_nc)
}

fn compute_slot_on(
    meta: &FutureMeta,
    handle: ContractHandle,
    at: TradingDate,
) -> (CursorSlotState, Option<TradingDate>) {
    let (f_start, f_end) = meta.storage.fee_ranges_by_contract[handle.index];
    let (s_start, s_end) = meta.storage.spec_ranges_by_contract[handle.index];
    let (fee_hit, fee_nc) = locate_on(&meta.storage.fee_keys[f_start..f_end], at);
    let (spec_hit, spec_nc) = locate_on(&meta.storage.spec_keys[s_start..s_end], at);
    let slot_nc = min_opt_date(fee_nc, spec_nc);

    let state = match (fee_hit, spec_hit) {
        (Some(fl), Some(sl)) => {
            let fee_idx = f_start + fl;
            let spec_idx = s_start + sl;
            let contract = &meta.storage.archive.contracts[handle.index];
            let fee = &meta.storage.archive.fees[fee_idx];
            let spec = &meta.storage.archive.specs[spec_idx];
            match compile_prepared_fee(contract, spec, fee) {
                Ok(pf) => CursorSlotState::Prepared(pf),
                Err(FutureMetaError::UnsupportedFeeRule { leg, .. }) => {
                    CursorSlotState::UnsupportedRule { leg, fee_idx }
                }
                Err(_) => CursorSlotState::NoVersion,
            }
        }
        _ => CursorSlotState::NoVersion,
    };

    (state, slot_nc)
}

fn compile_prepared_fee(
    contract: &Contract,
    spec: &ContractSpec,
    fee: &ContractFee,
) -> Result<PreparedContract, FutureMetaError> {
    let lot_size = spec.lot_size;
    let (open_fixed_per_lot, open_price_rate) =
        compile_leg(contract, lot_size, FeeLeg::Open, &fee.open_fee)?;
    let (close_yesterday_fixed_per_lot, close_yesterday_price_rate) = compile_leg(
        contract,
        lot_size,
        FeeLeg::CloseYesterday,
        &fee.close_yesterday_fee,
    )?;
    let (close_today_fixed_per_lot, close_today_price_rate) =
        compile_leg(contract, lot_size, FeeLeg::CloseToday, &fee.close_today_fee)?;
    let intraday_open = fee
        .intraday_open_fee
        .as_ref()
        .map(|spec| compile_leg(contract, lot_size, FeeLeg::IntradayOpen, spec))
        .transpose()?;

    Ok(PreparedContract {
        contract_id: contract.id,
        lot_size,
        tick_size: spec.tick_size,
        buy_margin_ratio: fee.buy_margin_percent.expect("validated margin") / 100.0,
        sell_margin_ratio: fee.sell_margin_percent.expect("validated margin") / 100.0,
        trading_status: fee.trading_status,
        open_fixed_per_lot,
        open_price_rate,
        close_yesterday_fixed_per_lot,
        close_yesterday_price_rate,
        close_today_fixed_per_lot,
        close_today_price_rate,
        intraday_open,
    })
}

#[inline]
fn compile_leg(
    contract: &Contract,
    lot_size: f64,
    leg: FeeLeg,
    spec: &FeeSpec,
) -> Result<(f64, f64), FutureMetaError> {
    compile_leg_values(contract.id, &contract.symbol, lot_size, leg, spec)
}
fn compile_leg_values(
    contract_id: ContractId,
    symbol: &ContractSymbol,
    lot_size: f64,
    leg: FeeLeg,
    spec: &FeeSpec,
) -> Result<(f64, f64), FutureMetaError> {
    match spec {
        FeeSpec::CnyPerLot { amount } => Ok((*amount, 0.0)),
        FeeSpec::TurnoverRatePerTenThousand { rate } => Ok((0.0, lot_size * (*rate) / 10_000.0)),
        FeeSpec::Zero => Ok((0.0, 0.0)),
        FeeSpec::Unknown { .. } => Err(FutureMetaError::UnsupportedFeeRule {
            contract_id,
            symbol: symbol.clone(),
            leg,
            spec: spec.clone(),
        }),
    }
}

fn build_sorted_ranges<T, F>(contracts: &[Contract], items: &[T], id_fn: F) -> Vec<(usize, usize)>
where
    F: Fn(&T) -> ContractId,
{
    let mut ranges = vec![(0, 0); contracts.len()];
    let mut cidx = 0usize;
    let mut i = 0usize;
    while i < items.len() {
        let cid = id_fn(&items[i]);
        while cidx < contracts.len() && contracts[cidx].id < cid {
            cidx += 1;
        }
        let start = i;
        while i < items.len() && id_fn(&items[i]) == cid {
            i += 1;
        }
        if cidx < contracts.len() && contracts[cidx].id == cid {
            ranges[cidx] = (start, i);
        }
    }
    ranges
}

fn lifecycle_dates(contract: &Contract) -> (TradingDate, TradingDate) {
    (
        contract
            .listing_date
            .expect("validated multi-generation lifecycle"),
        contract
            .expiry_date
            .expect("validated multi-generation lifecycle"),
    )
}

#[cfg(test)]
mod tests {
    use super::{PreparedContract, VersionKey};

    #[test]
    fn hot_path_sizes_are_pinned() {
        // 64-bit layout baselines: `VersionKey` stayed at 32 bytes when its
        // date fields became `TradingDate`/`Option<TradingDate>` (padding
        // absorbs the discriminant); `PreparedContract` uses 112 bytes with
        // identity, mandatory margins, tick size, and status. Update deliberately when fields change.
        assert_eq!(std::mem::size_of::<VersionKey>(), 32);
        assert_eq!(std::mem::size_of::<PreparedContract>(), 112);
    }
}
