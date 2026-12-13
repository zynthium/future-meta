//! Private Wire v5 encoding and decoding (§2).

use std::collections::{BTreeMap, HashSet};
use std::io::Read;

use serde::{Deserialize, Serialize};

use super::model::{
    Contract, ContractFee, ContractId, ContractSpec, ContractSymbol, FeeArchive, FeeSpec,
    PrototypeError, SCHEMA_VERSION, Timestamp, TradingDate, TradingStatus,
};

pub const WIRE_MAGIC: [u8; 4] = *b"FMET";
pub const WIRE_FLAGS: u32 = 0;
pub const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const ZSTD_LEVEL: i32 = 19;

type Result<T> = std::result::Result<T, PrototypeError>;

#[derive(Serialize, Deserialize)]
struct WireHeaderTail {
    magic: [u8; 4],
    flags: u32,
}

#[derive(Clone, Serialize, Deserialize)]
enum WireFeeSpec {
    CnyPerLot(f64),
    TurnoverRatePerTenThousand(f64),
    Zero,
    Unknown(Option<String>),
}

impl From<&FeeSpec> for WireFeeSpec {
    fn from(spec: &FeeSpec) -> Self {
        match spec {
            FeeSpec::CnyPerLot { amount } => Self::CnyPerLot(*amount),
            FeeSpec::TurnoverRatePerTenThousand { rate } => Self::TurnoverRatePerTenThousand(*rate),
            FeeSpec::Zero => Self::Zero,
            FeeSpec::Unknown { raw_text } => Self::Unknown(raw_text.clone()),
        }
    }
}

impl From<WireFeeSpec> for FeeSpec {
    fn from(spec: WireFeeSpec) -> Self {
        match spec {
            WireFeeSpec::CnyPerLot(amount) => Self::CnyPerLot { amount },
            WireFeeSpec::TurnoverRatePerTenThousand(rate) => {
                Self::TurnoverRatePerTenThousand { rate }
            }
            WireFeeSpec::Zero => Self::Zero,
            WireFeeSpec::Unknown(raw_text) => Self::Unknown { raw_text },
        }
    }
}

#[derive(Copy, Clone, Serialize, Deserialize)]
enum WireTradingStatus {
    Trading,
    NotTrading,
    Unknown,
}

impl From<TradingStatus> for WireTradingStatus {
    fn from(status: TradingStatus) -> Self {
        match status {
            TradingStatus::Trading => Self::Trading,
            TradingStatus::NotTrading => Self::NotTrading,
            TradingStatus::Unknown => Self::Unknown,
        }
    }
}

