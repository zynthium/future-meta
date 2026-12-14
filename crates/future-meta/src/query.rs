//! Indexed read-only query engine, batch coefficient compiler, and owned `FeeCursors` state machine.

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

/// Owned, pre-compiled numeric fee, margin, and specification snapshot ready for tick-level arithmetic.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct PreparedFee {
    lot_size: f64,
    tick_size: f64,
    buy_margin_ratio: Option<f64>,
    sell_margin_ratio: Option<f64>,
    trading_status: TradingStatus,
    open_fixed_per_lot: f64,
    open_price_rate: f64,
    close_yesterday_fixed_per_lot: f64,
    close_yesterday_price_rate: f64,
    close_today_fixed_per_lot: f64,
    close_today_price_rate: f64,
    intraday_open: Option<(f64, f64)>,
}

impl PreparedFee {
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
    /// Unlike [`ContractFee::buy_margin_rate`], this is not a percentage in `0.0..=100.0`.
    #[must_use]
    #[inline]
    pub const fn buy_margin_ratio(&self) -> Option<f64> {
        self.buy_margin_ratio
    }

    /// Sell margin as a decimal ratio in `0.0..=1.0` (for example, `0.08` for 8%).
    /// Unlike [`ContractFee::sell_margin_rate`], this is not a percentage in `0.0..=100.0`.
    #[must_use]
    #[inline]
    pub const fn sell_margin_ratio(&self) -> Option<f64> {
        self.sell_margin_ratio
    }

    /// Buy margin amount, or `None` when the official margin is unknown.
    #[must_use]
    #[inline]
    pub fn buy_margin_amount(&self, price: f64, lots: f64) -> Option<f64> {
        self.buy_margin_ratio
            .map(|ratio| lots * price * self.lot_size * ratio)
    }

    /// Sell margin amount, or `None` when the official margin is unknown.
    #[must_use]
    #[inline]
    pub fn sell_margin_amount(&self, price: f64, lots: f64) -> Option<f64> {
        self.sell_margin_ratio
            .map(|ratio| lots * price * self.lot_size * ratio)
    }

    /// Transaction fee amount for opening `lots` contracts at `price`.
    #[must_use]
    #[inline]
    pub fn open_amount(&self, price: f64, lots: f64) -> f64 {
        lots * (self.open_fixed_per_lot + self.open_price_rate * price)
    }

    /// Transaction fee amount for closing `lots` historical/yesterday contracts at `price`.
    #[must_use]
    #[inline]
    pub fn close_yesterday_amount(&self, price: f64, lots: f64) -> f64 {
        lots * (self.close_yesterday_fixed_per_lot + self.close_yesterday_price_rate * price)
    }

    /// Transaction fee amount for closing `lots` intraday/today contracts at `price`.
    #[must_use]
    #[inline]
    pub fn close_today_amount(&self, price: f64, lots: f64) -> f64 {
        lots * (self.close_today_fixed_per_lot + self.close_today_price_rate * price)
    }

    /// Separately published intraday open fee (`Some(0.0)` for known zero).
    /// This replaces, rather than adds to, the ordinary open fee. `None` means callers
    /// should use the ordinary open fee; [`Self::effective_intraday_open_amount`] does so.
    #[must_use]
    #[inline]
    pub fn intraday_open_amount(&self, price: f64, lots: f64) -> Option<f64> {
        self.intraday_open
            .map(|(fixed_per_lot, price_rate)| lots * (fixed_per_lot + price_rate * price))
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
    is_not_trading: bool,
}

impl VersionKey {
    fn from_spec(s: &ContractSpec) -> Self {
        Self {
            effective_from_nanos: s.effective_from.unix_nanos(),
            effective_to_nanos: s.effective_to.map_or(0, Timestamp::unix_nanos),
            trading_date: s.trading_date,
            trading_date_to: s.trading_date_to,
            has_end: s.effective_to.is_some(),
            is_not_trading: false,
        }
    }

