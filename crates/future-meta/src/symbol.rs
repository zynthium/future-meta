//! Domain identifiers and strict `TqSdk` contract/product symbol validation.

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::ParseSymbolError;

/// Supported Chinese futures exchanges.
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize)]
pub enum Exchange {
    /// Shanghai Futures Exchange.
    SHFE,
    /// Shanghai International Energy Exchange.
    INE,
    /// Dalian Commodity Exchange.
    DCE,
    /// Zhengzhou Commodity Exchange.
    CZCE,
    /// Guangzhou Futures Exchange.
    GFEX,
    /// China Financial Futures Exchange.
    CFFEX,
}

impl Exchange {
    /// All supported exchanges in canonical order.
    pub const ALL: [Self; 6] = [
        Self::SHFE,
        Self::INE,
        Self::DCE,
        Self::CZCE,
        Self::GFEX,
        Self::CFFEX,
    ];

    /// Canonical uppercase exchange code matching `TqSdk` prefixes.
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

impl AsRef<str> for Exchange {
    fn as_ref(&self) -> &str {
        self.as_str()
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

/// Stable archive-wide identifier of a single real futures contract identity.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize)]
#[repr(transparent)]
pub struct ContractId(u32);

impl From<u32> for ContractId {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

impl From<ContractId> for u32 {
    fn from(value: ContractId) -> Self {
        value.0
    }
}

impl ContractId {
    /// Wrap a raw `u32` contract ID.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// Return the underlying `u32` ID value.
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

/// Category of a non-contract symbol explicitly rejected by [`ContractSymbol::parse`].
#[non_exhaustive]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum NonContractKind {
    /// Main continuous alias such as `KQ.m@SHFE.cu`.
    MainContinuous,
    /// Index alias such as `KQ.i@SHFE.bu`.
    Index,
    /// Exchange-listed option contract.
    Option,
    /// Multi-leg spread contract.
    Spread,
}

/// Validated canonical concrete futures symbol (e.g. `SHFE.cu2701`, `CZCE.SR701`, `DCE.l2611F`).
///
/// String access is explicit via [`Self::as_str`] or [`AsRef`].
/// ```compile_fail
/// fn requires_deref<T: std::ops::Deref<Target = str>>() {}
/// requires_deref::<future_meta::ContractSymbol>();
/// ```
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct ContractSymbol(String);

impl ContractSymbol {
    /// Parse and validate a canonical `TqSdk` concrete futures contract symbol.
    ///
    /// # Errors
    ///
    /// Returns [`ParseSymbolError`] for empty inputs, unknown exchanges, non-concrete aliases/
    /// options/spreads, or malformed futures codes (such as 4-digit CZCE suffixes).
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

    /// Exchange owning this contract.
    #[must_use]
    pub fn exchange(&self) -> Exchange {
        let Some((ex, _)) = self.0.split_once('.') else {
            unreachable!("validated ContractSymbol always contains `.`");
        };
        let Ok(exchange) = Exchange::from_str(ex) else {
            unreachable!("validated ContractSymbol always has a valid exchange");
        };
        exchange
    }

    /// Exchange-local symbol component (e.g. `cu2701`, `SR701`, `l2611F`).
    #[must_use]
    pub fn local(&self) -> &str {
        let Some((_, local)) = self.0.split_once('.') else {
            unreachable!("validated ContractSymbol always contains `.`");
        };
        local
    }

    /// Full canonical `EXCHANGE.local` string view.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Derive the normalized underlying [`ProductSymbol`] (preserves `DCE.l` for `DCE.l2611F`).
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

    /// Whether this symbol represents a DCE monthly-average (`F`-suffixed) futures contract.
    #[must_use]
    pub fn is_monthly_average(&self) -> bool {
        self.exchange() == Exchange::DCE && self.local().ends_with('F')
    }
}

impl Borrow<str> for ContractSymbol {
    fn borrow(&self) -> &str {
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

/// Validated product identifier such as `SHFE.cu` or `DCE.l`.
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct ProductSymbol {
    exchange: Exchange,
    code: String,
}

impl ProductSymbol {
    /// Parse a product symbol in `EXCHANGE.code` form.
    ///
    /// # Errors
    ///
    /// Returns [`ParseSymbolError`] on empty input, missing separator/components, unknown exchange,
    /// or non-alphabetic product code.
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
        if ex_str.is_empty() || code.is_empty() {
            return Err(ParseSymbolError::Malformed {
                raw: raw.to_owned(),
                reason: "empty exchange or product code component",
            });
        }
        let exchange = Exchange::from_str(ex_str)?;
        Self::new(exchange, code)
    }

    /// Construct from an [`Exchange`] and an ASCII alphabetic product code.
    ///
    /// # Errors
    ///
    /// Returns [`ParseSymbolError::Malformed`] when `code` is empty or contains non-alphabetic
    /// ASCII characters.
    pub fn new(exchange: Exchange, code: &str) -> Result<Self, ParseSymbolError> {
        if code.is_empty() || !is_valid_product_code(code) {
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

    /// Exchange owning this product.
    #[must_use]
    pub const fn exchange(&self) -> Exchange {
        self.exchange
    }

    /// Product alphabetic code (e.g. `cu`, `SR`, `l`).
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
        .find_map(|(idx, ch)| ch.is_ascii_digit().then_some(idx))
        .unwrap_or(local.len())
}

fn is_valid_product_code(code: &str) -> bool {
    !code.is_empty() && code.chars().all(|ch| ch.is_ascii_alphabetic())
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
) -> Result<(), ParseSymbolError> {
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
    if !suffix.chars().all(|ch| ch.is_ascii_digit()) {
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
    Ok(())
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
    let Some(first_digit) = local.find(|ch: char| ch.is_ascii_digit()) else {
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
    !strike.is_empty() && strike.chars().all(|ch| ch.is_ascii_digit())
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
        || !suffix.chars().all(|ch| ch.is_ascii_digit())
        || strike.is_empty()
        || !strike.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(ParseSymbolError::Malformed {
            raw: raw.to_owned(),
            reason: "invalid option contract suffix or strike",
        });
    }
    Ok(())
}

impl TryFrom<&str> for ContractSymbol {
    type Error = ParseSymbolError;
    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}
impl TryFrom<String> for ContractSymbol {
    type Error = ParseSymbolError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl TryFrom<&str> for ProductSymbol {
    type Error = ParseSymbolError;
    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}
impl TryFrom<String> for ProductSymbol {
    type Error = ParseSymbolError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl fmt::Display for NonContractKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MainContinuous => "main continuous",
            Self::Index => "index",
            Self::Option => "option",
            Self::Spread => "spread",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_concrete_contracts_across_exchanges() {
        let cu = ContractSymbol::parse("SHFE.cu2701").unwrap();
        assert_eq!(cu.exchange(), Exchange::SHFE);
        assert_eq!(cu.local(), "cu2701");
        assert_eq!(cu.product().to_string(), "SHFE.cu");
        assert!(!cu.is_monthly_average());

        let sr = ContractSymbol::parse("CZCE.SR701").unwrap();
        assert_eq!(sr.exchange(), Exchange::CZCE);
        assert_eq!(sr.local(), "SR701");
        assert_eq!(sr.product().to_string(), "CZCE.SR");

        let f = ContractSymbol::parse("DCE.l2611F").unwrap();
        assert_eq!(f.exchange(), Exchange::DCE);
        assert_eq!(f.local(), "l2611F");
        assert_eq!(f.product().to_string(), "DCE.l");
        assert!(f.is_monthly_average());
    }

    #[test]
    fn preserves_dce_monthly_average_products() {
        for product in ["l", "pp", "v"] {
            let symbol = ContractSymbol::parse(&format!("DCE.{product}2611F")).unwrap();
            assert_eq!(symbol.product().to_string(), format!("DCE.{product}"));
            assert!(symbol.is_monthly_average());
        }
    }

    #[test]
    fn rejects_malformed_and_unapproved_monthly_average_symbols() {
        for raw in [
            "DCE.m2611F",
            "SHFE.cu2611F",
            "DCE.l2611f",
            "DCE.l261F",
            "DCE.l2611FF",
            "DCE.l2600F",
            "DCE.l2613F",
            "DCE.l2611F-C-1000",
            "CZCE.SR2701",
            "SHFE.cu2607x",
            "SHFE.cu2",
            "SHFE.cu_2607",
            " SHFE.cu2701",
            "SHFE.",
            ".cu2701",
        ] {
            assert!(
                matches!(
                    ContractSymbol::parse(raw),
                    Err(ParseSymbolError::Malformed { .. })
                ),
                "expected Malformed for `{raw}`"
            );
        }
    }

    #[test]
    fn distinguishes_non_concrete_contract_kinds() {
        assert!(matches!(
            ContractSymbol::parse("KQ.m@SHFE.cu"),
            Err(ParseSymbolError::NotConcreteContract {
                kind: NonContractKind::MainContinuous,
                ..
            })
        ));
        assert!(matches!(
            ContractSymbol::parse("KQ.i@SHFE.bu"),
            Err(ParseSymbolError::NotConcreteContract {
                kind: NonContractKind::Index,
                ..
            })
        ));
        assert!(matches!(
            ContractSymbol::parse("DCE.m1807-C-2450"),
            Err(ParseSymbolError::NotConcreteContract {
                kind: NonContractKind::Option,
                ..
            })
        ));
        assert!(matches!(
            ContractSymbol::parse("SHFE.au2004C308"),
            Err(ParseSymbolError::NotConcreteContract {
                kind: NonContractKind::Option,
                ..
            })
        ));
        assert!(matches!(
            ContractSymbol::parse("DCE.SP a1709&a1801"),
            Err(ParseSymbolError::NotConcreteContract {
                kind: NonContractKind::Spread,
                ..
            })
        ));
    }

    #[test]
    fn validates_product_symbol_edges() {
        assert_eq!(ProductSymbol::parse("DCE.l").unwrap().code(), "l");
        assert!(matches!(
            ProductSymbol::parse(""),
            Err(ParseSymbolError::Empty)
        ));
        assert!(matches!(
            ProductSymbol::parse(".cu"),
            Err(ParseSymbolError::Malformed { .. })
        ));
        assert!(matches!(
            ProductSymbol::parse("UNKNOWN.cu"),
            Err(ParseSymbolError::UnknownExchange(ex)) if ex == "UNKNOWN"
        ));
        assert!(matches!(
            ProductSymbol::parse("DCE.l2611"),
            Err(ParseSymbolError::Malformed { .. })
        ));
    }
}
