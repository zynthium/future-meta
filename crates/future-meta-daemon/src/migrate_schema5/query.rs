//! Prototype 1.0 read-only query engine and owned `FeeCursors` state machine (§4).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::model::{
    Contract, ContractFee, ContractId, ContractSpec, ContractSymbol, FeeArchive, FeeLeg, FeeSpec,
    ProductSymbol, PrototypeError, TemporalQuery, Timestamp, TradingDate, TradingStatus,
};

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn alloc_handle_token() -> u64 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ContractHandle {
    token: u64,
    index: usize,
    contract_id: ContractId,
}

impl ContractHandle {
    #[must_use]
    pub const fn contract_id(self) -> ContractId {
        self.contract_id
    }
}

#[derive(Copy, Clone, PartialEq, Debug)]
pub struct PreparedFee {
    lot_size: f64,
    open_fixed_per_lot: f64,
    open_price_rate: f64,
    close_yesterday_fixed_per_lot: f64,
    close_yesterday_price_rate: f64,
    close_today_fixed_per_lot: f64,
    close_today_price_rate: f64,
    intraday_open: Option<(f64, f64)>,
}

impl PreparedFee {
    #[must_use]
    #[inline]
    pub const fn lot_size(&self) -> f64 {
        self.lot_size
    }

    #[must_use]
    #[inline]
    pub fn open_amount(&self, price: f64, lots: f64) -> f64 {
        self.open_fixed_per_lot * lots + price * self.lot_size * lots * self.open_price_rate
    }

    #[must_use]
    #[inline]
    pub fn close_yesterday_amount(&self, price: f64, lots: f64) -> f64 {
        self.close_yesterday_fixed_per_lot * lots
            + price * self.lot_size * lots * self.close_yesterday_price_rate
    }

    #[must_use]
    #[inline]
    pub fn close_today_amount(&self, price: f64, lots: f64) -> f64 {
        self.close_today_fixed_per_lot * lots
            + price * self.lot_size * lots * self.close_today_price_rate
    }

    #[must_use]
    #[inline]
    pub fn intraday_open_amount(&self, price: f64, lots: f64) -> Option<f64> {
        self.intraday_open.map(|(fixed_per_lot, price_rate)| {
            fixed_per_lot * lots + price * self.lot_size * lots * price_rate
        })
    }
}

trait TimedVersion {
    fn trading_date(&self) -> TradingDate;
    fn trading_date_to(&self) -> Option<TradingDate>;
    fn effective_from(&self) -> Timestamp;
    fn effective_to(&self) -> Option<Timestamp>;
}

impl TimedVersion for ContractSpec {
    fn trading_date(&self) -> TradingDate {
        self.trading_date
    }

    fn trading_date_to(&self) -> Option<TradingDate> {
        self.trading_date_to
    }

    fn effective_from(&self) -> Timestamp {
        self.effective_from
    }

    fn effective_to(&self) -> Option<Timestamp> {
        self.effective_to
    }
}

impl TimedVersion for ContractFee {
    fn trading_date(&self) -> TradingDate {
        self.trading_date
    }

    fn trading_date_to(&self) -> Option<TradingDate> {
        self.trading_date_to
    }

    fn effective_from(&self) -> Timestamp {
        self.effective_from
    }

    fn effective_to(&self) -> Option<Timestamp> {
        self.effective_to
    }
}

fn find_on<T: TimedVersion>(versions: &[T], date: TradingDate) -> Option<&T> {
    let pos = versions.partition_point(|v| v.trading_date() <= date);
    if pos == 0 {
        return None;
    }
    let v = &versions[pos - 1];
    v.trading_date_to().is_none_or(|to| date < to).then_some(v)
}

fn find_at<T: TimedVersion>(versions: &[T], at: Timestamp) -> Option<(usize, &T)> {
    let pos = versions.partition_point(|v| v.effective_from() <= at);
    if pos == 0 {
        return None;
    }
    let idx = pos - 1;
    let v = &versions[idx];
    v.effective_to()
        .is_none_or(|to| at < to)
        .then_some((idx, v))
}

