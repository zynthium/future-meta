//! Private Wire v5 encoding and streaming zstd/bincode decoding.

use std::collections::BTreeMap;
use std::io::Read;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::SCHEMA_VERSION;
use crate::error::FutureMetaError;
use crate::model::{Contract, ContractFee, ContractSpec, FeeArchive, FeeSpec, TradingStatus};
use crate::symbol::{ContractId, ContractSymbol};
use crate::time::{Timestamp, TradingDate};

const WIRE_MAGIC: [u8; 4] = *b"FMET";
const WIRE_FLAGS: u32 = 0;
const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const ZSTD_LEVEL: i32 = 19;

type Result<T> = std::result::Result<T, FutureMetaError>;
type FeeDictKey = (WireFeeSpec, WireFeeSpec, WireFeeSpec, Option<WireFeeSpec>);
type MarginDictKey = (Option<u64>, Option<u64>);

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
    fees_dict: Vec<FeeDictKey>,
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
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        if let Some(&id) = self.indexes.get(&key) {
            return Ok(id);
        }
        let id = u32::try_from(self.values.len())
            .map_err(|_| FutureMetaError::corrupt("wire v5 dictionary exceeds u32 index"))?;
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
        .ok_or_else(|| FutureMetaError::corrupt(format!("invalid wire v5 {what} index {id}")))
}

impl FeeArchive {
    /// Validate invariants and encode into zstd-compressed Wire v5 bytes.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidArchive`] on validation failure or
    /// [`FutureMetaError::CorruptArchive`] if serialization or compression exceeds limits.
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let body = pack_body(self)?;
        let mut raw = Vec::new();
        let cfg = bincode_config();
        let header_prefix = bincode::serde::encode_to_vec(SCHEMA_VERSION, cfg)
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        let header_tail = bincode::serde::encode_to_vec(
            WireHeaderTail {
                magic: WIRE_MAGIC,
                flags: WIRE_FLAGS,
            },
            cfg,
        )
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        let body_bytes = bincode::serde::encode_to_vec(&body, cfg)
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        raw.extend_from_slice(&header_prefix);
        raw.extend_from_slice(&header_tail);
        raw.extend_from_slice(&body_bytes);
        if raw.len() > MAX_DECOMPRESSED_BYTES {
            return Err(FutureMetaError::corrupt(
                "encoded wire v5 archive exceeds 64 MiB uncompressed limit",
            ));
        }
        zstd::stream::encode_all(raw.as_slice(), ZSTD_LEVEL)
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))
    }

    /// Decode from zstd-compressed Wire v5 bytes and validate all 13 invariants.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::UnsupportedSchemaVersion`],
    /// [`FutureMetaError::CorruptArchive`], or [`FutureMetaError::InvalidArchive`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::decode_reader(bytes)
    }
    /// Decode a compressed Wire v5 stream under the 64 MiB decompression guard and validate it.
    ///
    /// # Errors
    /// Returns the same framing, schema, and validation errors as [`Self::decode`].
    pub fn decode_reader<R: Read>(reader: R) -> Result<Self> {
        decode_reader(reader)
    }
}

pub(crate) fn decode_reader<R: Read>(reader: R) -> Result<FeeArchive> {
    decode_reader_with_sha256(reader).map(|(archive, _)| archive)
}

struct HashingReader<R> {
    inner: R,
    hash: Sha256,
}
impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        Ok(n)
    }
}

