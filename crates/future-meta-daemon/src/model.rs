//! Source-neutral normalized parameters and shared Schema 5 daemon helpers.

use anyhow::{Context, bail};
use future_meta::{
    ContractSymbol, FeeArchive, FeeSpec, SCHEMA_VERSION, Timestamp, TradingDate, TradingStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::{Date, Month, OffsetDateTime, UtcOffset};

/// Source row normalized down to fields allowed for history and publishing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllowedRow {
    /// TqSdk-style futures contract symbol.
    pub symbol: String,
    /// Listing date from the source when present.
    pub listing_date: Option<String>,
    /// Expiry date from the source when present.
    pub expiry_date: Option<String>,
    /// Trading status reported by the source.
    pub trading_status: TradingStatus,
    /// Long-side margin percentage points when known, e.g. `12.0` means 12%.
    pub buy_margin_rate: Option<f64>,
    /// Short-side margin percentage points when known, e.g. `12.0` means 12%.
    pub sell_margin_rate: Option<f64>,
    /// Open position fee rule.
    pub open_fee: FeeSpec,
    /// Close-yesterday position fee rule.
    pub close_yesterday_fee: FeeSpec,
    /// Close-today position fee rule.
    pub close_today_fee: FeeSpec,
    /// Published intraday opening fee, distinct from the ordinary opening fee.
    pub intraday_open_fee: Option<FeeSpec>,
    /// Number of units per lot.
    pub lot_size: f64,
    /// Minimum price tick.
    pub tick_size: f64,
    /// Source fee update timestamp when present.
    pub source_updated_at: Option<String>,
    /// Whether the source remark marks this as a main contract.
    pub is_main_contract: bool,
}

/// Validated contract multiplier and tick size used by official imports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContractStaticMetadata {
    /// Number of units per lot.
    pub lot_size: f64,
    /// Minimum price tick.
    pub tick_size: f64,
}

/// Schema 5 public `manifest.json` written by daemon export and incremental staging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonManifest {
    /// Archive wire schema version (`5`).
    pub schema_version: u32,
    /// Immutable snapshot timestamp string matching `generated_at`.
    pub data_version: String,
    /// RFC 3339 generation timestamp preserving subsecond precision.
    pub generated_at: String,
    /// Earliest fee trading date represented as midnight `+08:00`.
    pub history_start: String,
    /// Latest fee change trading date represented as midnight `+08:00`.
    pub history_end: String,
    /// Release asset filename (`latest.fmeta.zst`).
    pub artifact: String,
    /// Lowercase hex SHA-256 of the compressed archive bytes.
    pub sha256: String,
    /// Byte length of the compressed archive.
    pub size: u64,
    /// Download mirror URLs (populated at Release publication time).
    pub mirrors: Vec<String>,
}

/// Build a Schema 5 [`DaemonManifest`] from an archive and its encoded wire bytes.
///
/// # Errors
///
/// Fails if byte length overflows `u64`.
pub fn daemon_manifest(archive: &FeeArchive, bytes: &[u8]) -> anyhow::Result<DaemonManifest> {
    let generated = archive.generated_at.to_string();
    Ok(DaemonManifest {
        schema_version: SCHEMA_VERSION,
        data_version: generated.clone(),
        generated_at: generated,
        history_start: format!("{}T00:00:00+08:00", archive.history_start),
        history_end: format!("{}T00:00:00+08:00", archive.last_fee_change_date),
        artifact: "latest.fmeta.zst".to_owned(),
        sha256: sha256_hex(bytes),
        size: u64::try_from(bytes.len())?,
        mirrors: Vec::new(),
    })
}

/// Lowercase hex SHA-256 digest of raw bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Parse either `YYYY-MM-DD` or `YYYYMMDD` into a validated [`TradingDate`].
///
/// # Errors
///
/// Returns an error when the input does not represent a valid Gregorian date.
pub fn parse_flexible_trading_date(raw: &str) -> anyhow::Result<TradingDate> {
    let trimmed = raw.trim();
    if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let year: i32 = trimmed[0..4]
            .parse()
            .with_context(|| format!("invalid year in `{trimmed}`"))?;
        let month: u8 = trimmed[4..6]
            .parse()
            .with_context(|| format!("invalid month in `{trimmed}`"))?;
        let day: u8 = trimmed[6..8]
            .parse()
            .with_context(|| format!("invalid day in `{trimmed}`"))?;
        TradingDate::from_ymd(year, month, day).map_err(Into::into)
    } else {
        TradingDate::parse(trimmed).map_err(Into::into)
    }
}

/// Format an exchange-local `+08:00` date + `hour:minute:second` into a [`Timestamp`].
///
/// # Errors
///
/// Returns an error if date/time components are out of range.
pub fn exchange_hms_timestamp(
    date: TradingDate,
    hour: u8,
    minute: u8,
    second: u8,
) -> anyhow::Result<Timestamp> {
    Timestamp::parse(&format!("{date}T{hour:02}:{minute:02}:{second:02}+08:00")).map_err(Into::into)
}

