//! Prototype 1.0 domain types, errors, canonical ordering, and 13 archive invariants.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

pub const SCHEMA_VERSION: u32 = 5;
const UNIX_EPOCH_JDN: i32 = 2_440_588;
const NANOS_PER_SEC: i64 = 1_000_000_000;

fn exchange_offset() -> UtcOffset {
    UtcOffset::from_hms(8, 0, 0).expect("valid +08:00 offset")
}

/// Exchange trading date (`0001-01-01..=9999-12-31`), stored as Unix epoch days (`1970-01-01 = 0`).
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct TradingDate(i32);

impl TradingDate {
    /// Construct from year, month, day in `0001-01-01..=9999-12-31`.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidTradingDate`] when the calendar date is out of range or invalid.
    pub fn from_ymd(year: i32, month: u8, day: u8) -> Result<Self, PrototypeError> {
        if !(1..=9999).contains(&year) {
            return Err(PrototypeError::invalid_trading_date(format!(
                "year out of 1..=9999 range: {year}"
            )));
        }
        let m = Month::try_from(month)
            .map_err(|err| PrototypeError::invalid_trading_date(err.to_string()))?;
        let date = Date::from_calendar_date(year, m, day)
            .map_err(|err| PrototypeError::invalid_trading_date(err.to_string()))?;
        Ok(Self(date.to_julian_day() - UNIX_EPOCH_JDN))
    }

    pub(crate) fn from_epoch_days(days: i32) -> Result<Self, PrototypeError> {
        let jdn = UNIX_EPOCH_JDN
            .checked_add(days)
            .ok_or_else(|| PrototypeError::invalid_trading_date("epoch days overflow"))?;
        let date = Date::from_julian_day(jdn)
            .map_err(|err| PrototypeError::invalid_trading_date(err.to_string()))?;
        if !(1..=9999).contains(&date.year()) {
            return Err(PrototypeError::invalid_trading_date(format!(
                "year out of 1..=9999 range: {}",
                date.year()
            )));
        }
        Ok(Self(days))
    }

    pub(crate) const fn epoch_days(self) -> i32 {
        self.0
    }

    pub(crate) fn to_time_date(self) -> Date {
        Date::from_julian_day(UNIX_EPOCH_JDN + self.0).expect("validated TradingDate in range")
    }

    /// Strict `YYYY-MM-DD` parser.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidTradingDate`] on non-canonical or invalid dates.
    pub fn parse(raw: &str) -> Result<Self, PrototypeError> {
        let bytes = raw.as_bytes();
        if bytes.len() != 10
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || !bytes[..4].iter().all(u8::is_ascii_digit)
            || !bytes[5..7].iter().all(u8::is_ascii_digit)
            || !bytes[8..10].iter().all(u8::is_ascii_digit)
        {
            return Err(PrototypeError::invalid_trading_date(format!(
                "expected strict YYYY-MM-DD date, got {raw:?}"
            )));
        }
        let year: i32 = raw[0..4]
            .parse()
            .map_err(|e| PrototypeError::invalid_trading_date(format!("{e}")))?;
        let month: u8 = raw[5..7]
            .parse()
            .map_err(|e| PrototypeError::invalid_trading_date(format!("{e}")))?;
        let day: u8 = raw[8..10]
            .parse()
            .map_err(|e| PrototypeError::invalid_trading_date(format!("{e}")))?;
        Self::from_ymd(year, month, day)
    }

    #[must_use]
    pub const fn year(self) -> i32 {
        let Ok(d) = Date::from_julian_day(UNIX_EPOCH_JDN + self.0) else {
            return 0;
        };
        d.year()
    }

    #[must_use]
    pub const fn month(self) -> u8 {
        let Ok(d) = Date::from_julian_day(UNIX_EPOCH_JDN + self.0) else {
            return 0;
        };
        d.month() as u8
    }

    #[must_use]
    pub const fn day(self) -> u8 {
        let Ok(d) = Date::from_julian_day(UNIX_EPOCH_JDN + self.0) else {
            return 0;
        };
        d.day()
    }

    /// Adjacent calendar day (NOT next trading day).
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidTradingDate`] if incrementing past `9999-12-31`.
    pub fn next_day(self) -> Result<Self, PrototypeError> {
        let next = self
            .to_time_date()
            .next_day()
            .ok_or_else(|| PrototypeError::invalid_trading_date("date exceeds 9999-12-31"))?;
        if !(1..=9999).contains(&next.year()) {
            return Err(PrototypeError::invalid_trading_date(
                "date exceeds 9999-12-31",
            ));
        }
        Ok(Self(self.0 + 1))
    }

    /// Adjacent previous calendar day (NOT previous trading day).
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidTradingDate`] if decrementing before `0001-01-01`.
    pub fn prev_day(self) -> Result<Self, PrototypeError> {
        let prev = self
            .to_time_date()
            .previous_day()
            .ok_or_else(|| PrototypeError::invalid_trading_date("date precedes 0001-01-01"))?;
        if !(1..=9999).contains(&prev.year()) {
            return Err(PrototypeError::invalid_trading_date(
                "date precedes 0001-01-01",
            ));
        }
        Ok(Self(self.0 - 1))
    }

    pub(crate) fn add_days(self, delta: i32) -> Result<Self, PrototypeError> {
        let days = self
            .0
            .checked_add(delta)
            .ok_or_else(|| PrototypeError::invalid_trading_date("epoch day overflow"))?;
        Self::from_epoch_days(days)
    }
}

