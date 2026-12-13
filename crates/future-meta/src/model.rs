//! Core archive domain records, constructors, canonical ordering, and 13 invariant checks.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::error::{FutureMetaError, InvalidArchiveError, VersionKind};
use crate::symbol::{ContractId, ContractSymbol};
use crate::time::{Timestamp, TradingDate};

/// Individual fee component within a [`ContractFee`] rule.
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum FeeLeg {
    /// Opening position fee.
    Open,
    /// Closing yesterday/historical position fee.
    CloseYesterday,
    /// Closing today's intraday position fee.
    CloseToday,
    /// Preferential intraday open fee when published separately.
    IntradayOpen,
}

/// Official trading status recorded for a contract fee version.
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum TradingStatus {
    /// Contract is tradable under normal trading rules.
    Trading,
    /// Contract is halted / non-trading for the version interval.
    NotTrading,
    /// Trading status was not published or could not be normalized.
    Unknown,
}

/// Exchange fee formula for a single trading leg, serialized in externally tagged form.
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum FeeSpec {
    /// Fixed CNY amount charged per lot (`amount > 0.0`, finite).
    CnyPerLot {
        /// Positive CNY amount per lot.
        amount: f64,
    },
    /// Rate charged per 10,000 of notional turnover (`rate > 0.0`, finite).
    TurnoverRatePerTenThousand {
        /// Positive fee rate in 1/10,000 (`0.0001`).
        rate: f64,
    },
    /// Exact zero fee (explicitly canonicalized from `0.0` / `-0.0` across units).
    Zero,
    /// Unparseable or unmodeled official fee rule preserving optional source text.
    Unknown {
        /// Optional unparsed official rule description when published.
        raw_text: Option<String>,
    },
}

impl FeeSpec {
    /// Construct a per-lot fee spec; normalizes `0.0`/`-0.0` to `Zero` and rejects negative/non-finite inputs.
    #[must_use]
    pub fn cny_per_lot(amount: f64) -> Option<Self> {
        if amount == 0.0 {
            Some(Self::Zero)
        } else if amount.is_finite() && amount > 0.0 {
            Some(Self::CnyPerLot { amount })
        } else {
            None
        }
    }

    /// Construct a turnover-rate fee spec (`1/10,000`); normalizes zero to `Zero` and rejects negative/non-finite inputs.
    #[must_use]
    pub fn turnover_rate_per_ten_thousand(rate: f64) -> Option<Self> {
        if rate == 0.0 {
            Some(Self::Zero)
        } else if rate.is_finite() && rate > 0.0 {
            Some(Self::TurnoverRatePerTenThousand { rate })
        } else {
            None
        }
    }

    /// Canonical zero fee specifier.
    #[must_use]
    pub const fn zero() -> Self {
        Self::Zero
    }

    /// Unknown / unmodeled official fee specifier with optional raw source description.
    #[must_use]
    pub fn unknown(raw_text: Option<String>) -> Self {
        Self::Unknown { raw_text }
    }

    pub(crate) fn is_canonical(&self) -> bool {
        match self {
            Self::CnyPerLot { amount } => amount.is_finite() && *amount > 0.0,
            Self::TurnoverRatePerTenThousand { rate } => rate.is_finite() && *rate > 0.0,
            Self::Zero | Self::Unknown { .. } => true,
        }
    }
}

/// Concrete futures contract identity and lifecycle bounds.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Contract {
    /// Permanent unique contract identity within the official history lineage.
    pub id: ContractId,
    /// Canonical `EXCHANGE.local` symbol (may recur across distant generations).
    pub symbol: ContractSymbol,
    /// First exchange trading date when known.
    pub listing_date: Option<TradingDate>,
    /// Last exchange trading date when known.
    pub expiry_date: Option<TradingDate>,
}

