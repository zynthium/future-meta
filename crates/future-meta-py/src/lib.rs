//! Python 3.10+ (`abi3-py310`) bindings for `future-meta` (Wire Schema 5).

#![forbid(unsafe_code)]
#![allow(
    clippy::missing_errors_doc,
    clippy::must_use_candidate,
    clippy::needless_pass_by_value,
    clippy::used_underscore_items
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use future_meta::{
    Client as RustClient, ContractHandle as RustContractHandle, ContractInfo as RustContractInfo,
    ContractState as RustContractState, ContractSymbol, Cursors as RustCursors,
    DownloadConfig as RustDownloadConfig, Exchange, FeeLeg, FeeSpec as RustFeeSpec,
    FutureMeta as RustFutureMeta, FutureMetaError as RustError, InvalidArchiveError,
    NonContractKind, ParseSymbolError, PreparedContract as RustPreparedContract, SCHEMA_VERSION,
    Timestamp, TradingDate, TradingDayCursors as RustTradingDayCursors, TradingStatus,
};
use pyo3::exceptions::{PyIndexError, PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyByteArray, PyBytes, PyDict, PyInt, PySequence, PyString, PyTuple};

const NANOS_PER_SEC_I128: i128 = 1_000_000_000;
const EXCHANGE_UTC_OFFSET_SECS: i64 = 8 * 3_600;
const SECS_PER_DAY: i64 = 86_400;

struct CachedPyTypes {
    exchanges: [Py<PyAny>; 6],
    trading_statuses: [Py<PyAny>; 3],
    fee_kinds: [Py<PyAny>; 4],
    error_cls: Py<PyAny>,
    date_cls: Py<PyAny>,
    datetime_cls: Py<PyAny>,
    tz_utc8: Py<PyAny>,
    os_fspath: Py<PyAny>,
    memoryview: Py<PyAny>,
}

static PY_TYPES: PyOnceLock<CachedPyTypes> = PyOnceLock::new();

fn py_types(py: Python<'_>) -> PyResult<&'static CachedPyTypes> {
    PY_TYPES.get(py).ok_or_else(|| {
        PyRuntimeError::new_err("future_meta._native was not initialized via _init_python_types")
    })
}

/// Initialize cached Python enum, datetime, and exception types (called once on module import).
#[pyfunction]
fn _init_python_types(
    py: Python<'_>,
    exchange_cls: &Bound<'_, PyAny>,
    trading_status_cls: &Bound<'_, PyAny>,
    fee_kind_cls: &Bound<'_, PyAny>,
    error_cls: &Bound<'_, PyAny>,
) -> PyResult<()> {
    if PY_TYPES.get(py).is_some() {
        return Ok(());
    }
    PY_TYPES.get_or_try_init(py, || -> PyResult<CachedPyTypes> {
        let datetime_mod = py.import("datetime")?;
        let date_cls = datetime_mod.getattr("date")?.unbind();
        let datetime_cls = datetime_mod.getattr("datetime")?.unbind();
        let offset_td = datetime_mod
            .getattr("timedelta")?
            .call1((0_i32, EXCHANGE_UTC_OFFSET_SECS))?;
        let tz_utc8 = datetime_mod
            .getattr("timezone")?
            .call1((offset_td,))?
            .unbind();
        let os_fspath = py.import("os")?.getattr("fspath")?.unbind();
        let memoryview = py.import("builtins")?.getattr("memoryview")?.unbind();

        let exchanges = [
            exchange_cls.getattr("SHFE")?.unbind(),
            exchange_cls.getattr("INE")?.unbind(),
            exchange_cls.getattr("DCE")?.unbind(),
            exchange_cls.getattr("CZCE")?.unbind(),
            exchange_cls.getattr("GFEX")?.unbind(),
            exchange_cls.getattr("CFFEX")?.unbind(),
        ];
        let trading_statuses = [
            trading_status_cls.getattr("TRADING")?.unbind(),
            trading_status_cls.getattr("NOT_TRADING")?.unbind(),
            trading_status_cls.getattr("UNKNOWN")?.unbind(),
        ];
        let fee_kinds = [
            fee_kind_cls.getattr("CNY_PER_LOT")?.unbind(),
            fee_kind_cls
                .getattr("TURNOVER_RATE_PER_TEN_THOUSAND")?
                .unbind(),
            fee_kind_cls.getattr("ZERO")?.unbind(),
            fee_kind_cls.getattr("UNKNOWN")?.unbind(),
        ];

        Ok(CachedPyTypes {
            exchanges,
            trading_statuses,
            fee_kinds,
            error_cls: error_cls.clone().unbind(),
            date_cls,
            datetime_cls,
            tz_utc8,
            os_fspath,
            memoryview,
        })
    })?;
    Ok(())
}

fn exchange_index(ex: Exchange) -> usize {
    match ex {
        Exchange::SHFE => 0,
        Exchange::INE => 1,
        Exchange::DCE => 2,
        Exchange::CZCE => 3,
        Exchange::GFEX => 4,
        Exchange::CFFEX => 5,
        _ => unreachable!("unsupported Exchange variant"),
    }
}

fn exchange_to_py(py: Python<'_>, types: &CachedPyTypes, ex: Exchange) -> Py<PyAny> {
    types.exchanges[exchange_index(ex)].clone_ref(py)
}

fn trading_status_to_py(py: Python<'_>, types: &CachedPyTypes, st: TradingStatus) -> Py<PyAny> {
    let idx = match st {
        TradingStatus::Trading => 0,
        TradingStatus::NotTrading => 1,
        TradingStatus::Unknown => 2,
        _ => unreachable!("unsupported TradingStatus variant"),
    };
    types.trading_statuses[idx].clone_ref(py)
}

fn fee_kind_to_py(py: Python<'_>, types: &CachedPyTypes, spec: &RustFeeSpec) -> Py<PyAny> {
    let idx = match spec {
        RustFeeSpec::CnyPerLot { .. } => 0,
        RustFeeSpec::TurnoverRatePerTenThousand { .. } => 1,
        RustFeeSpec::Zero => 2,
        RustFeeSpec::Unknown { .. } => 3,
        _ => unreachable!("unsupported FeeSpec variant"),
    };
    types.fee_kinds[idx].clone_ref(py)
}

fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let adj_m = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * adj_m + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn civil_from_days(days_since_unix_epoch: i64) -> (i32, u8, u8) {
    let z = days_since_unix_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year as i32, m as u8, d as u8)
}

fn trading_date_to_py(
    py: Python<'_>,
    types: &CachedPyTypes,
    date: TradingDate,
) -> PyResult<Py<PyAny>> {
    Ok(types
        .date_cls
        .bind(py)
        .call1((date.year(), date.month(), date.day()))?
        .unbind())
}

fn timestamp_to_py(py: Python<'_>, types: &CachedPyTypes, ts: Timestamp) -> PyResult<Py<PyAny>> {
    let unix_secs = ts.unix_secs();
    let micros = ts.subsec_nanos() / 1_000;
    let local_secs = unix_secs + EXCHANGE_UTC_OFFSET_SECS;
    let days = local_secs.div_euclid(SECS_PER_DAY);
    let secs_of_day = local_secs.rem_euclid(SECS_PER_DAY);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    Ok(types
        .datetime_cls
        .bind(py)
        .call1((
            year,
            month,
            day,
            hour,
            minute,
            second,
            micros,
            types.tz_utc8.bind(py),
        ))?
        .unbind())
}

fn py_datetime_to_timestamp(obj: &Bound<'_, PyAny>) -> PyResult<Timestamp> {
    let year: i32 = obj.getattr("year")?.extract()?;
    let month: u8 = obj.getattr("month")?.extract()?;
    let day: u8 = obj.getattr("day")?.extract()?;
    let hour: u8 = obj.getattr("hour")?.extract()?;
    let minute: u8 = obj.getattr("minute")?.extract()?;
    let second: u8 = obj.getattr("second")?.extract()?;
    let microsecond: i64 = obj.getattr("microsecond")?.extract()?;
    let utcoffset = obj.call_method0("utcoffset")?;
    let offset_nanos: i128 = if utcoffset.is_none() {
        return Err(PyValueError::new_err(
            "datetime must be timezone-aware (provide tzinfo with non-None utcoffset(), e.g. datetime.timezone(datetime.timedelta(hours=8)) or datetime.timezone.utc)",
        ));
    } else {
        let off_days: i64 = utcoffset.getattr("days")?.extract()?;
        let off_secs: i64 = utcoffset.getattr("seconds")?.extract()?;
        let off_micros: i64 = utcoffset.getattr("microseconds")?.extract()?;
        (i128::from(off_days) * i128::from(SECS_PER_DAY) + i128::from(off_secs))
            * NANOS_PER_SEC_I128
            + i128::from(off_micros) * 1_000
    };
    let wall_days = i128::from(days_from_civil(year, month, day));
    let wall_secs = wall_days * i128::from(SECS_PER_DAY)
        + i128::from(hour) * 3_600
        + i128::from(minute) * 60
        + i128::from(second);
    let wall_nanos = wall_secs * NANOS_PER_SEC_I128 + i128::from(microsecond) * 1_000;
    let utc_nanos = wall_nanos - offset_nanos;
    let nanos = i64::try_from(utc_nanos).map_err(|_| {
        PyValueError::new_err("datetime is outside signed 64-bit Unix nanosecond range")
    })?;
    Ok(Timestamp::from_unix_nanos(nanos))
}

enum BoundaryOrDomainErr<T> {
    Ok(T),
    Domain(RustError),
    Py(PyErr),
}