impl fmt::Display for TradingDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = self.to_time_date();
        write!(f, "{:04}-{:02}-{:02}", d.year(), d.month() as u8, d.day())
    }
}

impl FromStr for TradingDate {
    type Err = PrototypeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for TradingDate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TradingDate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Exact UTC+08:00/UTC instant stored as Unix nanoseconds.
#[repr(transparent)]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Timestamp(i64);

impl Timestamp {
    #[must_use]
    pub const fn from_unix_nanos(nanos: i64) -> Self {
        Self(nanos)
    }

    /// Construct from Unix seconds.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidTimestamp`] if multiplying by `10^9` overflows `i64`.
    pub fn from_unix_secs(secs: i64) -> Result<Self, PrototypeError> {
        secs.checked_mul(NANOS_PER_SEC).map(Self).ok_or_else(|| {
            PrototypeError::invalid_timestamp(format!("seconds overflow i64 nanos: {secs}"))
        })
    }

    /// Parse RFC 3339 with explicit timezone offset and at most 9 fractional digits.
    ///
    /// # Errors
    ///
    /// Returns [`PrototypeError::InvalidTimestamp`] when parsing fails or overflows `i64` nanos.
    pub fn parse(raw: &str) -> Result<Self, PrototypeError> {
        if raw.trim() != raw || raw.is_empty() {
            return Err(PrototypeError::invalid_timestamp(format!(
                "invalid timestamp: {raw:?}"
            )));
        }
        // Reject more than 9 fractional digits before timezone marker.
        if let Some(dot_idx) = raw.find('.') {
            let after_dot = &raw[dot_idx + 1..];
            let frac_digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            if frac_digits == 0 || frac_digits > 9 {
                return Err(PrototypeError::invalid_timestamp(format!(
                    "expected 1..=9 fractional digits in {raw:?}"
                )));
            }
        }
        let parsed = OffsetDateTime::parse(raw, &Rfc3339)
            .map_err(|err| PrototypeError::invalid_timestamp(err.to_string()))?;
        let nanos_i128 = parsed.unix_timestamp_nanos();
        let nanos = i64::try_from(nanos_i128).map_err(|_| {
            PrototypeError::invalid_timestamp(format!("timestamp out of i64 nanos range: {raw}"))
        })?;
        Ok(Self(nanos))
    }

    #[must_use]
    pub const fn unix_nanos(self) -> i64 {
        self.0
    }

    #[must_use]
    pub const fn unix_secs(self) -> i64 {
        self.0.div_euclid(NANOS_PER_SEC)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    #[must_use]
    pub const fn subsec_nanos(self) -> u32 {
        self.0.rem_euclid(NANOS_PER_SEC) as u32
    }

    pub(crate) fn from_exchange_ymd_hms(
        date: TradingDate,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<Self, PrototypeError> {
        let t = Time::from_hms(hour, minute, second)
            .map_err(|err| PrototypeError::invalid_timestamp(err.to_string()))?;
        let dt = PrimitiveDateTime::new(date.to_time_date(), t).assume_offset(exchange_offset());
        let nanos = i64::try_from(dt.unix_timestamp_nanos()).map_err(|_| {
            PrototypeError::invalid_timestamp(format!(
                "timestamp for {date} {hour:02}:{minute:02}:{second:02}+08:00 exceeds i64 nanos"
            ))
        })?;
        Ok(Self(nanos))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.0))
            .expect("i64 unix nanos within OffsetDateTime range")
            .to_offset(exchange_offset());
        let sub = self.subsec_nanos();
        if sub == 0 {
            write!(
                f,
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+08:00",
                dt.year(),
                dt.month() as u8,
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        } else {
            let mut buf = format!("{sub:09}");
            while buf.ends_with('0') {
                buf.pop();
            }
            write!(
                f,
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{buf}+08:00",
                dt.year(),
                dt.month() as u8,
                dt.day(),
                dt.hour(),
                dt.minute(),
                dt.second()
            )
        }
    }
}

impl FromStr for Timestamp {
    type Err = PrototypeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize)]
pub enum Exchange {
    SHFE,
    INE,
    DCE,
    CZCE,
    GFEX,
    CFFEX,
}

impl Exchange {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SHFE => "SHFE",
            Self::INE => "INE",
            Self::DCE => "DCE",
            Self::CZCE => "CZCE",
            Self::GFEX => "GFEX",
            Self::CFFEX => "CFFEX",
        }
    }
}