impl Contract {
    /// Construct a [`Contract`] record (validity is checked on [`FeeArchive::validate`]).
    #[must_use]
    pub fn new(
        id: ContractId,
        symbol: ContractSymbol,
        listing_date: Option<TradingDate>,
        expiry_date: Option<TradingDate>,
    ) -> Self {
        Self {
            id,
            symbol,
            listing_date,
            expiry_date,
        }
    }

    /// Boundary-only lifecycle check: `None` leaves that end unbounded and only excludes dates
    /// outside known `[listing_date, expiry_date]` bounds.
    #[must_use]
    pub fn is_active_on(&self, date: TradingDate) -> bool {
        self.listing_date.is_none_or(|l| date >= l) && self.expiry_date.is_none_or(|e| date <= e)
    }
}

/// Contract multiplier and minimum tick size valid over synchronized date and instant intervals.
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContractSpec {
    /// Contract ID owning this specification version.
    pub contract_id: ContractId,
    /// Units per contract lot (`> 0.0`, finite).
    pub lot_size: f64,
    /// Minimum price increment (`> 0.0`, finite).
    pub tick_size: f64,
    /// Inclusive starting exchange trading date.
    pub trading_date: TradingDate,
    /// Exclusive ending exchange trading date (`None` = open-ended).
    pub trading_date_to: Option<TradingDate>,
    /// Inclusive query switch instant (§4.3).
    pub effective_from: Timestamp,
    /// Exclusive ending instant (`None` iff `trading_date_to` is `None`).
    pub effective_to: Option<Timestamp>,
}

impl ContractSpec {
    /// Construct a [`ContractSpec`] version record.
    #[must_use]
    pub fn new(
        contract_id: ContractId,
        lot_size: f64,
        tick_size: f64,
        trading_date: TradingDate,
        trading_date_to: Option<TradingDate>,
        effective_from: Timestamp,
        effective_to: Option<Timestamp>,
    ) -> Self {
        Self {
            contract_id,
            lot_size,
            tick_size,
            trading_date,
            trading_date_to,
            effective_from,
            effective_to,
        }
    }

    /// Price value per minimum tick (`lot_size * tick_size`).
    #[must_use]
    pub const fn tick_value(&self) -> f64 {
        self.lot_size * self.tick_size
    }
}

/// Exchange margin rates, fee legs, and trading status over synchronized date and instant intervals.
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContractFee {
    /// Contract ID owning this fee version.
    pub contract_id: ContractId,
    /// Long-side margin rate percentage (`0.0..=100.0`) when published.
    pub buy_margin_rate: Option<f64>,
    /// Short-side margin rate percentage (`0.0..=100.0`) when published.
    pub sell_margin_rate: Option<f64>,
    /// Opening fee specification.
    pub open_fee: FeeSpec,
    /// Closing yesterday position fee specification.
    pub close_yesterday_fee: FeeSpec,
    /// Closing today position fee specification.
    pub close_today_fee: FeeSpec,
    /// Optional intraday open fee (`None` = not separately published).
    pub intraday_open_fee: Option<FeeSpec>,
    /// Official trading status during this version.
    pub trading_status: TradingStatus,
    /// Inclusive starting exchange trading date.
    pub trading_date: TradingDate,
    /// Exclusive ending exchange trading date (`None` = open-ended).
    pub trading_date_to: Option<TradingDate>,
    /// Inclusive query switch instant (§4.3).
    pub effective_from: Timestamp,
    /// Exclusive ending instant (`None` iff `trading_date_to` is `None`).
    pub effective_to: Option<Timestamp>,
}