fn split_datetime_text(trimmed: &str) -> Option<&str> {
    for (idx, ch) in trimmed.char_indices() {
        if (ch == 'T' || ch == 't') || (ch == ' ' && idx >= 4) {
            let tail = &trimmed[idx + 1..];
            if tail.bytes().next().is_some_and(|b| b.is_ascii_digit()) || tail.contains(':') {
                return Some(tail);
            }
            return None;
        }
    }
    None
}

fn is_offsetless_time_part(time_part: &str) -> bool {
    !time_part.contains(['Z', 'z', '+', '-'])
}

fn parse_day_arg(py: Python<'_>, obj: &Bound<'_, PyAny>) -> BoundaryOrDomainErr<TradingDate> {
    if let Ok(s) = obj.cast::<PyString>() {
        let raw = match s.to_str() {
            Ok(raw) => raw,
            Err(err) => return BoundaryOrDomainErr::Py(err),
        };
        return match TradingDate::parse(raw) {
            Ok(date) => BoundaryOrDomainErr::Ok(date),
            Err(err) => BoundaryOrDomainErr::Domain(err.into()),
        };
    }
    let types = match py_types(py) {
        Ok(t) => t,
        Err(err) => return BoundaryOrDomainErr::Py(err),
    };
    match obj.is_instance(types.datetime_cls.bind(py)) {
        Ok(true) => {
            return BoundaryOrDomainErr::Py(PyTypeError::new_err(
                "expected trading date (str or datetime.date), not datetime.datetime; pass the exchange trading date directly rather than datetime.date()",
            ));
        }
        Ok(false) => {}
        Err(err) => return BoundaryOrDomainErr::Py(err),
    }
    match obj.is_instance(types.date_cls.bind(py)) {
        Ok(true) => {
            let year = match obj.getattr("year").and_then(|v| v.extract::<i32>()) {
                Ok(v) => v,
                Err(err) => return BoundaryOrDomainErr::Py(err),
            };
            let month = match obj.getattr("month").and_then(|v| v.extract::<u8>()) {
                Ok(v) => v,
                Err(err) => return BoundaryOrDomainErr::Py(err),
            };
            let day = match obj.getattr("day").and_then(|v| v.extract::<u8>()) {
                Ok(v) => v,
                Err(err) => return BoundaryOrDomainErr::Py(err),
            };
            match TradingDate::from_ymd(year, month, day) {
                Ok(date) => BoundaryOrDomainErr::Ok(date),
                Err(err) => BoundaryOrDomainErr::Domain(err.into()),
            }
        }
        Ok(false) => BoundaryOrDomainErr::Py(PyTypeError::new_err(
            "expected trading date (YYYY-MM-DD str or datetime.date)",
        )),
        Err(err) => BoundaryOrDomainErr::Py(err),
    }
}

fn parse_instant_or_nanos_arg(
    py: Python<'_>,
    obj: &Bound<'_, PyAny>,
) -> BoundaryOrDomainErr<Timestamp> {
    if obj.is_instance_of::<PyBool>() {
        return BoundaryOrDomainErr::Py(PyTypeError::new_err(
            "expected timestamp (RFC 3339 str, datetime.datetime, or Unix nanos int), not bool",
        ));
    }
    match integer_index(obj) {
        Ok(index) => {
            return match index.extract::<i64>() {
                Ok(ns) => BoundaryOrDomainErr::Ok(Timestamp::from_unix_nanos(ns)),
                Err(_) => BoundaryOrDomainErr::Py(PyValueError::new_err(
                    "Unix nanoseconds integer exceeds signed 64-bit i64 range",
                )),
            };
        }
        Err(err) if err.is_instance_of::<PyTypeError>(py) => {}
        Err(err) => return BoundaryOrDomainErr::Py(err),
    }
    if let Ok(s) = obj.cast::<PyString>() {
        let raw = match s.to_str() {
            Ok(raw) => raw,
            Err(err) => return BoundaryOrDomainErr::Py(err),
        };
        if let Some(time_part) = split_datetime_text(raw.trim())
            && is_offsetless_time_part(time_part)
        {
            return BoundaryOrDomainErr::Py(PyValueError::new_err(format!(
                "timestamp string `{raw}` must include an explicit timezone offset (e.g. Z or +08:00)"
            )));
        }
        return match Timestamp::parse(raw) {
            Ok(ts) => BoundaryOrDomainErr::Ok(ts),
            Err(err) => BoundaryOrDomainErr::Domain(err.into()),
        };
    }
    let types = match py_types(py) {
        Ok(t) => t,
        Err(err) => return BoundaryOrDomainErr::Py(err),
    };
    match obj.is_instance(types.datetime_cls.bind(py)) {
        Ok(true) => match py_datetime_to_timestamp(obj) {
            Ok(ts) => BoundaryOrDomainErr::Ok(ts),
            Err(err) => BoundaryOrDomainErr::Py(err),
        },
        Ok(false) => BoundaryOrDomainErr::Py(PyTypeError::new_err(
            "expected RFC 3339 str, datetime.datetime, or Unix nanoseconds int (not datetime.date)",
        )),
        Err(err) => BoundaryOrDomainErr::Py(err),
    }
}

fn integer_index<'py>(obj: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    if obj.is_instance_of::<PyInt>() {
        return Ok(obj.clone());
    }
    obj.py().import("operator")?.getattr("index")?.call1((obj,))
}

fn parse_slot_arg(obj: &Bound<'_, PyAny>) -> PyResult<usize> {
    if obj.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err("slot index must be an int, not bool"));
    }
    integer_index(obj)?.extract::<usize>().map_err(|_| {
        PyValueError::new_err("slot index must be a non-negative integer fitting usize")
    })
}

fn parse_sequence_index(obj: &Bound<'_, PyAny>, len: usize) -> PyResult<usize> {
    if obj.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err("slot index must be an int, not bool"));
    }
    let index = integer_index(obj)?
        .extract::<i64>()
        .map_err(|_| PyIndexError::new_err("cursor index out of range"))?;
    let index = if index < 0 {
        i128::from(index) + len as i128
    } else {
        i128::from(index)
    };
    if index < 0 || index >= len as i128 {
        return Err(PyIndexError::new_err("cursor index out of range"));
    }
    Ok(usize::try_from(index).expect("index is bounded by len"))
}