impl fmt::Display for Exchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Exchange {
    type Err = ParseSymbolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "SHFE" => Ok(Self::SHFE),
            "INE" => Ok(Self::INE),
            "DCE" => Ok(Self::DCE),
            "CZCE" => Ok(Self::CZCE),
            "GFEX" => Ok(Self::GFEX),
            "CFFEX" => Ok(Self::CFFEX),
            other => Err(ParseSymbolError::UnknownExchange(other.to_owned())),
        }
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize)]
pub struct ContractId(u32);

impl ContractId {
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for ContractId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum NonContractKind {
    MainContinuous,
    Index,
    Option,
    Spread,
}

#[non_exhaustive]
#[derive(Clone, Eq, PartialEq, Debug, Error)]
pub enum ParseSymbolError {
    #[error("symbol is empty")]
    Empty,
    #[error("unknown exchange `{0}`")]
    UnknownExchange(String),
    #[error("symbol `{raw}` is `{kind:?}`, expected concrete futures contract")]
    NotConcreteContract { raw: String, kind: NonContractKind },
    #[error("malformed symbol `{raw}`: {reason}")]
    Malformed { raw: String, reason: &'static str },
}

/// Validated concrete futures symbol (e.g. `SHFE.cu2701`, `CZCE.SR701`, `DCE.l2611F`).
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct ContractSymbol(String);

impl ContractSymbol {
    /// Parse a canonical concrete futures contract symbol.
    ///
    /// # Errors
    ///
    /// Returns [`ParseSymbolError`] for empty, malformed, unknown-exchange, or non-concrete symbols.
    pub fn parse(raw: &str) -> Result<Self, ParseSymbolError> {
        if raw.is_empty() {
            return Err(ParseSymbolError::Empty);
        }
        if raw.trim() != raw {
            return Err(ParseSymbolError::Malformed {
                raw: raw.to_owned(),
                reason: "surrounding whitespace is not allowed",
            });
        }
        if let Some(kq_local) = raw.strip_prefix("KQ.") {
            return Err(parse_kq_rejection(raw, kq_local));
        }
        let (ex_str, local) = raw
            .split_once('.')
            .ok_or_else(|| ParseSymbolError::Malformed {
                raw: raw.to_owned(),
                reason: "missing `.` separator",
            })?;
        if ex_str.is_empty() || local.is_empty() {
            return Err(ParseSymbolError::Malformed {
                raw: raw.to_owned(),
                reason: "empty exchange or local symbol component",
            });
        }
        let exchange = Exchange::from_str(ex_str)?;
        if local.starts_with("SP ") {
            validate_spread_local(raw, exchange, local)?;
            return Err(ParseSymbolError::NotConcreteContract {
                raw: raw.to_owned(),
                kind: NonContractKind::Spread,
            });
        }
        if is_option_symbol(raw, exchange, local)? {
            return Err(ParseSymbolError::NotConcreteContract {
                raw: raw.to_owned(),
                kind: NonContractKind::Option,
            });
        }
        validate_futures_local(raw, exchange, local)?;
        Ok(Self(raw.to_owned()))
    }

    /// Extract the validated exchange.
    ///
    /// # Panics
    ///
    /// Never panics for validated instances, which always contain a `.` separator.
    #[must_use]
    pub fn exchange(&self) -> Exchange {
        let (ex, _) = self.0.split_once('.').expect("validated ContractSymbol");
        Exchange::from_str(ex).expect("validated exchange")
    }