impl ContractFee {
    /// Construct a [`ContractFee`] version record.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        contract_id: ContractId,
        buy_margin_rate: Option<f64>,
        sell_margin_rate: Option<f64>,
        open_fee: FeeSpec,
        close_yesterday_fee: FeeSpec,
        close_today_fee: FeeSpec,
        intraday_open_fee: Option<FeeSpec>,
        trading_status: TradingStatus,
        trading_date: TradingDate,
        trading_date_to: Option<TradingDate>,
        effective_from: Timestamp,
        effective_to: Option<Timestamp>,
    ) -> Self {
        Self {
            contract_id,
            buy_margin_rate,
            sell_margin_rate,
            open_fee,
            close_yesterday_fee,
            close_today_fee,
            intraday_open_fee,
            trading_status,
            trading_date,
            trading_date_to,
            effective_from,
            effective_to,
        }
    }
}

/// Complete Schema 5 archive containing contracts, specification versions, and fee versions.
#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct FeeArchive {
    /// Snapshot generation timestamp (retains subsecond nanoseconds).
    pub generated_at: Timestamp,
    /// Earliest fee version `trading_date` contained in the archive.
    pub history_start: TradingDate,
    /// Latest fee version starting `trading_date` (NOT an exchange verification date).
    pub last_fee_change_date: TradingDate,
    /// Global lower timestamp boundary derived per §4.3.
    pub history_start_instant: Timestamp,
    /// Contracts table sorted by [`ContractId`].
    pub contracts: Vec<Contract>,
    /// Specification intervals sorted by `(contract_id, effective_from)`.
    pub specs: Vec<ContractSpec>,
    /// Fee intervals sorted by `(contract_id, effective_from)`.
    pub fees: Vec<ContractFee>,
}

impl FeeArchive {
    /// Construct a raw [`FeeArchive`] (does not implicitly sort or validate).
    #[must_use]
    pub fn new(
        generated_at: Timestamp,
        history_start: TradingDate,
        last_fee_change_date: TradingDate,
        history_start_instant: Timestamp,
        contracts: Vec<Contract>,
        specs: Vec<ContractSpec>,
        fees: Vec<ContractFee>,
    ) -> Self {
        Self {
            generated_at,
            history_start,
            last_fee_change_date,
            history_start_instant,
            contracts,
            specs,
            fees,
        }
    }

    /// Explicitly sort `contracts`, `specs`, and `fees` into canonical Schema 5 order without
    /// altering values, boundaries, or IDs.
    pub fn canonicalize(&mut self) {
        self.contracts.sort_by_key(|c| c.id);
        self.specs
            .sort_by_key(|s| (s.contract_id, s.effective_from));
        self.fees.sort_by_key(|f| (f.contract_id, f.effective_from));
    }