pub(crate) fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
pub(crate) fn format_sha256_hex(digest: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn decode_reader_with_sha256<R: Read>(reader: R) -> Result<(FeeArchive, [u8; 32])> {
    let reader = HashingReader {
        inner: reader,
        hash: Sha256::new(),
    };
    let mut decoder = zstd::stream::Decoder::new(reader)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
    let mut raw = Vec::with_capacity(256 * 1024);
    let cap = (MAX_DECOMPRESSED_BYTES + 1) as u64;
    decoder
        .by_ref()
        .take(cap)
        .read_to_end(&mut raw)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
    if raw.len() > MAX_DECOMPRESSED_BYTES {
        return Err(FutureMetaError::corrupt(
            "decompressed archive exceeds 64 MiB limit",
        ));
    }
    let mut buf_reader = decoder.finish();
    let mut trailing = [0u8; 1];
    if buf_reader
        .read(&mut trailing)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?
        > 0
    {
        return Err(FutureMetaError::corrupt(
            "trailing bytes after zstd archive stream",
        ));
    }
    let reader = buf_reader.into_inner();
    Ok((decode_uncompressed_v5(&raw)?, reader.hash.finalize().into()))
}

fn decode_uncompressed_v5(raw: &[u8]) -> Result<FeeArchive> {
    let cfg = bincode_config();
    let (schema_version, offset1): (u32, usize) = bincode::serde::decode_from_slice(raw, cfg)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
    if (1..=4).contains(&schema_version) {
        return Err(FutureMetaError::UnsupportedSchemaVersion {
            found: schema_version,
            supported: SCHEMA_VERSION,
        });
    }
    let rest = &raw[offset1..];
    let (tail, offset2): (WireHeaderTail, usize) = bincode::serde::decode_from_slice(rest, cfg)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
    if tail.magic != WIRE_MAGIC {
        return Err(FutureMetaError::corrupt("invalid wire v5 magic header"));
    }
    if schema_version != SCHEMA_VERSION {
        return Err(FutureMetaError::UnsupportedSchemaVersion {
            found: schema_version,
            supported: SCHEMA_VERSION,
        });
    }
    if tail.flags != WIRE_FLAGS {
        return Err(FutureMetaError::corrupt(format!(
            "unsupported wire v5 flags {:#x}",
            tail.flags
        )));
    }
    let body_slice = &rest[offset2..];
    let (body, consumed): (WireBodyV5, usize) = bincode::serde::decode_from_slice(body_slice, cfg)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
    if consumed != body_slice.len() {
        return Err(FutureMetaError::corrupt("wire v5 contains trailing bytes"));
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
            .map_err(|_| FutureMetaError::corrupt("contract count exceeds u32"))?;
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
                .map_err(|_| FutureMetaError::corrupt("negative trading_date delta"))?;
            let sec_delta = u64::try_from(i128::from(cur_sec) - i128::from(prev_sec))
                .map_err(|_| FutureMetaError::corrupt("negative effective_from delta"))?;
            prev_day = cur_day;
            prev_sec = cur_sec;

            let fee_id = fees_dict.intern((
                WireFeeSpec::from(&f.open_fee),
                WireFeeSpec::from(&f.close_yesterday_fee),
                WireFeeSpec::from(&f.close_today_fee),
                f.intraday_open_fee.as_ref().map(WireFeeSpec::from),
            ))?;
            let margin_id = margins_dict.intern((
                f.buy_margin_percent.map(f64::to_bits),
                f.sell_margin_percent.map(f64::to_bits),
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
                    .map_err(|_| FutureMetaError::corrupt("override index exceeds u32"))?;
                if f.trading_date_to != Some(next.trading_date) {
                    day_end_overrides
                        .push((idx_u32, f.trading_date_to.map(TradingDate::epoch_days)));
                }
                if f.effective_to != Some(next.effective_from) {
                    sec_end_overrides.push((idx_u32, f.effective_to.map(Timestamp::unix_secs)));
                }
            }
        }

        let Some(last) = rows.last() else {
            unreachable!("grouped entries always contain at least one fee version");
        };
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
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
    let last_fee_change_date = TradingDate::from_epoch_days(body.last_fee_change_days)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
    let history_start_instant = Timestamp::from_unix_secs(body.history_start_instant_secs)
        .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;

    let mut contracts = Vec::with_capacity(body.contracts.len());
    for wc in body.contracts {
        let symbol = ContractSymbol::parse(&wc.symbol)
            .map_err(|e| FutureMetaError::corrupt(format!("invalid symbol in wire v5: {e}")))?;
        let listing_date = wc
            .listing_date
            .map(TradingDate::from_epoch_days)
            .transpose()
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        let expiry_date = wc
            .expiry_date
            .map(TradingDate::from_epoch_days)
            .transpose()
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        contracts.push(Contract {
            id: ContractId::new(wc.id),
            symbol,
            listing_date,
            expiry_date,
        });
    }

    let mut specs = Vec::with_capacity(body.specs.len());
    for ws in body.specs {
        let contract = lookup(&contracts, ws.contract_idx, "spec contract")?;
        let &(lot_size, tick_size) = lookup(&body.specs_dict, ws.spec_id, "specs_dict")?;
        let trading_date = TradingDate::from_epoch_days(ws.trading_date)
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        let trading_date_to = ws
            .trading_date_to
            .map(TradingDate::from_epoch_days)
            .transpose()
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        let effective_from = Timestamp::from_unix_secs(ws.effective_from_sec)
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        let effective_to = ws
            .effective_to_sec
            .map(Timestamp::from_unix_secs)
            .transpose()
            .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?;
        specs.push(ContractSpec {
            contract_id: contract.id,
            lot_size,
            tick_size,
            trading_date,
            trading_date_to,
            effective_from,
            effective_to,
        });
    }

    let fees = unpack_fee_histories(
        &contracts,
        &body.fees_dict,
        &body.margins_dict,
        body.fee_histories,
    )?;

    Ok(FeeArchive {
        generated_at,
        history_start,
        last_fee_change_date,
        history_start_instant,
        contracts,
        specs,
        fees,
    })
}

fn unpack_fee_histories(
    contracts: &[Contract],
    fees_dict: &[FeeDictKey],
    margins_dict: &[(Option<f64>, Option<f64>)],
    fee_histories: Vec<WireFeeHistory>,
) -> Result<Vec<ContractFee>> {
    let decoded_fees_dict: Vec<(FeeSpec, FeeSpec, FeeSpec, Option<FeeSpec>)> = fees_dict
        .iter()
        .map(|(o, cy, ct, io)| {
            (
                FeeSpec::from(o.clone()),
                FeeSpec::from(cy.clone()),
                FeeSpec::from(ct.clone()),
                io.clone().map(FeeSpec::from),
            )
        })
        .collect();
    let total_fees: usize = fee_histories.iter().map(|h| h.changes.len()).sum();
    let mut seen = vec![false; contracts.len()];
    let mut fees = Vec::with_capacity(total_fees);
    let mut days = Vec::new();
    let mut instants = Vec::new();

    for h in fee_histories {
        let contract = lookup(contracts, h.contract_idx, "fee_history contract")?;
        let cidx = h.contract_idx as usize;
        if seen[cidx] {
            return Err(FutureMetaError::corrupt(format!(
                "duplicate wire v5 fee history for contract {}",
                contract.id
            )));
        }
        seen[cidx] = true;
        if h.changes.is_empty() {
            return Err(FutureMetaError::corrupt("empty wire v5 fee history"));
        }
        validate_overrides(&h.day_end_overrides, h.changes.len())?;
        validate_overrides(&h.sec_end_overrides, h.changes.len())?;

        decode_change_starts(&h, &mut days, &mut instants)?;

        let mut day_ov = h.day_end_overrides.iter().peekable();
        let mut sec_ov = h.sec_end_overrides.iter().peekable();
        for (i, ch) in h.changes.iter().enumerate() {
            let td_to = if day_ov.peek().is_some_and(|&&(at, _)| at as usize == i) {
                let raw_day = day_ov
                    .next()
                    .ok_or_else(|| FutureMetaError::corrupt("missing day_end override"))?
                    .1;
                raw_day
                    .map(TradingDate::from_epoch_days)
                    .transpose()
                    .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?
            } else if i + 1 < days.len() {
                Some(days[i + 1])
            } else {
                h.day_end
                    .map(TradingDate::from_epoch_days)
                    .transpose()
                    .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?
            };

            let eff_to = if sec_ov.peek().is_some_and(|&&(at, _)| at as usize == i) {
                let raw_sec = sec_ov
                    .next()
                    .ok_or_else(|| FutureMetaError::corrupt("missing sec_end override"))?
                    .1;
                raw_sec
                    .map(Timestamp::from_unix_secs)
                    .transpose()
                    .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?
            } else if i + 1 < instants.len() {
                Some(instants[i + 1])
            } else {
                h.sec_end
                    .map(Timestamp::from_unix_secs)
                    .transpose()
                    .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?
            };

            let (open_fee, close_yesterday_fee, close_today_fee, intraday_open_fee) =
                lookup(&decoded_fees_dict, ch.fee_id, "fees_dict")?;
            let &(buy_margin_percent, sell_margin_percent) =
                lookup(margins_dict, ch.margin_id, "margins_dict")?;
            fees.push(ContractFee {
                contract_id: contract.id,
                buy_margin_percent,
                sell_margin_percent,
                open_fee: open_fee.clone(),
                close_yesterday_fee: close_yesterday_fee.clone(),
                close_today_fee: close_today_fee.clone(),
                intraday_open_fee: intraday_open_fee.clone(),
                trading_status: TradingStatus::from(ch.trading_status),
                trading_date: days[i],
                trading_date_to: td_to,
                effective_from: instants[i],
                effective_to: eff_to,
            });
        }
    }
    Ok(fees)
}

fn decode_change_starts(
    h: &WireFeeHistory,
    days: &mut Vec<TradingDate>,
    instants: &mut Vec<Timestamp>,
) -> Result<()> {
    days.clear();
    instants.clear();
    let mut cur_day = h.first_day;
    let mut cur_sec = h.first_sec;
    for (i, ch) in h.changes.iter().enumerate() {
        if i == 0 {
            if ch.day_delta != 0 || ch.sec_delta != 0 {
                return Err(FutureMetaError::corrupt(
                    "wire v5 initial fee change must have zero delta",
                ));
            }
        } else {
            let d_off = i32::try_from(ch.day_delta)
                .map_err(|_| FutureMetaError::corrupt("wire v5 day_delta exceeds i32"))?;
            cur_day = cur_day
                .checked_add(d_off)
                .ok_or_else(|| FutureMetaError::corrupt("wire v5 day delta overflow"))?;
            let s_off = i64::try_from(ch.sec_delta)
                .map_err(|_| FutureMetaError::corrupt("wire v5 sec_delta exceeds i64"))?;
            cur_sec = cur_sec
                .checked_add(s_off)
                .ok_or_else(|| FutureMetaError::corrupt("wire v5 sec delta overflow"))?;
        }
        days.push(
            TradingDate::from_epoch_days(cur_day)
                .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?,
        );
        instants.push(
            Timestamp::from_unix_secs(cur_sec)
                .map_err(|e| FutureMetaError::CorruptArchive(e.into()))?,
        );
    }
    Ok(())
}

fn validate_overrides<T>(overrides: &[(u32, T)], len: usize) -> Result<()> {
    let mut prev: Option<u32> = None;
    for &(idx, _) in overrides {
        if idx as usize >= len - 1 || prev.is_some_and(|p| p >= idx) {
            return Err(FutureMetaError::corrupt(
                "invalid wire v5 end_overrides index",
            ));
        }
        prev = Some(idx);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn td(s: &str) -> TradingDate {
        TradingDate::parse(s).unwrap()
    }

    fn ts(s: &str) -> Timestamp {
        Timestamp::parse(s).unwrap()
    }

    fn sample_archive() -> FeeArchive {
        let mut archive = FeeArchive {
            generated_at: ts("2026-12-10T18:50:43.459459+08:00"),
            history_start: td("2026-01-05"),
            last_fee_change_date: td("2026-01-06"),
            history_start_instant: ts("2026-01-05T00:00:00+08:00"),
            contracts: vec![Contract {
                id: ContractId::new(1),
                symbol: ContractSymbol::parse("DCE.l2611F").unwrap(),
                listing_date: Some(td("2025-12-01")),
                expiry_date: Some(td("2026-11-16")),
            }],
            specs: vec![ContractSpec {
                contract_id: ContractId::new(1),
                lot_size: 5.0,
                tick_size: 5.0,
                trading_date: td("2025-12-01"),
                trading_date_to: Some(td("2026-11-17")),
                effective_from: ts("2025-11-28T21:00:00+08:00"),
                effective_to: Some(ts("2026-11-16T21:00:00+08:00")),
            }],
            fees: vec![
                ContractFee {
                    contract_id: ContractId::new(1),
                    buy_margin_percent: Some(8.0),
                    sell_margin_percent: Some(8.0),
                    open_fee: FeeSpec::cny_per_lot(2.0).unwrap(),
                    close_yesterday_fee: FeeSpec::zero(),
                    close_today_fee: FeeSpec::zero(),
                    intraday_open_fee: None,
                    trading_status: TradingStatus::Trading,
                    trading_date: td("2026-01-05"),
                    trading_date_to: Some(td("2026-01-06")),
                    effective_from: ts("2026-01-05T00:00:00+08:00"),
                    effective_to: Some(ts("2026-01-05T21:00:00+08:00")),
                },
                ContractFee {
                    contract_id: ContractId::new(1),
                    buy_margin_percent: Some(9.0),
                    sell_margin_percent: Some(9.0),
                    open_fee: FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap(),
                    close_yesterday_fee: FeeSpec::unknown(Some("official text".to_owned())),
                    close_today_fee: FeeSpec::zero(),
                    intraday_open_fee: Some(FeeSpec::zero()),
                    trading_status: TradingStatus::NotTrading,
                    trading_date: td("2026-01-06"),
                    trading_date_to: Some(td("2026-11-17")),
                    effective_from: ts("2026-01-05T21:00:00+08:00"),
                    effective_to: Some(ts("2026-11-16T21:00:00+08:00")),
                },
            ],
        };
        archive.canonicalize();
        archive
    }

    #[test]
    fn wire_framing_precedence_and_roundtrip_on_private_dtos() {
        let archive = sample_archive();
        let encoded = archive.encode().unwrap();
        let decoded = FeeArchive::decode(&encoded).unwrap();
        assert_eq!(decoded, archive);

        // Version 1..=4 precedes magic check
        let v4_only = bincode::serde::encode_to_vec(4_u32, bincode::config::standard()).unwrap();
        assert!(matches!(
            decode_uncompressed_v5(&v4_only),
            Err(FutureMetaError::UnsupportedSchemaVersion {
                found: 4,
                supported: 5
            })
        ));

        // Version >= 5 checks magic BEFORE rejecting newer schema_version
        let mut future_bad_magic =
            bincode::serde::encode_to_vec(6_u32, bincode::config::standard()).unwrap();
        future_bad_magic.extend_from_slice(b"NOPE");
        future_bad_magic.extend_from_slice(&[0; 8]);
        assert!(matches!(
            decode_uncompressed_v5(&future_bad_magic),
            Err(FutureMetaError::CorruptArchive(_))
        ));

        let mut future_good_magic =
            bincode::serde::encode_to_vec(7_u32, bincode::config::standard()).unwrap();
        future_good_magic.extend_from_slice(&WIRE_MAGIC);
        future_good_magic.extend_from_slice(
            &bincode::serde::encode_to_vec(0_u32, bincode::config::standard()).unwrap(),
        );
        assert!(matches!(
            decode_uncompressed_v5(&future_good_magic),
            Err(FutureMetaError::UnsupportedSchemaVersion {
                found: 7,
                supported: 5
            })
        ));

        // Corrupt flags / trailing bytes
        let mut raw = zstd::stream::decode_all(encoded.as_slice()).unwrap();
        raw[5] = 2;
        assert!(matches!(
            decode_uncompressed_v5(&raw),
            Err(FutureMetaError::CorruptArchive(_))
        ));

        let mut trailing = zstd::stream::decode_all(encoded.as_slice()).unwrap();
        trailing.push(0xFF);
        assert!(matches!(
            decode_uncompressed_v5(&trailing),
            Err(FutureMetaError::CorruptArchive(_))
        ));
    }

    fn encode_corrupt_body(body: &WireBodyV5) -> Vec<u8> {
        let cfg = bincode_config();
        let mut raw = Vec::new();
        raw.extend_from_slice(&bincode::serde::encode_to_vec(SCHEMA_VERSION, cfg).unwrap());
        raw.extend_from_slice(
            &bincode::serde::encode_to_vec(
                WireHeaderTail {
                    magic: WIRE_MAGIC,
                    flags: WIRE_FLAGS,
                },
                cfg,
            )
            .unwrap(),
        );
        raw.extend_from_slice(&bincode::serde::encode_to_vec(body, cfg).unwrap());
        zstd::stream::encode_all(raw.as_slice(), 3).unwrap()
    }

    fn base_corrupt_body() -> WireBodyV5 {
        WireBodyV5 {
            generated_at_nanos: 0,
            history_start_days: 20_458,
            last_fee_change_days: 20_458,
            history_start_instant_secs: 1_767_542_400,
            specs_dict: vec![(5.0, 5.0)],
            fees_dict: vec![(
                WireFeeSpec::Zero,
                WireFeeSpec::Zero,
                WireFeeSpec::Zero,
                None,
            )],
            margins_dict: vec![(Some(8.0), Some(8.0))],
            contracts: vec![WireContract {
                id: 1,
                symbol: "SHFE.cu2701".to_owned(),
                listing_date: None,
                expiry_date: None,
            }],
            specs: vec![WireSpecRecord {
                contract_idx: 0,
                spec_id: 0,
                trading_date: 20_458,
                trading_date_to: None,
                effective_from_sec: 1_767_542_400,
                effective_to_sec: None,
            }],
            fee_histories: vec![WireFeeHistory {
                contract_idx: 0,
                first_day: 20_458,
                first_sec: 1_767_542_400,
                day_end: None,
                sec_end: None,
                changes: vec![WireFeeChange {
                    day_delta: 0,
                    sec_delta: 0,
                    fee_id: 0,
                    margin_id: 0,
                    trading_status: WireTradingStatus::Trading,
                }],
                day_end_overrides: vec![],
                sec_end_overrides: vec![],
            }],
        }
    }

    #[test]
    fn corrupt_wire_body_fields_return_corrupt_archive() {
        let mut bad_sym = base_corrupt_body();
        bad_sym.contracts[0].symbol = "BAD_SYMBOL".to_owned();
        assert!(matches!(
            FeeArchive::decode(&encode_corrupt_body(&bad_sym)),
            Err(FutureMetaError::CorruptArchive(_))
        ));

        let mut bad_dict = base_corrupt_body();
        bad_dict.specs[0].spec_id = 99;
        assert!(matches!(
            FeeArchive::decode(&encode_corrupt_body(&bad_dict)),
            Err(FutureMetaError::CorruptArchive(_))
        ));

        let mut bad_days = base_corrupt_body();
        bad_days.history_start_days = i32::MAX;
        assert!(matches!(
            FeeArchive::decode(&encode_corrupt_body(&bad_days)),
            Err(FutureMetaError::CorruptArchive(_))
        ));

        let mut dup_hist = base_corrupt_body();
        dup_hist.fee_histories.push(WireFeeHistory {
            contract_idx: 0,
            first_day: 20_458,
            first_sec: 1_767_542_400,
            day_end: None,
            sec_end: None,
            changes: vec![WireFeeChange {
                day_delta: 0,
                sec_delta: 0,
                fee_id: 0,
                margin_id: 0,
                trading_status: WireTradingStatus::Trading,
            }],
            day_end_overrides: vec![],
            sec_end_overrides: vec![],
        });
        assert!(matches!(
            FeeArchive::decode(&encode_corrupt_body(&dup_hist)),
            Err(FutureMetaError::CorruptArchive(_))
        ));

        let mut empty_hist = base_corrupt_body();
        empty_hist.fee_histories[0].changes.clear();
        assert!(matches!(
            FeeArchive::decode(&encode_corrupt_body(&empty_hist)),
            Err(FutureMetaError::CorruptArchive(_))
        ));

        let mut delta_overflow = base_corrupt_body();
        delta_overflow.fee_histories[0].changes.push(WireFeeChange {
            day_delta: u32::MAX,
            sec_delta: 0,
            fee_id: 0,
            margin_id: 0,
            trading_status: WireTradingStatus::Trading,
        });
        assert!(matches!(
            FeeArchive::decode(&encode_corrupt_body(&delta_overflow)),
            Err(FutureMetaError::CorruptArchive(_))
        ));
    }
}