    /// Extract the exchange-local contract code.
    ///
    /// # Panics
    ///
    /// Never panics for validated instances, which always contain a `.` separator.
    #[must_use]
    pub fn local(&self) -> &str {
        self.0.split_once('.').expect("validated ContractSymbol").1
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn product(&self) -> ProductSymbol {
        let exchange = self.exchange();
        let local = self.local();
        let plen = leading_product_len(local);
        ProductSymbol {
            exchange,
            code: local[..plen].to_owned(),
        }
    }

    #[must_use]
    pub fn is_monthly_average(&self) -> bool {
        self.exchange() == Exchange::DCE && self.local().ends_with('F')
    }
}

impl Deref for ContractSymbol {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for ContractSymbol {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContractSymbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ContractSymbol {
    type Err = ParseSymbolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for ContractSymbol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ContractSymbol {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct ProductSymbol {
    exchange: Exchange,
    code: String,
}

impl ProductSymbol {
    /// Parse a product symbol such as `SHFE.cu` or `DCE.l`.
    ///
    /// # Errors
    ///
    /// Returns [`ParseSymbolError`] for empty, unknown-exchange, or malformed inputs.
    pub fn parse(raw: &str) -> Result<Self, ParseSymbolError> {
        if raw.is_empty() {
            return Err(ParseSymbolError::Empty);
        }
        if raw.trim() != raw {
            return Err(ParseSymbolError::Malformed {
                raw: raw.to_owned(),
                reason: "surrounding whitespace is not allowed",
            });
        }
        let (ex_str, code) = raw
            .split_once('.')
            .ok_or_else(|| ParseSymbolError::Malformed {
                raw: raw.to_owned(),
                reason: "missing `.` separator",
            })?;
        let exchange = Exchange::from_str(ex_str)?;
        Self::new(exchange, code)
    }

    /// Construct from validated exchange and ASCII alphabetic product code.
    ///
    /// # Errors
    ///
    /// Returns [`ParseSymbolError::Malformed`] when `code` is empty or non-alphabetic.
    pub fn new(exchange: Exchange, code: &str) -> Result<Self, ParseSymbolError> {
        if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphabetic()) {
            return Err(ParseSymbolError::Malformed {
                raw: format!("{exchange}.{code}"),
                reason: "product code must be non-empty ASCII letters",
            });
        }
        Ok(Self {
            exchange,
            code: code.to_owned(),
        })
    }

    #[must_use]
    pub const fn exchange(&self) -> Exchange {
        self.exchange
    }

    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }
}

impl fmt::Display for ProductSymbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.exchange, self.code)
    }
}

impl FromStr for ProductSymbol {
    type Err = ParseSymbolError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for ProductSymbol {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ProductSymbol {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

fn leading_product_len(local: &str) -> usize {
    local
        .char_indices()
        .find_map(|(i, c)| c.is_ascii_digit().then_some(i))
        .unwrap_or(local.len())
}

fn is_valid_product_code(code: &str) -> bool {
    !code.is_empty() && code.chars().all(|c| c.is_ascii_alphabetic())
}

fn parse_kq_rejection(raw: &str, kq_local: &str) -> ParseSymbolError {
    let (kind, prod_raw) = if let Some(rest) = kq_local.strip_prefix("m@") {
        (NonContractKind::MainContinuous, rest)
    } else if let Some(rest) = kq_local.strip_prefix("i@") {
        (NonContractKind::Index, rest)
    } else {
        return ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "unrecognized KQ query alias",
        };
    };
    if ProductSymbol::parse(prod_raw).is_err() {
        return ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid underlying product in KQ alias",
        };
    }
    ParseSymbolError::NotConcreteContract {
        raw: raw.to_owned(),
        kind,
    }
}

fn validate_futures_local(
    raw: &str,
    exchange: Exchange,
    local: &str,
) -> Result<usize, ParseSymbolError> {
    let plen = leading_product_len(local);
    if plen == 0 || plen == local.len() || !is_valid_product_code(&local[..plen]) {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid product prefix or missing contract month",
        });
    }
    let product = &local[..plen];
    let raw_suffix = &local[plen..];
    let is_f = exchange == Exchange::DCE
        && matches!(product, "l" | "pp" | "v")
        && raw_suffix.ends_with('F');
    let suffix = if is_f {
        raw_suffix.strip_suffix('F').unwrap_or(raw_suffix)
    } else {
        raw_suffix
    };
    if !suffix.chars().all(|c| c.is_ascii_digit()) {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "contract month suffix must be digits",
        });
    }
    let expected_len = if exchange == Exchange::CZCE { 3 } else { 4 };
    if suffix.len() != expected_len {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid contract month digit length",
        });
    }
    if is_f && !matches!(suffix[2..].parse::<u8>(), Ok(1..=12)) {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid delivery month on DCE F contract",
        });
    }
    Ok(plen)
}

fn validate_spread_local(
    raw: &str,
    exchange: Exchange,
    local: &str,
) -> Result<(), ParseSymbolError> {
    let Some(legs) = local.strip_prefix("SP ") else {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid spread prefix",
        });
    };
    let Some((first, second)) = legs.split_once('&') else {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "missing `&` in spread symbol",
        });
    };
    if first.is_empty() || second.is_empty() || second.contains('&') {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "malformed spread legs",
        });
    }
    validate_futures_local(raw, exchange, first)?;
    validate_futures_local(raw, exchange, second)?;
    Ok(())
}

fn is_option_symbol(raw: &str, exchange: Exchange, local: &str) -> Result<bool, ParseSymbolError> {
    if matches!(exchange, Exchange::SHFE | Exchange::INE) && is_shfe_style_option(local) {
        return Ok(true);
    }
    if local.contains("-C-") || local.contains("-P-") {
        if matches!(
            exchange,
            Exchange::DCE | Exchange::CZCE | Exchange::GFEX | Exchange::CFFEX
        ) {
            validate_dash_option(raw, exchange, local)?;
            return Ok(true);
        }
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "dash-style option is invalid for exchange",
        });
    }
    Ok(false)
}

