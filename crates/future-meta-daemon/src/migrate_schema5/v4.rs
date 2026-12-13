//! Temporary read-only Schema 4 wire decoder & 0.9.1 query semantics for Schema 4 -> 5 migration.
//!
//! Deleted in Phase 8 once Schema 5 is live on `data` and one real daily collection passes.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::{Date, OffsetDateTime, UtcOffset};

pub const V4_SCHEMA_VERSION: u32 = 4;
const INTRADAY_SCHEMA_VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractV4 {
    pub id: u32,
    pub symbol: String,
    pub listing_date: Option<String>,
    pub expiry_date: Option<String>,
    pub lot_size: f64,
    pub tick_size: f64,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractSpecV4 {
    pub contract_id: u32,
    pub lot_size: f64,
    pub tick_size: f64,
    pub valid_from: String,
    pub valid_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradingStatusV4 {
    Trading,
    NotTrading,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeeKindV4 {
    CnyPerLot,
    TurnoverRatePerTenThousand,
    Zero,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeSpecV4 {
    pub kind: FeeKindV4,
    pub value: Option<f64>,
    pub raw_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractFeeV4 {
    pub contract_id: u32,
    pub rule_hash: String,
    pub buy_margin_rate: Option<f64>,
    pub sell_margin_rate: Option<f64>,
    pub open_fee: FeeSpecV4,
    pub close_yesterday_fee: FeeSpecV4,
    pub close_today_fee: FeeSpecV4,
    pub intraday_open_fee: Option<FeeSpecV4>,
    pub trading_status: TradingStatusV4,
    pub is_main_contract: bool,
    pub source_updated_at: Option<String>,
    pub valid_from: String,
    pub valid_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeeArchiveV4 {
    pub schema_version: u32,
    pub generated_at: String,
    pub history_start: String,
    pub history_end: String,
    pub contracts: Vec<ContractV4>,
    pub contract_spec_versions: Vec<ContractSpecV4>,
    pub fee_versions: Vec<ContractFeeV4>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V4DecodeError {
    UnsupportedSchemaVersion { found: u32, supported: u32 },
}

impl std::fmt::Display for V4DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedSchemaVersion { found, supported } => {
                write!(
                    f,
                    "unsupported schema version {found}; supported {supported}"
                )
            }
        }
    }
}

impl std::error::Error for V4DecodeError {}

type FeeValue = (String, FeeSpecV4, FeeSpecV4, FeeSpecV4, Option<FeeSpecV4>);
type MarginValue = (Option<f64>, Option<f64>);
type ContextValue = (TradingStatusV4, bool, Option<String>);

#[derive(Serialize, Deserialize)]
struct ContractRef {
    id: u32,
    symbol: String,
    listing: Option<u32>,
    expiry: Option<u32>,
    spec: u32,
    active: bool,
}

#[derive(Serialize, Deserialize)]
struct SpecRef {
    contract: u32,
    spec: u32,
    from: u32,
    to: Option<u32>,
}

#[derive(Serialize, Deserialize)]
struct ContractHistory {
    contract: u32,
    end: Option<u32>,
    changes: Vec<(u32, u32, u32, u32)>,
    end_overrides: Vec<(u32, Option<u32>)>,
}

#[derive(Serialize, Deserialize)]
struct CompactArchiveV4 {
    schema_version: u32,
    generated_at: String,
    history_start: String,
    history_end: String,
    text: Vec<String>,
    contracts: Vec<ContractRef>,
    specs: Vec<(f64, f64)>,
    spec_versions: Vec<SpecRef>,
    fees: Vec<FeeValue>,
    margins: Vec<MarginValue>,
    contexts: Vec<ContextValue>,
    histories: Vec<ContractHistory>,
    original_order: Vec<u32>,
}

struct Pool<T> {
    values: Vec<T>,
    indexes: BTreeMap<Vec<u8>, u32>,
}

impl<T: Serialize> Pool<T> {
    fn new() -> Self {
        Self {
            values: Vec::new(),
            indexes: BTreeMap::new(),
        }
    }

    fn intern(&mut self, value: T) -> Result<u32> {
        let key = bincode::serde::encode_to_vec(&value, bincode::config::standard())?;
        if let Some(id) = self.indexes.get(&key) {
            return Ok(*id);
        }
        let id = u32::try_from(self.values.len())?;
        self.values.push(value);
        self.indexes.insert(key, id);
        Ok(id)
    }
}

fn lookup<T>(values: &[T], id: u32) -> Result<&T> {
    values
        .get(id as usize)
        .with_context(|| format!("invalid schema-4 dictionary index {id}"))
}

impl CompactArchiveV4 {
    #[allow(clippy::too_many_lines)]
    fn pack(archive: &FeeArchiveV4) -> Result<Self> {
        let mut strings = BTreeSet::new();
        for c in &archive.contracts {
            strings.extend(c.listing_date.iter().chain(&c.expiry_date).cloned());
        }
        for s in &archive.contract_spec_versions {
            strings.insert(s.valid_from.clone());
            strings.extend(s.valid_to.iter().cloned());
        }
        for f in &archive.fee_versions {
            strings.insert(f.valid_from.clone());
            strings.extend(f.valid_to.iter().cloned());
        }
        let text: Vec<_> = strings.into_iter().collect();
        let text_ids: BTreeMap<&str, u32> = text
            .iter()
            .enumerate()
            .map(|(i, s)| Ok((s.as_str(), u32::try_from(i)?)))
            .collect::<Result<_>>()?;
        let mut specs = Pool::new();
        let contracts = archive
            .contracts
            .iter()
            .map(|c| {
                Ok(ContractRef {
                    id: c.id,
                    symbol: c.symbol.clone(),
                    listing: c.listing_date.as_ref().map(|s| text_ids[s.as_str()]),
                    expiry: c.expiry_date.as_ref().map(|s| text_ids[s.as_str()]),
                    spec: specs.intern((c.lot_size, c.tick_size))?,
                    active: c.active,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let spec_versions = archive
            .contract_spec_versions
            .iter()
            .map(|s| {
                Ok(SpecRef {
                    contract: s.contract_id,
                    spec: specs.intern((s.lot_size, s.tick_size))?,
                    from: text_ids[s.valid_from.as_str()],
                    to: s.valid_to.as_ref().map(|s| text_ids[s.as_str()]),
                })
            })
            .collect::<Result<Vec<_>>>()?;

        let mut fees = Pool::new();
        let mut margins = Pool::new();
        let mut contexts = Pool::new();
        let mut grouped = BTreeMap::<u32, Vec<(usize, &ContractFeeV4)>>::new();
        for (i, f) in archive.fee_versions.iter().enumerate() {
            grouped.entry(f.contract_id).or_default().push((i, f));
        }
        let mut original_order = vec![0; archive.fee_versions.len()];
        let mut position = 0;
        let mut histories = Vec::with_capacity(grouped.len());
        for (contract, mut rows) in grouped {
            rows.sort_by(|a, b| a.1.valid_from.cmp(&b.1.valid_from).then(a.0.cmp(&b.0)));
            let mut changes = Vec::with_capacity(rows.len());
            let mut end_overrides = Vec::new();
            let mut previous = 0_u32;
            for (i, (original, f)) in rows.iter().enumerate() {
                original_order[*original] = u32::try_from(position)?;
                position += 1;
                let from = text_ids[f.valid_from.as_str()];
                let delta = from
                    .checked_sub(previous)
                    .context("unordered schema-4 timestamps")?;
                previous = from;
                changes.push((
                    delta,
                    fees.intern((
                        f.rule_hash.clone(),
                        f.open_fee.clone(),
                        f.close_yesterday_fee.clone(),
                        f.close_today_fee.clone(),
                        f.intraday_open_fee.clone(),
                    ))?,
                    margins.intern((f.buy_margin_rate, f.sell_margin_rate))?,
                    contexts.intern((
                        f.trading_status.clone(),
                        f.is_main_contract,
                        f.source_updated_at.clone(),
                    ))?,
                ));
                if let Some((_, next)) = rows.get(i + 1)
                    && f.valid_to.as_ref() != Some(&next.valid_from)
                {
                    end_overrides.push((
                        u32::try_from(i)?,
                        f.valid_to.as_ref().map(|s| text_ids[s.as_str()]),
                    ));
                }
            }
            let end = rows
                .last()
                .and_then(|(_, f)| f.valid_to.as_ref())
                .map(|s| text_ids[s.as_str()]);
            histories.push(ContractHistory {
                contract,
                end,
                changes,
                end_overrides,
            });
        }
        if original_order
            .iter()
            .enumerate()
            .all(|(i, &v)| usize::try_from(v) == Ok(i))
        {
            original_order.clear();
        }
        Ok(Self {
            schema_version: V4_SCHEMA_VERSION,
            generated_at: archive.generated_at.clone(),
            history_start: archive.history_start.clone(),
            history_end: archive.history_end.clone(),
            text,
            contracts,
            specs: specs.values,
            spec_versions,
            fees: fees.values,
            margins: margins.values,
            contexts: contexts.values,
            histories,
            original_order,
        })
    }

    fn unpack(self) -> Result<FeeArchiveV4> {
        if self.schema_version != V4_SCHEMA_VERSION || self.text.windows(2).any(|w| w[0] >= w[1]) {
            bail!("invalid schema-4 header or timestamp dictionary");
        }
        let mut ids = BTreeSet::new();
        let mut symbols = BTreeSet::new();
        let mut contracts = Vec::with_capacity(self.contracts.len());
        for c in &self.contracts {
            if !ids.insert(c.id) || !symbols.insert(c.symbol.as_str()) {
                bail!("duplicate schema-4 contract");
            }
            let &(lot_size, tick_size) = lookup(&self.specs, c.spec)?;
            contracts.push(ContractV4 {
                id: c.id,
                symbol: c.symbol.clone(),
                listing_date: self.optional_text(c.listing)?,
                expiry_date: self.optional_text(c.expiry)?,
                lot_size,
                tick_size,
                active: c.active,
            });
        }
        let mut contract_spec_versions = Vec::with_capacity(self.spec_versions.len());
        for s in &self.spec_versions {
            if !ids.contains(&s.contract) {
                bail!("specification references unknown contract");
            }
            let &(lot_size, tick_size) = lookup(&self.specs, s.spec)?;
            contract_spec_versions.push(ContractSpecV4 {
                contract_id: s.contract,
                lot_size,
                tick_size,
                valid_from: lookup(&self.text, s.from)?.clone(),
                valid_to: self.optional_text(s.to)?,
            });
        }
        let mut fee_versions = Vec::new();
        let mut seen = BTreeSet::new();
        for history in &self.histories {
            if !ids.contains(&history.contract) || !seen.insert(history.contract) {
                bail!("unknown or duplicate schema-4 history contract");
            }
            self.expand_history(history, &mut fee_versions)?;
        }
        let fee_versions = if self.original_order.is_empty() {
            fee_versions
        } else {
            if self.original_order.len() != fee_versions.len() {
                bail!("invalid schema-4 original order length");
            }
            let mut slots: Vec<_> = fee_versions.into_iter().map(Some).collect();
            self.original_order
                .iter()
                .map(|&id| {
                    slots
                        .get_mut(id as usize)
                        .and_then(Option::take)
                        .context("invalid schema-4 order permutation")
                })
                .collect::<Result<Vec<_>>>()?
        };
        Ok(FeeArchiveV4 {
            schema_version: V4_SCHEMA_VERSION,
            generated_at: self.generated_at,
            history_start: self.history_start,
            history_end: self.history_end,
            contracts,
            contract_spec_versions,
            fee_versions,
        })
    }

    fn optional_text(&self, id: Option<u32>) -> Result<Option<String>> {
        id.map(|id| lookup(&self.text, id).cloned()).transpose()
    }

    fn expand_history(
        &self,
        history: &ContractHistory,
        rows: &mut Vec<ContractFeeV4>,
    ) -> Result<()> {
        if history.changes.is_empty() {
            bail!("empty schema-4 contract history");
        }
        let mut prior = None;
        for &(i, _) in &history.end_overrides {
            if i as usize >= history.changes.len() - 1 || prior.is_some_and(|p| p >= i) {
                bail!("invalid schema-4 end override index");
            }
            prior = Some(i);
        }
        let mut overrides = history.end_overrides.iter().peekable();
        let mut from = 0_u32;
        for (i, &(delta, f, m, c)) in history.changes.iter().enumerate() {
            from = from
                .checked_add(delta)
                .context("schema-4 timestamp delta overflow")?;
            let to = if overrides.peek().is_some_and(|&&(at, _)| at as usize == i) {
                overrides.next().context("missing end override")?.1
            } else if let Some(next) = history.changes.get(i + 1) {
                Some(
                    from.checked_add(next.0)
                        .context("schema-4 timestamp delta overflow")?,
                )
            } else {
                history.end
            };
            let (rule_hash, open_fee, close_yesterday_fee, close_today_fee, intraday_open_fee) =
                lookup(&self.fees, f)?.clone();
            let (buy_margin_rate, sell_margin_rate) = *lookup(&self.margins, m)?;
            let (trading_status, is_main_contract, source_updated_at) =
                lookup(&self.contexts, c)?.clone();
            rows.push(ContractFeeV4 {
                contract_id: history.contract,
                rule_hash,
                buy_margin_rate,
                sell_margin_rate,
                open_fee,
                close_yesterday_fee,
                close_today_fee,
                intraday_open_fee,
                trading_status,
                is_main_contract,
                source_updated_at,
                valid_from: lookup(&self.text, from)?.clone(),
                valid_to: self.optional_text(to)?,
            });
        }
        Ok(())
    }
}

/// Encode a synthetic v4 archive into compressed v4 wire bytes for equivalence tests.
///
/// # Errors
///
/// Fails if bincode serialization, schema 4 packing, or zstd compression fails.
pub fn encode_v4_for_test(archive: &FeeArchiveV4) -> Result<Vec<u8>> {
    let compact = CompactArchiveV4::pack(archive)?;
    let encoded = bincode::serde::encode_to_vec(&compact, bincode::config::standard())?;
    Ok(zstd::stream::encode_all(encoded.as_slice(), 1)?)
}

/// Decode compressed Schema 4 bytes, rejecting other versions (including Schema 5).
///
/// # Errors
///
/// Returns [`V4DecodeError::UnsupportedSchemaVersion`] when `schema_version != 4`
/// (including `found: 5`), or an error on corrupt/trailing bytes.
pub fn decode_v4_bytes(bytes: &[u8]) -> Result<FeeArchiveV4> {
    let decoded = zstd::stream::decode_all(bytes)?;
    let (schema_version, _): (u32, usize) =
        bincode::serde::decode_from_slice(&decoded, bincode::config::standard())?;
    if schema_version != V4_SCHEMA_VERSION {
        return Err(V4DecodeError::UnsupportedSchemaVersion {
            found: schema_version,
            supported: V4_SCHEMA_VERSION,
        }
        .into());
    }
    let (compact, consumed): (CompactArchiveV4, usize) =
        bincode::serde::decode_from_slice(&decoded, bincode::config::standard())?;
    if consumed != decoded.len() {
        bail!("schema-4 archive contains trailing bytes");
    }
    compact.unpack()
}

#[derive(Debug, Clone)]
struct FeeIndexV4 {
    archive_index: usize,
    valid_from: OffsetDateTime,
    valid_from_date: Date,
    valid_to_date: Option<Date>,
}

#[derive(Debug, Clone)]
struct SpecIndexV4 {
    archive_index: usize,
    valid_from: OffsetDateTime,
    valid_from_date: Date,
    valid_to_date: Option<Date>,
}

/// Read-only query client reproducing 0.9.1 Schema 4 date lookup semantics.
pub struct V4QueryClient {
    archive: FeeArchiveV4,
    history_start_date: Date,
    contract_by_symbol: HashMap<String, usize>,
    fee_indexes_by_contract: Vec<Vec<FeeIndexV4>>,
    spec_indexes_by_contract: Vec<Vec<SpecIndexV4>>,
}

fn exchange_offset() -> Result<UtcOffset> {
    Ok(UtcOffset::from_hms(8, 0, 0)?)
}

fn exchange_date(at: OffsetDateTime) -> Result<Date> {
    Ok(at.to_offset(exchange_offset()?).date())
}

impl V4QueryClient {
    /// Build an indexed 0.9.1 query view from a decoded Schema 4 archive.
    ///
    /// # Errors
    ///
    /// Fails if timestamps are invalid, specs are non-positive, or schema mismatches.
    pub fn from_archive(mut archive: FeeArchiveV4) -> Result<Self> {
        if archive.schema_version == INTRADAY_SCHEMA_VERSION {
            archive.schema_version = V4_SCHEMA_VERSION;
        }
        if archive.schema_version != V4_SCHEMA_VERSION {
            return Err(V4DecodeError::UnsupportedSchemaVersion {
                found: archive.schema_version,
                supported: V4_SCHEMA_VERSION,
            }
            .into());
        }
        let history_start = OffsetDateTime::parse(&archive.history_start, &Rfc3339)?;
        let history_start_date = exchange_date(history_start)?;
        let mut contract_by_symbol = HashMap::with_capacity(archive.contracts.len());
        let mut handle_by_id = HashMap::with_capacity(archive.contracts.len());
        for (idx, contract) in archive.contracts.iter().enumerate() {
            contract_by_symbol.insert(contract.symbol.clone(), idx);
            handle_by_id.insert(contract.id, idx);
        }

        let mut fee_indexes_by_contract = vec![Vec::new(); archive.contracts.len()];
        for (idx, fee) in archive.fee_versions.iter().enumerate() {
            let &cidx = handle_by_id
                .get(&fee.contract_id)
                .with_context(|| format!("unknown fee contract {}", fee.contract_id))?;
            let valid_from = OffsetDateTime::parse(&fee.valid_from, &Rfc3339)?;
            let valid_to = fee
                .valid_to
                .as_deref()
                .map(|v| OffsetDateTime::parse(v, &Rfc3339))
                .transpose()?;
            fee_indexes_by_contract[cidx].push(FeeIndexV4 {
                archive_index: idx,
                valid_from,
                valid_from_date: exchange_date(valid_from)?,
                valid_to_date: valid_to.map(exchange_date).transpose()?,
            });
        }
        for list in &mut fee_indexes_by_contract {
            list.sort_by(|a, b| {
                a.valid_from
                    .cmp(&b.valid_from)
                    .then_with(|| a.archive_index.cmp(&b.archive_index))
            });
        }

        let mut spec_indexes_by_contract = vec![Vec::new(); archive.contracts.len()];
        for (idx, spec) in archive.contract_spec_versions.iter().enumerate() {
            if !spec.lot_size.is_finite()
                || spec.lot_size <= 0.0
                || !spec.tick_size.is_finite()
                || spec.tick_size <= 0.0
            {
                bail!("invalid v4 spec numbers for contract {}", spec.contract_id);
            }
            let &cidx = handle_by_id
                .get(&spec.contract_id)
                .with_context(|| format!("unknown spec contract {}", spec.contract_id))?;
            let valid_from = OffsetDateTime::parse(&spec.valid_from, &Rfc3339)?;
            let valid_to = spec
                .valid_to
                .as_deref()
                .map(|v| OffsetDateTime::parse(v, &Rfc3339))
                .transpose()?;
            spec_indexes_by_contract[cidx].push(SpecIndexV4 {
                archive_index: idx,
                valid_from,
                valid_from_date: exchange_date(valid_from)?,
                valid_to_date: valid_to.map(exchange_date).transpose()?,
            });
        }
        for list in &mut spec_indexes_by_contract {
            list.sort_by(|a, b| {
                a.valid_from
                    .cmp(&b.valid_from)
                    .then_with(|| a.archive_index.cmp(&b.archive_index))
            });
        }

        Ok(Self {
            archive,
            history_start_date,
            contract_by_symbol,
            fee_indexes_by_contract,
            spec_indexes_by_contract,
        })
    }

    /// Resolve a contract symbol index as 0.9.1 did.
    ///
    /// # Errors
    ///
    /// Fails if `symbol` does not exist in the archive.
    pub fn resolve_contract(&self, symbol: &str) -> Result<usize> {
        self.contract_by_symbol
            .get(symbol)
            .copied()
            .with_context(|| format!("unknown v4 contract `{symbol}`"))
    }

    /// Look up contract fee on `trading_date` matching 0.9.1 semantics (`Ok(None)` when uncovered).
    #[must_use]
    pub fn fee_on(&self, handle: usize, trading_date: Date) -> Option<&ContractFeeV4> {
        if trading_date < self.history_start_date {
            return None;
        }
        let indexes = &self.fee_indexes_by_contract[handle];
        let pos = indexes.partition_point(|idx| idx.valid_from_date <= trading_date);
        if pos == 0 {
            return None;
        }
        let idx = &indexes[pos - 1];
        idx.valid_to_date
            .is_none_or(|end| trading_date < end)
            .then(|| &self.archive.fee_versions[idx.archive_index])
    }

    /// Look up contract spec on `trading_date` matching 0.9.1 semantics (`Ok(None)` when uncovered).
    #[must_use]
    pub fn spec_on(&self, handle: usize, trading_date: Date) -> Option<&ContractSpecV4> {
        if trading_date < self.history_start_date {
            return None;
        }
        let indexes = &self.spec_indexes_by_contract[handle];
        let pos = indexes.partition_point(|idx| idx.valid_from_date <= trading_date);
        if pos == 0 {
            return None;
        }
        let idx = &indexes[pos - 1];
        idx.valid_to_date
            .is_none_or(|end| trading_date < end)
            .then(|| &self.archive.contract_spec_versions[idx.archive_index])
    }
}
