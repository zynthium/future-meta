//! Trading date and nanosecond timestamp domain primitives with zero public `time` leakage.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::error::FutureMetaError;

const UNIX_EPOCH_JDN: i32 = 2_440_588;
const NANOS_PER_SEC: i64 = 1_000_000_000;

const fn exchange_offset() -> UtcOffset {
    match UtcOffset::from_hms(8, 0, 0) {
        Ok(offset) => offset,
        Err(_) => panic!("valid +08:00 offset"),
    }
}

/// Exchange trading date (`0001-01-01..=9999-12-31`), stored as Unix epoch days (`1970-01-01 = 0`).
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct TradingDate(i32);

impl TradingDate {
    /// Construct from Gregorian calendar components in `0001-01-01..=9999-12-31`.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidTradingDate`] when the year is outside `1..=9999` or the
    /// date does not exist in the Gregorian calendar.
    pub fn from_ymd(year: i32, month: u8, day: u8) -> Result<Self, FutureMetaError> {
        if !(1..=9999).contains(&year) {
            return Err(FutureMetaError::invalid_trading_date(format!(
                "year out of 1..=9999 range: {year}"
            )));
        }
        let m = Month::try_from(month)
            .map_err(|err| FutureMetaError::invalid_trading_date(err.to_string()))?;
        let date = Date::from_calendar_date(year, m, day)
            .map_err(|err| FutureMetaError::invalid_trading_date(err.to_string()))?;
        Ok(Self(date.to_julian_day() - UNIX_EPOCH_JDN))
    }

    pub(crate) fn from_epoch_days(days: i32) -> Result<Self, FutureMetaError> {
        let jdn = UNIX_EPOCH_JDN
            .checked_add(days)
            .ok_or_else(|| FutureMetaError::invalid_trading_date("epoch days overflow"))?;
        let date = Date::from_julian_day(jdn)
            .map_err(|err| FutureMetaError::invalid_trading_date(err.to_string()))?;
        if !(1..=9999).contains(&date.year()) {
            return Err(FutureMetaError::invalid_trading_date(format!(
                "year out of 1..=9999 range: {}",
                date.year()
            )));
        }
        Ok(Self(days))
    }

    pub(crate) const fn epoch_days(self) -> i32 {
        self.0
    }

    pub(crate) fn to_time_date(self) -> Result<Date, FutureMetaError> {
        let jdn = UNIX_EPOCH_JDN
            .checked_add(self.0)
            .ok_or_else(|| FutureMetaError::invalid_trading_date("epoch days overflow"))?;
        Date::from_julian_day(jdn)
            .map_err(|err| FutureMetaError::invalid_trading_date(err.to_string()))
    }

    /// Parse a strict `YYYY-MM-DD` trading date string.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidTradingDate`] on non-canonical formatting or invalid
    /// calendar dates.
    pub fn parse(raw: &str) -> Result<Self, FutureMetaError> {
        let bytes = raw.as_bytes();
        if bytes.len() != 10
            || bytes[4] != b'-'
            || bytes[7] != b'-'
            || !bytes[..4].iter().all(u8::is_ascii_digit)
            || !bytes[5..7].iter().all(u8::is_ascii_digit)
            || !bytes[8..10].iter().all(u8::is_ascii_digit)
        {
            return Err(FutureMetaError::invalid_trading_date(format!(
                "expected strict YYYY-MM-DD date, got {raw:?}"
            )));
        }
        let year: i32 = raw[0..4]
            .parse()
            .map_err(|err| FutureMetaError::invalid_trading_date(format!("{err}")))?;
        let month: u8 = raw[5..7]
            .parse()
            .map_err(|err| FutureMetaError::invalid_trading_date(format!("{err}")))?;
        let day: u8 = raw[8..10]
            .parse()
            .map_err(|err| FutureMetaError::invalid_trading_date(format!("{err}")))?;
        Self::from_ymd(year, month, day)
    }

    /// Four-digit Gregorian year (`1..=9999`).
    #[must_use]
    pub const fn year(self) -> i32 {
        let Ok(date) = Date::from_julian_day(UNIX_EPOCH_JDN + self.0) else {
            return 0;
        };
        date.year()
    }

    /// Month of the year (`1..=12`).
    #[must_use]
    pub const fn month(self) -> u8 {
        let Ok(date) = Date::from_julian_day(UNIX_EPOCH_JDN + self.0) else {
            return 0;
        };
        date.month() as u8
    }

    /// Day of the month (`1..=31`).
    #[must_use]
    pub const fn day(self) -> u8 {
        let Ok(date) = Date::from_julian_day(UNIX_EPOCH_JDN + self.0) else {
            return 0;
        };
        date.day()
    }