fn is_shfe_style_option(local: &str) -> bool {
    let Some(first_digit) = local.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    if !is_valid_product_code(&local[..first_digit]) {
        return false;
    }
    let after = &local[first_digit..];
    let digits = after.chars().take_while(char::is_ascii_digit).count();
    if digits != 4 {
        return false;
    }
    let tail = &after[digits..];
    let Some(strike) = tail.strip_prefix('C').or_else(|| tail.strip_prefix('P')) else {
        return false;
    };
    !strike.is_empty() && strike.chars().all(|c| c.is_ascii_digit())
}

fn validate_dash_option(
    raw: &str,
    exchange: Exchange,
    local: &str,
) -> Result<(), ParseSymbolError> {
    let Some((contract, strike)) = local.split_once("-C-").or_else(|| local.split_once("-P-"))
    else {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "missing option marker",
        });
    };
    if contract.contains("-C-")
        || contract.contains("-P-")
        || strike.contains("-C-")
        || strike.contains("-P-")
    {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "duplicate option marker",
        });
    }
    let plen = leading_product_len(contract);
    if plen == 0 || !is_valid_product_code(&contract[..plen]) {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid underlying contract in option symbol",
        });
    }
    let suffix = &contract[plen..];
    let expected_len = if exchange == Exchange::CZCE { 3 } else { 4 };
    if suffix.len() != expected_len
        || !suffix.chars().all(|c| c.is_ascii_digit())
        || strike.is_empty()
        || !strike.chars().all(|c| c.is_ascii_digit())
    {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid option contract suffix or strike",
        });
    }
    Ok(())
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum FeeLeg {
    Open,
    CloseYesterday,
    CloseToday,
    IntradayOpen,
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug, Serialize, Deserialize)]
pub enum TradingStatus {
    Trading,
    NotTrading,
    Unknown,
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum FeeSpec {
    CnyPerLot { amount: f64 },
    TurnoverRatePerTenThousand { rate: f64 },
    Zero,
    Unknown { raw_text: Option<String> },
}

impl FeeSpec {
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

    #[must_use]
    pub const fn zero() -> Self {
        Self::Zero
    }

    #[must_use]
    pub const fn unknown(raw_text: Option<String>) -> Self {
        Self::Unknown { raw_text }
    }