    fn from_fee(f: &ContractFee) -> Self {
        Self {
            effective_from_nanos: f.effective_from.unix_nanos(),
            effective_to_nanos: f.effective_to.map_or(0, Timestamp::unix_nanos),
            trading_date: f.trading_date,
            trading_date_to: f.trading_date_to,
            has_end: f.effective_to.is_some(),
            is_not_trading: f.trading_status == TradingStatus::NotTrading,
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
        Ok(Self::from_validated_archive(archive))
    }

    /// Decode Wire v5 bytes, validate once, and build its query indexes.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::UnsupportedSchemaVersion`],
    /// [`FutureMetaError::CorruptArchive`], or [`FutureMetaError::InvalidArchive`].
    pub fn from_encoded_bytes(bytes: &[u8]) -> Result<Self, FutureMetaError> {
        let archive = FeeArchive::decode(bytes)?;
        Ok(Self::from_validated_archive(archive))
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
        Ok(Self::from_validated_archive(FeeArchive::decode_reader(
            reader,
        )?))
    }

    fn from_validated_archive(archive: FeeArchive) -> Self {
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
            }),
            None => {
                let parsed = ContractSymbol::parse(raw)?;
                Err(FutureMetaError::UnknownContract(parsed))
            }
        }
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

    /// Retrieve contract metadata for a handle issued by this snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`] if `handle` does not belong to this snapshot.
    pub fn contract(&self, handle: ContractHandle) -> Result<&Contract, FutureMetaError> {
        self.validate_handle(handle)?;
        Ok(&self.storage.archive.contracts[handle.index])
    }