    /// Adjacent next Gregorian calendar day (NOT the next exchange trading day).
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidTradingDate`] if incrementing past `9999-12-31`.
    pub fn next_day(self) -> Result<Self, FutureMetaError> {
        let next = self
            .to_time_date()?
            .next_day()
            .ok_or_else(|| FutureMetaError::invalid_trading_date("date exceeds 9999-12-31"))?;
        if !(1..=9999).contains(&next.year()) {
            return Err(FutureMetaError::invalid_trading_date(
                "date exceeds 9999-12-31",
            ));
        }
        Ok(Self(self.0 + 1))
    }

    /// Adjacent previous Gregorian calendar day (NOT the previous exchange trading day).
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidTradingDate`] if decrementing before `0001-01-01`.
    pub fn prev_day(self) -> Result<Self, FutureMetaError> {
        let prev = self
            .to_time_date()?
            .previous_day()
            .ok_or_else(|| FutureMetaError::invalid_trading_date("date precedes 0001-01-01"))?;
        if !(1..=9999).contains(&prev.year()) {
            return Err(FutureMetaError::invalid_trading_date(
                "date precedes 0001-01-01",
            ));
        }
        Ok(Self(self.0 - 1))
    }

    pub(crate) fn add_days(self, delta: i32) -> Result<Self, FutureMetaError> {
        let days = self
            .0
            .checked_add(delta)
            .ok_or_else(|| FutureMetaError::invalid_trading_date("epoch day overflow"))?;
        Self::from_epoch_days(days)
    }
}

impl fmt::Display for TradingDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Ok(date) = self.to_time_date() else {
            return Err(fmt::Error);
        };
        write!(
            f,
            "{:04}-{:02}-{:02}",
            date.year(),
            date.month() as u8,
            date.day()
        )
    }
}

impl FromStr for TradingDate {
    type Err = FutureMetaError;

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

/// Exact UTC/UTC+08:00 instant stored as signed Unix nanoseconds (`i64`).
///
/// Covers `1677-09-21T00:12:43.145224192Z..=2262-04-11T23:47:16.854775807Z` and formats in
/// fixed `UTC+08:00` RFC 3339 notation.
#[repr(transparent)]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Timestamp(i64);

impl Timestamp {
    /// Construct directly from signed Unix nanoseconds.
    #[must_use]
    pub const fn from_unix_nanos(nanos: i64) -> Self {
        Self(nanos)
    }

    /// Construct from signed Unix seconds.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidTimestamp`] when multiplying by `10^9` overflows `i64`.
    pub fn from_unix_secs(secs: i64) -> Result<Self, FutureMetaError> {
        secs.checked_mul(NANOS_PER_SEC).map(Self).ok_or_else(|| {
            FutureMetaError::invalid_timestamp(format!("seconds overflow i64 nanos: {secs}"))
        })
    }

    /// Parse an RFC 3339 string with an explicit timezone offset and at most 9 fractional digits.
    ///
    /// # Errors
    ///
    /// Returns [`FutureMetaError::InvalidTimestamp`] on surrounding whitespace, missing offset,
    /// invalid syntax, more than 9 fractional digits, or out-of-range `i64` nanoseconds.
    pub fn parse(raw: &str) -> Result<Self, FutureMetaError> {
        if raw.trim() != raw || raw.is_empty() {
            return Err(FutureMetaError::invalid_timestamp(format!(
                "invalid timestamp: {raw:?}"
            )));
        }
        if let Some(sep_idx) = raw.find(['.', ',']) {
            let after_sep = &raw[sep_idx + 1..];
            let frac_digits = after_sep.bytes().take_while(u8::is_ascii_digit).count();
            if frac_digits == 0 || frac_digits > 9 {
                return Err(FutureMetaError::invalid_timestamp(format!(
                    "expected 1..=9 fractional digits in {raw:?}"
                )));
            }
        }
        let parsed = OffsetDateTime::parse(raw, &Rfc3339)
            .map_err(|err| FutureMetaError::invalid_timestamp(err.to_string()))?;
        let nanos_i128 = parsed.unix_timestamp_nanos();
        let nanos = i64::try_from(nanos_i128).map_err(|_| {
            FutureMetaError::invalid_timestamp(format!("timestamp out of i64 nanos range: {raw}"))
        })?;
        Ok(Self(nanos))
    }

    /// Signed Unix nanoseconds (`1970-01-01T00:00:00Z = 0`).
    #[must_use]
    pub const fn unix_nanos(self) -> i64 {
        self.0
    }

    /// Euclidean floor whole seconds (`self.unix_nanos().div_euclid(1_000_000_000)`).
    #[must_use]
    pub const fn unix_secs(self) -> i64 {
        self.0.div_euclid(NANOS_PER_SEC)
    }

    /// Euclidean non-negative subsecond nanoseconds (`0..1_000_000_000`).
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
    ) -> Result<Self, FutureMetaError> {
        let time_hms = Time::from_hms(hour, minute, second)
            .map_err(|err| FutureMetaError::invalid_timestamp(err.to_string()))?;
        let dt =
            PrimitiveDateTime::new(date.to_time_date()?, time_hms).assume_offset(exchange_offset());
        let nanos = i64::try_from(dt.unix_timestamp_nanos()).map_err(|_| {
            FutureMetaError::invalid_timestamp(format!(
                "timestamp for {date} {hour:02}:{minute:02}:{second:02}+08:00 exceeds i64 nanos"
            ))
        })?;
        Ok(Self(nanos))
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dt = OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.0))
            .map_err(|_| fmt::Error)?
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
            let mut frac = format!("{sub:09}");
            while frac.ends_with('0') {
                frac.pop();
            }
            write!(
                f,
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{frac}+08:00",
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
    type Err = FutureMetaError;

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