fn next_version_boundary_after<T: TimedVersion>(
    versions: &[T],
    at: Timestamp,
) -> Option<Timestamp> {
    let pos = versions.partition_point(|v| v.effective_from() <= at);
    let mut earliest: Option<Timestamp> = None;
    if pos > 0 {
        let cur = &versions[pos - 1];
        if let Some(et) = cur.effective_to()
            && et > at
        {
            earliest = Some(et);
        }
    }
    if let Some(next_v) = versions.get(pos) {
        let nf = next_v.effective_from();
        earliest = Some(earliest.map_or(nf, |cur_min| cur_min.min(nf)));
    }
    earliest
}

#[derive(Debug)]
struct Storage {
    archive: FeeArchive,
    handles_by_symbol: HashMap<String, Vec<ContractHandle>>,
    handles_by_product: HashMap<ProductSymbol, Vec<ContractHandle>>,
    spec_ranges_by_contract: Vec<(usize, usize)>,
    fee_ranges_by_contract: Vec<(usize, usize)>,
}

#[derive(Clone, Debug)]
pub struct FutureMetaV5 {
    storage: Arc<Storage>,
    token: u64,
}

impl FutureMetaV5 {
    /// Build an indexed read-only client from an archive after running `validate()`.
    ///
    /// # Errors
    ///
    /// Returns validation errors when `archive` violates any Schema 5 invariant.
    pub fn from_archive(archive: FeeArchive) -> Result<Self, PrototypeError> {
        archive.validate()?;
        let token = alloc_handle_token();

        let mut idx_by_id = HashMap::with_capacity(archive.contracts.len());
        let mut handles_by_symbol: HashMap<String, Vec<(usize, ContractHandle)>> =
            HashMap::with_capacity(archive.contracts.len());
        let mut handles_by_product: HashMap<ProductSymbol, Vec<ContractHandle>> = HashMap::new();

        for (index, c) in archive.contracts.iter().enumerate() {
            idx_by_id.insert(c.id, index);
            let h = ContractHandle {
                token,
                index,
                contract_id: c.id,
            };
            handles_by_symbol
                .entry(c.symbol.as_str().to_owned())
                .or_default()
                .push((index, h));
            handles_by_product
                .entry(c.symbol.product())
                .or_default()
                .push(h);
        }

        // Order symbol generations by lifecycle ascending
        let mut sym_map = HashMap::with_capacity(handles_by_symbol.len());
        for (sym, mut pairs) in handles_by_symbol {
            pairs.sort_by_key(|&(idx, _)| {
                let c = &archive.contracts[idx];
                (c.listing_date, c.expiry_date, c.id)
            });
            sym_map.insert(sym, pairs.into_iter().map(|(_, h)| h).collect());
        }

        // Contracts are already sorted by id ascending, so product buckets preserve id order
        let spec_ranges_by_contract =
            build_contiguous_ranges(&archive.specs, &idx_by_id, |s| s.contract_id);
        let fee_ranges_by_contract =
            build_contiguous_ranges(&archive.fees, &idx_by_id, |f| f.contract_id);

        Ok(Self {
            storage: Arc::new(Storage {
                archive,
                handles_by_symbol: sym_map,
                handles_by_product,
                spec_ranges_by_contract,
                fee_ranges_by_contract,
            }),
            token,
        })
    }

    /// Decode Wire v5 bytes and build a query client.
    ///
    /// # Errors
    ///
    /// Returns decode or validation errors.
    pub fn from_encoded_bytes(bytes: &[u8]) -> Result<Self, PrototypeError> {
        let archive = FeeArchive::decode(bytes)?;
        Self::from_archive(archive)
    }

    #[must_use]
    pub fn archive(&self) -> &FeeArchive {
        &self.storage.archive
    }

    #[must_use]
    pub fn contracts(&self) -> &[Contract] {
        &self.storage.archive.contracts
    }

    #[must_use]
    pub fn history_start(&self) -> TradingDate {
        self.storage.archive.history_start
    }

    #[must_use]
    pub fn last_fee_change_date(&self) -> TradingDate {
        self.storage.archive.last_fee_change_date
    }

    #[must_use]
    pub fn history_start_instant(&self) -> Timestamp {
        self.storage.archive.history_start_instant
    }

    #[must_use]
    pub fn generated_at(&self) -> Timestamp {
        self.storage.archive.generated_at
    }