/// Extract exchange-local (`+08:00`) `(date, hour, minute, second)` from a subsecond-free [`Timestamp`].
///
/// # Errors
///
/// Fails if `ts` has non-zero subseconds or offset conversion fails.
pub fn timestamp_exchange_hms(ts: Timestamp) -> anyhow::Result<(TradingDate, u8, u8, u8)> {
    anyhow::ensure!(
        ts.subsec_nanos() == 0,
        "unexpected subsecond timestamp {ts}"
    );
    let odt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ts.unix_nanos()))?
        .to_offset(UtcOffset::from_hms(8, 0, 0)?);
    let td = TradingDate::from_ymd(odt.year(), u8::from(odt.month()), odt.day())?;
    Ok((td, odt.hour(), odt.minute(), odt.second()))
}

/// Convert [`TradingDate`] into [`time::Date`].
///
/// # Errors
///
/// Fails if date conversion fails.
pub fn td_to_time_date(td: TradingDate) -> anyhow::Result<Date> {
    Date::from_calendar_date(td.year(), Month::try_from(td.month())?, td.day())
        .map_err(|e| anyhow::anyhow!("date conversion error for {td}: {e}"))
}

/// Convert [`time::Date`] into [`TradingDate`].
///
/// # Errors
///
/// Fails if the date is outside `TradingDate` bounds.
pub fn time_date_to_td(d: Date) -> anyhow::Result<TradingDate> {
    TradingDate::from_ymd(d.year(), u8::from(d.month()), d.day()).map_err(Into::into)
}

/// Advance to the next Mon..Fri weekday strictly after `day`.
///
/// # Errors
///
/// Fails on date overflow (`9999-12-31`).
pub fn weekday_neighbor_next(day: TradingDate) -> anyhow::Result<TradingDate> {
    let mut cur = day.next_day()?;
    while matches!(
        td_to_time_date(cur)?.weekday(),
        time::Weekday::Saturday | time::Weekday::Sunday
    ) {
        cur = cur.next_day()?;
    }
    Ok(cur)
}

/// Step backward to the previous Mon..Fri weekday strictly before `day`.
///
/// # Errors
///
/// Fails on date underflow (`0001-01-01`).
pub fn weekday_neighbor_prev(day: TradingDate) -> anyhow::Result<TradingDate> {
    let mut cur = day.prev_day()?;
    while matches!(
        td_to_time_date(cur)?.weekday(),
        time::Weekday::Saturday | time::Weekday::Sunday
    ) {
        cur = cur.prev_day()?;
    }
    Ok(cur)
}

/// List all Mon..Fri weekdays strictly in `start_excl < d < end_excl`.
///
/// # Errors
///
/// Fails on date overflow.
pub fn weekdays_between(
    start_excl: TradingDate,
    end_excl: TradingDate,
) -> anyhow::Result<Vec<TradingDate>> {
    let mut out = Vec::new();
    let mut cur = start_excl.next_day()?;
    while cur < end_excl {
        if !matches!(
            td_to_time_date(cur)?.weekday(),
            time::Weekday::Saturday | time::Weekday::Sunday
        ) {
            out.push(cur);
        }
        cur = cur.next_day()?;
    }
    Ok(out)
}

/// Return numeric value of [`FeeSpec`] when known and non-zero, or `None` for `Zero`/`Unknown`.
#[must_use]
pub const fn fee_spec_value(spec: &FeeSpec) -> Option<f64> {
    match spec {
        FeeSpec::CnyPerLot { amount } => Some(*amount),
        FeeSpec::TurnoverRatePerTenThousand { rate } => Some(*rate),
        _ => None,
    }
}

/// Canonicalize a [`FeeSpec`] (`0.0`/`-0.0` -> `FeeSpec::Zero`) and reject negative/non-finite numbers.
///
/// # Errors
///
/// Returns an error on negative or non-finite numbers.
pub fn canonicalize_fee_spec(spec: &FeeSpec) -> anyhow::Result<FeeSpec> {
    match spec {
        FeeSpec::CnyPerLot { amount } => {
            FeeSpec::cny_per_lot(*amount).with_context(|| format!("invalid CnyPerLot fee {amount}"))
        }
        FeeSpec::TurnoverRatePerTenThousand { rate } => {
            FeeSpec::turnover_rate_per_ten_thousand(*rate)
                .with_context(|| format!("invalid TurnoverRatePerTenThousand fee {rate}"))
        }
        FeeSpec::Zero => Ok(FeeSpec::zero()),
        FeeSpec::Unknown { raw_text } => Ok(FeeSpec::unknown(raw_text.clone())),
        other => bail!("unsupported FeeSpec variant: {other:?}"),
    }
}