    /// Validate all 13 Schema 5 invariants (§3.4).
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidArchive`] naming the first invariant violation.
    pub fn validate(&self) -> Result<(), FutureMetaError> {
        let multi_symbols = self.index_and_validate_contracts()?;
        let spec_ranges = self.group_and_validate_specs()?;
        let fee_ranges = self.group_and_validate_fees()?;
        self.validate_history_bounds()?;
        self.validate_per_contract_chains(&spec_ranges, &fee_ranges)?;
        self.validate_multi_generation_identities(multi_symbols, &spec_ranges, &fee_ranges)
    }

    fn index_and_validate_contracts(&self) -> Result<HashMap<&str, Vec<usize>>, FutureMetaError> {
        let mut seen_symbol: HashMap<&str, usize> = HashMap::with_capacity(self.contracts.len());
        let mut multi_symbols: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut prev_id: Option<ContractId> = None;
        let mut strictly_ascending = true;

        for (idx, contract) in self.contracts.iter().enumerate() {
            if let Some(prev) = prev_id
                && contract.id <= prev
            {
                strictly_ascending = false;
            }
            prev_id = Some(contract.id);

            if let (Some(l), Some(e)) = (contract.listing_date, contract.expiry_date)
                && l > e
            {
                return Err(InvalidArchiveError::InvalidLifecycle {
                    contract: contract.id,
                }
                .into());
            }
            if let Some(e) = contract.expiry_date
                && Timestamp::from_exchange_ymd_hms(e, 21, 0, 0).is_err()
            {
                return Err(InvalidArchiveError::InvalidLifecycle {
                    contract: contract.id,
                }
                .into());
            }

            let sym_str = contract.symbol.as_str();
            if let Some(list) = multi_symbols.get_mut(sym_str) {
                list.push(idx);
            } else if let Some(first_idx) = seen_symbol.insert(sym_str, idx) {
                multi_symbols.insert(sym_str, vec![first_idx, idx]);
            }
        }

        if !strictly_ascending {
            let mut seen_ids = HashSet::with_capacity(self.contracts.len());
            for c in &self.contracts {
                if !seen_ids.insert(c.id) {
                    return Err(InvalidArchiveError::DuplicateContractId(c.id).into());
                }
            }
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "contracts" }.into());
        }

        Ok(multi_symbols)
    }

    fn group_and_validate_specs(&self) -> Result<Vec<(usize, usize)>, FutureMetaError> {
        let mut ranges = vec![(0usize, 0usize); self.contracts.len()];
        let mut cursor = 0usize;
        let mut prev_key: Option<(ContractId, Timestamp)> = None;
        let mut out_of_order = false;

        for (idx, s) in self.specs.iter().enumerate() {
            let target_cidx = if out_of_order
                || prev_key.is_some_and(|(pcid, _)| s.contract_id < pcid)
            {
                out_of_order = true;
                self.contracts
                    .binary_search_by_key(&s.contract_id, |c| c.id)
                    .map_err(|_| InvalidArchiveError::UnknownContractId(s.contract_id))?
            } else {
                while cursor < self.contracts.len() && self.contracts[cursor].id < s.contract_id {
                    cursor += 1;
                }
                if cursor >= self.contracts.len() || self.contracts[cursor].id != s.contract_id {
                    return Err(InvalidArchiveError::UnknownContractId(s.contract_id).into());
                }
                if let Some((pcid, peff)) = prev_key
                    && pcid == s.contract_id
                    && s.effective_from < peff
                {
                    out_of_order = true;
                }
                cursor
            };
            prev_key = Some((s.contract_id, s.effective_from));

            let contract = &self.contracts[target_cidx];
            if !s.lot_size.is_finite() || s.lot_size <= 0.0 {
                return Err(InvalidArchiveError::InvalidNumber {
                    contract: s.contract_id,
                    field: "lot_size",
                }
                .into());
            }
            if !s.tick_size.is_finite() || s.tick_size <= 0.0 {
                return Err(InvalidArchiveError::InvalidNumber {
                    contract: s.contract_id,
                    field: "tick_size",
                }
                .into());
            }
            validate_version_subseconds(s.contract_id, s.effective_from, s.effective_to)?;
            validate_version_range(
                s.contract_id,
                VersionKind::Spec,
                s.trading_date,
                s.trading_date_to,
                s.effective_from,
                s.effective_to,
            )?;
            validate_lifecycle_bounds(
                contract,
                VersionKind::Spec,
                s.trading_date,
                s.trading_date_to,
                s.effective_to,
            )?;

            if !out_of_order {
                let r = &mut ranges[target_cidx];
                if r.0 == r.1 {
                    *r = (idx, idx + 1);
                } else {
                    r.1 = idx + 1;
                }
            }
        }

        if out_of_order {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "specs" }.into());
        }

        Ok(ranges)
    }

    fn group_and_validate_fees(&self) -> Result<Vec<(usize, usize)>, FutureMetaError> {
        let mut ranges = vec![(0usize, 0usize); self.contracts.len()];
        let mut cursor = 0usize;
        let mut prev_key: Option<(ContractId, Timestamp)> = None;
        let mut out_of_order = false;

        for (idx, f) in self.fees.iter().enumerate() {
            let target_cidx = if out_of_order
                || prev_key.is_some_and(|(pcid, _)| f.contract_id < pcid)
            {
                out_of_order = true;
                self.contracts
                    .binary_search_by_key(&f.contract_id, |c| c.id)
                    .map_err(|_| InvalidArchiveError::UnknownContractId(f.contract_id))?
            } else {
                while cursor < self.contracts.len() && self.contracts[cursor].id < f.contract_id {
                    cursor += 1;
                }
                if cursor >= self.contracts.len() || self.contracts[cursor].id != f.contract_id {
                    return Err(InvalidArchiveError::UnknownContractId(f.contract_id).into());
                }
                if let Some((pcid, peff)) = prev_key
                    && pcid == f.contract_id
                    && f.effective_from < peff
                {
                    out_of_order = true;
                }
                cursor
            };
            prev_key = Some((f.contract_id, f.effective_from));

            let contract = &self.contracts[target_cidx];
            for (field, margin) in [
                ("buy_margin_rate", f.buy_margin_rate),
                ("sell_margin_rate", f.sell_margin_rate),
            ] {
                if let Some(v) = margin
                    && (!v.is_finite() || v.is_sign_negative() || v > 100.0)
                {
                    return Err(InvalidArchiveError::InvalidNumber {
                        contract: f.contract_id,
                        field,
                    }
                    .into());
                }
            }
            for (leg, spec) in [
                (FeeLeg::Open, Some(&f.open_fee)),
                (FeeLeg::CloseYesterday, Some(&f.close_yesterday_fee)),
                (FeeLeg::CloseToday, Some(&f.close_today_fee)),
                (FeeLeg::IntradayOpen, f.intraday_open_fee.as_ref()),
            ] {
                if let Some(fs) = spec
                    && !fs.is_canonical()
                {
                    return Err(InvalidArchiveError::NonCanonicalFeeSpec {
                        contract: f.contract_id,
                        leg,
                    }
                    .into());
                }
            }
            validate_version_subseconds(f.contract_id, f.effective_from, f.effective_to)?;
            validate_version_range(
                f.contract_id,
                VersionKind::Fee,
                f.trading_date,
                f.trading_date_to,
                f.effective_from,
                f.effective_to,
            )?;
            validate_lifecycle_bounds(
                contract,
                VersionKind::Fee,
                f.trading_date,
                f.trading_date_to,
                f.effective_to,
            )?;

            if !out_of_order {
                let r = &mut ranges[target_cidx];
                if r.0 == r.1 {
                    *r = (idx, idx + 1);
                } else {
                    r.1 = idx + 1;
                }
            }
        }

        if out_of_order {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "fees" }.into());
        }

        Ok(ranges)
    }

    fn validate_history_bounds(&self) -> Result<(), FutureMetaError> {
        if self.history_start_instant.subsec_nanos() != 0 {
            return Err(InvalidArchiveError::SubsecondTimestamp {
                contract: None,
                field: "history_start_instant",
            }
            .into());
        }
        if self.fees.is_empty() {
            return Err(InvalidArchiveError::InvalidHistoryRange.into());
        }
        let mut min_fee_td = self.fees[0].trading_date;
        let mut max_fee_td = self.fees[0].trading_date;
        for f in &self.fees {
            if f.trading_date < min_fee_td {
                min_fee_td = f.trading_date;
            }
            if f.trading_date > max_fee_td {
                max_fee_td = f.trading_date;
            }
        }
        if self.history_start != min_fee_td || self.last_fee_change_date != max_fee_td {
            return Err(InvalidArchiveError::InvalidHistoryRange.into());
        }

        let mut expected_hs_inst = Timestamp::from_exchange_ymd_hms(self.history_start, 0, 0, 0)
            .map_err(|_| InvalidArchiveError::InvalidHistoryStartInstant)?;
        for f in &self.fees {
            if f.trading_date == self.history_start && f.effective_from < expected_hs_inst {
                expected_hs_inst = f.effective_from;
            }
        }
        for s in &self.specs {
            if s.trading_date == self.history_start && s.effective_from < expected_hs_inst {
                expected_hs_inst = s.effective_from;
            }
        }
        if self.history_start_instant != expected_hs_inst {
            return Err(InvalidArchiveError::InvalidHistoryStartInstant.into());
        }
        for f in &self.fees {
            if f.effective_from < self.history_start_instant {
                return Err(InvalidArchiveError::InvalidHistoryStartInstant.into());
            }
        }
        Ok(())
    }

    fn validate_per_contract_chains(
        &self,
        spec_ranges: &[(usize, usize)],
        fee_ranges: &[(usize, usize)],
    ) -> Result<(), FutureMetaError> {
        for (cidx, contract) in self.contracts.iter().enumerate() {
            let (ss, se) = spec_ranges[cidx];
            let sl = &self.specs[ss..se];
            if sl.is_empty() {
                return Err(InvalidArchiveError::MissingSpec {
                    contract: contract.id,
                }
                .into());
            }
            validate_spec_chain(contract.id, sl)?;

            let (fs, fe) = fee_ranges[cidx];
            let fl = &self.fees[fs..fe];
            if fl.is_empty() {
                if contract
                    .listing_date
                    .is_none_or(|l| l <= self.last_fee_change_date)
                {
                    return Err(InvalidArchiveError::MissingFee {
                        contract: contract.id,
                    }
                    .into());
                }
                continue;
            }
            validate_fee_chain(contract.id, fl)?;

            for f in fl {
                if !is_spec_dates_covered(f.trading_date, f.trading_date_to, sl)
                    || !is_spec_instants_covered(f.effective_from, f.effective_to, sl)
                {
                    return Err(InvalidArchiveError::MissingSpecCoverage {
                        contract: contract.id,
                    }
                    .into());
                }
            }
        }
        Ok(())
    }

    fn validate_multi_generation_identities(
        &self,
        multi_symbols: HashMap<&str, Vec<usize>>,
        spec_ranges: &[(usize, usize)],
        fee_ranges: &[(usize, usize)],
    ) -> Result<(), FutureMetaError> {
        if multi_symbols.is_empty() {
            return Ok(());
        }
        let mut entries: Vec<_> = multi_symbols.into_iter().collect();
        entries.sort_unstable_by_key(|&(sym, _)| sym);

        for (_, indices) in entries {
            let symbol = &self.contracts[indices[0]].symbol;
            let mut sorted = Vec::with_capacity(indices.len());
            for idx in indices {
                let c = &self.contracts[idx];
                let (Some(l), Some(e)) = (c.listing_date, c.expiry_date) else {
                    return Err(InvalidArchiveError::ConflictingIdentity {
                        symbol: symbol.clone(),
                    }
                    .into());
                };
                sorted.push((idx, c, l, e));
            }
            sorted.sort_by_key(|&(_, c, l, e)| (l, e, c.id));

            for w in sorted.windows(2) {
                if w[0].3 >= w[1].2 {
                    return Err(InvalidArchiveError::ConflictingIdentity {
                        symbol: symbol.clone(),
                    }
                    .into());
                }
            }

            for w in sorted.windows(2) {
                let idx_a = w[0].0;
                let idx_b = w[1].0;
                let (sa, sea) = spec_ranges[idx_a];
                let (fa, fea) = fee_ranges[idx_a];
                let (sb, seb) = spec_ranges[idx_b];
                let (fb, feb) = fee_ranges[idx_b];
                let max_end_a = max_instant_end(&self.specs[sa..sea], &self.fees[fa..fea]);
                let min_start_b = min_instant_start(&self.specs[sb..seb], &self.fees[fb..feb]);
                if let (Some(end_a), Some(start_b)) = (max_end_a, min_start_b)
                    && end_a > start_b
                {
                    return Err(InvalidArchiveError::ConflictingIdentity {
                        symbol: symbol.clone(),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }
}

fn validate_version_subseconds(
    contract: ContractId,
    effective_from: Timestamp,
    effective_to: Option<Timestamp>,
) -> Result<(), FutureMetaError> {
    if effective_from.subsec_nanos() != 0 {
        return Err(InvalidArchiveError::SubsecondTimestamp {
            contract: Some(contract),
            field: "effective_from",
        }
        .into());
    }
    if effective_to.is_some_and(|t| t.subsec_nanos() != 0) {
        return Err(InvalidArchiveError::SubsecondTimestamp {
            contract: Some(contract),
            field: "effective_to",
        }
        .into());
    }
    Ok(())
}

fn validate_spec_chain(contract: ContractId, sl: &[ContractSpec]) -> Result<(), FutureMetaError> {
    for w in sl.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if a.effective_from == b.effective_from
            || a.effective_to.is_none()
            || a.effective_to.is_some_and(|et| et > b.effective_from)
            || a.trading_date > b.trading_date
            || a.trading_date_to.is_none()
            || a.trading_date_to.is_some_and(|dt| dt > b.trading_date)
        {
            return Err(InvalidArchiveError::OverlappingVersions {
                contract,
                kind: VersionKind::Spec,
            }
            .into());
        }
        if a.trading_date == b.trading_date {
            return Err(InvalidArchiveError::InvalidVersionRange {
                contract,
                kind: VersionKind::Spec,
            }
            .into());
        }
    }
    Ok(())
}

fn validate_fee_chain(contract: ContractId, fl: &[ContractFee]) -> Result<(), FutureMetaError> {
    for w in fl.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if a.effective_from == b.effective_from
            || a.effective_to.is_none()
            || a.effective_to.is_some_and(|et| et > b.effective_from)
            || a.trading_date > b.trading_date
            || a.trading_date_to.is_none()
            || a.trading_date_to.is_some_and(|dt| dt > b.trading_date)
        {
            return Err(InvalidArchiveError::OverlappingVersions {
                contract,
                kind: VersionKind::Fee,
            }
            .into());
        }
        if a.trading_date == b.trading_date {
            return Err(InvalidArchiveError::InvalidVersionRange {
                contract,
                kind: VersionKind::Fee,
            }
            .into());
        }
    }
    Ok(())
}

fn validate_version_range(
    contract: ContractId,
    kind: VersionKind,
    td: TradingDate,
    td_to: Option<TradingDate>,
    eff_from: Timestamp,
    eff_to: Option<Timestamp>,
) -> Result<(), FutureMetaError> {
    if td_to.is_some() != eff_to.is_some() {
        return Err(InvalidArchiveError::InvalidVersionRange { contract, kind }.into());
    }
    if let (Some(dt), Some(et)) = (td_to, eff_to)
        && (td >= dt || eff_from >= et)
    {
        return Err(InvalidArchiveError::InvalidVersionRange { contract, kind }.into());
    }
    let lower_date = td
        .add_days(-31)
        .map_err(|_| InvalidArchiveError::InvalidVersionRange { contract, kind })?;
    let lower = Timestamp::from_exchange_ymd_hms(lower_date, 0, 0, 0)
        .map_err(|_| InvalidArchiveError::InvalidVersionRange { contract, kind })?;
    let upper_date = td
        .next_day()
        .map_err(|_| InvalidArchiveError::InvalidVersionRange { contract, kind })?;
    let upper = Timestamp::from_exchange_ymd_hms(upper_date, 0, 0, 0)
        .map_err(|_| InvalidArchiveError::InvalidVersionRange { contract, kind })?;
    if eff_from < lower || eff_from >= upper {
        return Err(InvalidArchiveError::InvalidVersionRange { contract, kind }.into());
    }
    Ok(())
}

fn validate_lifecycle_bounds(
    contract: &Contract,
    kind: VersionKind,
    td: TradingDate,
    td_to: Option<TradingDate>,
    eff_to: Option<Timestamp>,
) -> Result<(), FutureMetaError> {
    if contract.listing_date.is_some_and(|l| td < l) {
        return Err(InvalidArchiveError::OutsideLifecycle {
            contract: contract.id,
            kind,
        }
        .into());
    }
    if let Some(exp) = contract.expiry_date {
        let cap_td = exp
            .next_day()
            .map_err(|_| InvalidArchiveError::OutsideLifecycle {
                contract: contract.id,
                kind,
            })?;
        let cap_inst = Timestamp::from_exchange_ymd_hms(exp, 21, 0, 0).map_err(|_| {
            InvalidArchiveError::OutsideLifecycle {
                contract: contract.id,
                kind,
            }
        })?;
        let (Some(dt), Some(et)) = (td_to, eff_to) else {
            return Err(InvalidArchiveError::OutsideLifecycle {
                contract: contract.id,
                kind,
            }
            .into());
        };
        if dt > cap_td || et > cap_inst || (dt == cap_td) != (et == cap_inst) {
            return Err(InvalidArchiveError::OutsideLifecycle {
                contract: contract.id,
                kind,
            }
            .into());
        }
    }
    Ok(())
}

fn is_spec_dates_covered(
    target_start: TradingDate,
    target_end: Option<TradingDate>,
    specs: &[ContractSpec],
) -> bool {
    let pos = specs.partition_point(|s| s.trading_date <= target_start);
    if pos == 0 {
        return false;
    }
    let mut idx = pos - 1;
    if specs[idx]
        .trading_date_to
        .is_some_and(|end| end <= target_start)
    {
        return false;
    }
    loop {
        let cur_end = specs[idx].trading_date_to;
        let covered = match (cur_end, target_end) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(ce), Some(te)) => ce >= te,
        };
        if covered {
            return true;
        }
        let Some(ce) = cur_end else {
            unreachable!("open end already covered target");
        };
        if idx + 1 >= specs.len() || specs[idx + 1].trading_date != ce {
            return false;
        }
        idx += 1;
    }
}

fn is_spec_instants_covered(
    target_start: Timestamp,
    target_end: Option<Timestamp>,
    specs: &[ContractSpec],
) -> bool {
    let pos = specs.partition_point(|s| s.effective_from <= target_start);
    if pos == 0 {
        return false;
    }
    let mut idx = pos - 1;
    if specs[idx]
        .effective_to
        .is_some_and(|end| end <= target_start)
    {
        return false;
    }
    loop {
        let cur_end = specs[idx].effective_to;
        let covered = match (cur_end, target_end) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(ce), Some(te)) => ce >= te,
        };
        if covered {
            return true;
        }
        let Some(ce) = cur_end else {
            unreachable!("open end already covered target");
        };
        if idx + 1 >= specs.len() || specs[idx + 1].effective_from != ce {
            return false;
        }
        idx += 1;
    }
}

fn max_instant_end(specs: &[ContractSpec], fees: &[ContractFee]) -> Option<Timestamp> {
    let s_max = specs.last().map(|s| s.effective_to);
    let f_max = fees.last().map(|f| f.effective_to);
    match (s_max, f_max) {
        (Some(None), _) | (_, Some(None)) => Some(Timestamp::from_unix_nanos(i64::MAX)),
        (Some(Some(a)), Some(Some(b))) => Some(a.max(b)),
        (Some(Some(a)), None) | (None, Some(Some(a))) => Some(a),
        (None, None) => None,
    }
}

fn min_instant_start(specs: &[ContractSpec], fees: &[ContractFee]) -> Option<Timestamp> {
    match (specs.first(), fees.first()) {
        (Some(s), Some(f)) => Some(s.effective_from.min(f.effective_from)),
        (Some(s), None) => Some(s.effective_from),
        (None, Some(f)) => Some(f.effective_from),
        (None, None) => None,
    }
}