    /// Resolve a contract symbol when unique across the entire archive.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::ParseSymbol`], [`PrototypeError::UnknownContract`], or [`PrototypeError::AmbiguousContract`].
    pub fn resolve(&self, symbol: impl AsRef<str>) -> Result<ContractHandle, PrototypeError> {
        let parsed = ContractSymbol::parse(symbol.as_ref())?;
        let list = self
            .storage
            .handles_by_symbol
            .get(parsed.as_str())
            .ok_or(PrototypeError::UnknownContract(parsed.clone()))?;
        if list.len() == 1 {
            Ok(list[0])
        } else {
            Err(PrototypeError::AmbiguousContract { symbol: parsed })
        }
    }

    /// Resolve the unique identity active on `date`.
    ///
    /// # Errors
    ///
    /// Checks symbol validity first, then history lower bound, then lifecycle overlap.
    pub fn resolve_on(
        &self,
        symbol: impl AsRef<str>,
        date: TradingDate,
    ) -> Result<ContractHandle, PrototypeError> {
        let parsed = ContractSymbol::parse(symbol.as_ref())?;
        let list = self
            .storage
            .handles_by_symbol
            .get(parsed.as_str())
            .ok_or_else(|| PrototypeError::UnknownContract(parsed.clone()))?;
        self.check_date_lower_bound(date)?;
        for &h in list {
            if self.storage.archive.contracts[h.index].is_active_on(date) {
                return Ok(h);
            }
        }
        Err(PrototypeError::NoVersionAt {
            contract_id: None,
            symbol: parsed,
            when: TemporalQuery::Date(date),
        })
    }

    /// Return contract metadata for a validated handle.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidHandle`] if `handle` does not belong to this client.
    pub fn contract(&self, handle: ContractHandle) -> Result<&Contract, PrototypeError> {
        self.validate_handle(handle)?;
        Ok(&self.storage.archive.contracts[handle.index])
    }

    /// Query fee rule by handle on trading date.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidHandle`], [`PrototypeError::BeforeHistory`], or [`PrototypeError::NoVersionAt`].
    pub fn fee_on(
        &self,
        handle: ContractHandle,
        date: TradingDate,
    ) -> Result<&ContractFee, PrototypeError> {
        let contract = self.contract(handle)?;
        self.check_date_lower_bound(date)?;
        find_on(self.fees_slice(handle.index), date).ok_or_else(|| PrototypeError::NoVersionAt {
            contract_id: Some(contract.id),
            symbol: contract.symbol.clone(),
            when: TemporalQuery::Date(date),
        })
    }

    /// Resolve by symbol and date, then query fee rule.
    ///
    /// # Errors
    ///
    /// Returns symbol, lower-bound, or coverage errors.
    pub fn fee_on_by_symbol(
        &self,
        symbol: impl AsRef<str>,
        date: TradingDate,
    ) -> Result<&ContractFee, PrototypeError> {
        let handle = self.resolve_on(symbol, date)?;
        self.fee_on(handle, date)
    }