fn extract_path_arg(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<PathBuf> {
    if let Ok(s) = obj.cast::<PyString>() {
        return Ok(PathBuf::from(s.to_str()?));
    }
    let types = py_types(py)?;
    let fspath_res = types.os_fspath.bind(py).call1((obj,))?;
    if let Ok(s) = fspath_res.cast::<PyString>() {
        return Ok(PathBuf::from(s.to_str()?));
    }
    Err(PyTypeError::new_err(
        "expected str or os.PathLike[str] path, not bytes",
    ))
}

fn extract_handles_arg(obj: &Bound<'_, PyAny>) -> PyResult<Vec<Option<RustContractHandle>>> {
    if obj.is_instance_of::<PyString>()
        || obj.is_instance_of::<PyBytes>()
        || obj.is_instance_of::<PyByteArray>()
    {
        return Err(PyTypeError::new_err(
            "expected a sequence of ContractHandle or None",
        ));
    }
    let seq = obj.cast::<PySequence>()?;
    (0..seq.len()?)
        .map(|i| {
            let v = seq.get_item(i)?;
            if v.is_none() {
                Ok(None)
            } else {
                Ok(Some(v.extract::<PyRef<'_, ContractHandle>>()?.inner))
            }
        })
        .collect()
}
#[derive(Copy, Clone)]
enum TargetArg<'a> {
    Handle(RustContractHandle),
    Symbol(&'a str),
}

fn extract_target_arg<'a>(obj: &'a Bound<'a, PyAny>) -> PyResult<TargetArg<'a>> {
    if let Ok(h) = obj.cast::<ContractHandle>() {
        return Ok(TargetArg::Handle(h.get().inner));
    }
    if let Ok(s) = obj.cast::<PyString>() {
        return Ok(TargetArg::Symbol(s.to_str()?));
    }
    Err(PyTypeError::new_err(
        "target must be a contract symbol str or ContractHandle",
    ))
}

fn pre_validate_target(meta: &RustFutureMeta, target: TargetArg<'_>) -> Result<(), RustError> {
    match target {
        TargetArg::Handle(handle) => meta.validate_handle(handle),
        TargetArg::Symbol(symbol) => pre_validate_symbol_for_lookup(meta, symbol),
    }
}

fn pre_validate_symbol_for_lookup(meta: &RustFutureMeta, symbol: &str) -> Result<(), RustError> {
    match meta.resolve(symbol) {
        Ok(_) | Err(RustError::AmbiguousContract { .. }) => Ok(()),
        Err(err) => Err(err),
    }
}

struct ErrorFields {
    code: &'static str,
    subcode: Option<&'static str>,
    non_contract_kind: Option<&'static str>,
    contract_id: Option<u32>,
    symbol: Option<String>,
    leg: Option<&'static str>,
}

impl ErrorFields {
    const fn simple(code: &'static str) -> Self {
        Self {
            code,
            subcode: None,
            non_contract_kind: None,
            contract_id: None,
            symbol: None,
            leg: None,
        }
    }
}

const fn non_contract_kind_code(kind: NonContractKind) -> &'static str {
    match kind {
        NonContractKind::Option => "OPTION",
        NonContractKind::Spread => "SPREAD",
        _ => "UNKNOWN",
    }
}

const fn fee_leg_code(leg: FeeLeg) -> &'static str {
    match leg {
        FeeLeg::Open => "OPEN",
        FeeLeg::CloseYesterday => "CLOSE_YESTERDAY",
        FeeLeg::CloseToday => "CLOSE_TODAY",
        FeeLeg::IntradayOpen => "INTRADAY_OPEN",
        _ => "UNKNOWN",
    }
}

fn invalid_archive_fields(err: &InvalidArchiveError) -> (&'static str, Option<u32>) {
    match err {
        InvalidArchiveError::DuplicateContractId(id) => ("DUPLICATE_CONTRACT_ID", Some(id.get())),
        InvalidArchiveError::ConflictingIdentity { .. } => ("CONFLICTING_IDENTITY", None),
        InvalidArchiveError::UnknownContractId(id) => ("UNKNOWN_CONTRACT_ID", Some(id.get())),
        InvalidArchiveError::InvalidLifecycle { contract } => {
            ("INVALID_LIFECYCLE", Some(contract.get()))
        }
        InvalidArchiveError::InvalidNumber { contract, .. } => {
            ("INVALID_NUMBER", Some(contract.get()))
        }
        InvalidArchiveError::NonCanonicalFeeSpec { contract, .. } => {
            ("NON_CANONICAL_FEE_SPEC", Some(contract.get()))
        }
        InvalidArchiveError::SubsecondTimestamp { contract, .. } => (
            "SUBSECOND_TIMESTAMP",
            contract.map(future_meta::ContractId::get),
        ),
        InvalidArchiveError::InvalidHistoryRange => ("INVALID_HISTORY_RANGE", None),
        InvalidArchiveError::InvalidHistoryStartInstant => ("INVALID_HISTORY_START_INSTANT", None),
        InvalidArchiveError::InvalidVersionRange { contract, .. } => {
            ("INVALID_VERSION_RANGE", Some(contract.get()))
        }
        InvalidArchiveError::OverlappingVersions { contract, .. } => {
            ("OVERLAPPING_VERSIONS", Some(contract.get()))
        }
        InvalidArchiveError::MissingSpecCoverage { contract } => {
            ("MISSING_SPEC_COVERAGE", Some(contract.get()))
        }
        InvalidArchiveError::NonCanonicalOrder { .. } => ("NON_CANONICAL_ORDER", None),
        InvalidArchiveError::OutsideLifecycle { contract, .. } => {
            ("OUTSIDE_LIFECYCLE", Some(contract.get()))
        }
        InvalidArchiveError::MissingSpec { contract } => ("MISSING_SPEC", Some(contract.get())),
        InvalidArchiveError::MissingFee { contract } => ("MISSING_FEE", Some(contract.get())),
        _ => ("UNKNOWN", None),
    }
}

fn map_error_fields(err: &RustError) -> ErrorFields {
    let code = err.code().as_str();
    match err {
        RustError::ParseSymbol(ps) => match ps {
            ParseSymbolError::Empty => ErrorFields {
                code,
                subcode: Some("EMPTY"),
                ..ErrorFields::simple(code)
            },
            ParseSymbolError::UnknownExchange(_) => ErrorFields {
                code,
                subcode: Some("UNKNOWN_EXCHANGE"),
                ..ErrorFields::simple(code)
            },
            ParseSymbolError::NotConcreteContract { raw, kind } => ErrorFields {
                code,
                subcode: Some("NOT_CONCRETE_CONTRACT"),
                non_contract_kind: Some(non_contract_kind_code(*kind)),
                contract_id: None,
                symbol: Some(raw.clone()),
                leg: None,
            },
            ParseSymbolError::Malformed { .. } => ErrorFields {
                code,
                subcode: Some("MALFORMED"),
                ..ErrorFields::simple(code)
            },
            _ => ErrorFields::simple(code),
        },
        RustError::UnknownContract(sym) => ErrorFields {
            symbol: Some(sym.as_str().to_owned()),
            ..ErrorFields::simple(code)
        },
        RustError::AmbiguousContract { symbol, .. } => ErrorFields {
            symbol: Some(symbol.as_str().to_owned()),
            ..ErrorFields::simple(code)
        },
        RustError::UnknownProduct(prod) => ErrorFields {
            symbol: Some(prod.to_string()),
            ..ErrorFields::simple(code)
        },
        RustError::NoVersionAt {
            contract_id,
            symbol,
            ..
        } => ErrorFields {
            contract_id: contract_id.map(future_meta::ContractId::get),
            symbol: Some(symbol.as_str().to_owned()),
            ..ErrorFields::simple(code)
        },
        RustError::UnsupportedFeeRule {
            contract_id,
            symbol,
            leg,
            ..
        } => ErrorFields {
            contract_id: Some(contract_id.get()),
            symbol: Some(symbol.as_str().to_owned()),
            leg: Some(fee_leg_code(*leg)),
            ..ErrorFields::simple(code)
        },
        RustError::InvalidArchive(inner) => {
            let (subcode, contract_id) = invalid_archive_fields(inner);
            ErrorFields {
                code,
                subcode: Some(subcode),
                non_contract_kind: None,
                contract_id,
                symbol: None,
                leg: None,
            }
        }
        _ => ErrorFields::simple(code),
    }
}

#[cold]
fn to_py_err(py: Python<'_>, err: RustError) -> PyErr {
    let message = err.to_string();
    let Some(types) = PY_TYPES.get(py) else {
        return PyRuntimeError::new_err(message);
    };
    let fields = map_error_fields(&err);
    let kwargs = PyDict::new(py);
    if let Err(e) = kwargs.set_item("code", fields.code) {
        return e;
    }
    if let Err(e) = kwargs.set_item("subcode", fields.subcode) {
        return e;
    }
    if let Err(e) = kwargs.set_item("non_contract_kind", fields.non_contract_kind) {
        return e;
    }
    if let Err(e) = kwargs.set_item("contract_id", fields.contract_id) {
        return e;
    }
    if let Err(e) = kwargs.set_item("symbol", fields.symbol) {
        return e;
    }
    if let Err(e) = kwargs.set_item("leg", fields.leg) {
        return e;
    }
    let extra = (|| -> PyResult<()> {
        match &err {
            RustError::AmbiguousContract { candidates, .. } => {
                let values = candidates
                    .iter()
                    .cloned()
                    .map(|inner| Py::new(py, ContractCandidate { inner }))
                    .collect::<PyResult<Vec<_>>>()?;
                kwargs.set_item("candidates", PyTuple::new(py, values)?)?;
            }
            RustError::InvalidHandle {
                handle_token,
                current_token,
                contract_id,
                symbol,
            } => {
                kwargs.set_item("handle_token", handle_token)?;
                kwargs.set_item("current_token", current_token)?;
                kwargs.set_item("contract_id", contract_id.get())?;
                kwargs.set_item("symbol", symbol.as_deref())?;
            }
            RustError::UnmappedSlot {
                slot,
                contract_id,
                symbol,
            } => {
                kwargs.set_item("slot", slot)?;
                kwargs.set_item("contract_id", contract_id.map(future_meta::ContractId::get))?;
                kwargs.set_item("symbol", symbol.as_deref())?;
            }
            RustError::InvalidFeeSlot(slot) => kwargs.set_item("slot", slot)?,
            RustError::InvalidArchive(InvalidArchiveError::NonCanonicalFeeSpec { leg, .. }) => {
                kwargs.set_item("leg", fee_leg_code(*leg))?;
            }
            _ => {}
        }
        Ok(())
    })();
    if let Err(e) = extra {
        return e;
    }
    match types.error_cls.bind(py).call((message,), Some(&kwargs)) {
        Ok(exc_val) => PyErr::from_value(exc_val),
        Err(e) => e,
    }
}

/// Fee formula specification for a single leg.
#[pyclass(module = "future_meta", frozen, eq, from_py_object)]
#[derive(Clone, PartialEq, Debug)]
pub struct FeeSpec {
    inner: RustFeeSpec,
}

#[pymethods]
impl FeeSpec {
    /// Fee unit classification enum (`FeeKind`).
    #[getter]
    pub fn kind(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(fee_kind_to_py(py, py_types(py)?, &self.inner))
    }

    /// Numeric fee value (`0.0` for `Zero`; `None` for `Unknown`).
    #[getter]
    #[allow(clippy::match_same_arms)]
    pub const fn value(&self) -> Option<f64> {
        match self.inner {
            RustFeeSpec::CnyPerLot { amount } => Some(amount),
            RustFeeSpec::TurnoverRatePerTenThousand { rate } => Some(rate),
            RustFeeSpec::Zero => Some(0.0),
            RustFeeSpec::Unknown { .. } => None,
            _ => None,
        }
    }

    /// Optional unparsed official fee text (only populated for `Unknown`).
    #[getter]
    pub fn raw_text(&self) -> Option<String> {
        match &self.inner {
            RustFeeSpec::Unknown { raw_text } => raw_text.clone(),
            _ => None,
        }
    }

    fn __repr__(&self) -> String {
        format!("FeeSpec({:?})", self.inner)
    }
}

/// Snapshot-scoped handle bound to a resolved contract identity.
#[pyclass(module = "future_meta", frozen, eq, hash, from_py_object)]
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ContractHandle {
    inner: RustContractHandle,
}

#[pymethods]
impl ContractHandle {
    #[getter]
    pub const fn contract_id(&self) -> u32 {
        self.inner.contract_id().get()
    }

    fn __repr__(&self) -> String {
        format!(
            "ContractHandle(contract_id={})",
            self.inner.contract_id().get()
        )
    }
}

/// Pre-compiled numeric fee snapshot ready for tight tick loops.
#[pyclass(module = "future_meta", frozen, eq, from_py_object)]
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct PreparedContract {
    inner: RustPreparedContract,
}

#[pymethods]
impl PreparedContract {
    #[getter]
    pub fn contract_id(&self) -> u32 {
        self.inner.contract_id().get()
    }
    #[getter]
    pub const fn lot_size(&self) -> f64 {
        self.inner.lot_size()
    }

    #[getter]
    pub const fn tick_size(&self) -> f64 {
        self.inner.tick_size()
    }

    #[getter]
    pub const fn tick_value(&self) -> f64 {
        self.inner.tick_value()
    }

    #[getter]
    pub fn trading_status(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(trading_status_to_py(
            py,
            py_types(py)?,
            self.inner.trading_status(),
        ))
    }

    #[getter]
    pub const fn buy_margin_ratio(&self) -> f64 {
        self.inner.buy_margin_ratio()
    }

    #[getter]
    pub const fn sell_margin_ratio(&self) -> f64 {
        self.inner.sell_margin_ratio()
    }

    pub fn buy_margin_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.buy_margin_amount(price, lots)
    }

    pub fn sell_margin_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.sell_margin_amount(price, lots)
    }

    pub fn effective_intraday_open_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.effective_intraday_open_amount(price, lots)
    }

    pub fn open_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.open_amount(price, lots)
    }

    pub fn close_yesterday_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.close_yesterday_amount(price, lots)
    }

    pub fn close_today_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.close_today_amount(price, lots)
    }

    pub fn intraday_open_amount(&self, price: f64, lots: f64) -> Option<f64> {
        self.inner.intraday_open_amount(price, lots)
    }

    fn __repr__(&self) -> String {
        format!(
            "PreparedContract(contract_id={}, lot_size={}, tick_size={}, trading_status={:?}, buy_margin_ratio={}, sell_margin_ratio={})",
            self.inner.contract_id().get(),
            self.inner.lot_size(),
            self.inner.tick_size(),
            self.inner.trading_status(),
            self.inner.buy_margin_ratio(),
            self.inner.sell_margin_ratio()
        )
    }
}