impl From<WireTradingStatus> for TradingStatus {
    fn from(status: WireTradingStatus) -> Self {
        match status {
            WireTradingStatus::Trading => Self::Trading,
            WireTradingStatus::NotTrading => Self::NotTrading,
            WireTradingStatus::Unknown => Self::Unknown,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct WireContract {
    id: u32,
    symbol: String,
    listing_date: Option<i32>,
    expiry_date: Option<i32>,
}

#[derive(Serialize, Deserialize)]
struct WireSpecRecord {
    contract_idx: u32,
    spec_id: u32,
    trading_date: i32,
    trading_date_to: Option<i32>,
    effective_from_sec: i64,
    effective_to_sec: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct WireFeeChange {
    day_delta: u32,
    sec_delta: u64,
    fee_id: u32,
    margin_id: u32,
    trading_status: WireTradingStatus,
}

#[derive(Serialize, Deserialize)]
struct WireFeeHistory {
    contract_idx: u32,
    first_day: i32,
    first_sec: i64,
    day_end: Option<i32>,
    sec_end: Option<i64>,
    changes: Vec<WireFeeChange>,
    day_end_overrides: Vec<(u32, Option<i32>)>,
    sec_end_overrides: Vec<(u32, Option<i64>)>,
}

#[derive(Serialize, Deserialize)]
struct WireBodyV5 {
    generated_at_nanos: i64,
    history_start_days: i32,
    last_fee_change_days: i32,
    history_start_instant_secs: i64,
    specs_dict: Vec<(f64, f64)>,
    fees_dict: Vec<(WireFeeSpec, WireFeeSpec, WireFeeSpec, Option<WireFeeSpec>)>,
    margins_dict: Vec<(Option<f64>, Option<f64>)>,
    contracts: Vec<WireContract>,
    specs: Vec<WireSpecRecord>,
    fee_histories: Vec<WireFeeHistory>,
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
        let key = bincode::serde::encode_to_vec(&value, bincode::config::standard())
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        if let Some(&id) = self.indexes.get(&key) {
            return Ok(id);
        }
        let id = u32::try_from(self.values.len())
            .map_err(|_| PrototypeError::corrupt("wire v5 dictionary exceeds u32 index"))?;
        self.values.push(value);
        self.indexes.insert(key, id);
        Ok(id)
    }
}

fn bincode_config() -> bincode::config::Configuration<
    bincode::config::LittleEndian,
    bincode::config::Varint,
    bincode::config::Limit<MAX_DECOMPRESSED_BYTES>,
> {
    bincode::config::standard().with_limit::<MAX_DECOMPRESSED_BYTES>()
}

fn lookup<'a, T>(slice: &'a [T], id: u32, what: &str) -> Result<&'a T> {
    slice
        .get(id as usize)
        .ok_or_else(|| PrototypeError::corrupt(format!("invalid wire v5 {what} index {id}")))
}

impl FeeArchive {
    /// Validate and encode into compressed Wire v5 bytes (§2).
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidArchive`] on validation failure or [`PrototypeError::CorruptArchive`] on encoding failure.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let body = pack_body(self)?;
        let mut raw = Vec::new();
        let cfg = bincode_config();
        let header_prefix = bincode::serde::encode_to_vec(SCHEMA_VERSION, cfg)
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        let header_tail = bincode::serde::encode_to_vec(
            WireHeaderTail {
                magic: WIRE_MAGIC,
                flags: WIRE_FLAGS,
            },
            cfg,
        )
        .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        let body_bytes = bincode::serde::encode_to_vec(&body, cfg)
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        raw.extend_from_slice(&header_prefix);
        raw.extend_from_slice(&header_tail);
        raw.extend_from_slice(&body_bytes);
        if raw.len() > MAX_DECOMPRESSED_BYTES {
            return Err(PrototypeError::corrupt(
                "encoded wire v5 archive exceeds 64 MiB uncompressed limit",
            ));
        }
        zstd::stream::encode_all(raw.as_slice(), ZSTD_LEVEL)
            .map_err(|e| PrototypeError::corrupt(e.to_string()))
    }

    /// Decode from compressed Wire v5 bytes and validate (§2).
    ///
    /// # Errors
    ///
    /// Returns schema/corruption/validation errors according to §2 framing precedence.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::decode_reader(bytes)
    }

    pub(crate) fn decode_reader<R: Read>(reader: R) -> Result<Self> {
        let mut decoder = zstd::stream::Decoder::new(reader)
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        let mut raw = Vec::new();
        let cap = (MAX_DECOMPRESSED_BYTES + 1) as u64;
        decoder
            .by_ref()
            .take(cap)
            .read_to_end(&mut raw)
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        if raw.len() > MAX_DECOMPRESSED_BYTES {
            return Err(PrototypeError::corrupt(
                "decompressed archive exceeds 64 MiB limit",
            ));
        }
        decode_uncompressed_v5(&raw)
    }
}

/// Decode an uncompressed wire v5 payload (for protocol tests).
///
/// # Errors
/// Returns an error if the header or payload violates wire v5 rules.
pub fn decode_uncompressed_v5(raw: &[u8]) -> Result<FeeArchive> {
    let cfg = bincode_config();
    let (schema_version, offset1): (u32, usize) = bincode::serde::decode_from_slice(raw, cfg)
        .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
    if (1..=4).contains(&schema_version) {
        return Err(PrototypeError::UnsupportedSchemaVersion {
            found: schema_version,
            supported: SCHEMA_VERSION,
        });
    }
    let rest = &raw[offset1..];
    let (tail, offset2): (WireHeaderTail, usize) = bincode::serde::decode_from_slice(rest, cfg)
        .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
    if tail.magic != WIRE_MAGIC {
        return Err(PrototypeError::corrupt("invalid wire v5 magic header"));
    }
    if schema_version != SCHEMA_VERSION {
        return Err(PrototypeError::UnsupportedSchemaVersion {
            found: schema_version,
            supported: SCHEMA_VERSION,
        });
    }
    if tail.flags != WIRE_FLAGS {
        return Err(PrototypeError::corrupt(format!(
            "unsupported wire v5 flags {:#x}",
            tail.flags
        )));
    }
    let body_slice = &rest[offset2..];
    let (body, consumed): (WireBodyV5, usize) = bincode::serde::decode_from_slice(body_slice, cfg)
        .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
    if consumed != body_slice.len() {
        return Err(PrototypeError::corrupt("wire v5 contains trailing bytes"));
    }
    let archive = unpack_body(body)?;
    archive.validate()?;
    Ok(archive)
}

fn pack_body(archive: &FeeArchive) -> Result<WireBodyV5> {
    let mut cidx_by_id = BTreeMap::new();
    let mut contracts = Vec::with_capacity(archive.contracts.len());
    for (idx, c) in archive.contracts.iter().enumerate() {
        let u32_idx = u32::try_from(idx)
            .map_err(|_| PrototypeError::corrupt("contract count exceeds u32"))?;
        cidx_by_id.insert(c.id, u32_idx);
        contracts.push(WireContract {
            id: c.id.get(),
            symbol: c.symbol.as_str().to_owned(),
            listing_date: c.listing_date.map(TradingDate::epoch_days),
            expiry_date: c.expiry_date.map(TradingDate::epoch_days),
        });
    }

    let mut specs_dict = Pool::new();
    let mut specs = Vec::with_capacity(archive.specs.len());
    for s in &archive.specs {
        let contract_idx = cidx_by_id[&s.contract_id];
        let spec_id = specs_dict.intern((s.lot_size.to_bits(), s.tick_size.to_bits()))?;
        specs.push(WireSpecRecord {
            contract_idx,
            spec_id,
            trading_date: s.trading_date.epoch_days(),
            trading_date_to: s.trading_date_to.map(TradingDate::epoch_days),
            effective_from_sec: s.effective_from.unix_secs(),
            effective_to_sec: s.effective_to.map(Timestamp::unix_secs),
        });
    }
    let specs_dict_f64 = specs_dict
        .values
        .into_iter()
        .map(|(l, t)| (f64::from_bits(l), f64::from_bits(t)))
        .collect();

    let mut fees_dict = Pool::new();
    let mut margins_dict = Pool::new();
    let fee_histories = pack_fee_histories(
        &archive.fees,
        &cidx_by_id,
        &mut fees_dict,
        &mut margins_dict,
    )?;

    let margins_dict_f64 = margins_dict
        .values
        .into_iter()
        .map(|(b, s)| (b.map(f64::from_bits), s.map(f64::from_bits)))
        .collect();

    Ok(WireBodyV5 {
        generated_at_nanos: archive.generated_at.unix_nanos(),
        history_start_days: archive.history_start.epoch_days(),
        last_fee_change_days: archive.last_fee_change_date.epoch_days(),
        history_start_instant_secs: archive.history_start_instant.unix_secs(),
        specs_dict: specs_dict_f64,
        fees_dict: fees_dict.values,
        margins_dict: margins_dict_f64,
        contracts,
        specs,
        fee_histories,
    })
}

type FeeDictKey = (WireFeeSpec, WireFeeSpec, WireFeeSpec, Option<WireFeeSpec>);
type MarginDictKey = (Option<u64>, Option<u64>);

fn pack_fee_histories(
    fees: &[ContractFee],
    cidx_by_id: &BTreeMap<ContractId, u32>,
    fees_dict: &mut Pool<FeeDictKey>,
    margins_dict: &mut Pool<MarginDictKey>,
) -> Result<Vec<WireFeeHistory>> {
    let mut grouped: BTreeMap<u32, Vec<&ContractFee>> = BTreeMap::new();
    for f in fees {
        grouped
            .entry(cidx_by_id[&f.contract_id])
            .or_default()
            .push(f);
    }

    let mut fee_histories = Vec::with_capacity(grouped.len());
    for (contract_idx, rows) in grouped {
        let first = rows[0];
        let first_day = first.trading_date.epoch_days();
        let first_sec = first.effective_from.unix_secs();
        let mut prev_day = first_day;
        let mut prev_sec = first_sec;
        let mut changes = Vec::with_capacity(rows.len());
        let mut day_end_overrides = Vec::new();
        let mut sec_end_overrides = Vec::new();

        for (i, f) in rows.iter().enumerate() {
            let cur_day = f.trading_date.epoch_days();
            let cur_sec = f.effective_from.unix_secs();
            let day_delta = u32::try_from(i64::from(cur_day) - i64::from(prev_day))
                .map_err(|_| PrototypeError::corrupt("negative trading_date delta"))?;
            let sec_delta = u64::try_from(i128::from(cur_sec) - i128::from(prev_sec))
                .map_err(|_| PrototypeError::corrupt("negative effective_from delta"))?;
            prev_day = cur_day;
            prev_sec = cur_sec;

            let fee_id = fees_dict.intern((
                WireFeeSpec::from(&f.open_fee),
                WireFeeSpec::from(&f.close_yesterday_fee),
                WireFeeSpec::from(&f.close_today_fee),
                f.intraday_open_fee.as_ref().map(WireFeeSpec::from),
            ))?;
            let margin_id = margins_dict.intern((
                f.buy_margin_rate.map(f64::to_bits),
                f.sell_margin_rate.map(f64::to_bits),
            ))?;
            changes.push(WireFeeChange {
                day_delta,
                sec_delta,
                fee_id,
                margin_id,
                trading_status: WireTradingStatus::from(f.trading_status),
            });

            if let Some(next) = rows.get(i + 1) {
                let idx_u32 = u32::try_from(i)
                    .map_err(|_| PrototypeError::corrupt("override index exceeds u32"))?;
                if f.trading_date_to != Some(next.trading_date) {
                    day_end_overrides
                        .push((idx_u32, f.trading_date_to.map(TradingDate::epoch_days)));
                }
                if f.effective_to != Some(next.effective_from) {
                    sec_end_overrides.push((idx_u32, f.effective_to.map(Timestamp::unix_secs)));
                }
            }
        }

        let last = rows.last().expect("non-empty history group");
        fee_histories.push(WireFeeHistory {
            contract_idx,
            first_day,
            first_sec,
            day_end: last.trading_date_to.map(TradingDate::epoch_days),
            sec_end: last.effective_to.map(Timestamp::unix_secs),
            changes,
            day_end_overrides,
            sec_end_overrides,
        });
    }
    Ok(fee_histories)
}

fn unpack_body(body: WireBodyV5) -> Result<FeeArchive> {
    let generated_at = Timestamp::from_unix_nanos(body.generated_at_nanos);
    let history_start = TradingDate::from_epoch_days(body.history_start_days)
        .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
    let last_fee_change_date = TradingDate::from_epoch_days(body.last_fee_change_days)
        .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
    let history_start_instant = Timestamp::from_unix_secs(body.history_start_instant_secs)
        .map_err(|e| PrototypeError::corrupt(e.to_string()))?;

    let mut contracts = Vec::with_capacity(body.contracts.len());
    for wc in body.contracts {
        let symbol = ContractSymbol::parse(&wc.symbol)
            .map_err(|e| PrototypeError::corrupt(format!("invalid symbol in wire v5: {e}")))?;
        let listing_date = wc
            .listing_date
            .map(TradingDate::from_epoch_days)
            .transpose()
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        let expiry_date = wc
            .expiry_date
            .map(TradingDate::from_epoch_days)
            .transpose()
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        contracts.push(Contract::new(
            ContractId::new(wc.id),
            symbol,
            listing_date,
            expiry_date,
        ));
    }

    let mut specs = Vec::with_capacity(body.specs.len());
    for ws in body.specs {
        let contract = lookup(&contracts, ws.contract_idx, "spec contract")?;
        let &(lot_size, tick_size) = lookup(&body.specs_dict, ws.spec_id, "specs_dict")?;
        let trading_date = TradingDate::from_epoch_days(ws.trading_date)
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        let trading_date_to = ws
            .trading_date_to
            .map(TradingDate::from_epoch_days)
            .transpose()
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        let effective_from = Timestamp::from_unix_secs(ws.effective_from_sec)
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        let effective_to = ws
            .effective_to_sec
            .map(Timestamp::from_unix_secs)
            .transpose()
            .map_err(|e| PrototypeError::corrupt(e.to_string()))?;
        specs.push(ContractSpec::new(
            contract.id,
            lot_size,
            tick_size,
            trading_date,
            trading_date_to,
            effective_from,
            effective_to,
        ));
    }

    let fees = unpack_fee_histories(
        &contracts,
        &body.fees_dict,
        &body.margins_dict,
        body.fee_histories,
    )?;

    Ok(FeeArchive::new(
        generated_at,
        history_start,
        last_fee_change_date,
        history_start_instant,
        contracts,
        specs,
        fees,
    ))
}

fn unpack_fee_histories(
    contracts: &[Contract],
    fees_dict: &[FeeDictKey],
    margins_dict: &[(Option<f64>, Option<f64>)],
    fee_histories: Vec<WireFeeHistory>,
) -> Result<Vec<ContractFee>> {
    let mut seen_history_contracts = HashSet::with_capacity(fee_histories.len());
    let mut fees = Vec::new();
    for h in fee_histories {
        let contract = lookup(contracts, h.contract_idx, "fee_history contract")?;
        if !seen_history_contracts.insert(h.contract_idx) {
            return Err(PrototypeError::corrupt(format!(
                "duplicate wire v5 fee history for contract {}",
                contract.id
            )));
        }
        if h.changes.is_empty() {
            return Err(PrototypeError::corrupt("empty wire v5 fee history"));
        }
        validate_overrides(&h.day_end_overrides, h.changes.len())?;
        validate_overrides(&h.sec_end_overrides, h.changes.len())?;

        let (days, instants) = decode_change_starts(&h)?;

        let mut day_ov = h.day_end_overrides.iter().peekable();
        let mut sec_ov = h.sec_end_overrides.iter().peekable();
        for (i, ch) in h.changes.iter().enumerate() {
            let td_to = if day_ov.peek().is_some_and(|&&(at, _)| at as usize == i) {
                let raw_day = day_ov.next().expect("peeked").1;
                raw_day
                    .map(TradingDate::from_epoch_days)
                    .transpose()
                    .map_err(|e| PrototypeError::corrupt(e.to_string()))?
            } else if i + 1 < days.len() {
                Some(days[i + 1])
            } else {
                h.day_end
                    .map(TradingDate::from_epoch_days)
                    .transpose()
                    .map_err(|e| PrototypeError::corrupt(e.to_string()))?
            };

            let eff_to = if sec_ov.peek().is_some_and(|&&(at, _)| at as usize == i) {
                let raw_sec = sec_ov.next().expect("peeked").1;
                raw_sec
                    .map(Timestamp::from_unix_secs)
                    .transpose()
                    .map_err(|e| PrototypeError::corrupt(e.to_string()))?
            } else if i + 1 < instants.len() {
                Some(instants[i + 1])
            } else {
                h.sec_end
                    .map(Timestamp::from_unix_secs)
                    .transpose()
                    .map_err(|e| PrototypeError::corrupt(e.to_string()))?
            };

            let (open_fee, close_yesterday_fee, close_today_fee, intraday_open_fee) =
                lookup(fees_dict, ch.fee_id, "fees_dict")?;
            let &(buy_margin_rate, sell_margin_rate) =
                lookup(margins_dict, ch.margin_id, "margins_dict")?;
            fees.push(ContractFee::new(
                contract.id,
                buy_margin_rate,
                sell_margin_rate,
                FeeSpec::from(open_fee.clone()),
                FeeSpec::from(close_yesterday_fee.clone()),
                FeeSpec::from(close_today_fee.clone()),
                intraday_open_fee.clone().map(FeeSpec::from),
                TradingStatus::from(ch.trading_status),
                days[i],
                td_to,
                instants[i],
                eff_to,
            ));
        }
    }
    Ok(fees)
}

fn decode_change_starts(h: &WireFeeHistory) -> Result<(Vec<TradingDate>, Vec<Timestamp>)> {
    let mut days = Vec::with_capacity(h.changes.len());
    let mut instants = Vec::with_capacity(h.changes.len());
    let mut cur_day = h.first_day;
    let mut cur_sec = h.first_sec;
    for (i, ch) in h.changes.iter().enumerate() {
        if i == 0 {
            if ch.day_delta != 0 || ch.sec_delta != 0 {
                return Err(PrototypeError::corrupt(
                    "wire v5 initial fee change must have zero delta",
                ));
            }
        } else {
            let d_off = i32::try_from(ch.day_delta)
                .map_err(|_| PrototypeError::corrupt("wire v5 day_delta exceeds i32"))?;
            cur_day = cur_day
                .checked_add(d_off)
                .ok_or_else(|| PrototypeError::corrupt("wire v5 day delta overflow"))?;
            let s_off = i64::try_from(ch.sec_delta)
                .map_err(|_| PrototypeError::corrupt("wire v5 sec_delta exceeds i64"))?;
            cur_sec = cur_sec
                .checked_add(s_off)
                .ok_or_else(|| PrototypeError::corrupt("wire v5 sec delta overflow"))?;
        }
        days.push(
            TradingDate::from_epoch_days(cur_day)
                .map_err(|e| PrototypeError::corrupt(e.to_string()))?,
        );
        instants.push(
            Timestamp::from_unix_secs(cur_sec)
                .map_err(|e| PrototypeError::corrupt(e.to_string()))?,
        );
    }
    Ok((days, instants))
}

fn validate_overrides<T>(overrides: &[(u32, T)], len: usize) -> Result<()> {
    let mut prev: Option<u32> = None;
    for &(idx, _) in overrides {
        if idx as usize >= len - 1 || prev.is_some_and(|p| p >= idx) {
            return Err(PrototypeError::corrupt(
                "invalid wire v5 end_overrides index",
            ));
        }
        prev = Some(idx);
    }
    Ok(())
}