    /// Query spec by handle at exact timestamp.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidHandle`], [`PrototypeError::BeforeHistory`], or [`PrototypeError::NoVersionAt`].
    pub fn spec_at(
        &self,
        handle: ContractHandle,
        at: Timestamp,
    ) -> Result<&ContractSpec, PrototypeError> {
        let contract = self.contract(handle)?;
        self.check_instant_lower_bound(at)?;
        find_at(self.specs_slice(handle.index), at)
            .map(|(_, s)| s)
            .ok_or_else(|| PrototypeError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Instant(at),
            })
    }

    /// Query spec directly by symbol and exact timestamp across candidate generations (§4.1).
    ///
    /// # Errors
    ///
    /// Returns symbol, lower-bound, or `NoVersionAt` errors.
    pub fn spec_at_by_symbol(
        &self,
        symbol: impl AsRef<str>,
        at: Timestamp,
    ) -> Result<&ContractSpec, PrototypeError> {
        let parsed = ContractSymbol::parse(symbol.as_ref())?;
        let list = self
            .storage
            .handles_by_symbol
            .get(parsed.as_str())
            .ok_or_else(|| PrototypeError::UnknownContract(parsed.clone()))?;
        self.check_instant_lower_bound(at)?;
        for &h in list {
            if let Some((_, s)) = find_at(self.specs_slice(h.index), at) {
                return Ok(s);
            }
        }
        Err(PrototypeError::NoVersionAt {
            contract_id: None,
            symbol: parsed,
            when: TemporalQuery::Instant(at),
        })
    }

    /// Query spec by handle on trading date.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidHandle`], [`PrototypeError::BeforeHistory`], or [`PrototypeError::NoVersionAt`].
    pub fn spec_on(
        &self,
        handle: ContractHandle,
        date: TradingDate,
    ) -> Result<&ContractSpec, PrototypeError> {
        let contract = self.contract(handle)?;
        self.check_date_lower_bound(date)?;
        find_on(self.specs_slice(handle.index), date).ok_or_else(|| PrototypeError::NoVersionAt {
            contract_id: Some(contract.id),
            symbol: contract.symbol.clone(),
            when: TemporalQuery::Date(date),
        })
    }

    /// Resolve by symbol and date, then query spec.
    ///
    /// # Errors
    ///
    /// Returns symbol, lower-bound, or coverage errors.
    pub fn spec_on_by_symbol(
        &self,
        symbol: impl AsRef<str>,
        date: TradingDate,
    ) -> Result<&ContractSpec, PrototypeError> {
        let handle = self.resolve_on(symbol, date)?;
        self.spec_on(handle, date)
    }

    /// Iterate `(contract, fee)` pairs for `product` on `date` in ascending `ContractId` order.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::UnknownProduct`] or [`PrototypeError::BeforeHistory`].
    pub fn fees_on<'a>(
        &'a self,
        product: &ProductSymbol,
        date: TradingDate,
    ) -> Result<impl Iterator<Item = (&'a Contract, &'a ContractFee)> + use<'a>, PrototypeError>
    {
        let handles = self
            .storage
            .handles_by_product
            .get(product)
            .ok_or_else(|| PrototypeError::UnknownProduct(product.clone()))?;
        self.check_date_lower_bound(date)?;
        Ok(handles.iter().filter_map(move |&h| {
            let contract = &self.storage.archive.contracts[h.index];
            if !contract.is_active_on(date) {
                return None;
            }
            let fee = find_on(self.fees_slice(h.index), date)?;
            if fee.trading_status == TradingStatus::NotTrading {
                None
            } else {
                Some((contract, fee))
            }
        }))
    }

    /// Prepare batch daily fee coefficients in caller handle order (§4.1).
    ///
    /// # Errors
    ///
    /// Validates all handles, then `date`, then compiles every slot in order (failing on first `NoVersionAt` or `UnsupportedFeeRule`).
    pub fn prepare_fees(
        &self,
        handles: impl IntoIterator<Item = ContractHandle>,
        date: TradingDate,
    ) -> Result<Vec<PreparedFee>, PrototypeError> {
        let handles: Vec<ContractHandle> = handles.into_iter().collect();
        for &h in &handles {
            self.validate_handle(h)?;
        }
        self.check_date_lower_bound(date)?;
        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            let contract = &self.storage.archive.contracts[h.index];
            let fee = find_on(self.fees_slice(h.index), date).ok_or_else(|| {
                PrototypeError::NoVersionAt {
                    contract_id: Some(contract.id),
                    symbol: contract.symbol.clone(),
                    when: TemporalQuery::Date(date),
                }
            })?;
            let spec = find_on(self.specs_slice(h.index), date).ok_or_else(|| {
                PrototypeError::NoVersionAt {
                    contract_id: Some(contract.id),
                    symbol: contract.symbol.clone(),
                    when: TemporalQuery::Date(date),
                }
            })?;
            out.push(compile_prepared_fee(contract, spec.lot_size, fee)?);
        }
        Ok(out)
    }

    /// Construct an owned cursor table initialized at `start` (§4.4).
    ///
    /// # Errors
    ///
    /// Validates all handles (`InvalidHandle`), then checks `start >= history_start_instant` (`BeforeHistory`).
    pub fn cursors(
        &self,
        handles: impl IntoIterator<Item = ContractHandle>,
        start: Timestamp,
    ) -> Result<FeeCursorsV5, PrototypeError> {
        let handles: Vec<ContractHandle> = handles.into_iter().collect();
        for &h in &handles {
            self.validate_handle(h)?;
        }
        self.check_instant_lower_bound(start)?;
        let mut slots = vec![CursorSlotState::NoVersion; handles.len()];
        let next_change = compute_slots_at(self, &handles, start, &mut slots);
        Ok(FeeCursorsV5 {
            meta: self.clone(),
            handles,
            last: start,
            next_change,
            slots,
        })
    }

    fn validate_handle(&self, handle: ContractHandle) -> Result<(), PrototypeError> {
        let valid = self
            .storage
            .archive
            .contracts
            .get(handle.index)
            .is_some_and(|c| handle.token == self.token && c.id == handle.contract_id);
        if valid {
            Ok(())
        } else {
            Err(PrototypeError::InvalidHandle)
        }
    }

    fn check_date_lower_bound(&self, date: TradingDate) -> Result<(), PrototypeError> {
        if date < self.storage.archive.history_start {
            return Err(PrototypeError::BeforeHistory {
                requested: TemporalQuery::Date(date),
                history_start: self.storage.archive.history_start,
                history_start_instant: self.storage.archive.history_start_instant,
            });
        }
        Ok(())
    }

    fn check_instant_lower_bound(&self, at: Timestamp) -> Result<(), PrototypeError> {
        if at < self.storage.archive.history_start_instant {
            return Err(PrototypeError::BeforeHistory {
                requested: TemporalQuery::Instant(at),
                history_start: self.storage.archive.history_start,
                history_start_instant: self.storage.archive.history_start_instant,
            });
        }
        Ok(())
    }

    fn specs_slice(&self, contract_idx: usize) -> &[ContractSpec] {
        let (start, end) = self.storage.spec_ranges_by_contract[contract_idx];
        &self.storage.archive.specs[start..end]
    }

    fn fees_slice(&self, contract_idx: usize) -> &[ContractFee] {
        let (start, end) = self.storage.fee_ranges_by_contract[contract_idx];
        &self.storage.archive.fees[start..end]
    }
}

