//! Schema 4 -> Schema 5 five-step conversion using `config/migration-boundaries.json` (§10.2).

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use future_meta::{
    Contract, ContractFee, ContractId, ContractSpec, ContractSymbol, Exchange, FeeArchive, FeeSpec,
    FutureMeta, Timestamp, TradingDate, TradingStatus,
};
use time::{Date, Month};

use super::v4::{
    self, ContractFeeV4, ContractSpecV4, FeeKindV4, FeeSpecV4, TradingStatusV4, V4DecodeError,
};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BoundarySource {
    pub kind: String,
    pub url: String,
    pub sha256: String,
    pub note: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WhitelistMergeEntry {
    pub contract_id: u32,
    pub symbol: String,
    pub prev_valid_from: String,
    pub split_at: String,
    pub next_valid_to: Option<String>,
    pub lot_size: f64,
    pub tick_size: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BoundaryEntry {
    pub version_kind: String,
    pub v4_timestamp: String,
    pub direction: String,
    pub applicable_trading_date: String,
    pub prev_trading_day: String,
    pub effective_instant: String,
    pub basis: String,
    pub skipped_closed_weekdays: Vec<String>,
    pub closure_basis: String,
    pub source_id: String,
    pub source_sha256: String,
    pub extra_source_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MigrationBoundariesDoc {
    pub schema: u32,
    pub sources: BTreeMap<String, BoundarySource>,
    #[serde(default)]
    pub historical_closed_weekdays: BTreeMap<String, Vec<String>>,
    pub sunday_20230402_spec_merge_whitelist: Vec<WhitelistMergeEntry>,
    pub boundaries: Vec<BoundaryEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CalendarYear {
    pub closed_weekdays: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateCalendarDoc {
    pub schema: u32,
    pub years: BTreeMap<String, CalendarYear>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrationReport {
    pub v4_sha256: String,
    pub v4_bytes: usize,
    pub v5_sha256: String,
    pub v5_bytes: usize,
    pub generated_at_v4: String,
    pub generated_at_v5: String,
    pub generated_at_nanos: i64,
    pub history_start: String,
    pub last_fee_change_date: String,
    pub history_start_instant: String,
    pub v4_contracts: usize,
    pub v4_specs: usize,
    pub v4_fees: usize,
    pub v4_fee_id_inversions: usize,
    pub v5_contracts: usize,
    pub v5_specs: usize,
    pub v5_fees: usize,
    pub open_fee_capped_with_spec_count: usize,
    pub whitelist_merged_count: usize,
    pub preserved_normal_same_value_spec_splits: usize,
    pub non_canonical_zero_cny_per_lot: usize,
    pub non_canonical_zero_turnover: usize,
    pub boundaries_used_count: usize,
    pub pending_contracts_without_fees: Vec<String>,
    pub legacy_091_rejected_v5_with_expected_error: bool,
}

#[derive(Copy, Clone, Eq, PartialEq, Hash)]
enum BoundaryKind {
    Fee,
    Spec,
}

#[derive(Copy, Clone, Eq, PartialEq, Hash)]
enum BoundaryDir {
    Start,
    End,
}

#[derive(Clone)]
struct SpecSpan<'a> {
    lot_size: f64,
    tick_size: f64,
    valid_from: &'a str,
    valid_to: Option<&'a str>,
    expiry_cap: Option<(TradingDate, Timestamp)>,
}

#[must_use]
pub fn sha256_hex_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn validate_boundary_entry<'a>(
    b: &'a BoundaryEntry,
    doc: &MigrationBoundariesDoc,
    cal_2026_closed: Option<&HashSet<&str>>,
    prev_sort_key: &mut Option<(&'a str, &'a str, &'a str)>,
) -> anyhow::Result<()> {
    if !matches!(b.version_kind.as_str(), "fee" | "spec") {
        bail!("invalid version_kind `{}`", b.version_kind);
    }
    if !matches!(b.direction.as_str(), "start" | "end") {
        bail!("invalid direction `{}`", b.direction);
    }
    let sort_key = (
        b.version_kind.as_str(),
        b.v4_timestamp.as_str(),
        b.direction.as_str(),
    );
    if prev_sort_key.is_some_and(|p| p >= sort_key) {
        bail!("non-strictly-ascending boundary key {sort_key:?}");
    }
    *prev_sort_key = Some(sort_key);

    let src = doc
        .sources
        .get(&b.source_id)
        .with_context(|| format!("missing source_id `{}`", b.source_id))?;
    if src.sha256 != b.source_sha256 {
        bail!("source_sha256 mismatch on `{}`", b.source_id);
    }
    for extra in &b.extra_source_ids {
        if !doc.sources.contains_key(extra) {
            bail!("missing extra_source_id `{extra}`");
        }
    }

    let d_app = TradingDate::parse(&b.applicable_trading_date)?;
    let t_prev = TradingDate::parse(&b.prev_trading_day)?;
    if t_prev >= d_app {
        bail!("prev_trading_day {t_prev} must precede applicable_trading_date {d_app}");
    }
    let wn = weekday_neighbor_next(t_prev)?;
    match b.basis.as_str() {
        "official_instant" => {
            if b.version_kind != "spec" || b.effective_instant != b.v4_timestamp || wn != d_app {
                bail!("invalid official_instant boundary for {}", b.v4_timestamp);
            }
        }
        "regular_post_close_index" => {
            let expected_v4 = format!("{d_app}T00:00:00+08:00");
            let expected_eff = format!("{t_prev}T21:00:00+08:00");
            if b.v4_timestamp != expected_v4
                || b.effective_instant != expected_eff
                || wn != d_app
                || !b.skipped_closed_weekdays.is_empty()
            {
                bail!(
                    "invalid regular_post_close_index boundary for {}",
                    b.v4_timestamp
                );
            }
        }
        "cross_holiday_index" => {
            let expected_v4 = format!("{d_app}T00:00:00+08:00");
            if b.v4_timestamp != expected_v4
                || b.effective_instant != expected_v4
                || wn >= d_app
                || b.skipped_closed_weekdays.is_empty()
            {
                bail!(
                    "invalid cross_holiday_index boundary for {}",
                    b.v4_timestamp
                );
            }
            let expected_skipped = weekdays_between(t_prev, d_app)?;
            if b.skipped_closed_weekdays != expected_skipped {
                bail!("skipped_closed_weekdays mismatch for {}", b.v4_timestamp);
            }
        }
        other => bail!("unknown boundary basis `{other}`"),
    }

    if let Some(closed26) = cal_2026_closed {
        for day in [&b.applicable_trading_date, &b.prev_trading_day] {
            if day.starts_with("2026-") && closed26.contains(day.as_str()) {
                bail!("boundary references 2026 closed weekday {day} as trading day");
            }
        }
        for sday in &b.skipped_closed_weekdays {
            if sday.starts_with("2026-") && !closed26.contains(sday.as_str()) {
                bail!("skipped 2026 weekday {sday} missing from update-calendar.json");
            }
        }
    }
    if !doc.historical_closed_weekdays.is_empty() {
        for sday in &b.skipped_closed_weekdays {
            if let Some((y, _)) = sday.split_once('-')
                && ("2018".."2026").contains(&y)
            {
                let closed = doc
                    .historical_closed_weekdays
                    .get(y)
                    .with_context(|| format!("missing historical_closed_weekdays for year {y}"))?;
                if !closed.iter().any(|d| d == sday) {
                    bail!("skipped weekday {sday} missing from historical_closed_weekdays[{y}]");
                }
            }
        }
    }
    Ok(())
}

/// Convert a [`TradingDate`] and `hour:minute:second` (+08:00 exchange time) into a [`Timestamp`].
///
/// # Errors
///
/// Returns an error if the formatted RFC 3339 instant fails timestamp validation.
pub fn exchange_hms_timestamp(
    date: TradingDate,
    hour: u8,
    minute: u8,
    second: u8,
) -> anyhow::Result<Timestamp> {
    Timestamp::parse(&format!("{date}T{hour:02}:{minute:02}:{second:02}+08:00")).map_err(Into::into)
}

/// Convert a [`TradingDate`] into [`time::Date`].
///
/// # Errors
///
/// Returns an error if `month` or `Date::from_calendar_date` is invalid.
pub fn td_to_time_date(td: TradingDate) -> anyhow::Result<Date> {
    Date::from_calendar_date(td.year(), Month::try_from(td.month())?, td.day())
        .map_err(|e| anyhow::anyhow!("date conversion error for {td}: {e}"))
}

/// Derive all exchange trading days in `from..=through` from historical & official closed weekdays.
///
/// # Errors
///
/// Fails if `from > through` or if any year in `from.year()..=through.year()` lacks calendar data.
pub fn derive_trading_days(
    doc: &MigrationBoundariesDoc,
    calendar: &UpdateCalendarDoc,
    from: TradingDate,
    through: TradingDate,
) -> anyhow::Result<Vec<String>> {
    if from > through {
        bail!("derive_trading_days invalid range {from} > {through}");
    }
    let mut closed: HashSet<TradingDate> = HashSet::new();
    for year in from.year()..=through.year() {
        let key = year.to_string();
        let days = if year < 2026 {
            doc.historical_closed_weekdays
                .get(&key)
                .with_context(|| format!("missing historical_closed_weekdays for {key}"))?
        } else {
            &calendar
                .years
                .get(&key)
                .with_context(|| format!("missing update-calendar.json entry for {key}"))?
                .closed_weekdays
        };
        for raw in days {
            closed.insert(TradingDate::parse(raw)?);
        }
    }
    let mut out = Vec::new();
    let mut cur = from;
    loop {
        let weekday = td_to_time_date(cur)?.weekday();
        if !matches!(weekday, time::Weekday::Saturday | time::Weekday::Sunday)
            && !closed.contains(&cur)
        {
            out.push(cur.to_string());
        }
        if cur == through {
            break;
        }
        cur = cur.next_day()?;
    }
    Ok(out)
}

/// Validate `boundaries` self-consistency and alignment with `calendar` (§4.3 & §10.2).
///
/// # Errors
///
/// Returns an error if ordering, hashes, sources, or §4.3 weekday-neighbor rules are violated.
pub fn validate_boundaries_doc(
    doc: &MigrationBoundariesDoc,
    calendar: Option<&UpdateCalendarDoc>,
) -> anyhow::Result<()> {
    if doc.schema != 1 {
        bail!("unsupported migration-boundaries schema {}", doc.schema);
    }
    for (sid, src) in &doc.sources {
        if src.sha256.len() != 64
            || !src
                .sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            bail!("invalid sha256 on source `{sid}`");
        }
    }

    let mut prev_wl_id: Option<u32> = None;
    for w in &doc.sunday_20230402_spec_merge_whitelist {
        if prev_wl_id.is_some_and(|p| p >= w.contract_id) {
            bail!(
                "whitelist contract_id not strictly ascending at {}",
                w.contract_id
            );
        }
        prev_wl_id = Some(w.contract_id);
        if !w.symbol.starts_with("SHFE.") || w.split_at != "2023-04-02T00:00:00+08:00" {
            bail!(
                "invalid whitelist entry for contract {} `{}`",
                w.contract_id,
                w.symbol
            );
        }
    }

    for (y, days) in &doc.historical_closed_weekdays {
        let year_num: i32 = y
            .parse()
            .with_context(|| format!("invalid historical_closed_weekdays year key `{y}`"))?;
        if year_num >= 2026 {
            bail!("historical_closed_weekdays must only cover < 2026, got `{y}`");
        }
        let mut prev_td: Option<TradingDate> = None;
        for raw in days {
            let td = TradingDate::parse(raw)?;
            if td.year() != year_num {
                bail!("historical_closed_weekdays[{y}] contains out-of-year date `{raw}`");
            }
            if matches!(
                td_to_time_date(td)?.weekday(),
                time::Weekday::Saturday | time::Weekday::Sunday
            ) {
                bail!("historical_closed_weekdays[{y}] contains weekend `{raw}`");
            }
            if prev_td.is_some_and(|p| p >= td) {
                bail!("historical_closed_weekdays[{y}] is not strictly ascending at `{raw}`");
            }
            prev_td = Some(td);
        }
    }

    let cal_2026_closed: Option<HashSet<&str>> = calendar.and_then(|c| {
        c.years
            .get("2026")
            .map(|y| y.closed_weekdays.iter().map(String::as_str).collect())
    });

    let mut prev_sort_key: Option<(&str, &str, &str)> = None;
    for b in &doc.boundaries {
        validate_boundary_entry(b, doc, cal_2026_closed.as_ref(), &mut prev_sort_key)?;
    }
    Ok(())
}

/// Convert a v4 compressed archive to Schema 5 via the 5-step §10.2 procedure.
///
/// # Errors
///
/// Fails on checksum mismatch, unapproved boundaries, whitelist mismatch, invariant failure,
/// wire round-trip mismatch, or if `0.9.1` SDK fails to reject the v5 output.
#[allow(clippy::too_many_lines)]
pub fn migrate_v4_to_v5(
    v4_bytes: &[u8],
    expected_v4_sha256: Option<&str>,
    doc: &MigrationBoundariesDoc,
    calendar: Option<&UpdateCalendarDoc>,
    require_full_table_coverage: bool,
) -> anyhow::Result<(Vec<u8>, FeeArchive, MigrationReport)> {
    validate_boundaries_doc(doc, calendar)?;

    let actual_v4_sha = sha256_hex_bytes(v4_bytes);
    if let Some(expected) = expected_v4_sha256
        && actual_v4_sha != expected
    {
        bail!("locked v4 SHA-256 mismatch: expected {expected}, got {actual_v4_sha}");
    }

    // Step 1: Decode v4 archive, record pre-sort inversions, retain identities & microsecond precision.
    let v4 = v4::decode_v4_bytes(v4_bytes).context("decode v4 archive failed")?;
    let fee_id_inversions = v4
        .fee_versions
        .windows(2)
        .filter(|w| w[0].contract_id > w[1].contract_id)
        .count();
    let generated_at = Timestamp::parse(&v4.generated_at)?;

    let mut contracts = Vec::with_capacity(v4.contracts.len());
    let mut contract_by_id: HashMap<u32, Contract> = HashMap::with_capacity(v4.contracts.len());
    for c in &v4.contracts {
        let cid = ContractId::new(c.id);
        let symbol = ContractSymbol::parse(&c.symbol)?;
        let listing_date = c.listing_date.as_deref().map(parse_v4_date).transpose()?;
        let expiry_date = c.expiry_date.as_deref().map(parse_v4_date).transpose()?;
        let contract = Contract::new(cid, symbol, listing_date, expiry_date);
        if contract_by_id.insert(c.id, contract.clone()).is_some() {
            bail!("duplicate contract id {} in v4", c.id);
        }
        contracts.push(contract);
    }
    contracts.sort_by_key(|c| c.id);

    let mut raw_specs_by_id: BTreeMap<u32, Vec<&ContractSpecV4>> = BTreeMap::new();
    for s in &v4.contract_spec_versions {
        if !contract_by_id.contains_key(&s.contract_id) {
            bail!("spec references unknown v4 contract id {}", s.contract_id);
        }
        raw_specs_by_id.entry(s.contract_id).or_default().push(s);
    }
    for sl in raw_specs_by_id.values_mut() {
        sl.sort_by(|a, b| a.valid_from.cmp(&b.valid_from));
    }

    let mut raw_fees_by_id: BTreeMap<u32, Vec<&ContractFeeV4>> = BTreeMap::new();
    for f in &v4.fee_versions {
        if !contract_by_id.contains_key(&f.contract_id) {
            bail!("fee references unknown v4 contract id {}", f.contract_id);
        }
        raw_fees_by_id.entry(f.contract_id).or_default().push(f);
    }
    for fl in raw_fees_by_id.values_mut() {
        fl.sort_by(|a, b| a.valid_from.cmp(&b.valid_from));
    }

    // Build boundary table lookup
    let mut boundary_lookup: HashMap<(BoundaryKind, &str, BoundaryDir), &BoundaryEntry> =
        HashMap::with_capacity(doc.boundaries.len());
    for b in &doc.boundaries {
        let k = match b.version_kind.as_str() {
            "fee" => BoundaryKind::Fee,
            "spec" => BoundaryKind::Spec,
            _ => unreachable!(),
        };
        let d = match b.direction.as_str() {
            "start" => BoundaryDir::Start,
            "end" => BoundaryDir::End,
            _ => unreachable!(),
        };
        boundary_lookup.insert((k, b.v4_timestamp.as_str(), d), b);
    }

    let wl_by_id: HashMap<u32, &WhitelistMergeEntry> = doc
        .sunday_20230402_spec_merge_whitelist
        .iter()
        .map(|w| (w.contract_id, w))
        .collect();

    let mut used_boundaries: HashSet<(BoundaryKind, String, BoundaryDir)> = HashSet::new();
    let mut matched_whitelist_ids: HashSet<u32> = HashSet::new();
    let mut open_fee_capped_with_spec_count = 0usize;
    let mut preserved_normal_same_value_spec_splits = 0usize;
    let mut zero_cny_count = 0usize;
    let mut zero_turnover_count = 0usize;

    let mut v5_specs = Vec::with_capacity(v4.contract_spec_versions.len());
    let mut v5_fees = Vec::with_capacity(v4.fee_versions.len());

    for c in &contracts {
        let cid_raw = c.id.get();
        let cap_opt = c
            .expiry_date
            .map(
                |e| -> anyhow::Result<(TradingDate, String, TradingDate, Timestamp)> {
                    let next = e.next_day()?;
                    let cap_v4 = format!("{next}T00:00:00+08:00");
                    let cap_inst = exchange_hms_timestamp(e, 21, 0, 0)?;
                    Ok((e, cap_v4, next, cap_inst))
                },
            )
            .transpose()?;

        // --- Specs: Step 2 (expiry cap check) + Step 3 (2023-04-02 SHFE whitelist merge) + Step 5 (boundary map)
        let sl = raw_specs_by_id
            .get(&cid_raw)
            .with_context(|| format!("contract {cid_raw} missing specs in v4"))?;
        let mut spans: Vec<SpecSpan<'_>> = Vec::with_capacity(sl.len());
        for (idx, sv) in sl.iter().enumerate() {
            let is_last = idx + 1 == sl.len();
            let mut expiry_cap = None;
            if is_last && let Some((exp_date, cap_v4, cap_td, cap_inst)) = &cap_opt {
                match sv.valid_to.as_deref() {
                    None => expiry_cap = Some((*cap_td, *cap_inst)),
                    Some(vt) if vt == cap_v4 => expiry_cap = Some((*cap_td, *cap_inst)),
                    Some(other) => {
                        bail!(
                            "contract {} `{}` known expiry {exp_date} has unexpected final spec valid_to `{other}`",
                            c.id,
                            c.symbol
                        );
                    }
                }
            }
            spans.push(SpecSpan {
                lot_size: sv.lot_size,
                tick_size: sv.tick_size,
                valid_from: &sv.valid_from,
                valid_to: sv.valid_to.as_deref(),
                expiry_cap,
            });
        }

        // Step 3: Check and apply approved Sunday 2023-04-02 merge ONLY
        let mut merged_spans: Vec<SpecSpan<'_>> = Vec::with_capacity(spans.len());
        let mut i = 0;
        while i < spans.len() {
            if i + 1 < spans.len()
                && spans[i].valid_to == Some("2023-04-02T00:00:00+08:00")
                && spans[i + 1].valid_from == "2023-04-02T00:00:00+08:00"
                && spans[i].lot_size.to_bits() == spans[i + 1].lot_size.to_bits()
                && spans[i].tick_size.to_bits() == spans[i + 1].tick_size.to_bits()
            {
                let a = &spans[i];
                let b = &spans[i + 1];
                if let Some(wl) = wl_by_id.get(&cid_raw) {
                    if c.symbol.exchange() != Exchange::SHFE
                        || c.symbol.as_str() != wl.symbol
                        || a.valid_from != wl.prev_valid_from
                        || b.valid_to != wl.next_valid_to.as_deref()
                        || a.lot_size.to_bits() != wl.lot_size.to_bits()
                        || a.tick_size.to_bits() != wl.tick_size.to_bits()
                    {
                        bail!(
                            "whitelist entry mismatch for contract {} `{}`",
                            c.id,
                            c.symbol
                        );
                    }
                    if !matched_whitelist_ids.insert(cid_raw) {
                        bail!("duplicate 2023-04-02 split for contract {cid_raw}");
                    }
                    merged_spans.push(SpecSpan {
                        lot_size: a.lot_size,
                        tick_size: a.tick_size,
                        valid_from: a.valid_from,
                        valid_to: b.valid_to,
                        expiry_cap: b.expiry_cap,
                    });
                    i += 2;
                    continue;
                }
            }
            if i + 1 < spans.len()
                && spans[i].valid_to == Some(spans[i + 1].valid_from)
                && spans[i].lot_size.to_bits() == spans[i + 1].lot_size.to_bits()
                && spans[i].tick_size.to_bits() == spans[i + 1].tick_size.to_bits()
            {
                preserved_normal_same_value_spec_splits += 1;
            }
            merged_spans.push(spans[i].clone());
            i += 1;
        }

        let mut spec_end_was_expiry_capped = false;
        for sp in merged_spans {
            let start_b = *boundary_lookup
                .get(&(BoundaryKind::Spec, sp.valid_from, BoundaryDir::Start))
                .with_context(|| {
                    format!(
                        "missing spec start boundary `{}` for contract {} `{}`",
                        sp.valid_from, c.id, c.symbol
                    )
                })?;
            used_boundaries.insert((
                BoundaryKind::Spec,
                sp.valid_from.to_owned(),
                BoundaryDir::Start,
            ));
            let td = TradingDate::parse(&start_b.applicable_trading_date)?;
            let eff_from = Timestamp::parse(&start_b.effective_instant)?;

            let (td_to, eff_to) = if let Some((cap_td, cap_inst)) = sp.expiry_cap {
                spec_end_was_expiry_capped = true;
                (Some(cap_td), Some(cap_inst))
            } else if let Some(vt) = sp.valid_to {
                let end_b = *boundary_lookup
                    .get(&(BoundaryKind::Spec, vt, BoundaryDir::End))
                    .with_context(|| {
                        format!(
                            "missing spec end boundary `{vt}` for contract {} `{}`",
                            c.id, c.symbol
                        )
                    })?;
                used_boundaries.insert((BoundaryKind::Spec, vt.to_owned(), BoundaryDir::End));
                (
                    Some(TradingDate::parse(&end_b.applicable_trading_date)?),
                    Some(Timestamp::parse(&end_b.effective_instant)?),
                )
            } else {
                (None, None)
            };

            v5_specs.push(ContractSpec::new(
                c.id,
                sp.lot_size,
                sp.tick_size,
                td,
                td_to,
                eff_from,
                eff_to,
            ));
        }

        // --- Fees: Step 2 (expiry cap check) + Step 4 (value normalization) + Step 5 (boundary map)
        if let Some(fl) = raw_fees_by_id.get(&cid_raw) {
            for (idx, fv) in fl.iter().enumerate() {
                let is_last = idx + 1 == fl.len();
                let mut fee_expiry_cap = None;
                if is_last && let Some((exp_date, cap_v4, cap_td, cap_inst)) = &cap_opt {
                    match fv.valid_to.as_deref() {
                        None => {
                            fee_expiry_cap = Some((*cap_td, *cap_inst));
                            if spec_end_was_expiry_capped {
                                open_fee_capped_with_spec_count += 1;
                            }
                        }
                        Some(vt) if vt == cap_v4 => fee_expiry_cap = Some((*cap_td, *cap_inst)),
                        Some(other) => {
                            bail!(
                                "contract {} `{}` known expiry {exp_date} has unexpected final fee valid_to `{other}`",
                                c.id,
                                c.symbol
                            );
                        }
                    }
                }

                let start_b = *boundary_lookup
                    .get(&(
                        BoundaryKind::Fee,
                        fv.valid_from.as_str(),
                        BoundaryDir::Start,
                    ))
                    .with_context(|| {
                        format!(
                            "missing fee start boundary `{}` for contract {} `{}`",
                            fv.valid_from, c.id, c.symbol
                        )
                    })?;
                used_boundaries.insert((
                    BoundaryKind::Fee,
                    fv.valid_from.clone(),
                    BoundaryDir::Start,
                ));
                let td = TradingDate::parse(&start_b.applicable_trading_date)?;
                let eff_from = Timestamp::parse(&start_b.effective_instant)?;

                let (td_to, eff_to) = if let Some((cap_td, cap_inst)) = fee_expiry_cap {
                    (Some(cap_td), Some(cap_inst))
                } else if let Some(vt) = fv.valid_to.as_deref() {
                    let end_b = *boundary_lookup
                        .get(&(BoundaryKind::Fee, vt, BoundaryDir::End))
                        .with_context(|| {
                            format!(
                                "missing fee end boundary `{vt}` for contract {} `{}`",
                                c.id, c.symbol
                            )
                        })?;
                    used_boundaries.insert((BoundaryKind::Fee, vt.to_owned(), BoundaryDir::End));
                    (
                        Some(TradingDate::parse(&end_b.applicable_trading_date)?),
                        Some(Timestamp::parse(&end_b.effective_instant)?),
                    )
                } else {
                    (None, None)
                };

                let open_fee =
                    convert_fee_spec(&fv.open_fee, &mut zero_cny_count, &mut zero_turnover_count)?;
                let close_yesterday_fee = convert_fee_spec(
                    &fv.close_yesterday_fee,
                    &mut zero_cny_count,
                    &mut zero_turnover_count,
                )?;
                let close_today_fee = convert_fee_spec(
                    &fv.close_today_fee,
                    &mut zero_cny_count,
                    &mut zero_turnover_count,
                )?;
                let intraday_open_fee = fv
                    .intraday_open_fee
                    .as_ref()
                    .map(|s| convert_fee_spec(s, &mut zero_cny_count, &mut zero_turnover_count))
                    .transpose()?;

                let trading_status = match fv.trading_status {
                    TradingStatusV4::Trading => TradingStatus::Trading,
                    TradingStatusV4::NotTrading => TradingStatus::NotTrading,
                    TradingStatusV4::Unknown => TradingStatus::Unknown,
                };

                v5_fees.push(ContractFee::new(
                    c.id,
                    fv.buy_margin_rate,
                    fv.sell_margin_rate,
                    open_fee,
                    close_yesterday_fee,
                    close_today_fee,
                    intraday_open_fee,
                    trading_status,
                    td,
                    td_to,
                    eff_from,
                    eff_to,
                ));
            }
        }
    }

    if matched_whitelist_ids.len() != doc.sunday_20230402_spec_merge_whitelist.len() {
        bail!(
            "whitelist merge set incomplete: matched {} of {}",
            matched_whitelist_ids.len(),
            doc.sunday_20230402_spec_merge_whitelist.len()
        );
    }
    if require_full_table_coverage && used_boundaries.len() != doc.boundaries.len() {
        bail!(
            "unused boundary entries in table: used {} of {}",
            used_boundaries.len(),
            doc.boundaries.len()
        );
    }

    // Compute history_start, last_fee_change_date, history_start_instant (§4.3 #6)
    let min_fee_td = v5_fees
        .iter()
        .map(|f| f.trading_date)
        .min()
        .context("converted archive has zero fees")?;
    let max_fee_td = v5_fees
        .iter()
        .map(|f| f.trading_date)
        .max()
        .context("converted archive has zero fees")?;

    let mut hs_inst = exchange_hms_timestamp(min_fee_td, 0, 0, 0)?;
    for f in &v5_fees {
        if f.trading_date == min_fee_td && f.effective_from < hs_inst {
            hs_inst = f.effective_from;
        }
    }
    for s in &v5_specs {
        if s.trading_date == min_fee_td && s.effective_from < hs_inst {
            hs_inst = s.effective_from;
        }
    }

    let mut archive = FeeArchive::new(
        generated_at,
        min_fee_td,
        max_fee_td,
        hs_inst,
        contracts,
        v5_specs,
        v5_fees,
    );
    archive.canonicalize();
    archive.validate()?;

    let v5_bytes = archive.encode()?;
    let decoded_roundtrip = FeeArchive::decode(&v5_bytes)?;
    if decoded_roundtrip != archive {
        bail!("Wire v5 decode(&encode(archive)) round-trip inequality");
    }
    // Verify query engine builds cleanly
    let _meta_v5 = FutureMeta::from_archive(archive.clone())?;

    // Verify Schema 4 decoder returns UnsupportedSchemaVersion { found: 5, supported: 4 }
    let rejected_091 = match v4::decode_v4_bytes(&v5_bytes) {
        Err(err)
            if matches!(
                err.downcast_ref::<V4DecodeError>(),
                Some(V4DecodeError::UnsupportedSchemaVersion {
                    found: 5,
                    supported: 4,
                })
            ) =>
        {
            true
        }
        other => bail!("v4 decode_v4_bytes on v5 did not return expected error: {other:?}"),
    };

    let fee_cids: HashSet<ContractId> = archive.fees.iter().map(|f| f.contract_id).collect();
    let pending_contracts_without_fees: Vec<String> = archive
        .contracts
        .iter()
        .filter(|c| !fee_cids.contains(&c.id))
        .map(|c| c.symbol.as_str().to_owned())
        .collect();

    let report = MigrationReport {
        v4_sha256: actual_v4_sha,
        v4_bytes: v4_bytes.len(),
        v5_sha256: sha256_hex_bytes(&v5_bytes),
        v5_bytes: v5_bytes.len(),
        generated_at_v4: v4.generated_at,
        generated_at_v5: archive.generated_at.to_string(),
        generated_at_nanos: archive.generated_at.unix_nanos(),
        history_start: archive.history_start.to_string(),
        last_fee_change_date: archive.last_fee_change_date.to_string(),
        history_start_instant: archive.history_start_instant.to_string(),
        v4_contracts: v4.contracts.len(),
        v4_specs: v4.contract_spec_versions.len(),
        v4_fees: v4.fee_versions.len(),
        v4_fee_id_inversions: fee_id_inversions,
        v5_contracts: archive.contracts.len(),
        v5_specs: archive.specs.len(),
        v5_fees: archive.fees.len(),
        open_fee_capped_with_spec_count,
        whitelist_merged_count: matched_whitelist_ids.len(),
        preserved_normal_same_value_spec_splits,
        non_canonical_zero_cny_per_lot: zero_cny_count,
        non_canonical_zero_turnover: zero_turnover_count,
        boundaries_used_count: used_boundaries.len(),
        pending_contracts_without_fees,
        legacy_091_rejected_v5_with_expected_error: rejected_091,
    };

    Ok((v5_bytes, archive, report))
}

fn convert_fee_spec(
    raw: &FeeSpecV4,
    zero_cny: &mut usize,
    zero_turnover: &mut usize,
) -> anyhow::Result<FeeSpec> {
    match raw.kind {
        FeeKindV4::CnyPerLot => {
            let v = raw
                .value
                .context("v4 CnyPerLot fee missing numeric value")?;
            if v == 0.0 {
                *zero_cny += 1;
                Ok(FeeSpec::zero())
            } else {
                FeeSpec::cny_per_lot(v)
                    .with_context(|| format!("invalid v4 CnyPerLot fee value {v}"))
            }
        }
        FeeKindV4::TurnoverRatePerTenThousand => {
            let v = raw
                .value
                .context("v4 TurnoverRatePerTenThousand fee missing numeric value")?;
            if v == 0.0 {
                *zero_turnover += 1;
                Ok(FeeSpec::zero())
            } else {
                FeeSpec::turnover_rate_per_ten_thousand(v)
                    .with_context(|| format!("invalid v4 TurnoverRatePerTenThousand fee value {v}"))
            }
        }
        FeeKindV4::Zero => {
            if raw.value.is_some_and(|v| v != 0.0) {
                bail!("v4 Zero fee has non-zero value {:?}", raw.value);
            }
            Ok(FeeSpec::zero())
        }
        FeeKindV4::Unknown => Ok(FeeSpec::unknown(raw.raw_text.clone())),
    }
}

fn parse_v4_date(raw: &str) -> anyhow::Result<TradingDate> {
    if raw.len() == 8 && raw.bytes().all(|b| b.is_ascii_digit()) {
        let y: i32 = raw[0..4]
            .parse()
            .with_context(|| format!("bad year in {raw}"))?;
        let m: u8 = raw[4..6]
            .parse()
            .with_context(|| format!("bad month in {raw}"))?;
        let d: u8 = raw[6..8]
            .parse()
            .with_context(|| format!("bad day in {raw}"))?;
        TradingDate::from_ymd(y, m, d).map_err(Into::into)
    } else {
        TradingDate::parse(raw).map_err(Into::into)
    }
}

fn weekday_neighbor_next(day: TradingDate) -> anyhow::Result<TradingDate> {
    let mut cur = day.next_day()?;
    while matches!(
        td_to_time_date(cur)?.weekday(),
        time::Weekday::Saturday | time::Weekday::Sunday
    ) {
        cur = cur.next_day()?;
    }
    Ok(cur)
}

fn weekdays_between(start_excl: TradingDate, end_excl: TradingDate) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = start_excl.next_day()?;
    while cur < end_excl {
        if !matches!(
            td_to_time_date(cur)?.weekday(),
            time::Weekday::Saturday | time::Weekday::Sunday
        ) {
            out.push(cur.to_string());
        }
        cur = cur.next_day()?;
    }
    Ok(out)
}