    #[must_use]
    pub fn is_canonical(&self) -> bool {
        match self {
            Self::CnyPerLot { amount } => amount.is_finite() && *amount > 0.0,
            Self::TurnoverRatePerTenThousand { rate } => rate.is_finite() && *rate > 0.0,
            Self::Zero | Self::Unknown { .. } => true,
        }
    }
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Contract {
    pub id: ContractId,
    pub symbol: ContractSymbol,
    pub listing_date: Option<TradingDate>,
    pub expiry_date: Option<TradingDate>,
}

impl Contract {
    #[must_use]
    pub const fn new(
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

    /// Boundary-only lifecycle check (`None` means unbounded on that end).
    #[must_use]
    pub fn is_active_on(&self, date: TradingDate) -> bool {
        self.listing_date.is_none_or(|l| date >= l) && self.expiry_date.is_none_or(|e| date <= e)
    }
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContractSpec {
    pub contract_id: ContractId,
    pub lot_size: f64,
    pub tick_size: f64,
    pub trading_date: TradingDate,
    pub trading_date_to: Option<TradingDate>,
    pub effective_from: Timestamp,
    pub effective_to: Option<Timestamp>,
}

impl ContractSpec {
    #[must_use]
    pub const fn new(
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

    #[must_use]
    pub const fn tick_value(&self) -> f64 {
        self.lot_size * self.tick_size
    }
}

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContractFee {
    pub contract_id: ContractId,
    pub buy_margin_rate: Option<f64>,
    pub sell_margin_rate: Option<f64>,
    pub open_fee: FeeSpec,
    pub close_yesterday_fee: FeeSpec,
    pub close_today_fee: FeeSpec,
    pub intraday_open_fee: Option<FeeSpec>,
    pub trading_status: TradingStatus,
    pub trading_date: TradingDate,
    pub trading_date_to: Option<TradingDate>,
    pub effective_from: Timestamp,
    pub effective_to: Option<Timestamp>,
}

impl ContractFee {
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub const fn new(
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

#[non_exhaustive]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct FeeArchive {
    pub generated_at: Timestamp,
    pub history_start: TradingDate,
    pub last_fee_change_date: TradingDate,
    pub history_start_instant: Timestamp,
    pub contracts: Vec<Contract>,
    pub specs: Vec<ContractSpec>,
    pub fees: Vec<ContractFee>,
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum TemporalQuery {
    Date(TradingDate),
    Instant(Timestamp),
}

#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum VersionKind {
    Spec,
    Fee,
}

#[non_exhaustive]
#[derive(Clone, Eq, PartialEq, Debug, Error)]
pub enum InvalidArchiveError {
    #[error("duplicate contract id {0}")]
    DuplicateContractId(ContractId),
    #[error("conflicting contract identities for symbol `{symbol}`")]
    ConflictingIdentity { symbol: ContractSymbol },
    #[error("version references unknown contract id {0}")]
    UnknownContractId(ContractId),
    #[error("invalid lifecycle bounds for contract {contract}")]
    InvalidLifecycle { contract: ContractId },
    #[error("invalid numeric field `{field}` for contract {contract}")]
    InvalidNumber {
        contract: ContractId,
        field: &'static str,
    },
    #[error("non-canonical FeeSpec in leg `{leg:?}` for contract {contract}")]
    NonCanonicalFeeSpec { contract: ContractId, leg: FeeLeg },
    #[error("subsecond business boundary in field `{field}` (contract {contract:?})")]
    SubsecondTimestamp {
        contract: Option<ContractId>,
        field: &'static str,
    },
    #[error("invalid archive history_start / last_fee_change_date range")]
    InvalidHistoryRange,
    #[error("invalid history_start_instant or fee effective_from precedes it")]
    InvalidHistoryStartInstant,
    #[error("invalid version range ({kind:?}) for contract {contract}")]
    InvalidVersionRange {
        contract: ContractId,
        kind: VersionKind,
    },
    #[error("overlapping or cross-axis reversed versions ({kind:?}) for contract {contract}")]
    OverlappingVersions {
        contract: ContractId,
        kind: VersionKind,
    },
    #[error("fee version not fully covered by spec versions for contract {contract}")]
    MissingSpecCoverage { contract: ContractId },
    #[error("non-canonical array order for field `{field}`")]
    NonCanonicalOrder { field: &'static str },
    #[error("version outside contract lifecycle ({kind:?}) for contract {contract}")]
    OutsideLifecycle {
        contract: ContractId,
        kind: VersionKind,
    },
    #[error("contract {contract} has no specification versions")]
    MissingSpec { contract: ContractId },
    #[error("contract {contract} has no fee versions and is not pending post-checkpoint listing")]
    MissingFee { contract: ContractId },
}

#[non_exhaustive]
#[derive(Debug, Error)]
pub enum PrototypeError {
    #[error(transparent)]
    ParseSymbol(#[from] ParseSymbolError),
    #[error("unknown contract `{0}`")]
    UnknownContract(ContractSymbol),
    #[error("ambiguous contract symbol `{symbol}` matches multiple identities")]
    AmbiguousContract { symbol: ContractSymbol },
    #[error("invalid contract handle")]
    InvalidHandle,
    #[error("invalid fee slot {0}")]
    InvalidFeeSlot(usize),
    #[error("unknown product `{0}`")]
    UnknownProduct(ProductSymbol),
    #[error("no version at {when:?} for `{symbol}` (contract {contract_id:?})")]
    NoVersionAt {
        contract_id: Option<ContractId>,
        symbol: ContractSymbol,
        when: TemporalQuery,
    },
    #[error(
        "requested {requested:?} precedes history_start={history_start} / {history_start_instant}"
    )]
    BeforeHistory {
        requested: TemporalQuery,
        history_start: TradingDate,
        history_start_instant: Timestamp,
    },
    #[error("non-monotonic cursor timestamp: requested {requested} < previous {previous}")]
    NonMonotonicTimestamp {
        previous: Timestamp,
        requested: Timestamp,
    },
    #[error("unsupported fee rule on contract {contract_id} (`{symbol}`), leg {leg:?}: {spec:?}")]
    UnsupportedFeeRule {
        contract_id: ContractId,
        symbol: ContractSymbol,
        leg: FeeLeg,
        spec: FeeSpec,
    },
    #[error(transparent)]
    InvalidArchive(#[from] InvalidArchiveError),
    #[error("corrupt archive: {0}")]
    CorruptArchive(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("unsupported schema version {found}; supported {supported}")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },
    #[error("invalid timestamp: {0}")]
    InvalidTimestamp(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("invalid trading date: {0}")]
    InvalidTradingDate(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl PrototypeError {
    pub(crate) fn corrupt(msg: impl Into<String>) -> Self {
        Self::CorruptArchive(msg.into().into())
    }

    pub(crate) fn invalid_timestamp(msg: impl Into<String>) -> Self {
        Self::InvalidTimestamp(msg.into().into())
    }

    pub(crate) fn invalid_trading_date(msg: impl Into<String>) -> Self {
        Self::InvalidTradingDate(msg.into().into())
    }
}

impl FeeArchive {
    #[must_use]
    pub const fn new(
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

    /// Sort the three arrays into canonical schema-5 order without modifying values or identities.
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
    /// Returns [`PrototypeError::InvalidArchive`] on the first invariant violation.
    #[allow(clippy::too_many_lines)]
    pub fn validate(&self) -> Result<(), PrototypeError> {
        let mut contract_idx_by_id: HashMap<ContractId, usize> =
            HashMap::with_capacity(self.contracts.len());
        let mut by_symbol: BTreeMap<&ContractSymbol, Vec<(usize, &Contract)>> = BTreeMap::new();

        // Invariant #1 (ID uniqueness) & #2 (lifecycle valid & E 21:00 in Timestamp range)
        for (idx, c) in self.contracts.iter().enumerate() {
            if contract_idx_by_id.insert(c.id, idx).is_some() {
                return Err(InvalidArchiveError::DuplicateContractId(c.id).into());
            }
            if let (Some(l), Some(e)) = (c.listing_date, c.expiry_date)
                && l > e
            {
                return Err(InvalidArchiveError::InvalidLifecycle { contract: c.id }.into());
            }
            if let Some(e) = c.expiry_date
                && Timestamp::from_exchange_ymd_hms(e, 21, 0, 0).is_err()
            {
                return Err(InvalidArchiveError::InvalidLifecycle { contract: c.id }.into());
            }
            by_symbol.entry(&c.symbol).or_default().push((idx, c));
        }

        // Invariant #11 for contracts (prev <= next, duplicates caught above)
        if self.contracts.windows(2).any(|w| w[0].id > w[1].id) {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "contracts" }.into());
        }

        // Group versions by contract index while checking per-record invariants (#3, #4, #5, #6, #8, #12)
        let mut specs_by_contract: Vec<Vec<&ContractSpec>> = vec![Vec::new(); self.contracts.len()];
        for s in &self.specs {
            let &cidx = contract_idx_by_id
                .get(&s.contract_id)
                .ok_or(InvalidArchiveError::UnknownContractId(s.contract_id))?;
            let contract = &self.contracts[cidx];

            // #4 lot_size / tick_size finite and > 0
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
            // #6 subsecond business bounds
            if s.effective_from.subsec_nanos() != 0 {
                return Err(InvalidArchiveError::SubsecondTimestamp {
                    contract: Some(s.contract_id),
                    field: "effective_from",
                }
                .into());
            }
            if s.effective_to.is_some_and(|t| t.subsec_nanos() != 0) {
                return Err(InvalidArchiveError::SubsecondTimestamp {
                    contract: Some(s.contract_id),
                    field: "effective_to",
                }
                .into());
            }
            // #8 range sync & anti-drift bounds
            validate_version_range(
                s.contract_id,
                VersionKind::Spec,
                s.trading_date,
                s.trading_date_to,
                s.effective_from,
                s.effective_to,
            )?;
            // #12 lifecycle bounds & expiry cap match
            validate_lifecycle_bounds(
                contract,
                VersionKind::Spec,
                s.trading_date,
                s.trading_date_to,
                s.effective_to,
            )?;

            specs_by_contract[cidx].push(s);
        }

        // #11 canonical order check for specs (`prev <= next` by `(contract_id, effective_from)`)
        if self.specs.windows(2).any(|w| {
            w[0].contract_id > w[1].contract_id
                || (w[0].contract_id == w[1].contract_id
                    && w[0].effective_from > w[1].effective_from)
        }) {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "specs" }.into());
        }

        let mut fees_by_contract: Vec<Vec<&ContractFee>> = vec![Vec::new(); self.contracts.len()];
        for f in &self.fees {
            let &cidx = contract_idx_by_id
                .get(&f.contract_id)
                .ok_or(InvalidArchiveError::UnknownContractId(f.contract_id))?;
            let contract = &self.contracts[cidx];

            // #4 margin bounds (finite, non-negative, not -0.0, <= 100.0)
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
            // #5 canonical FeeSpec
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
            // #6 subsecond business bounds
            if f.effective_from.subsec_nanos() != 0 {
                return Err(InvalidArchiveError::SubsecondTimestamp {
                    contract: Some(f.contract_id),
                    field: "effective_from",
                }
                .into());
            }
            if f.effective_to.is_some_and(|t| t.subsec_nanos() != 0) {
                return Err(InvalidArchiveError::SubsecondTimestamp {
                    contract: Some(f.contract_id),
                    field: "effective_to",
                }
                .into());
            }
            // #8 range sync & anti-drift bounds
            validate_version_range(
                f.contract_id,
                VersionKind::Fee,
                f.trading_date,
                f.trading_date_to,
                f.effective_from,
                f.effective_to,
            )?;
            // #12 lifecycle bounds
            validate_lifecycle_bounds(
                contract,
                VersionKind::Fee,
                f.trading_date,
                f.trading_date_to,
                f.effective_to,
            )?;

            fees_by_contract[cidx].push(f);
        }

        // #11 canonical order check for fees
        if self.fees.windows(2).any(|w| {
            w[0].contract_id > w[1].contract_id
                || (w[0].contract_id == w[1].contract_id
                    && w[0].effective_from > w[1].effective_from)
        }) {
            return Err(InvalidArchiveError::NonCanonicalOrder { field: "fees" }.into());
        }

        // #6 subsecond history_start_instant
        if self.history_start_instant.subsec_nanos() != 0 {
            return Err(InvalidArchiveError::SubsecondTimestamp {
                contract: None,
                field: "history_start_instant",
            }
            .into());
        }

        // #7 fees non-empty, history_start / last_fee_change_date / history_start_instant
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

        // Per-contract #9, #8 (unique trading_date start), #13 (MissingSpec/MissingFee), #10 (MissingSpecCoverage)
        for (cidx, contract) in self.contracts.iter().enumerate() {
            let sl = &specs_by_contract[cidx];
            if sl.is_empty() {
                return Err(InvalidArchiveError::MissingSpec {
                    contract: contract.id,
                }
                .into());
            }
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
                        contract: contract.id,
                        kind: VersionKind::Spec,
                    }
                    .into());
                }
                if a.trading_date == b.trading_date {
                    return Err(InvalidArchiveError::InvalidVersionRange {
                        contract: contract.id,
                        kind: VersionKind::Spec,
                    }
                    .into());
                }
            }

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
                        contract: contract.id,
                        kind: VersionKind::Fee,
                    }
                    .into());
                }
                if a.trading_date == b.trading_date {
                    return Err(InvalidArchiveError::InvalidVersionRange {
                        contract: contract.id,
                        kind: VersionKind::Fee,
                    }
                    .into());
                }
            }