    /// Slice of all contracts in the archive in ascending [`ContractId`] order.
    #[must_use]
    pub fn contracts(&self) -> &[Contract] {
        &self.storage.archive.contracts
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

    /// Global lower timestamp boundary for instant queries and `FeeCursors`.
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
    pub fn fee_on(
        &self,
        handle: ContractHandle,
        date: TradingDate,
    ) -> Result<&ContractFee, FutureMetaError> {
        let contract = self.contract(handle)?;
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

    /// Resolve `symbol` active on `date` and look up its [`ContractFee`] rule.
    ///
    /// # Errors
    ///
    /// Returns symbol resolution, lower-bound, or coverage errors.
    pub fn fee_on_by_symbol(
        &self,
        symbol: impl AsRef<str>,
        date: TradingDate,
    ) -> Result<&ContractFee, FutureMetaError> {
        let handle = self.resolve_on(symbol, date)?;
        self.fee_on(handle, date)
    }

    /// Look up the [`ContractFee`] version active at instant `at` for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`], [`FutureMetaError::BeforeHistory`], or
    /// [`FutureMetaError::NoVersionAt`].
    #[inline]
    pub fn fee_at(
        &self,
        handle: ContractHandle,
        at: Timestamp,
    ) -> Result<&ContractFee, FutureMetaError> {
        let contract = self.contract(handle)?;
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
    pub fn fee_at_by_symbol(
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
    pub fn spec_at(
        &self,
        handle: ContractHandle,
        at: Timestamp,
    ) -> Result<&ContractSpec, FutureMetaError> {
        let contract = self.contract(handle)?;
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

    /// Look up the [`ContractSpec`] active at exact instant `at` directly across generations of `symbol`.
    ///
    /// # Errors
    ///
    /// Checks symbol validity (`ParseSymbol` / `UnknownContract`), then `at >= history_start_instant`
    /// (`BeforeHistory`), then searches spec instant intervals across generations (`NoVersionAt`).
    pub fn spec_at_by_symbol(
        &self,
        symbol: impl AsRef<str>,
        at: Timestamp,
    ) -> Result<&ContractSpec, FutureMetaError> {
        let raw = symbol.as_ref();
        let Some(entry) = self.storage.handles_by_symbol.get(raw) else {
            let parsed = ContractSymbol::parse(raw)?;
            return Err(FutureMetaError::UnknownContract(parsed));
        };
        self.check_instant_lower_bound(at)?;
        match entry {
            SymbolHandles::Single(handle) => {
                let (start, end) = self.storage.spec_ranges_by_contract[handle.index];
                if let Some(local) = find_at(&self.storage.spec_keys[start..end], at) {
                    return Ok(&self.storage.archive.specs[start + local]);
                }
                Err(FutureMetaError::NoVersionAt {
                    contract_id: None,
                    symbol: self.storage.archive.contracts[handle.index].symbol.clone(),
                    when: TemporalQuery::Instant(at),
                })
            }
            SymbolHandles::Multi(list) => {
                for &handle in list {
                    let (start, end) = self.storage.spec_ranges_by_contract[handle.index];
                    if let Some(local) = find_at(&self.storage.spec_keys[start..end], at) {
                        return Ok(&self.storage.archive.specs[start + local]);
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

    /// Look up the [`ContractSpec`] active on trading date `date` for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidHandle`], [`FutureMetaError::BeforeHistory`], or
    /// [`FutureMetaError::NoVersionAt`].
    #[inline]
    pub fn spec_on(
        &self,
        handle: ContractHandle,
        date: TradingDate,
    ) -> Result<&ContractSpec, FutureMetaError> {
        let contract = self.contract(handle)?;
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

    /// Resolve `symbol` active on `date` and look up its [`ContractSpec`].
    ///
    /// # Errors
    ///
    /// Returns symbol resolution, lower-bound, or coverage errors.
    pub fn spec_on_by_symbol(
        &self,
        symbol: impl AsRef<str>,
        date: TradingDate,
    ) -> Result<&ContractSpec, FutureMetaError> {
        let handle = self.resolve_on(symbol, date)?;
        self.spec_on(handle, date)
    }

    /// Iterate `(&Contract, &ContractFee)` pairs for `product` on `date` in ascending
    /// [`ContractId`] order, excluding contracts outside lifecycle or marked
    /// [`TradingStatus::NotTrading`] (retaining `Unknown` and DCE `F` monthly-average contracts).
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::UnknownProduct`] if the product is absent from the archive or
    /// [`FutureMetaError::BeforeHistory`] if `date < self.history_start()`.
    pub fn fees_on<'a>(
        &'a self,
        product: &ProductSymbol,
        date: TradingDate,
    ) -> Result<impl Iterator<Item = (&'a Contract, &'a ContractFee)> + use<'a>, FutureMetaError>
    {
        let handles = self.storage.handles_by_product[exchange_idx(product.exchange())]
            .get(product.code())
            .ok_or_else(|| FutureMetaError::UnknownProduct(product.clone()))?;
        self.check_date_lower_bound(date)?;
        Ok(handles.iter().filter_map(move |&handle| {
            let contract = &self.storage.archive.contracts[handle.index];
            if !contract.is_active_on(date) {
                return None;
            }
            let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
            let local = find_on(&self.storage.fee_keys[start..end], date)?;
            let key = &self.storage.fee_keys[start + local];
            if key.is_not_trading {
                None
            } else {
                Some((contract, &self.storage.archive.fees[start + local]))
            }
        }))
    }

    /// Iterate active, fee-covered handles for `product` in ascending contract ID order.
    /// Excludes `NotTrading`, retaining unknown status and DCE monthly-average contracts.
    ///
    /// # Errors
    /// Returns `UnknownProduct` before `BeforeHistory`.
    pub fn handles_on<'a>(
        &'a self,
        product: &ProductSymbol,
        date: TradingDate,
    ) -> Result<impl Iterator<Item = ContractHandle> + use<'a>, FutureMetaError> {
        let handles = self.storage.handles_by_product[exchange_idx(product.exchange())]
            .get(product.code())
            .ok_or_else(|| FutureMetaError::UnknownProduct(product.clone()))?;
        self.check_date_lower_bound(date)?;
        Ok(handles.iter().filter_map(move |&handle| {
            let contract = &self.storage.archive.contracts[handle.index];
            if !contract.is_active_on(date) {
                return None;
            }
            let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
            let local = find_on(&self.storage.fee_keys[start..end], date)?;
            let key = &self.storage.fee_keys[start + local];
            if key.is_not_trading {
                None
            } else {
                Some(handle)
            }
        }))
    }

    /// Borrow canonical ascending fee history; pending listings may have no fees yet.
    ///
    /// # Errors
    /// Returns [`FutureMetaError::InvalidHandle`] for a foreign handle.
    #[inline]
    pub fn fee_history(&self, handle: ContractHandle) -> Result<&[ContractFee], FutureMetaError> {
        self.validate_handle(handle)?;
        let (start, end) = self.storage.fee_ranges_by_contract[handle.index];
        Ok(&self.storage.archive.fees[start..end])
    }

    /// Borrow canonical ascending specification history.
    ///
    /// # Errors
    /// Returns [`FutureMetaError::InvalidHandle`] for a foreign handle.
    #[inline]
    pub fn spec_history(&self, handle: ContractHandle) -> Result<&[ContractSpec], FutureMetaError> {
        self.validate_handle(handle)?;
        let (start, end) = self.storage.spec_ranges_by_contract[handle.index];
        Ok(&self.storage.archive.specs[start..end])
    }

    /// Pre-compile [`PreparedFee`] snapshots for `handles` on `date` in caller slot order.
    ///
    /// Validates all handles before checking `date >= history_start()`, preserves duplicates, and
    /// returns the first [`FutureMetaError::NoVersionAt`] or
    /// [`FutureMetaError::UnsupportedFeeRule`] encountered.
    ///
    /// # Errors
    ///
    /// Returns handle, lower-bound, coverage, or unsupported-rule errors.
    pub fn prepare_fees(
        &self,
        handles: impl IntoIterator<Item = ContractHandle>,
        date: TradingDate,
    ) -> Result<Vec<PreparedFee>, FutureMetaError> {
        let handles: Vec<ContractHandle> = handles.into_iter().collect();
        for &handle in &handles {
            self.validate_handle(handle)?;
        }
        self.check_date_lower_bound(date)?;
        let mut out = Vec::with_capacity(handles.len());
        for handle in handles {
            let contract = &self.storage.archive.contracts[handle.index];
            let (f_start, f_end) = self.storage.fee_ranges_by_contract[handle.index];
            let fee_local =
                find_on(&self.storage.fee_keys[f_start..f_end], date).ok_or_else(|| {
                    FutureMetaError::NoVersionAt {
                        contract_id: Some(contract.id),
                        symbol: contract.symbol.clone(),
                        when: TemporalQuery::Date(date),
                    }
                })?;
            let fee = &self.storage.archive.fees[f_start + fee_local];

            let (s_start, s_end) = self.storage.spec_ranges_by_contract[handle.index];
            let spec_local =
                find_on(&self.storage.spec_keys[s_start..s_end], date).ok_or_else(|| {
                    FutureMetaError::NoVersionAt {
                        contract_id: Some(contract.id),
                        symbol: contract.symbol.clone(),
                        when: TemporalQuery::Date(date),
                    }
                })?;
            let spec = &self.storage.archive.specs[s_start + spec_local];
            out.push(compile_prepared_fee(contract, spec, fee)?);
        }
        Ok(out)
    }

    /// Construct an owned [`FeeCursors`] state machine initialized at instant `start`.
    ///
    /// # Errors
    ///
    /// Validates all handles first ([`FutureMetaError::InvalidHandle`]), then checks
    /// `start >= self.history_start_instant()` ([`FutureMetaError::BeforeHistory`]). Slots lacking
    /// coverage or carrying unknown rules at `start` still construct cleanly and isolate errors
    /// per slot.
    pub fn cursors(
        &self,
        handles: impl IntoIterator<Item = ContractHandle>,
        start: Timestamp,
    ) -> Result<FeeCursors, FutureMetaError> {
        let handles: Vec<ContractHandle> = handles.into_iter().collect();
        for &handle in &handles {
            self.validate_handle(handle)?;
        }
        self.check_instant_lower_bound(start)?;
        let len = handles.len();
        let mut slots = Vec::with_capacity(len);
        let mut slot_next_change = Vec::with_capacity(len);
        let mut next_change: Option<Timestamp> = None;

        for &handle in &handles {
            let (state, snc) = compute_slot_at(self, handle, start);
            if let Some(t) = snc {
                next_change = Some(next_change.map_or(t, |cur| cur.min(t)));
            }
            slots.push(state);
            slot_next_change.push(snc);
        }

        Ok(FeeCursors {
            meta: self.clone(),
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
    pub fn trading_day_cursors(
        &self,
        handles: impl IntoIterator<Item = ContractHandle>,
        start: TradingDate,
    ) -> Result<TradingDayCursors, FutureMetaError> {
        let handles: Vec<ContractHandle> = handles.into_iter().collect();
        for &handle in &handles {
            self.validate_handle(handle)?;
        }
        self.check_date_lower_bound(start)?;
        let len = handles.len();
        let mut slots = Vec::with_capacity(len);
        let mut slot_next_change = Vec::with_capacity(len);
        let mut next_change: Option<TradingDate> = None;

        for &handle in &handles {
            let (state, snc) = compute_slot_on(self, handle, start);
            if let Some(t) = snc {
                next_change = Some(next_change.map_or(t, |cur| cur.min(t)));
            }
            slots.push(state);
            slot_next_change.push(snc);
        }

        Ok(TradingDayCursors {
            meta: self.clone(),
            handles,
            slot_next_change,
            slots,
            last: start,
            next_change,
        })
    }
    #[inline]
    fn validate_handle(&self, handle: ContractHandle) -> Result<(), FutureMetaError> {
        let valid = self
            .storage
            .archive
            .contracts
            .get(handle.index)
            .is_some_and(|c| handle.token == self.token && c.id == handle.contract_id);
        if valid {
            Ok(())
        } else {
            Err(FutureMetaError::InvalidHandle)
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
    Prepared(PreparedFee),
    NoVersion,
    UnsupportedRule { leg: FeeLeg, fee_idx: usize },
}

/// Owned, monotonic cursor table tracking both fee and spec transitions per slot.
#[derive(Clone, Debug)]
pub struct FeeCursors {
    meta: FutureMeta,
    handles: Vec<ContractHandle>,
    slot_next_change: Vec<Option<Timestamp>>,
    slots: Vec<CursorSlotState>,
    last: Timestamp,
    next_change: Option<Timestamp>,
}

impl FeeCursors {
    /// Current cursor timestamp, including the initial position before advancement.
    #[must_use]
    pub const fn position(&self) -> Timestamp {
        self.last
    }

    /// Contract handles in caller slot order.
    #[must_use]
    pub fn handles(&self) -> &[ContractHandle] {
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
                let (state, snc) = compute_slot_at(&self.meta, self.handles[i], at);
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
    ) -> Result<&PreparedFee, FutureMetaError> {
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
    pub fn current(&self, slot: usize) -> Result<&PreparedFee, FutureMetaError> {
        let Some(state) = self.slots.get(slot) else {
            return Err(FutureMetaError::InvalidFeeSlot(slot));
        };
        match state {
            CursorSlotState::Prepared(pf) => Ok(pf),
            CursorSlotState::NoVersion | CursorSlotState::UnsupportedRule { .. } => {
                self.current_error(slot, *state)
            }
        }
    }

    #[cold]
    fn current_error(
        &self,
        slot: usize,
        state: CursorSlotState,
    ) -> Result<&PreparedFee, FutureMetaError> {
        let contract = &self.meta.storage.archive.contracts[self.handles[slot].index];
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
            CursorSlotState::Prepared(_) => unreachable!("handled in current fast path"),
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
    handles: Vec<ContractHandle>,
    slot_next_change: Vec<Option<TradingDate>>,
    slots: Vec<CursorSlotState>,
    last: TradingDate,
    next_change: Option<TradingDate>,
}

impl TradingDayCursors {
    /// Current cursor trading date, including the initial position before advancement.
    #[must_use]
    pub const fn position(&self) -> TradingDate {
        self.last
    }

    /// Contract handles in caller slot order.
    #[must_use]
    pub fn handles(&self) -> &[ContractHandle] {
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
                let (state, snc) = compute_slot_on(&self.meta, self.handles[i], at);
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
    ) -> Result<&PreparedFee, FutureMetaError> {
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
    pub fn current(&self, slot: usize) -> Result<&PreparedFee, FutureMetaError> {
        let Some(state) = self.slots.get(slot) else {
            return Err(FutureMetaError::InvalidFeeSlot(slot));
        };
        match state {
            CursorSlotState::Prepared(pf) => Ok(pf),
            CursorSlotState::NoVersion | CursorSlotState::UnsupportedRule { .. } => {
                self.current_error(slot, *state)
            }
        }
    }

    #[cold]
    fn current_error(
        &self,
        slot: usize,
        state: CursorSlotState,
    ) -> Result<&PreparedFee, FutureMetaError> {
        let contract = &self.meta.storage.archive.contracts[self.handles[slot].index];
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
            CursorSlotState::Prepared(_) => unreachable!("handled in current fast path"),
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
) -> Result<PreparedFee, FutureMetaError> {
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

    Ok(PreparedFee {
        lot_size,
        tick_size: spec.tick_size,
        buy_margin_ratio: fee.buy_margin_rate.map(|pct| pct / 100.0),
        sell_margin_ratio: fee.sell_margin_rate.map(|pct| pct / 100.0),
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
    match spec {
        FeeSpec::CnyPerLot { amount } => Ok((*amount, 0.0)),
        FeeSpec::TurnoverRatePerTenThousand { rate } => Ok((0.0, lot_size * (*rate) / 10_000.0)),
        FeeSpec::Zero => Ok((0.0, 0.0)),
        FeeSpec::Unknown { .. } => Err(FutureMetaError::UnsupportedFeeRule {
            contract_id: contract.id,
            symbol: contract.symbol.clone(),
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

#[cfg(test)]
mod tests {
    use super::{PreparedFee, VersionKey};

    #[test]
    fn hot_path_sizes_are_pinned() {
        // 64-bit layout baselines: `VersionKey` stayed at 32 bytes when its
        // date fields became `TradingDate`/`Option<TradingDate>` (padding
        // absorbs the discriminant); `PreparedFee` grew 80 -> 128 bytes with
        // tick/margin/status. Update deliberately when fields change.
        assert_eq!(std::mem::size_of::<VersionKey>(), 32);
        assert_eq!(std::mem::size_of::<PreparedFee>(), 128);
    }
}