/// Static contract identity and lifecycle metadata.
#[pyclass(frozen, module = "future_meta", eq, hash, from_py_object)]
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ContractInfo {
    inner: RustContractInfo,
}
#[pymethods]
impl ContractInfo {
    #[getter]
    pub fn contract_id(&self) -> u32 {
        self.inner.contract_id.get()
    }
    #[getter]
    pub fn handle(&self) -> ContractHandle {
        ContractHandle {
            inner: self.inner.handle,
        }
    }
    #[getter]
    pub fn exchange(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(exchange_to_py(py, py_types(py)?, self.inner.exchange()))
    }
    #[getter]
    pub fn product(&self) -> String {
        self.inner.product().to_string()
    }
    #[getter]
    pub fn symbol(&self) -> &str {
        self.inner.symbol.as_str()
    }
    #[getter]
    pub fn is_monthly_average(&self) -> bool {
        self.inner.is_monthly_average()
    }
    #[getter]
    pub fn listing_date(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .listing_date
            .map(|v| trading_date_to_py(py, types, v))
            .transpose()
    }
    #[getter]
    pub fn expiry_date(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .expiry_date
            .map(|v| trading_date_to_py(py, types, v))
            .transpose()
    }
    pub fn is_active_on(&self, py: Python<'_>, date: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(self.inner.is_active_on(day(py, date)?))
    }
    fn __repr__(&self) -> String {
        format!("ContractInfo({:?})", self.inner)
    }
}

/// Owned flat contract state.
#[pyclass(frozen, module = "future_meta", eq, from_py_object)]
#[derive(Clone, PartialEq, Debug)]
pub struct ContractState {
    inner: RustContractState,
}
#[pymethods]
impl ContractState {
    #[getter]
    pub fn contract_id(&self) -> u32 {
        self.inner.contract_id.get()
    }
    #[getter]
    pub fn handle(&self) -> ContractHandle {
        ContractHandle {
            inner: self.inner.handle,
        }
    }
    #[getter]
    pub fn symbol(&self) -> &str {
        self.inner.symbol.as_str()
    }
    #[getter]
    pub fn product(&self) -> String {
        self.inner.product().to_string()
    }
    #[getter]
    pub fn exchange(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(exchange_to_py(py, py_types(py)?, self.inner.exchange()))
    }
    #[getter]
    pub fn trading_status(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(trading_status_to_py(
            py,
            py_types(py)?,
            self.inner.trading_status,
        ))
    }
    #[getter]
    pub fn lot_size(&self) -> f64 {
        self.inner.lot_size
    }
    #[getter]
    pub fn tick_size(&self) -> f64 {
        self.inner.tick_size
    }
    #[getter]
    pub fn buy_margin_percent(&self) -> f64 {
        self.inner.buy_margin_percent
    }
    #[getter]
    pub fn sell_margin_percent(&self) -> f64 {
        self.inner.sell_margin_percent
    }
    #[getter]
    pub fn tick_value(&self) -> f64 {
        self.inner.tick_value()
    }
    #[getter]
    pub fn buy_margin_ratio(&self) -> f64 {
        self.inner.buy_margin_ratio()
    }
    #[getter]
    pub fn sell_margin_ratio(&self) -> f64 {
        self.inner.sell_margin_ratio()
    }
    #[getter]
    pub fn open_fee(&self) -> FeeSpec {
        FeeSpec {
            inner: self.inner.open_fee.clone(),
        }
    }
    #[getter]
    pub fn close_yesterday_fee(&self) -> FeeSpec {
        FeeSpec {
            inner: self.inner.close_yesterday_fee.clone(),
        }
    }
    #[getter]
    pub fn close_today_fee(&self) -> FeeSpec {
        FeeSpec {
            inner: self.inner.close_today_fee.clone(),
        }
    }
    #[getter]
    pub fn intraday_open_fee(&self) -> Option<FeeSpec> {
        self.inner
            .intraday_open_fee
            .clone()
            .map(|inner| FeeSpec { inner })
    }
    #[getter]
    pub fn listing_date(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .listing_date
            .map(|v| trading_date_to_py(py, types, v))
            .transpose()
    }
    #[getter]
    pub fn expiry_date(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .expiry_date
            .map(|v| trading_date_to_py(py, types, v))
            .transpose()
    }
    #[getter]
    pub fn trading_date_from(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let types = py_types(py)?;
        trading_date_to_py(py, types, self.inner.trading_date_from)
    }
    #[getter]
    pub fn trading_date_to(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .trading_date_to
            .map(|v| trading_date_to_py(py, types, v))
            .transpose()
    }
    #[getter]
    pub fn effective_from(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let types = py_types(py)?;
        timestamp_to_py(py, types, self.inner.effective_from)
    }
    #[getter]
    pub fn effective_to(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .effective_to
            .map(|v| timestamp_to_py(py, types, v))
            .transpose()
    }
    pub fn buy_margin_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.buy_margin_amount(price, lots)
    }
    pub fn sell_margin_amount(&self, price: f64, lots: f64) -> f64 {
        self.inner.sell_margin_amount(price, lots)
    }
    pub fn open_amount(&self, py: Python<'_>, price: f64, lots: f64) -> PyResult<f64> {
        self.inner
            .open_amount(price, lots)
            .map_err(|e| to_py_err(py, e))
    }
    pub fn close_yesterday_amount(&self, py: Python<'_>, price: f64, lots: f64) -> PyResult<f64> {
        self.inner
            .close_yesterday_amount(price, lots)
            .map_err(|e| to_py_err(py, e))
    }
    pub fn close_today_amount(&self, py: Python<'_>, price: f64, lots: f64) -> PyResult<f64> {
        self.inner
            .close_today_amount(price, lots)
            .map_err(|e| to_py_err(py, e))
    }
    pub fn intraday_open_amount(
        &self,
        py: Python<'_>,
        price: f64,
        lots: f64,
    ) -> PyResult<Option<f64>> {
        self.inner
            .intraday_open_amount(price, lots)
            .map_err(|e| to_py_err(py, e))
    }
    pub fn effective_intraday_open_amount(
        &self,
        py: Python<'_>,
        price: f64,
        lots: f64,
    ) -> PyResult<f64> {
        self.inner
            .effective_intraday_open_amount(price, lots)
            .map_err(|e| to_py_err(py, e))
    }
    pub fn prepare(&self, py: Python<'_>) -> PyResult<PreparedContract> {
        self.inner
            .prepare()
            .map(|inner| PreparedContract { inner })
            .map_err(|e| to_py_err(py, e))
    }
    fn __repr__(&self) -> String {
        format!("ContractState({:?})", self.inner)
    }
}
fn prepared_results_to_py(
    py: Python<'_>,
    results: Vec<Result<RustPreparedContract, RustError>>,
) -> PyResult<Py<PyTuple>> {
    let items = results
        .into_iter()
        .map(|result| match result {
            Ok(inner) => Ok(Py::new(py, PreparedContract { inner })?.into_any()),
            Err(err) => Ok(to_py_err(py, err).into_value(py).into_any()),
        })
        .collect::<PyResult<Vec<_>>>()?;
    Ok(PyTuple::new(py, items)?.unbind())
}

/// Owned, monotonic cursor table tracking both fee and spec transitions per slot.
#[pyclass(module = "future_meta")]
#[derive(Debug)]
pub struct Cursors {
    inner: RustCursors,
}