            // #10 MissingSpecCoverage: every ContractFee must be covered seamlessly on BOTH axes
            for f in fl {
                if !is_fee_covered_by_specs(f, sl) {
                    return Err(InvalidArchiveError::MissingSpecCoverage {
                        contract: contract.id,
                    }
                    .into());
                }
            }
        }

        // #1 ConflictingIdentity for multi-generation symbols
        for (&symbol, members) in &by_symbol {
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

            // Disjoint closed [listing_date, expiry_date] intervals
            for w in sorted.windows(2) {
                if w[0].3 >= w[1].2 {
                    return Err(InvalidArchiveError::ConflictingIdentity {
                        symbol: symbol.clone(),
                    }
                    .into());
                }
            }

            // Disjoint instant spans across distinct identities
            for w in sorted.windows(2) {
                let idx_a = w[0].0;
                let idx_b = w[1].0;
                let max_end_a =
                    max_instant_end(&specs_by_contract[idx_a], &fees_by_contract[idx_a]);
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
}

fn validate_version_range(
    contract: ContractId,
    kind: VersionKind,
    td: TradingDate,
    td_to: Option<TradingDate>,
    eff_from: Timestamp,
    eff_to: Option<Timestamp>,
) -> Result<(), PrototypeError> {
    if td_to.is_some() != eff_to.is_some() {
        return Err(InvalidArchiveError::InvalidVersionRange { contract, kind }.into());
    }
    if let (Some(dt), Some(et)) = (td_to, eff_to)
        && (td >= dt || eff_from >= et)
    {
        return Err(InvalidArchiveError::InvalidVersionRange { contract, kind }.into());
    }
    // Coarse anti-drift bound: `(trading_date - 31d) 00:00+08:00 <= effective_from < trading_date.next_day() 00:00+08:00`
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
) -> Result<(), PrototypeError> {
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
        if dt > cap_td || et > cap_inst {
            return Err(InvalidArchiveError::OutsideLifecycle {
                contract: contract.id,
                kind,
            }
            .into());
        }
        if (dt == cap_td) != (et == cap_inst) {
            return Err(InvalidArchiveError::OutsideLifecycle {
                contract: contract.id,
                kind,
            }
            .into());
        }
    }
    Ok(())
}

fn is_fee_covered_by_specs(fee: &ContractFee, specs: &[&ContractSpec]) -> bool {
    let start_pos = specs.partition_point(|s| {
        s.trading_date <= fee.trading_date && s.effective_from <= fee.effective_from
    });
    if start_pos == 0 {
        return false;
    }
    let mut idx = start_pos - 1;
    loop {
        let s = specs[idx];
        let date_done = match (fee.trading_date_to, s.trading_date_to) {
            (None | Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(f_dt), Some(s_dt)) => s_dt >= f_dt,
        };
        let inst_done = match (fee.effective_to, s.effective_to) {
            (None | Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(f_et), Some(s_et)) => s_et >= f_et,
        };
        if date_done && inst_done {
            return true;
        }
        // Advance to adjacent spec if contiguous on every incomplete axis
        if idx + 1 >= specs.len() {
            return false;
        }
        let next = specs[idx + 1];
        if !date_done && s.trading_date_to != Some(next.trading_date) {
            return false;
        }
        if !inst_done && s.effective_to != Some(next.effective_from) {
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