/// Construct a canonicalized [`FeeSpec`] from legacy SQLite/v4 `kind`/`value`/`raw_text` fields.
///
/// # Errors
///
/// Rejects unknown kinds, missing numeric values, or invalid numeric values.
pub fn fee_spec_from_parts(
    kind: &str,
    value: Option<f64>,
    raw_text: Option<String>,
) -> anyhow::Result<FeeSpec> {
    match kind {
        "CnyPerLot" => {
            let v = value.context("CnyPerLot fee missing numeric value")?;
            FeeSpec::cny_per_lot(v).with_context(|| format!("invalid CnyPerLot fee value {v}"))
        }
        "TurnoverRatePerTenThousand" => {
            let v = value.context("TurnoverRatePerTenThousand fee missing numeric value")?;
            FeeSpec::turnover_rate_per_ten_thousand(v)
                .with_context(|| format!("invalid TurnoverRatePerTenThousand fee value {v}"))
        }
        "Zero" => {
            if let Some(v) = value
                && v != 0.0
            {
                bail!("Zero fee has non-zero value {v}");
            }
            Ok(FeeSpec::zero())
        }
        "Unknown" => Ok(FeeSpec::unknown(raw_text)),
        other => bail!("unknown FeeSpec kind `{other}`"),
    }
}

/// Parse a `serde_json::Value` representing either a Schema 5 externally-tagged [`FeeSpec`] or
/// legacy internally-tagged JSON object, normalizing zero units to [`FeeSpec::Zero`].
///
/// # Errors
///
/// Fails on invalid shape, unknown kind, or non-canonical/invalid fee numbers.
pub fn parse_fee_spec_value(value: Value) -> anyhow::Result<FeeSpec> {
    if let Some(obj) = value.as_object()
        && let Some(kind_val) = obj.get("kind")
    {
        let kind = kind_val
            .as_str()
            .context("legacy FeeSpec `kind` must be a string")?;
        let numeric = match obj.get("value") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_f64()
                    .context("legacy FeeSpec `value` must be numeric")?,
            ),
        };
        let raw_text = match obj.get("raw_text") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_str()
                    .context("legacy FeeSpec `raw_text` must be a string")?
                    .to_owned(),
            ),
        };
        return fee_spec_from_parts(kind, numeric, raw_text);
    }
    let parsed: FeeSpec = serde_json::from_value(value)?;
    canonicalize_fee_spec(&parsed)
}

/// Parse either Schema 5 externally-tagged [`FeeSpec`] JSON or legacy internally-tagged JSON,
/// normalizing zero units to [`FeeSpec::Zero`].
///
/// # Errors
///
/// Fails on invalid JSON or non-canonical/invalid fee numbers.
pub fn parse_fee_spec_json(raw: &str) -> anyhow::Result<FeeSpec> {
    let value: Value = serde_json::from_str(raw)?;
    parse_fee_spec_value(value)
}

/// Parse a 3-element [`FeeSpec`] tuple from either Schema 5 or legacy internally-tagged JSON.
///
/// # Errors
///
/// Fails if JSON is not a 3-element array or any element cannot be parsed/canonicalized.
pub fn parse_fee_tuple_json(raw: &str) -> anyhow::Result<[FeeSpec; 3]> {
    let [a, b, c]: [Value; 3] = serde_json::from_str(raw)?;
    Ok([
        parse_fee_spec_value(a)?,
        parse_fee_spec_value(b)?,
        parse_fee_spec_value(c)?,
    ])
}

/// Serde deserializer for `Option<FeeSpec>` accepting both Schema 5 and legacy internally-tagged JSON.
///
/// # Errors
///
/// Propagates JSON or `FeeSpec` validation errors into the serde deserializer error.
pub fn deserialize_opt_fee_spec_compat<'de, D>(deserializer: D) -> Result<Option<FeeSpec>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<Value>::deserialize(deserializer)?;
    opt.map(parse_fee_spec_value)
        .transpose()
        .map_err(serde::de::Error::custom)
}

/// Serde deserializer for `Option<[FeeSpec; 3]>` accepting both Schema 5 and legacy internally-tagged JSON.
///
/// # Errors
///
/// Propagates JSON or `FeeSpec` validation errors into the serde deserializer error.
pub fn deserialize_opt_fee_tuple_compat<'de, D>(
    deserializer: D,
) -> Result<Option<[FeeSpec; 3]>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<[Value; 3]>::deserialize(deserializer)?;
    opt.map(|[a, b, c]| {
        Ok([
            parse_fee_spec_value(a)?,
            parse_fee_spec_value(b)?,
            parse_fee_spec_value(c)?,
        ])
    })
    .transpose()
    .map_err(serde::de::Error::custom::<anyhow::Error>)
}

/// Parse a validated concrete futures [`ContractSymbol`].
///
/// # Errors
///
/// Rejects empty, unknown-exchange, malformed, main/index/option/spread symbols.
pub fn parse_futures_symbol(raw: &str) -> anyhow::Result<ContractSymbol> {
    ContractSymbol::parse(raw).map_err(Into::into)
}

/// Derive canonical `EXCHANGE.product` identifier from a concrete contract symbol.
///
/// # Errors
///
/// Rejects non-concrete or invalid contract symbols.
pub fn derive_product_symbol(raw: &str) -> anyhow::Result<String> {
    Ok(ContractSymbol::parse(raw)?.product().to_string())
}