#[pymethods]
impl Cursors {
    pub fn rebind_to(&self, py: Python<'_>, new_meta: &FutureMeta) -> PyResult<RebindOutcome> {
        let result = self
            .inner
            .rebind_to(&new_meta.inner)
            .map_err(|e| to_py_err(py, e))?;
        Ok(RebindOutcome {
            cursors: Py::new(
                py,
                Cursors {
                    inner: result.cursors,
                },
            )?
            .into_any(),
            unmapped: result
                .unmapped
                .into_iter()
                .map(|inner| UnmappedSlot { inner })
                .collect(),
        })
    }
    pub fn get_or_peek(
        &mut self,
        py: Python<'_>,
        slot: &Bound<'_, PyAny>,
        at: &Bound<'_, PyAny>,
    ) -> PyResult<PreparedContract> {
        let slot = parse_slot_arg(slot)?;
        let at = match parse_instant_or_nanos_arg(py, at) {
            BoundaryOrDomainErr::Ok(ts) => ts,
            BoundaryOrDomainErr::Domain(err) => {
                if slot >= self.inner.len() {
                    return Err(to_py_err(py, RustError::InvalidFeeSlot(slot)));
                }
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        self.inner
            .get_or_peek(slot, at)
            .map(|inner| PreparedContract { inner })
            .map_err(|e| to_py_err(py, e))
    }

    pub fn current_all(&self, py: Python<'_>) -> PyResult<Py<PyTuple>> {
        prepared_results_to_py(py, self.inner.current_all())
    }

    pub fn advance_and_get_all(
        &mut self,
        py: Python<'_>,
        at: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyTuple>> {
        self.advance_to(py, at)?;
        self.current_all(py)
    }

    pub fn __len__(&self) -> usize {
        self.inner.len()
    }

    #[getter]
    pub fn position(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        timestamp_to_py(py, py_types(py)?, self.inner.position())
    }

    #[getter]
    pub fn position_unix_nanos(&self) -> i64 {
        self.inner.position().unix_nanos()
    }

    #[getter]
    pub fn handles<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(
            py,
            self.inner
                .handles()
                .iter()
                .map(|&inner| inner.map(|inner| ContractHandle { inner })),
        )
    }

    pub fn __getitem__(
        &self,
        py: Python<'_>,
        slot: &Bound<'_, PyAny>,
    ) -> PyResult<PreparedContract> {
        let index = parse_sequence_index(slot, self.inner.len())?;
        self.inner
            .current(index)
            .copied()
            .map(|inner| PreparedContract { inner })
            .map_err(|err| to_py_err(py, err))
    }

    pub fn current(&self, py: Python<'_>, slot: &Bound<'_, PyAny>) -> PyResult<PreparedContract> {
        let slot_idx = parse_slot_arg(slot)?;
        self.inner
            .current(slot_idx)
            .copied()
            .map(|inner| PreparedContract { inner })
            .map_err(|err| to_py_err(py, err))
    }

    pub fn advance_to(&mut self, py: Python<'_>, at: &Bound<'_, PyAny>) -> PyResult<()> {
        let ts = match parse_instant_or_nanos_arg(py, at) {
            BoundaryOrDomainErr::Ok(ts) => ts,
            BoundaryOrDomainErr::Domain(err) => return Err(to_py_err(py, err)),
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        self.inner.advance_to(ts).map_err(|err| to_py_err(py, err))
    }

    pub fn advance_and_get(
        &mut self,
        py: Python<'_>,
        slot: &Bound<'_, PyAny>,
        at: &Bound<'_, PyAny>,
    ) -> PyResult<PreparedContract> {
        let slot_idx = parse_slot_arg(slot)?;
        let ts = match parse_instant_or_nanos_arg(py, at) {
            BoundaryOrDomainErr::Ok(ts) => ts,
            BoundaryOrDomainErr::Domain(err) => {
                if slot_idx >= self.inner.len() {
                    return Err(to_py_err(py, RustError::InvalidFeeSlot(slot_idx)));
                }
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        self.inner
            .advance_and_get(slot_idx, ts)
            .copied()
            .map(|inner| PreparedContract { inner })
            .map_err(|err| to_py_err(py, err))
    }

    #[getter]
    pub fn next_change(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .next_change()
            .map(|ts| timestamp_to_py(py, types, ts))
            .transpose()
    }

    #[getter]
    pub fn next_change_unix_nanos(&self) -> Option<i64> {
        self.inner.next_change().map(Timestamp::unix_nanos)
    }

    fn __repr__(&self) -> String {
        format!(
            "Cursors(len={}, next_change_unix_nanos={:?})",
            self.inner.len(),
            self.inner.next_change().map(Timestamp::unix_nanos)
        )
    }
}

/// Owned cursor table advancing by exchange trading day.
#[pyclass(module = "future_meta")]
#[derive(Debug)]
pub struct TradingDayCursors {
    inner: RustTradingDayCursors,
}

#[pymethods]
impl TradingDayCursors {
    pub fn rebind_to(&self, py: Python<'_>, new_meta: &FutureMeta) -> PyResult<RebindOutcome> {
        let result = self
            .inner
            .rebind_to(&new_meta.inner)
            .map_err(|e| to_py_err(py, e))?;
        Ok(RebindOutcome {
            cursors: Py::new(
                py,
                TradingDayCursors {
                    inner: result.cursors,
                },
            )?
            .into_any(),
            unmapped: result
                .unmapped
                .into_iter()
                .map(|inner| UnmappedSlot { inner })
                .collect(),
        })
    }

    pub fn current_all(&self, py: Python<'_>) -> PyResult<Py<PyTuple>> {
        prepared_results_to_py(py, self.inner.current_all())
    }

    pub fn advance_and_get_all(
        &mut self,
        py: Python<'_>,
        date: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyTuple>> {
        self.advance_to(py, date)?;
        self.current_all(py)
    }

    pub fn __len__(&self) -> usize {
        self.inner.len()
    }

    #[getter]
    pub fn position(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.position())
    }

    #[getter]
    pub fn handles<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(
            py,
            self.inner
                .handles()
                .iter()
                .map(|&inner| inner.map(|inner| ContractHandle { inner })),
        )
    }

    pub fn __getitem__(
        &self,
        py: Python<'_>,
        slot: &Bound<'_, PyAny>,
    ) -> PyResult<PreparedContract> {
        let index = parse_sequence_index(slot, self.inner.len())?;
        self.inner
            .current(index)
            .copied()
            .map(|inner| PreparedContract { inner })
            .map_err(|err| to_py_err(py, err))
    }

    pub fn current(&self, py: Python<'_>, slot: &Bound<'_, PyAny>) -> PyResult<PreparedContract> {
        self.inner
            .current(parse_slot_arg(slot)?)
            .copied()
            .map(|inner| PreparedContract { inner })
            .map_err(|err| to_py_err(py, err))
    }

    pub fn advance_to(&mut self, py: Python<'_>, date: &Bound<'_, PyAny>) -> PyResult<()> {
        let date = match parse_day_arg(py, date) {
            BoundaryOrDomainErr::Ok(date) => date,
            BoundaryOrDomainErr::Domain(err) => return Err(to_py_err(py, err)),
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        self.inner
            .advance_to(date)
            .map_err(|err| to_py_err(py, err))
    }

    pub fn advance_and_get(
        &mut self,
        py: Python<'_>,
        slot: &Bound<'_, PyAny>,
        date: &Bound<'_, PyAny>,
    ) -> PyResult<PreparedContract> {
        let slot_idx = parse_slot_arg(slot)?;
        let date = match parse_day_arg(py, date) {
            BoundaryOrDomainErr::Ok(date) => date,
            BoundaryOrDomainErr::Domain(err) => {
                if slot_idx >= self.inner.len() {
                    return Err(to_py_err(py, RustError::InvalidFeeSlot(slot_idx)));
                }
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        self.inner
            .advance_and_get(slot_idx, date)
            .copied()
            .map(|inner| PreparedContract { inner })
            .map_err(|err| to_py_err(py, err))
    }

    #[getter]
    pub fn next_change(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let types = py_types(py)?;
        self.inner
            .next_change()
            .map(|date| trading_date_to_py(py, types, date))
            .transpose()
    }

    fn __repr__(&self) -> String {
        format!(
            "TradingDayCursors(len={}, position={}, next_change={:?})",
            self.inner.len(),
            self.inner.position(),
            self.inner.next_change().map(|d| d.to_string()),
        )
    }
}

/// Thread-safe, immutable Schema 5 query snapshot.
#[pyclass(module = "future_meta", frozen, from_py_object)]
#[derive(Clone, Debug)]
pub struct FutureMeta {
    inner: RustFutureMeta,
}

#[pymethods]
impl FutureMeta {
    #[staticmethod]
    pub fn from_encoded_bytes(py: Python<'_>, data: &Bound<'_, PyAny>) -> PyResult<Self> {
        let bytes = extract_bytes(py, data)?;
        let inner = py
            .detach(move || RustFutureMeta::from_encoded_bytes(&bytes))
            .map_err(|err| to_py_err(py, err))?;
        Ok(Self { inner })
    }

    #[staticmethod]
    pub fn from_encoded_file(py: Python<'_>, path: &Bound<'_, PyAny>) -> PyResult<Self> {
        let path_buf = extract_path_arg(py, path)?;
        let inner = py
            .detach(move || RustFutureMeta::from_encoded_file(path_buf))
            .map_err(|err| to_py_err(py, err))?;
        Ok(Self { inner })
    }

    #[getter]
    pub fn history_start(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.history_start())
    }

    #[getter]
    pub fn last_fee_change_date(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.last_fee_change_date())
    }

    #[getter]
    pub fn history_start_instant(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        timestamp_to_py(py, py_types(py)?, self.inner.history_start_instant())
    }

    #[getter]
    pub fn generated_at(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        timestamp_to_py(py, py_types(py)?, self.inner.generated_at())
    }

    #[getter]
    pub fn generated_at_unix_nanos(&self) -> i64 {
        self.inner.generated_at().unix_nanos()
    }

    pub fn diagnostics(&self) -> SnapshotDiagnostics {
        SnapshotDiagnostics {
            inner: self.inner.diagnostics(),
        }
    }
    pub fn handles(&self) -> Vec<ContractHandle> {
        self.inner
            .handles()
            .into_iter()
            .map(|inner| ContractHandle { inner })
            .collect()
    }
    pub fn contract(&self, py: Python<'_>, target: &Bound<'_, PyAny>) -> PyResult<ContractInfo> {
        let result = match extract_target_arg(target)? {
            TargetArg::Handle(h) => self.inner.contract(h),
            TargetArg::Symbol(v) => self.inner.contract(v),
        };
        result
            .map(|inner| ContractInfo { inner })
            .map_err(|e| to_py_err(py, e))
    }
    pub fn contracts(&self) -> Vec<ContractInfo> {
        self.inner
            .contracts()
            .into_iter()
            .map(|inner| ContractInfo { inner })
            .collect()
    }
    pub fn validate_handle(&self, py: Python<'_>, handle: ContractHandle) -> PyResult<()> {
        self.inner
            .validate_handle(handle.inner)
            .map_err(|e| to_py_err(py, e))
    }
    pub fn history(
        &self,
        py: Python<'_>,
        target: &Bound<'_, PyAny>,
    ) -> PyResult<Vec<ContractState>> {
        let result = match extract_target_arg(target)? {
            TargetArg::Handle(h) => self.inner.history(h),
            TargetArg::Symbol(v) => self.inner.history(v),
        };
        result
            .map(|v| v.into_iter().map(|inner| ContractState { inner }).collect())
            .map_err(|e| to_py_err(py, e))
    }
    #[pyo3(signature=(date, *, product=None))]
    pub fn all_on(
        &self,
        py: Python<'_>,
        date: &Bound<'_, PyAny>,
        product: Option<&str>,
    ) -> PyResult<Vec<ContractState>> {
        let date = day(py, date)?;
        let result = if let Some(p) = product {
            self.inner.product_on(p, date)
        } else {
            self.inner.all_on(date)
        };
        result
            .map(|v| v.into_iter().map(|inner| ContractState { inner }).collect())
            .map_err(|e| to_py_err(py, e))
    }
    #[pyo3(signature=(at, *, product=None))]
    pub fn all_at(
        &self,
        py: Python<'_>,
        at: &Bound<'_, PyAny>,
        product: Option<&str>,
    ) -> PyResult<Vec<ContractState>> {
        let at = instant(py, at)?;
        let result = if let Some(p) = product {
            self.inner.product_at(p, at)
        } else {
            self.inner.all_at(at)
        };
        result
            .map(|v| v.into_iter().map(|inner| ContractState { inner }).collect())
            .map_err(|e| to_py_err(py, e))
    }
    pub fn resolve(&self, py: Python<'_>, symbol: &str) -> PyResult<ContractHandle> {
        self.inner
            .resolve(symbol)
            .map(|inner| ContractHandle { inner })
            .map_err(|err| to_py_err(py, err))
    }

    pub fn resolve_id(&self, contract_id: &Bound<'_, PyAny>) -> PyResult<Option<ContractHandle>> {
        if contract_id.is_instance_of::<PyBool>() {
            return Err(PyTypeError::new_err("contract_id must be an int, not bool"));
        }
        let id = integer_index(contract_id)?
            .extract::<u32>()
            .map_err(|_| PyValueError::new_err("contract_id must be in 0..=u32::MAX"))?;
        Ok(self
            .inner
            .resolve_id(future_meta::ContractId::new(id))
            .map(|inner| ContractHandle { inner }))
    }

    pub fn resolve_on(
        &self,
        py: Python<'_>,
        symbol: &str,
        date: &Bound<'_, PyAny>,
    ) -> PyResult<ContractHandle> {
        let td = match parse_day_arg(py, date) {
            BoundaryOrDomainErr::Ok(td) => td,
            BoundaryOrDomainErr::Domain(err) => {
                pre_validate_symbol_for_lookup(&self.inner, symbol)
                    .map_err(|e| to_py_err(py, e))?;
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        self.inner
            .resolve_on(symbol, td)
            .map(|inner| ContractHandle { inner })
            .map_err(|err| to_py_err(py, err))
    }

    pub fn get_on(
        &self,
        py: Python<'_>,
        target: &Bound<'_, PyAny>,
        date: &Bound<'_, PyAny>,
    ) -> PyResult<ContractState> {
        let target = extract_target_arg(target)?;
        let when = match parse_day_arg(py, date) {
            BoundaryOrDomainErr::Ok(when) => when,
            BoundaryOrDomainErr::Domain(err) => {
                pre_validate_target(&self.inner, target).map_err(|e| to_py_err(py, e))?;
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        let state = match target {
            TargetArg::Handle(handle) => self.inner.get_on(handle, when),
            TargetArg::Symbol(symbol) => self.inner.get_on(symbol, when),
        }
        .map_err(|err| to_py_err(py, err))?;
        Ok(ContractState { inner: state })
    }

    pub fn get_at(
        &self,
        py: Python<'_>,
        target: &Bound<'_, PyAny>,
        at: &Bound<'_, PyAny>,
    ) -> PyResult<ContractState> {
        let target = extract_target_arg(target)?;
        let when = match parse_instant_or_nanos_arg(py, at) {
            BoundaryOrDomainErr::Ok(when) => when,
            BoundaryOrDomainErr::Domain(err) => {
                pre_validate_target(&self.inner, target).map_err(|e| to_py_err(py, e))?;
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        let state = match target {
            TargetArg::Handle(handle) => self.inner.get_at(handle, when),
            TargetArg::Symbol(symbol) => self.inner.get_at(symbol, when),
        }
        .map_err(|err| to_py_err(py, err))?;
        Ok(ContractState { inner: state })
    }

    pub fn remap_handle(&self, old: &ContractHandle) -> Option<ContractHandle> {
        self.inner
            .remap_handle(old.inner)
            .map(|inner| ContractHandle { inner })
    }

    pub fn remap_handles(&self, olds: &Bound<'_, PyAny>) -> PyResult<Vec<Option<ContractHandle>>> {
        Ok(self
            .inner
            .remap_handles(
                &extract_handles_arg(olds)?
                    .into_iter()
                    .map(|v| v.ok_or_else(|| PyTypeError::new_err("expected ContractHandle")))
                    .collect::<PyResult<Vec<_>>>()?,
            )
            .into_iter()
            .map(|handle| handle.map(|inner| ContractHandle { inner }))
            .collect())
    }

    pub fn cursors(
        &self,
        py: Python<'_>,
        handles: &Bound<'_, PyAny>,
        start: &Bound<'_, PyAny>,
    ) -> PyResult<Cursors> {
        let handle_vec = extract_handles_arg(handles)?;
        let start_ts = match parse_instant_or_nanos_arg(py, start) {
            BoundaryOrDomainErr::Ok(ts) => ts,
            BoundaryOrDomainErr::Domain(err) => {
                for &h in handle_vec.iter().flatten() {
                    self.inner
                        .validate_handle(h)
                        .map_err(|e| to_py_err(py, e))?;
                }
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        let inner = self
            .inner
            .cursors(handle_vec, start_ts)
            .map_err(|err| to_py_err(py, err))?;
        Ok(Cursors { inner })
    }

    pub fn trading_day_cursors(
        &self,
        py: Python<'_>,
        handles: &Bound<'_, PyAny>,
        start: &Bound<'_, PyAny>,
    ) -> PyResult<TradingDayCursors> {
        let handles = extract_handles_arg(handles)?;
        let start = match parse_day_arg(py, start) {
            BoundaryOrDomainErr::Ok(start) => start,
            BoundaryOrDomainErr::Domain(err) => {
                for &handle in handles.iter().flatten() {
                    self.inner
                        .validate_handle(handle)
                        .map_err(|e| to_py_err(py, e))?;
                }
                return Err(to_py_err(py, err));
            }
            BoundaryOrDomainErr::Py(err) => return Err(err),
        };
        let inner = self
            .inner
            .trading_day_cursors(handles, start)
            .map_err(|err| to_py_err(py, err))?;
        Ok(TradingDayCursors { inner })
    }

    fn __repr__(&self) -> String {
        format!(
            "FutureMeta(contracts={}, history_start={}, last_fee_change_date={})",
            self.inner.diagnostics().contract_count,
            self.inner.history_start(),
            self.inner.last_fee_change_date(),
        )
    }
}

/// Download and content-addressed disk cache configuration.
#[pyclass(module = "future_meta", frozen, eq, from_py_object)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DownloadConfig {
    inner: RustDownloadConfig,
}

#[pymethods]
impl DownloadConfig {
    #[getter]
    pub fn update_state_url(&self) -> Option<&str> {
        self.inner.update_state_url()
    }
    #[getter]
    pub fn effective_update_state_url(&self) -> Option<String> {
        self.inner.effective_update_state_url()
    }
    #[new]
    #[pyo3(signature = (*, manifest_url=None, update_state_url=None, cache_dir=None, timeout_seconds=None))]
    pub fn new(
        py: Python<'_>,
        manifest_url: Option<String>,
        update_state_url: Option<String>,
        cache_dir: Option<&Bound<'_, PyAny>>,
        timeout_seconds: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let mut inner = RustDownloadConfig::default();
        if let Some(url) = update_state_url {
            inner = inner.with_update_state_url(url);
        }
        if let Some(url) = manifest_url {
            inner = inner.with_manifest_url(url);
        }
        if let Some(dir_obj) = cache_dir {
            inner = inner.with_cache_dir(extract_path_arg(py, dir_obj)?);
        }
        if let Some(secs_obj) = timeout_seconds {
            if secs_obj.is_instance_of::<PyBool>() {
                return Err(PyTypeError::new_err(
                    "timeout_seconds must be a float or int, not bool",
                ));
            }
            let secs: f64 = secs_obj.extract()?;
            if !secs.is_finite() || secs <= 0.0 {
                return Err(PyValueError::new_err(
                    "timeout_seconds must be finite and greater than zero",
                ));
            }
            let dur = Duration::try_from_secs_f64(secs)
                .map_err(|_| PyValueError::new_err("timeout_seconds is out of Duration range"))?;
            if dur.is_zero() {
                return Err(PyValueError::new_err(
                    "timeout_seconds rounds to zero duration",
                ));
            }
            inner = inner.with_timeout(dur);
        }
        Ok(Self { inner })
    }

    #[getter]
    pub fn manifest_url(&self) -> &str {
        self.inner.manifest_url()
    }

    #[getter]
    pub fn cache_dir(&self) -> String {
        self.inner.cache_dir().to_string_lossy().into_owned()
    }

    #[getter]
    pub fn timeout_seconds(&self) -> f64 {
        self.inner.timeout().as_secs_f64()
    }

    fn __repr__(&self) -> String {
        format!(
            "DownloadConfig(manifest_url={:?}, update_state_url={:?}, cache_dir={:?}, timeout_seconds={})",
            self.inner.manifest_url(),
            self.inner.update_state_url(),
            self.inner.cache_dir().display(),
            self.inner.timeout().as_secs_f64(),
        )
    }
}

/// Thread-safe synchronous client holding the active immutable `FutureMeta` snapshot.
#[pyclass(module = "future_meta", frozen)]
#[derive(Debug)]
pub struct Client {
    inner: Arc<RustClient>,
}

#[pymethods]
impl Client {
    pub fn fetch_update_state(&self, py: Python<'_>) -> PyResult<UpdateState> {
        let client = self.inner.clone();
        py.detach(move || client.fetch_update_state())
            .map(|inner| UpdateState { inner })
            .map_err(|e| to_py_err(py, e))
    }
    #[staticmethod]
    #[pyo3(signature = (config=None))]
    pub fn load(py: Python<'_>, config: Option<DownloadConfig>) -> PyResult<Self> {
        let cfg = config.map_or_else(RustDownloadConfig::default, |c| c.inner);
        let client = py
            .detach(move || RustClient::load(cfg))
            .map_err(|err| to_py_err(py, err))?;
        Ok(Self {
            inner: Arc::new(client),
        })
    }

    pub fn snapshot(&self) -> FutureMeta {
        FutureMeta {
            inner: self.inner.snapshot(),
        }
    }

    #[getter]
    pub fn config(&self) -> DownloadConfig {
        DownloadConfig {
            inner: self.inner.config().clone(),
        }
    }

    pub fn refresh_snapshot(&self, py: Python<'_>) -> PyResult<Option<FutureMeta>> {
        let client = Arc::clone(&self.inner);
        py.detach(move || client.refresh_snapshot())
            .map(|snapshot| snapshot.map(|inner| FutureMeta { inner }))
            .map_err(|err| to_py_err(py, err))
    }

    pub fn refresh(&self, py: Python<'_>) -> PyResult<bool> {
        let client = Arc::clone(&self.inner);
        py.detach(move || client.refresh())
            .map_err(|err| to_py_err(py, err))
    }

    fn __repr__(&self) -> String {
        let snap = self.inner.snapshot();
        format!(
            "Client(contracts={}, last_fee_change_date={})",
            snap.diagnostics().contract_count,
            snap.last_fee_change_date(),
        )
    }
}

/// Fetch or reuse the cached remote archive and return an immutable `FutureMeta` snapshot.
#[pyfunction]
#[pyo3(signature = (config=None))]
pub fn load(py: Python<'_>, config: Option<DownloadConfig>) -> PyResult<FutureMeta> {
    let cfg = config.map_or_else(RustDownloadConfig::default, |c| c.inner);
    let inner = py
        .detach(move || future_meta::load(cfg))
        .map_err(|err| to_py_err(py, err))?;
    Ok(FutureMeta { inner })
}

/// Parse a concrete futures contract symbol into `(Exchange, local)`.
#[pyfunction]
pub fn parse_contract_symbol(py: Python<'_>, raw: &str) -> PyResult<(Py<PyAny>, String)> {
    let parsed = ContractSymbol::parse(raw).map_err(|e| to_py_err(py, e.into()))?;
    let types = py_types(py)?;
    Ok((
        exchange_to_py(py, types, parsed.exchange()),
        parsed.local().to_owned(),
    ))
}

/// Derive the canonical product identifier (`EXCHANGE.code`) from a concrete futures contract symbol.
#[pyfunction]
pub fn product_symbol(py: Python<'_>, raw: &str) -> PyResult<String> {
    let parsed = ContractSymbol::parse(raw).map_err(|e| to_py_err(py, e.into()))?;
    Ok(parsed.product().to_string())
}

#[pymodule(name = "_native")]
fn native(_py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("SCHEMA_VERSION", SCHEMA_VERSION)?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(_init_python_types, m)?)?;
    m.add_class::<ContractCandidate>()?;
    m.add_class::<SnapshotDiagnostics>()?;
    m.add_class::<ArchiveSummary>()?;
    m.add_class::<CoverageReport>()?;
    m.add_class::<UpdateState>()?;
    m.add_class::<RebindOutcome>()?;
    m.add_class::<UnmappedSlot>()?;
    m.add_function(wrap_pyfunction!(validate_archive_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(validate_archive_file, m)?)?;
    m.add_class::<FeeSpec>()?;
    m.add_class::<ContractHandle>()?;
    m.add_class::<ContractInfo>()?;
    m.add_class::<ContractState>()?;
    m.add_class::<PreparedContract>()?;
    m.add_class::<Cursors>()?;
    m.add_class::<TradingDayCursors>()?;
    m.add_class::<FutureMeta>()?;
    m.add_class::<DownloadConfig>()?;
    m.add_class::<Client>()?;
    m.add_function(wrap_pyfunction!(load, m)?)?;
    m.add_function(wrap_pyfunction!(parse_contract_symbol, m)?)?;
    m.add_function(wrap_pyfunction!(product_symbol, m)?)?;
    Ok(())
}

fn extract_bytes(py: Python<'_>, data: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    let bytes = if let Ok(bytes) = data.cast::<PyBytes>() {
        bytes.as_bytes().to_vec()
    } else {
        let view = py_types(py)?.memoryview.bind(py).call1((data,))?;
        let result = (|| -> PyResult<Vec<u8>> {
            if view.getattr("ndim")?.extract::<usize>()? != 1
                || view.getattr("itemsize")?.extract::<usize>()? != 1
            {
                return Err(PyTypeError::new_err(
                    "expected a one-dimensional byte buffer",
                ));
            }
            Ok(view
                .call_method0("tobytes")?
                .cast::<PyBytes>()?
                .as_bytes()
                .to_vec())
        })();
        let released = view.call_method0("release");
        let bytes = result?;
        released?;
        bytes
    };
    Ok(bytes)
}

fn day(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<TradingDate> {
    match parse_day_arg(py, obj) {
        BoundaryOrDomainErr::Ok(v) => Ok(v),
        BoundaryOrDomainErr::Domain(e) => Err(to_py_err(py, e)),
        BoundaryOrDomainErr::Py(e) => Err(e),
    }
}
fn instant(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<Timestamp> {
    match parse_instant_or_nanos_arg(py, obj) {
        BoundaryOrDomainErr::Ok(v) => Ok(v),
        BoundaryOrDomainErr::Domain(e) => Err(to_py_err(py, e)),
        BoundaryOrDomainErr::Py(e) => Err(e),
    }
}

#[pyclass(module = "future_meta", frozen)]
pub struct RebindOutcome {
    #[pyo3(get)]
    cursors: Py<PyAny>,
    unmapped: Vec<UnmappedSlot>,
}
#[pymethods]
impl RebindOutcome {
    #[getter]
    fn unmapped(&self, py: Python<'_>) -> PyResult<Py<PyTuple>> {
        Ok(PyTuple::new(py, self.unmapped.clone())?.unbind())
    }
    #[getter]
    fn has_unmapped(&self) -> bool {
        !self.unmapped.is_empty()
    }
    #[classmethod]
    fn __class_getitem__(
        cls: &Bound<'_, pyo3::types::PyType>,
        item: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let generic_alias = cls.py().import("types")?.getattr("GenericAlias")?;
        Ok(generic_alias.call1((cls, item))?.unbind())
    }
    fn __repr__(&self) -> String {
        format!("RebindOutcome(unmapped={:?})", self.unmapped)
    }
}
#[pyclass(module = "future_meta", frozen, eq, from_py_object)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UnmappedSlot {
    inner: future_meta::UnmappedSlot,
}
#[pymethods]
impl UnmappedSlot {
    #[getter]
    fn slot(&self) -> usize {
        self.inner.slot
    }
    #[getter]
    fn contract_id(&self) -> Option<u32> {
        self.inner.contract_id.map(future_meta::ContractId::get)
    }
    #[getter]
    fn symbol(&self) -> Option<&str> {
        self.inner.symbol.as_deref()
    }
    fn __repr__(&self) -> String {
        format!("UnmappedSlot({:?})", self.inner)
    }
}

#[pyclass(module = "future_meta.ops", frozen, eq, from_py_object)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ContractCandidate {
    inner: future_meta::ops::ContractCandidate,
}
#[pymethods]
impl ContractCandidate {
    fn __hash__(&self) -> u64 {
        u64::from(self.inner.contract_id.get())
    }
    #[getter]
    fn contract_id(&self) -> u32 {
        self.inner.contract_id.get()
    }
    #[getter]
    fn listing_date(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.listing_date)
    }
    #[getter]
    fn expiry_date(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.expiry_date)
    }
    fn __repr__(&self) -> String {
        format!("ContractCandidate({:?})", self.inner)
    }
}

#[pyclass(module = "future_meta.ops", frozen, eq, from_py_object)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SnapshotDiagnostics {
    inner: future_meta::ops::SnapshotDiagnostics,
}
#[pymethods]
impl SnapshotDiagnostics {
    #[getter]
    fn schema_version(&self) -> u32 {
        self.inner.schema_version
    }
    #[getter]
    fn archive_sha256(&self, py: Python<'_>) -> Option<Py<PyBytes>> {
        self.inner
            .archive_sha256
            .map(|v| PyBytes::new(py, &v).unbind())
    }
    #[getter]
    fn archive_sha256_hex(&self) -> Option<String> {
        self.inner.archive_sha256_hex()
    }
    #[getter]
    fn handle_token(&self) -> u64 {
        self.inner.handle_token
    }
    #[getter]
    fn contract_count(&self) -> usize {
        self.inner.contract_count
    }
    #[getter]
    fn generated_at(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        timestamp_to_py(py, py_types(py)?, self.inner.generated_at)
    }
    #[getter]
    fn generated_at_unix_nanos(&self) -> i64 {
        self.inner.generated_at.unix_nanos()
    }
    #[getter]
    fn history_start(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.history_start)
    }
    #[getter]
    fn history_start_instant(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        timestamp_to_py(py, py_types(py)?, self.inner.history_start_instant)
    }
    #[getter]
    fn history_start_instant_unix_nanos(&self) -> i64 {
        self.inner.history_start_instant.unix_nanos()
    }
    #[getter]
    fn last_fee_change_date(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.last_fee_change_date)
    }
    fn __repr__(&self) -> String {
        format!("SnapshotDiagnostics({:?})", self.inner)
    }
}

#[pyclass(module = "future_meta.ops", frozen, eq, from_py_object)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ArchiveSummary {
    inner: future_meta::ops::ArchiveSummary,
}
#[pymethods]
impl ArchiveSummary {
    #[getter]
    fn schema_version(&self) -> u32 {
        self.inner.schema_version
    }
    #[getter]
    fn archive_sha256(&self, py: Python<'_>) -> Py<PyBytes> {
        PyBytes::new(py, &self.inner.archive_sha256).unbind()
    }
    #[getter]
    fn archive_sha256_hex(&self) -> String {
        self.inner.archive_sha256_hex()
    }
    #[getter]
    fn contract_count(&self) -> usize {
        self.inner.contract_count
    }
    #[getter]
    fn generated_at(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        timestamp_to_py(py, py_types(py)?, self.inner.generated_at)
    }
    #[getter]
    fn generated_at_unix_nanos(&self) -> i64 {
        self.inner.generated_at.unix_nanos()
    }
    #[getter]
    fn history_start(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.history_start)
    }
    #[getter]
    fn history_start_instant(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        timestamp_to_py(py, py_types(py)?, self.inner.history_start_instant)
    }
    #[getter]
    fn history_start_instant_unix_nanos(&self) -> i64 {
        self.inner.history_start_instant.unix_nanos()
    }
    #[getter]
    fn last_fee_change_date(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.last_fee_change_date)
    }
    fn __repr__(&self) -> String {
        format!("ArchiveSummary({:?})", self.inner)
    }
}

#[pyclass(module = "future_meta.ops", frozen, eq, from_py_object)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CoverageReport {
    inner: future_meta::ops::CoverageReport,
}
#[pymethods]
impl CoverageReport {
    #[getter]
    fn date_status(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        use future_meta::ops::CoverageDateStatus as S;
        let name = match self.inner.date_status {
            S::BeforeHistory { .. } => "BEFORE_HISTORY",
            S::Covered => "COVERED",
            S::BeyondCheckedThrough { .. } => "BEYOND_CHECKED_THROUGH",
            _ => unreachable!(),
        };
        Ok(py
            .import("future_meta.ops")?
            .getattr("CoverageDateStatus")?
            .getattr(name)?
            .unbind())
    }
    #[getter]
    fn history_start(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        if let future_meta::ops::CoverageDateStatus::BeforeHistory { history_start } =
            self.inner.date_status
        {
            Ok(Some(trading_date_to_py(py, py_types(py)?, history_start)?))
        } else {
            Ok(None)
        }
    }
    #[getter]
    fn checked_through(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        if let future_meta::ops::CoverageDateStatus::BeyondCheckedThrough { checked_through } =
            self.inner.date_status
        {
            Ok(Some(trading_date_to_py(
                py,
                py_types(py)?,
                checked_through,
            )?))
        } else {
            Ok(None)
        }
    }
    #[getter]
    fn assumed_expiry(&self) -> bool {
        self.inner.assumed_expiry
    }
    #[getter]
    fn without_observations(&self) -> bool {
        self.inner.without_observations
    }
    #[getter]
    fn archive_matches(&self) -> Option<bool> {
        self.inner.archive_matches
    }
    #[getter]
    fn is_fully_verified(&self) -> bool {
        self.inner.is_fully_verified()
    }
    fn __repr__(&self) -> String {
        format!("CoverageReport({:?})", self.inner)
    }
}
#[pyclass(module = "future_meta.ops", frozen)]
pub struct UpdateState {
    inner: future_meta::ops::UpdateState,
}
#[pymethods]
impl UpdateState {
    #[staticmethod]
    fn from_file(py: Python<'_>, path: &Bound<'_, PyAny>) -> PyResult<Self> {
        let path = extract_path_arg(py, path)?;
        py.detach(move || future_meta::ops::UpdateState::from_file(path))
            .map(|inner| Self { inner })
            .map_err(|e| to_py_err(py, e))
    }
    #[staticmethod]
    fn from_json_bytes(py: Python<'_>, data: &Bound<'_, PyAny>) -> PyResult<Self> {
        let data = extract_bytes(py, data)?;
        py.detach(move || future_meta::ops::UpdateState::from_json_bytes(&data))
            .map(|inner| Self { inner })
            .map_err(|e| to_py_err(py, e))
    }
    #[getter]
    fn schema(&self) -> u32 {
        self.inner.schema()
    }
    #[getter]
    fn archive_sha256(&self, py: Python<'_>) -> Py<PyBytes> {
        PyBytes::new(py, &self.inner.archive_sha256()).unbind()
    }
    #[getter]
    fn archive_sha256_hex(&self) -> String {
        self.inner.archive_sha256_hex()
    }
    #[getter]
    fn checked_through(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        trading_date_to_py(py, py_types(py)?, self.inner.checked_through())
    }
    #[getter]
    fn last_success_at(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        self.inner
            .last_success_at()
            .map(|v| timestamp_to_py(py, py_types(py)?, v))
            .transpose()
    }
    #[getter]
    fn last_success_at_unix_nanos(&self) -> Option<i64> {
        self.inner.last_success_at().map(Timestamp::unix_nanos)
    }
    #[getter]
    fn specs_approved_through(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        self.inner
            .specs_approved_through()
            .map(|v| trading_date_to_py(py, py_types(py)?, v))
            .transpose()
    }
    fn matches_snapshot(&self, meta: &FutureMeta) -> Option<bool> {
        self.inner.matches_snapshot(&meta.inner)
    }
    fn is_date_covered(&self, py: Python<'_>, date: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(self.inner.is_date_covered(day(py, date)?))
    }
    fn check(
        &self,
        py: Python<'_>,
        meta: &FutureMeta,
        target: &Bound<'_, PyAny>,
        date: &Bound<'_, PyAny>,
    ) -> PyResult<CoverageReport> {
        let target = extract_target_arg(target)?;
        let d = day(py, date)?;
        let result = match target {
            TargetArg::Handle(h) => self.inner.check(&meta.inner, h, d),
            TargetArg::Symbol(v) => self.inner.check(&meta.inner, v, d),
        };
        result
            .map(|inner| CoverageReport { inner })
            .map_err(|e| to_py_err(py, e))
    }
    fn __repr__(&self) -> String {
        format!("UpdateState({:?})", self.inner)
    }
}
#[pyfunction]
fn validate_archive_bytes(py: Python<'_>, data: &Bound<'_, PyAny>) -> PyResult<ArchiveSummary> {
    let data = extract_bytes(py, data)?;
    py.detach(move || future_meta::ops::validate_archive_bytes(&data))
        .map(|inner| ArchiveSummary { inner })
        .map_err(|e| to_py_err(py, e))
}
#[pyfunction]
fn validate_archive_file(py: Python<'_>, path: &Bound<'_, PyAny>) -> PyResult<ArchiveSummary> {
    let path = extract_path_arg(py, path)?;
    py.detach(move || future_meta::ops::validate_archive_file(path))
        .map(|inner| ArchiveSummary { inner })
        .map_err(|e| to_py_err(py, e))
}