#[derive(Clone, Debug)]
enum CursorSlotState {
    Prepared(PreparedFee),
    NoVersion,
    UnsupportedRule { leg: FeeLeg, spec: FeeSpec },
}

#[derive(Clone, Debug)]
pub struct FeeCursorsV5 {
    meta: FutureMetaV5,
    handles: Vec<ContractHandle>,
    last: Timestamp,
    next_change: Option<Timestamp>,
    slots: Vec<CursorSlotState>,
}

impl FeeCursorsV5 {
    #[must_use]
    pub const fn len(&self) -> usize {
        self.slots.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    #[must_use]
    pub const fn next_change(&self) -> Option<Timestamp> {
        self.next_change
    }

    /// Return the slot's cached state at the cursor's current position.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidFeeSlot`], [`PrototypeError::NoVersionAt`], or [`PrototypeError::UnsupportedFeeRule`].
    #[inline]
    pub fn current(&self, slot: usize) -> Result<&PreparedFee, PrototypeError> {
        let Some(state) = self.slots.get(slot) else {
            return Err(PrototypeError::InvalidFeeSlot(slot));
        };
        let handle = self.handles[slot];
        let contract = &self.meta.storage.archive.contracts[handle.index];
        match state {
            CursorSlotState::Prepared(pf) => Ok(pf),
            CursorSlotState::NoVersion => Err(PrototypeError::NoVersionAt {
                contract_id: Some(contract.id),
                symbol: contract.symbol.clone(),
                when: TemporalQuery::Instant(self.last),
            }),
            CursorSlotState::UnsupportedRule { leg, spec } => {
                Err(PrototypeError::UnsupportedFeeRule {
                    contract_id: contract.id,
                    symbol: contract.symbol.clone(),
                    leg: *leg,
                    spec: spec.clone(),
                })
            }
        }
    }

    /// Monotonically advance all slots to `at`.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::NonMonotonicTimestamp`] without modifying state if `at < self.last`.
    #[inline]
    pub fn advance_to(&mut self, at: Timestamp) -> Result<(), PrototypeError> {
        if at < self.last {
            return Err(PrototypeError::NonMonotonicTimestamp {
                previous: self.last,
                requested: at,
            });
        }
        if self.next_change.is_none_or(|nc| at < nc) {
            self.last = at;
            return Ok(());
        }
        self.last = at;
        self.next_change = compute_slots_at(&self.meta, &self.handles, at, &mut self.slots);
        Ok(())
    }

    /// Advance to `at` and read `slot`.
    ///
    /// # Errors
    ///
    /// Checks `slot < len()`, then monotonicity `at >= self.last`, then commits advance and returns `current(slot)`.
    #[inline]
    pub fn advance_and_get(
        &mut self,
        slot: usize,
        at: Timestamp,
    ) -> Result<&PreparedFee, PrototypeError> {
        if slot >= self.slots.len() {
            return Err(PrototypeError::InvalidFeeSlot(slot));
        }
        self.advance_to(at)?;
        self.current(slot)
    }
}

fn compute_slots_at(
    meta: &FutureMetaV5,
    handles: &[ContractHandle],
    at: Timestamp,
    slots: &mut [CursorSlotState],
) -> Option<Timestamp> {
    let mut next_change: Option<Timestamp> = None;
    for (idx, &handle) in handles.iter().enumerate() {
        let fees = meta.fees_slice(handle.index);
        let specs = meta.specs_slice(handle.index);

        if let Some(nf) = next_version_boundary_after(fees, at) {
            next_change = Some(next_change.map_or(nf, |cur| cur.min(nf)));
        }
        if let Some(ns) = next_version_boundary_after(specs, at) {
            next_change = Some(next_change.map_or(ns, |cur| cur.min(ns)));
        }

        let fee_hit = find_at(fees, at);
        let spec_hit = find_at(specs, at);
        slots[idx] = match (fee_hit, spec_hit) {
            (Some((_, f)), Some((_, s))) => {
                let contract = &meta.storage.archive.contracts[handle.index];
                match compile_prepared_fee(contract, s.lot_size, f) {
                    Ok(pf) => CursorSlotState::Prepared(pf),
                    Err(PrototypeError::UnsupportedFeeRule { leg, spec, .. }) => {
                        CursorSlotState::UnsupportedRule { leg, spec }
                    }
                    Err(_) => CursorSlotState::NoVersion,
                }
            }
            _ => CursorSlotState::NoVersion,
        };
    }
    next_change
}

fn compile_prepared_fee(
    contract: &Contract,
    lot_size: f64,
    fee: &ContractFee,
) -> Result<PreparedFee, PrototypeError> {
    let (open_fixed_per_lot, open_price_rate) = compile_leg(contract, FeeLeg::Open, &fee.open_fee)?;
    let (close_yesterday_fixed_per_lot, close_yesterday_price_rate) =
        compile_leg(contract, FeeLeg::CloseYesterday, &fee.close_yesterday_fee)?;
    let (close_today_fixed_per_lot, close_today_price_rate) =
        compile_leg(contract, FeeLeg::CloseToday, &fee.close_today_fee)?;
    let intraday_open = fee
        .intraday_open_fee
        .as_ref()
        .map(|spec| compile_leg(contract, FeeLeg::IntradayOpen, spec))
        .transpose()?;

    Ok(PreparedFee {
        lot_size,
        open_fixed_per_lot,
        open_price_rate,
        close_yesterday_fixed_per_lot,
        close_yesterday_price_rate,
        close_today_fixed_per_lot,
        close_today_price_rate,
        intraday_open,
    })
}

fn compile_leg(
    contract: &Contract,
    leg: FeeLeg,
    spec: &FeeSpec,
) -> Result<(f64, f64), PrototypeError> {
    match spec {
        FeeSpec::CnyPerLot { amount } => Ok((*amount, 0.0)),
        FeeSpec::TurnoverRatePerTenThousand { rate } => Ok((0.0, *rate / 10_000.0)),
        FeeSpec::Zero => Ok((0.0, 0.0)),
        FeeSpec::Unknown { .. } => Err(PrototypeError::UnsupportedFeeRule {
            contract_id: contract.id,
            symbol: contract.symbol.clone(),
            leg,
            spec: spec.clone(),
        }),
    }
}

fn build_contiguous_ranges<T, F>(
    items: &[T],
    idx_by_id: &HashMap<ContractId, usize>,
    id_fn: F,
) -> Vec<(usize, usize)>
where
    F: Fn(&T) -> ContractId,
{
    let mut ranges = vec![(0, 0); idx_by_id.len()];
    let mut i = 0;
    while i < items.len() {
        let cid = id_fn(&items[i]);
        let start = i;
        while i < items.len() && id_fn(&items[i]) == cid {
            i += 1;
        }
        ranges[idx_by_id[&cid]] = (start, i);
    }
    ranges
}
