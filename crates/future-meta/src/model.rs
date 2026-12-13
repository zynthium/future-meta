//! Core archive domain records, constructors, canonical ordering, and 13 invariant checks.

use std::collections::{BTreeMap, HashMap};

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
        let (contract_idx_by_id, by_symbol) = self.index_and_validate_contracts()?;
        let specs_by_contract = self.group_and_validate_specs(&contract_idx_by_id)?;
        let fees_by_contract = self.group_and_validate_fees(&contract_idx_by_id)?;
        self.validate_history_bounds()?;
        self.validate_per_contract_chains(&specs_by_contract, &fees_by_contract)?;
        validate_multi_generation_identities(&by_symbol, &specs_by_contract, &fees_by_contract)
    }

    fn index_and_validate_contracts(&self) -> Result<ContractIndexMaps<'_>, FutureMetaError> {
        let mut contract_idx_by_id: HashMap<ContractId, usize> =
            HashMap::with_capacity(self.contracts.len());
        let mut by_symbol: BTreeMap<&ContractSymbol, Vec<(usize, &Contract)>> = BTreeMap::new();

        for (idx, contract) in self.contracts.iter().enumerate() {
            if contract_idx_by_id.insert(contract.id, idx).is_some() {
                return Err(InvalidArchiveError::DuplicateContractId(contract.id).into());
            }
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
            by_symbol
                .entry(&contract.symbol)
                .or_default()
                .push((idx, contract));
        }

        if self.contracts.windows(2).any(|w| w[0].id > w[1].id) {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "contracts" }.into());
        }

        Ok((contract_idx_by_id, by_symbol))
    }

    fn group_and_validate_specs(
        &self,
        contract_idx_by_id: &HashMap<ContractId, usize>,
    ) -> Result<Vec<Vec<&ContractSpec>>, FutureMetaError> {
        let mut grouped: Vec<Vec<&ContractSpec>> = vec![Vec::new(); self.contracts.len()];
        for s in &self.specs {
            let &cidx = contract_idx_by_id
                .get(&s.contract_id)
                .ok_or(InvalidArchiveError::UnknownContractId(s.contract_id))?;
            let contract = &self.contracts[cidx];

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

            grouped[cidx].push(s);
        }

        if self.specs.windows(2).any(|w| {
            w[0].contract_id > w[1].contract_id
                || (w[0].contract_id == w[1].contract_id
                    && w[0].effective_from > w[1].effective_from)
        }) {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "specs" }.into());
        }

        Ok(grouped)
    }

    fn group_and_validate_fees(
        &self,
        contract_idx_by_id: &HashMap<ContractId, usize>,
    ) -> Result<Vec<Vec<&ContractFee>>, FutureMetaError> {
        let mut grouped: Vec<Vec<&ContractFee>> = vec![Vec::new(); self.contracts.len()];
        for f in &self.fees {
            let &cidx = contract_idx_by_id
                .get(&f.contract_id)
                .ok_or(InvalidArchiveError::UnknownContractId(f.contract_id))?;
            let contract = &self.contracts[cidx];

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

            grouped[cidx].push(f);
        }

        if self.fees.windows(2).any(|w| {
            w[0].contract_id > w[1].contract_id
                || (w[0].contract_id == w[1].contract_id
                    && w[0].effective_from > w[1].effective_from)
        }) {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "fees" }.into());
        }

        Ok(grouped)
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
        specs_by_contract: &[Vec<&ContractSpec>],
        fees_by_contract: &[Vec<&ContractFee>],
    ) -> Result<(), FutureMetaError> {
        for (cidx, contract) in self.contracts.iter().enumerate() {
            let sl = &specs_by_contract[cidx];
            if sl.is_empty() {
                return Err(InvalidArchiveError::MissingSpec {
                    contract: contract.id,
                }
                .into());
            }
            validate_spec_chain(contract.id, sl)?;

            let fl = &fees_by_contract[cidx];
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

            let spec_dates: Vec<(TradingDate, Option<TradingDate>)> = sl
                .iter()
                .map(|s| (s.trading_date, s.trading_date_to))
                .collect();
            let spec_instants: Vec<(Timestamp, Option<Timestamp>)> = sl
                .iter()
                .map(|s| (s.effective_from, s.effective_to))
                .collect();
            for f in fl {
                if !is_interval_covered(f.trading_date, f.trading_date_to, &spec_dates)
                    || !is_interval_covered(f.effective_from, f.effective_to, &spec_instants)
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
}

type ContractIndexMaps<'a> = (
    HashMap<ContractId, usize>,
    BTreeMap<&'a ContractSymbol, Vec<(usize, &'a Contract)>>,
);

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

fn validate_spec_chain(contract: ContractId, sl: &[&ContractSpec]) -> Result<(), FutureMetaError> {
    for w in sl.windows(2) {
        let (a, b) = (w[0], w[1]);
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

fn validate_fee_chain(contract: ContractId, fl: &[&ContractFee]) -> Result<(), FutureMetaError> {
    for w in fl.windows(2) {
        let (a, b) = (w[0], w[1]);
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

fn validate_multi_generation_identities(
    by_symbol: &BTreeMap<&ContractSymbol, Vec<(usize, &Contract)>>,
    specs_by_contract: &[Vec<&ContractSpec>],
    fees_by_contract: &[Vec<&ContractFee>],
) -> Result<(), FutureMetaError> {
    for (&symbol, members) in by_symbol {
        if members.len() <= 1 {
            continue;
        }
        let mut sorted = Vec::with_capacity(members.len());
        for &(idx, c) in members {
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
            let max_end_a = max_instant_end(&specs_by_contract[idx_a], &fees_by_contract[idx_a]);
            let min_start_b =
                min_instant_start(&specs_by_contract[idx_b], &fees_by_contract[idx_b]);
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

fn is_interval_covered<T: Ord + Copy>(
    target_start: T,
    target_end: Option<T>,
    intervals: &[(T, Option<T>)],
) -> bool {
    let pos = intervals.partition_point(|&(start, _)| start <= target_start);
    if pos == 0 {
        return false;
    }
    let mut idx = pos - 1;
    if intervals[idx].1.is_some_and(|end| end <= target_start) {
        return false;
    }
    loop {
        let (_, cur_end) = intervals[idx];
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
        if idx + 1 >= intervals.len() || intervals[idx + 1].0 != ce {
            return false;
        }
        idx += 1;
    }
}

fn max_instant_end(specs: &[&ContractSpec], fees: &[&ContractFee]) -> Option<Timestamp> {
    let s_max = specs.last().map(|s| s.effective_to);
    let f_max = fees.last().map(|f| f.effective_to);
    match (s_max, f_max) {
        (Some(None), _) | (_, Some(None)) => Some(Timestamp::from_unix_nanos(i64::MAX)),
        (Some(Some(a)), Some(Some(b))) => Some(a.max(b)),
        (Some(Some(a)), None) | (None, Some(Some(a))) => Some(a),
        (None, None) => None,
    }
}

fn min_instant_start(specs: &[&ContractSpec], fees: &[&ContractFee]) -> Option<Timestamp> {
    match (specs.first(), fees.first()) {
        (Some(s), Some(f)) => Some(s.effective_from.min(f.effective_from)),
        (Some(s), None) => Some(s.effective_from),
        (None, Some(f)) => Some(f.effective_from),
        (None, None) => None,
    }
}
