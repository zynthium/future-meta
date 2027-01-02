//! Business-history updates using the previous Schema 5 client archive as the baseline.

// Exact normalized source values identify changes; an epsilon would hide changes.
#![allow(clippy::float_cmp)]

use crate::model::{
    AllowedRow, canonicalize_fee_spec, daemon_manifest, exchange_hms_timestamp,
    parse_flexible_trading_date, parse_futures_symbol, sha256_hex, td_to_time_date,
    timestamp_exchange_hms, weekday_neighbor_next, weekday_neighbor_prev, weekdays_between,
};
use anyhow::{Context, Result, bail, ensure};
use future_meta::authoring::{Contract, ContractFee, ContractSpec};
use future_meta::{
    ContractId, ContractSymbol, FeeArchive, FeeSpec, FutureMeta, Timestamp, TradingDate,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use time::OffsetDateTime;

const EXCHANGES: [&str; 6] = ["CFFEX", "CZCE", "DCE", "GFEX", "INE", "SHFE"];

#[derive(Deserialize)]
struct Batch {
    baseline_sha256: String,
    previous_through: String,
    trading_days: Vec<String>,
    generated_at: String,
    snapshots: Vec<Snapshot>,
    #[serde(default)]
    without_observations: Option<Vec<String>>,
    #[serde(default)]
    expiry_revisions: Vec<ExpiryRevision>,
    #[serde(default)]
    trading_suspensions: Vec<TradingSuspension>,
    #[serde(default)]
    closed_weekdays: Vec<String>,
}

#[derive(Deserialize)]
struct Snapshot {
    exchange: String,
    trade_date: String,
    rows: Vec<Parameter>,
}

#[derive(Deserialize)]
struct Parameter {
    #[serde(flatten)]
    row: AllowedRow,
    spec_effective_at: Option<String>,
    spec_trade_date: Option<String>,
}

#[derive(Deserialize)]
struct ExpiryRevision {
    symbol: String,
    listing_date: String,
    expiry_date: String,
}

#[derive(Deserialize)]
struct TradingSuspension {
    symbol: String,
    listing_date: String,
    suspended_from: String,
    #[serde(default)]
    resumed_from: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct SuspensionInterval {
    suspended_from: TradingDate,
    resumed_from: Option<TradingDate>,
}

impl SuspensionInterval {
    fn is_active_on(self, day: TradingDate) -> bool {
        self.suspended_from <= day && self.resumed_from.is_none_or(|resumed| day < resumed)
    }
}

struct SnapshotContext<'a> {
    prev_by_day: &'a HashMap<TradingDate, TradingDate>,
    previous_through: TradingDate,
    closed_weekdays: &'a HashSet<TradingDate>,
    revision_map: &'a HashMap<(ContractSymbol, TradingDate), TradingDate>,
    suspensions_by_identity: &'a HashMap<(ContractSymbol, TradingDate), Vec<SuspensionInterval>>,
}

/// Validate a complete interval, append business changes, and stage Schema 5 publication.
///
/// # Errors
/// Rejects an invalid baseline, missing snapshots/contracts, invalid specs/fees/boundaries,
/// expiry revision constraint violations, historical rewrites, or an existing destination.
#[allow(clippy::too_many_lines)]
pub fn update(archive: &Path, input: &Path, out: &Path) -> Result<Value> {
    ensure!(!out.exists(), "output already exists: {}", out.display());
    let original = std::fs::read(archive)?;
    let batch: Batch = serde_json::from_slice(&std::fs::read(input)?)?;
    ensure!(
        sha256_hex(&original) == batch.baseline_sha256,
        "archive/checkpoint SHA mismatch"
    );
    let mut payload = FeeArchive::decode(&original)?;
    FutureMeta::from_archive(payload.clone()).context("validate baseline")?;

    let generated_at = Timestamp::parse(&batch.generated_at)?;
    let previous = parse_flexible_trading_date(&batch.previous_through)?;
    ensure!(!batch.trading_days.is_empty(), "empty trading interval");

    let mut closed_weekdays = HashSet::new();
    for raw in &batch.closed_weekdays {
        closed_weekdays.insert(parse_flexible_trading_date(raw)?);
    }

    let mut parsed_days = Vec::with_capacity(batch.trading_days.len());
    let mut prior = previous;
    for value in &batch.trading_days {
        let current = parse_flexible_trading_date(value)?;
        let weekday = td_to_time_date(current)?.weekday();
        ensure!(
            current > prior && !matches!(weekday, time::Weekday::Saturday | time::Weekday::Sunday),
            "unordered/non-trading batch day"
        );
        if !closed_weekdays.is_empty() {
            ensure!(
                !closed_weekdays.contains(&current),
                "trading day `{current}` marked closed in calendar"
            );
            for mid in weekdays_between(prior, current)? {
                ensure!(
                    closed_weekdays.contains(&mid),
                    "unapproved weekday gap `{mid}` between {prior} and {current}"
                );
            }
        }
        parsed_days.push((current, prior));
        prior = current;
    }
    let through_td = parsed_days
        .last()
        .map(|&(d, _)| d)
        .context("empty trading interval")?;
    let through = batch
        .trading_days
        .last()
        .context("empty trading interval")?;

    let expected: BTreeSet<_> = batch
        .trading_days
        .iter()
        .flat_map(|day| EXCHANGES.map(|exchange| (day.as_str(), exchange)))
        .collect();
    let actual: BTreeSet<_> = batch
        .snapshots
        .iter()
        .map(|s| (s.trade_date.as_str(), s.exchange.as_str()))
        .collect();
    ensure!(
        actual == expected && actual.len() == batch.snapshots.len(),
        "missing or duplicate official daily snapshots"
    );

    let prev_by_day: HashMap<TradingDate, TradingDate> = parsed_days.into_iter().collect();
    let mut snapshots: Vec<_> = batch.snapshots.iter().collect();
    snapshots.sort_by_key(|s| (&s.trade_date, &s.exchange));

    let mut changed = false;
    let mut revision_map: HashMap<(ContractSymbol, TradingDate), TradingDate> = HashMap::new();
    for rev in &batch.expiry_revisions {
        let sym = parse_futures_symbol(&rev.symbol)?;
        let listing = parse_flexible_trading_date(&rev.listing_date)?;
        let new_expiry = parse_flexible_trading_date(&rev.expiry_date)?;
        ensure!(
            listing <= new_expiry,
            "invalid expiry revision lifecycle for `{sym}@{listing}` -> {new_expiry}"
        );
        ensure!(
            revision_map
                .insert((sym.clone(), listing), new_expiry)
                .is_none(),
            "duplicate expiry_revisions entry for `{sym}@{listing}`"
        );
        let idx = find_contract_by_identity(&payload, &sym, listing)
            .with_context(|| format!("expiry_revisions unknown contract `{sym}@{listing}`"))?;
        let cid = payload.contracts[idx].id;
        changed |= apply_expiry_revision(&mut payload, cid, new_expiry)?;
    }

    let mut suspensions_by_identity: HashMap<
        (ContractSymbol, TradingDate),
        Vec<SuspensionInterval>,
    > = HashMap::new();
    for raw in &batch.trading_suspensions {
        let sym = parse_futures_symbol(&raw.symbol)?;
        let listing = parse_flexible_trading_date(&raw.listing_date)?;
        let suspended_from = parse_flexible_trading_date(&raw.suspended_from)?;
        let resumed_from = raw
            .resumed_from
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(parse_flexible_trading_date)
            .transpose()?;
        ensure!(
            listing <= suspended_from,
            "trading suspension `{sym}@{listing}` starts ({suspended_from}) before listing_date"
        );
        if let Some(resumed) = resumed_from {
            ensure!(
                suspended_from < resumed,
                "trading suspension `{sym}@{listing}` resumed_from ({resumed}) must be after suspended_from ({suspended_from})"
            );
        }
        let entries = suspensions_by_identity
            .entry((sym.clone(), listing))
            .or_default();
        for existing in entries.iter() {
            let existing_ends_before = existing
                .resumed_from
                .is_some_and(|resumed| resumed <= suspended_from);
            let new_ends_before =
                resumed_from.is_some_and(|resumed| resumed <= existing.suspended_from);
            ensure!(
                existing_ends_before || new_ends_before,
                "overlapping trading_suspensions for `{sym}@{listing}`"
            );
        }
        entries.push(SuspensionInterval {
            suspended_from,
            resumed_from,
        });
    }

    let snapshot_ctx = SnapshotContext {
        prev_by_day: &prev_by_day,
        previous_through: previous,
        closed_weekdays: &closed_weekdays,
        revision_map: &revision_map,
        suspensions_by_identity: &suspensions_by_identity,
    };
    for snapshot in snapshots {
        let obs_td = parse_flexible_trading_date(&snapshot.trade_date)?;
        changed |= apply_snapshot(&mut payload, snapshot, obs_td, &snapshot_ctx)?;
    }

    for (sym, listing) in suspensions_by_identity.keys() {
        ensure!(
            find_contract_by_identity(&payload, sym, *listing).is_some(),
            "trading_suspensions unknown contract `{sym}@{listing}`"
        );
    }

    verify_without_observations_invariant(
        &payload,
        through_td,
        batch.without_observations.as_deref(),
    )?;

    let bytes = if changed {
        payload.generated_at = generated_at;
        recompute_history_bounds(&mut payload)?;
        payload.canonicalize();
        payload
            .validate()
            .context("validate canonical updated archive")?;
        FutureMeta::from_archive(payload.clone()).context("validate updated archive")?;
        payload.encode()?
    } else {
        original
    };
    stage(&payload, &bytes, out, through, changed)
}

/// Append reviewed, disjoint contract histories without rewriting the baseline.
/// This local maintenance operation never collects or publishes data.
///
/// # Errors
/// Rejects a changed baseline, overlapping generations, invalid supplemental history,
/// observations after the checkpoint, or an existing destination.
#[allow(clippy::too_many_lines)]
pub fn extend(
    archive: &Path,
    supplement: &Path,
    expected_sha256: &str,
    checked_through: &str,
    out: &Path,
) -> Result<Value> {
    ensure!(!out.exists(), "output already exists: {}", out.display());
    let original = std::fs::read(archive)?;
    ensure!(
        sha256_hex(&original) == expected_sha256,
        "archive/checkpoint SHA mismatch"
    );
    let mut payload = FeeArchive::decode(&original)?;
    let mut additions = FeeArchive::decode(&std::fs::read(supplement)?)?;
    FutureMeta::from_archive(payload.clone()).context("validate baseline")?;
    FutureMeta::from_archive(additions.clone()).context("validate supplemental archive")?;
    ensure!(
        !additions.contracts.is_empty(),
        "empty supplemental archive"
    );
    let through = parse_flexible_trading_date(checked_through)?;
    validate_supplement(&additions, through)?;

    let mut next_id = payload
        .contracts
        .iter()
        .map(|c| c.id.get())
        .max()
        .unwrap_or(0);
    let mut ids: HashMap<ContractId, ContractId> = HashMap::new();
    for contract in &mut additions.contracts {
        let listing = contract
            .listing_date
            .context("missing supplemental listing")?;
        let expiry = contract
            .expiry_date
            .context("missing supplemental expiry")?;
        ensure!(
            listing <= through && listing <= expiry,
            "supplemental lifecycle outside checkpoint"
        );
        ensure_disjoint_generation(&payload, &contract.symbol, listing, expiry)?;
        next_id = next_id.checked_add(1).context("contract id overflow")?;
        let allocated = ContractId::new(next_id);
        ids.insert(contract.id, allocated);
        contract.id = allocated;
    }
    for fee in &mut additions.fees {
        fee.contract_id = ids[&fee.contract_id];
        fee.open_fee = canonicalize_fee_spec(&fee.open_fee)?;
        fee.close_yesterday_fee = canonicalize_fee_spec(&fee.close_yesterday_fee)?;
        fee.close_today_fee = canonicalize_fee_spec(&fee.close_today_fee)?;
        fee.intraday_open_fee = fee
            .intraday_open_fee
            .as_ref()
            .map(canonicalize_fee_spec)
            .transpose()?;
    }
    for spec in &mut additions.specs {
        spec.contract_id = ids[&spec.contract_id];
    }

    payload.contracts.extend(additions.contracts);
    payload.fees.extend(additions.fees);
    payload.specs.extend(additions.specs);
    let now_nanos = i64::try_from(OffsetDateTime::now_utc().unix_timestamp_nanos())
        .context("timestamp nanoseconds out of range")?;
    payload.generated_at = Timestamp::from_unix_nanos(now_nanos);
    recompute_history_bounds(&mut payload)?;
    payload.canonicalize();
    payload
        .validate()
        .context("validate canonical extended archive")?;
    FutureMeta::from_archive(payload.clone()).context("validate extended archive")?;
    let bytes = payload.encode()?;
    stage(&payload, &bytes, out, checked_through, true)
}

/// Prepend reviewed, earlier historical records strictly before an approved archive's
/// `history_start`, supporting both expired historical contracts (including multi-generation
/// symbols) and cross-boundary surviving contracts.
///
/// # Errors
/// Rejects a changed baseline, empty/invalid supplement, observations on or after
/// `baseline.history_start`, conflicting specifications, missing/mismatched cross-boundary
/// contracts, overlapping historical generations, or an existing destination.
#[allow(clippy::too_many_lines)]
pub fn prepend(
    archive: &Path,
    supplement: &Path,
    expected_sha256: &str,
    checked_through: &str,
    out: &Path,
) -> Result<Value> {
    ensure!(!out.exists(), "output already exists: {}", out.display());
    let original = std::fs::read(archive)?;
    ensure!(
        sha256_hex(&original) == expected_sha256,
        "archive/checkpoint SHA mismatch"
    );
    let _through = parse_flexible_trading_date(checked_through)?;

    let mut payload = FeeArchive::decode(&original)?;
    let additions = FeeArchive::decode(&std::fs::read(supplement)?)?;
    FutureMeta::from_archive(payload.clone()).context("validate baseline")?;
    FutureMeta::from_archive(additions.clone()).context("validate supplemental archive")?;
    ensure!(
        !additions.contracts.is_empty() && !additions.fees.is_empty(),
        "empty supplemental archive"
    );

    let baseline_start = payload.history_start;
    let baseline_start_instant = payload.history_start_instant;
    let baseline_last_fee = payload.last_fee_change_date;
    ensure!(
        additions.history_start < baseline_start,
        "supplemental history_start {} is not before baseline history_start {baseline_start}",
        additions.history_start
    );
    for fee in &additions.fees {
        ensure!(
            fee.trading_date < baseline_start && fee.effective_from < baseline_start_instant,
            "supplemental fee ({}, {}) is not strictly before baseline history_start ({baseline_start}, {baseline_start_instant})",
            fee.trading_date,
            fee.effective_from
        );
    }

    let mut supp_specs_by_id: HashMap<ContractId, Vec<&ContractSpec>> = HashMap::new();
    for spec in &additions.specs {
        supp_specs_by_id
            .entry(spec.contract_id)
            .or_default()
            .push(spec);
    }
    for specs in supp_specs_by_id.values_mut() {
        specs.sort_by_key(|s| (s.trading_date, s.effective_from));
    }

    let mut supp_fees_by_id: HashMap<ContractId, Vec<&ContractFee>> = HashMap::new();
    for fee in &additions.fees {
        supp_fees_by_id
            .entry(fee.contract_id)
            .or_default()
            .push(fee);
    }
    for fees in supp_fees_by_id.values_mut() {
        fees.sort_by_key(|f| (f.trading_date, f.effective_from));
    }

    let mut next_id = payload
        .contracts
        .iter()
        .map(|c| c.id.get())
        .max()
        .unwrap_or(0);
    let mut historical_contracts_added = 0usize;
    let mut cross_boundary_contracts_merged = 0usize;
    let mut coalesced_boundary_fees = 0usize;
    let mut listing_dates_refined = 0usize;
    let mut baseline_last_fee_anchor_count = payload
        .fees
        .iter()
        .filter(|f| f.trading_date == baseline_last_fee)
        .count();

    for contract in &additions.contracts {
        let listing = contract
            .listing_date
            .with_context(|| format!("missing supplemental listing for `{}`", contract.symbol))?;
        let expiry = contract
            .expiry_date
            .with_context(|| format!("missing supplemental expiry for `{}`", contract.symbol))?;
        ensure!(
            listing <= expiry,
            "invalid supplemental lifecycle for `{}`: {listing} > {expiry}",
            contract.symbol
        );
        ensure!(
            listing < baseline_start,
            "supplemental contract `{}@{listing}` starts on/after baseline history_start {baseline_start}",
            contract.symbol
        );

        let supp_specs = supp_specs_by_id
            .get(&contract.id)
            .filter(|s| !s.is_empty())
            .with_context(|| format!("missing supplemental specs for `{}`", contract.symbol))?;
        let supp_fees = supp_fees_by_id
            .get(&contract.id)
            .filter(|f| !f.is_empty())
            .with_context(|| {
                format!(
                    "supplemental contract `{}` has no observed fees",
                    contract.symbol
                )
            })?;

        validate_supplement_contract_fees(contract, listing, expiry, supp_specs, supp_fees)?;

        if expiry < baseline_start {
            // Class A: historical expired contract.
            ensure_disjoint_generation(&payload, &contract.symbol, listing, expiry)?;
            let cap_td = expiry
                .next_day()
                .ok_or_else(|| anyhow::anyhow!("date boundary out of range"))?;
            let cap_inst = exchange_hms_timestamp(expiry, 21, 0, 0)?;
            let first_spec = supp_specs[0];
            let last_spec = supp_specs[supp_specs.len() - 1];
            ensure!(
                first_spec.trading_date >= listing
                    && last_spec.trading_date_to == Some(cap_td)
                    && last_spec.effective_to == Some(cap_inst),
                "incomplete supplemental specifications for `{}`",
                contract.symbol
            );

            next_id = next_id.checked_add(1).context("contract id overflow")?;
            let allocated = ContractId::new(next_id);
            let mut new_contract = contract.clone();
            new_contract.id = allocated;
            payload.contracts.push(new_contract);

            for spec in supp_specs {
                let mut new_spec = (*spec).clone();
                new_spec.contract_id = allocated;
                payload.specs.push(new_spec);
            }
            for fee in supp_fees {
                let mut new_fee = (*fee).clone();
                new_fee.contract_id = allocated;
                canonicalize_contract_fee(&mut new_fee)?;
                payload.fees.push(new_fee);
            }
            historical_contracts_added += 1;
        } else {
            // Class B: cross-boundary surviving contract (listing < baseline_start <= expiry).
            let (base_idx, refined_listing) = if let Some(idx) =
                find_contract_by_identity(&payload, &contract.symbol, listing)
            {
                ensure!(
                    payload.contracts[idx].expiry_date == Some(expiry),
                    "cross-boundary contract `{}@{listing}` expiry mismatch: baseline={:?}, supplement={expiry}",
                    contract.symbol,
                    payload.contracts[idx].expiry_date
                );
                (idx, false)
            } else {
                // When the baseline was built without pre-boundary observations, some
                // long-dated contracts (e.g. 18-month SR/a) recorded a clamped later
                // listing_date (<= baseline_start) while sharing the exact same expiry_date.
                let matches: Vec<usize> = payload
                    .contracts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| {
                        (c.symbol == contract.symbol
                            && c.expiry_date == Some(expiry)
                            && c.listing_date
                                .is_some_and(|bl| listing < bl && bl <= baseline_start))
                        .then_some(i)
                    })
                    .collect();
                ensure!(
                    matches.len() == 1,
                    "cross-boundary contract `{}@{listing}` (expiry {expiry}) not uniquely matched in baseline (matches={})",
                    contract.symbol,
                    matches.len()
                );
                let idx = matches[0];
                // Verify leftward listing_date extension does not overlap any sibling generation.
                for (other_idx, other) in payload.contracts.iter().enumerate() {
                    if other_idx != idx && other.symbol == contract.symbol {
                        let (Some(ol), Some(oe)) = (other.listing_date, other.expiry_date) else {
                            bail!(
                                "cannot refine listing_date for unbounded multi-generation symbol `{}`",
                                contract.symbol
                            );
                        };
                        ensure!(
                            oe < listing || expiry < ol,
                            "refined listing_date {listing} for `{}` overlaps sibling generation {ol}..={oe}",
                            contract.symbol
                        );
                    }
                }
                payload.contracts[idx].listing_date = Some(listing);
                (idx, true)
            };
            if refined_listing {
                listing_dates_refined += 1;
            }
            let cid = payload.contracts[base_idx].id;

            merge_cross_boundary_specs(
                &mut payload.specs,
                cid,
                &contract.symbol,
                supp_specs,
                baseline_start,
                baseline_start_instant,
            )?;

            let coalesced = merge_cross_boundary_fees(
                &mut payload.fees,
                cid,
                &contract.symbol,
                supp_fees,
                baseline_start,
                baseline_start_instant,
                baseline_last_fee,
                &mut baseline_last_fee_anchor_count,
            )?;
            if coalesced {
                coalesced_boundary_fees += 1;
            }
            cross_boundary_contracts_merged += 1;
        }
    }

    recompute_history_bounds(&mut payload)?;
    ensure!(
        payload.last_fee_change_date == baseline_last_fee,
        "prepend altered last_fee_change_date: expected {baseline_last_fee}, got {}",
        payload.last_fee_change_date
    );
    ensure!(
        payload.history_start == additions.history_start,
        "prepend history_start mismatch: expected {}, got {}",
        additions.history_start,
        payload.history_start
    );

    let now_nanos = i64::try_from(OffsetDateTime::now_utc().unix_timestamp_nanos())
        .context("timestamp nanoseconds out of range")?;
    payload.generated_at = Timestamp::from_unix_nanos(now_nanos);
    payload.canonicalize();
    payload
        .validate()
        .context("validate canonical prepended archive")?;
    FutureMeta::from_archive(payload.clone()).context("validate prepended archive")?;
    let bytes = payload.encode()?;

    let mut report = stage(&payload, &bytes, out, checked_through, true)?;
    if let Some(obj) = report.as_object_mut() {
        obj.insert(
            "historical_contracts_added".to_owned(),
            json!(historical_contracts_added),
        );
        obj.insert(
            "cross_boundary_contracts_merged".to_owned(),
            json!(cross_boundary_contracts_merged),
        );
        obj.insert(
            "coalesced_boundary_fees".to_owned(),
            json!(coalesced_boundary_fees),
        );
        obj.insert(
            "listing_dates_refined".to_owned(),
            json!(listing_dates_refined),
        );
    }
    std::fs::write(
        out.join("update-report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(report)
}

fn canonicalize_contract_fee(fee: &mut ContractFee) -> Result<()> {
    fee.buy_margin_percent = canonicalize_margin(fee.buy_margin_percent);
    fee.sell_margin_percent = canonicalize_margin(fee.sell_margin_percent);
    fee.open_fee = canonicalize_fee_spec(&fee.open_fee)?;
    fee.close_yesterday_fee = canonicalize_fee_spec(&fee.close_yesterday_fee)?;
    fee.close_today_fee = canonicalize_fee_spec(&fee.close_today_fee)?;
    fee.intraday_open_fee = fee
        .intraday_open_fee
        .as_ref()
        .map(canonicalize_fee_spec)
        .transpose()?;
    Ok(())
}

fn validate_supplement_contract_fees(
    contract: &Contract,
    listing: TradingDate,
    expiry: TradingDate,
    supp_specs: &[&ContractSpec],
    supp_fees: &[&ContractFee],
) -> Result<()> {
    for fee in supp_fees {
        let spec = supp_specs
            .iter()
            .find(|s| {
                s.trading_date <= fee.trading_date
                    && s.effective_from <= fee.effective_from
                    && s.effective_to.is_none_or(|e| fee.effective_from < e)
            })
            .with_context(|| {
                format!(
                    "supplemental fee for `{}` on {} lacks matching spec",
                    contract.symbol, fee.trading_date
                )
            })?;
        let row = AllowedRow {
            symbol: contract.symbol.as_str().to_owned(),
            listing_date: Some(listing.to_string()),
            expiry_date: Some(expiry.to_string()),
            lot_size: spec.lot_size,
            tick_size: spec.tick_size,
            buy_margin_percent: fee.buy_margin_percent,
            sell_margin_percent: fee.sell_margin_percent,
            open_fee: fee.open_fee.clone(),
            close_yesterday_fee: fee.close_yesterday_fee.clone(),
            close_today_fee: fee.close_today_fee.clone(),
            intraday_open_fee: fee.intraday_open_fee.clone(),
            trading_status: fee.trading_status,
            is_main_contract: false,
            source_updated_at: None,
        };
        validate(
            &row,
            contract.symbol.exchange().as_ref(),
            &fee.trading_date.to_string(),
        )?;
    }
    Ok(())
}

fn intervals_overlap_before_date(
    a_start: TradingDate,
    a_end: Option<TradingDate>,
    b_start: TradingDate,
    b_end: Option<TradingDate>,
    bound: TradingDate,
) -> bool {
    let a_hi = a_end.map_or(bound, |e| e.min(bound));
    let b_hi = b_end.map_or(bound, |e| e.min(bound));
    if a_start >= a_hi || b_start >= b_hi {
        return false;
    }
    a_start < b_hi && b_start < a_hi
}

fn intervals_overlap_before_instant(
    a_start: Timestamp,
    a_end: Option<Timestamp>,
    b_start: Timestamp,
    b_end: Option<Timestamp>,
    bound: Timestamp,
) -> bool {
    let a_hi = a_end.map_or(bound, |e| e.min(bound));
    let b_hi = b_end.map_or(bound, |e| e.min(bound));
    if a_start >= a_hi || b_start >= b_hi {
        return false;
    }
    a_start < b_hi && b_start < a_hi
}

fn merge_cross_boundary_specs(
    payload_specs: &mut Vec<ContractSpec>,
    cid: ContractId,
    symbol: &ContractSymbol,
    supp_specs: &[&ContractSpec],
    baseline_start: TradingDate,
    baseline_start_instant: Timestamp,
) -> Result<()> {
    let mut base_indices: Vec<usize> = payload_specs
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.contract_id == cid).then_some(i))
        .collect();
    ensure!(
        !base_indices.is_empty(),
        "cross-boundary contract `{symbol}` has no specs in baseline"
    );
    base_indices.sort_by_key(|&i| {
        (
            payload_specs[i].trading_date,
            payload_specs[i].effective_from,
        )
    });

    // Verify every overlapping interval strictly before baseline_start has identical (lot_size, tick_size).
    for &s in supp_specs {
        for &bi in &base_indices {
            let b = &payload_specs[bi];
            let date_overlap = intervals_overlap_before_date(
                s.trading_date,
                s.trading_date_to,
                b.trading_date,
                b.trading_date_to,
                baseline_start,
            );
            let inst_overlap = intervals_overlap_before_instant(
                s.effective_from,
                s.effective_to,
                b.effective_from,
                b.effective_to,
                baseline_start_instant,
            );
            if date_overlap || inst_overlap {
                ensure!(
                    s.lot_size == b.lot_size && s.tick_size == b.tick_size,
                    "conflicting specification for cross-boundary contract `{symbol}` before {baseline_start}: baseline=({}, {}), supplement=({}, {})",
                    b.lot_size,
                    b.tick_size,
                    s.lot_size,
                    s.tick_size
                );
            }
        }
    }

    let first_base_idx = base_indices[0];
    let b0_td = payload_specs[first_base_idx].trading_date;
    let b0_inst = payload_specs[first_base_idx].effective_from;

    let mut pre_specs: Vec<ContractSpec> = Vec::new();
    for &s in supp_specs {
        if s.trading_date < b0_td || s.effective_from < b0_inst {
            ensure!(
                s.trading_date < b0_td && s.effective_from < b0_inst,
                "misaligned supplemental spec boundary for cross-boundary contract `{symbol}`"
            );
            let mut cloned = s.clone();
            cloned.contract_id = cid;
            pre_specs.push(cloned);
        }
    }

    if let Some(last_pre) = pre_specs.last_mut() {
        ensure!(
            last_pre.trading_date_to.is_none_or(|dt| dt >= b0_td)
                && last_pre.effective_to.is_none_or(|et| et >= b0_inst),
            "supplemental specs for cross-boundary contract `{symbol}` leave a gap before baseline spec ({b0_td}, {b0_inst})"
        );
        last_pre.trading_date_to = Some(b0_td);
        last_pre.effective_to = Some(b0_inst);

        if last_pre.lot_size == payload_specs[first_base_idx].lot_size
            && last_pre.tick_size == payload_specs[first_base_idx].tick_size
        {
            let coalesced_td = last_pre.trading_date;
            let coalesced_inst = last_pre.effective_from;
            payload_specs[first_base_idx].trading_date = coalesced_td;
            payload_specs[first_base_idx].effective_from = coalesced_inst;
            pre_specs.pop();
        }
        payload_specs.extend(pre_specs);
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn merge_cross_boundary_fees(
    payload_fees: &mut Vec<ContractFee>,
    cid: ContractId,
    symbol: &ContractSymbol,
    supp_fees: &[&ContractFee],
    baseline_start: TradingDate,
    baseline_start_instant: Timestamp,
    baseline_last_fee: TradingDate,
    baseline_last_fee_anchor_count: &mut usize,
) -> Result<bool> {
    let base_first_idx = payload_fees
        .iter()
        .enumerate()
        .filter(|(_, f)| f.contract_id == cid)
        .min_by_key(|(_, f)| (f.trading_date, f.effective_from))
        .map(|(i, _)| i)
        .with_context(|| format!("cross-boundary contract `{symbol}` has no fees in baseline"))?;

    let mut canonical_supp: Vec<ContractFee> = Vec::with_capacity(supp_fees.len());
    for &f in supp_fees {
        let mut cloned = f.clone();
        cloned.contract_id = cid;
        canonicalize_contract_fee(&mut cloned)?;
        canonical_supp.push(cloned);
    }

    let base_first_td = payload_fees[base_first_idx].trading_date;
    let base_first_inst = payload_fees[base_first_idx].effective_from;
    let last_supp = canonical_supp
        .last()
        .context("empty supplemental fees for cross-boundary contract")?;
    ensure!(
        last_supp.trading_date < base_first_td && last_supp.effective_from < base_first_inst,
        "supplemental fee ({}, {}) for cross-boundary contract `{symbol}` does not precede baseline first fee ({base_first_td}, {base_first_inst})",
        last_supp.trading_date,
        last_supp.effective_from
    );

    // Only treat the boundary as contiguous when the baseline contract starts at
    // `baseline_start` and the supplement's final version reaches or passes that
    // seam on BOTH trading-date and instant axes. Any earlier end bound is an
    // explicit pre-boundary gap, and any `base_first_td > baseline_start` has a
    // baseline-defined post-start gap that must never be filled.
    let starts_at_baseline = base_first_td == baseline_start;
    let reaches_td = last_supp
        .trading_date_to
        .is_none_or(|td| td >= base_first_td);
    let reaches_inst = last_supp
        .effective_to
        .is_none_or(|inst| inst >= base_first_inst);
    let contiguous_with_baseline = starts_at_baseline && reaches_td && reaches_inst;
    let preserves_last_fee_anchor =
        base_first_td != baseline_last_fee || *baseline_last_fee_anchor_count > 1;

    if contiguous_with_baseline
        && preserves_last_fee_anchor
        && equal_fee_state(last_supp, &payload_fees[base_first_idx])?
    {
        if base_first_td == baseline_last_fee {
            *baseline_last_fee_anchor_count -= 1;
        }
        let new_td = last_supp.trading_date;
        let new_inst = last_supp.effective_from;
        payload_fees[base_first_idx].trading_date = new_td;
        payload_fees[base_first_idx].effective_from = new_inst;
        canonical_supp.pop();
        payload_fees.extend(canonical_supp);
        Ok(true)
    } else {
        // Truncate only downward so explicit gaps on either axis are preserved and
        // supplemental history never extends into `>= baseline_start` gaps.
        let (cap_td, cap_inst) = if starts_at_baseline {
            (base_first_td, base_first_inst)
        } else {
            (baseline_start, baseline_start_instant)
        };
        let last_mut = canonical_supp
            .last_mut()
            .context("empty supplemental fees for cross-boundary contract")?;
        let new_td_to = last_mut.trading_date_to.map_or(cap_td, |td| td.min(cap_td));
        let new_eff_to = last_mut
            .effective_to
            .map_or(cap_inst, |inst| inst.min(cap_inst));
        ensure!(
            last_mut.trading_date < new_td_to && last_mut.effective_from < new_eff_to,
            "capped supplemental fee end ({new_td_to}, {new_eff_to}) invalid for `{symbol}`"
        );
        last_mut.trading_date_to = Some(new_td_to);
        last_mut.effective_to = Some(new_eff_to);
        payload_fees.extend(canonical_supp);
        Ok(false)
    }
}

fn equal_fee_state(left: &ContractFee, right: &ContractFee) -> Result<bool> {
    Ok(equal_canonical_fee(&left.open_fee, &right.open_fee)?
        && equal_canonical_fee(&left.close_yesterday_fee, &right.close_yesterday_fee)?
        && equal_canonical_fee(&left.close_today_fee, &right.close_today_fee)?
        && match (&left.intraday_open_fee, &right.intraday_open_fee) {
            (None, None) => true,
            (Some(a), Some(b)) => equal_canonical_fee(a, b)?,
            _ => false,
        }
        && canonicalize_margin(left.buy_margin_percent)
            == canonicalize_margin(right.buy_margin_percent)
        && canonicalize_margin(left.sell_margin_percent)
            == canonicalize_margin(right.sell_margin_percent)
        && left.trading_status == right.trading_status)
}

fn ensure_disjoint_generation(
    archive: &FeeArchive,
    symbol: &ContractSymbol,
    listing: TradingDate,
    expiry: TradingDate,
) -> Result<()> {
    for existing in archive.contracts.iter().filter(|c| c.symbol == *symbol) {
        let (Some(el), Some(ee)) = (existing.listing_date, existing.expiry_date) else {
            bail!("supplement overlaps existing contract: {symbol}");
        };
        if !(ee < listing || expiry < el) {
            bail!("supplement overlaps existing contract: {symbol}");
        }
    }
    Ok(())
}

fn validate_supplement(archive: &FeeArchive, through: TradingDate) -> Result<()> {
    let mut specs_by_id: HashMap<ContractId, Vec<&ContractSpec>> = HashMap::new();
    for spec in &archive.specs {
        specs_by_id.entry(spec.contract_id).or_default().push(spec);
    }
    for contract in &archive.contracts {
        let listing = contract.listing_date.context("missing listing")?;
        let expiry = contract.expiry_date.context("missing expiry")?;
        ensure!(
            listing <= through && listing <= expiry,
            "supplemental lifecycle outside checkpoint"
        );
        let cap_td = expiry
            .next_day()
            .ok_or_else(|| anyhow::anyhow!("date boundary out of range"))?;
        let cap_inst = exchange_hms_timestamp(expiry, 21, 0, 0)?;

        let specs = specs_by_id
            .get(&contract.id)
            .context("incomplete supplemental specifications")?;
        let first_spec = specs.first().context("missing supplemental spec")?;
        let last_spec = specs.last().context("missing supplemental spec")?;
        ensure!(
            first_spec.trading_date >= listing
                && last_spec.trading_date_to == Some(cap_td)
                && last_spec.effective_to == Some(cap_inst),
            "incomplete supplemental specifications"
        );

        let mut fee_count = 0usize;
        for fee in archive.fees.iter().filter(|v| v.contract_id == contract.id) {
            ensure!(
                fee.trading_date <= through,
                "supplemental fee after checkpoint"
            );
            let spec = specs
                .iter()
                .find(|s| {
                    s.trading_date <= fee.trading_date
                        && s.effective_from <= fee.effective_from
                        && s.effective_to.is_none_or(|e| fee.effective_from < e)
                })
                .context("supplemental fee lacks matching spec")?;
            let row = AllowedRow {
                symbol: contract.symbol.as_str().to_owned(),
                listing_date: Some(listing.to_string()),
                expiry_date: Some(expiry.to_string()),
                lot_size: spec.lot_size,
                tick_size: spec.tick_size,
                buy_margin_percent: fee.buy_margin_percent,
                sell_margin_percent: fee.sell_margin_percent,
                open_fee: fee.open_fee.clone(),
                close_yesterday_fee: fee.close_yesterday_fee.clone(),
                close_today_fee: fee.close_today_fee.clone(),
                intraday_open_fee: fee.intraday_open_fee.clone(),
                trading_status: fee.trading_status,
                is_main_contract: false,
                source_updated_at: None,
            };
            validate(
                &row,
                contract.symbol.exchange().as_ref(),
                &fee.trading_date.to_string(),
            )?;
            fee_count += 1;
        }
        ensure!(fee_count > 0, "supplemental contract has no observed fees");
    }
    Ok(())
}

fn recompute_history_bounds(payload: &mut FeeArchive) -> Result<()> {
    let min_fee_td = payload
        .fees
        .iter()
        .map(|f| f.trading_date)
        .min()
        .context("no fee history")?;
    let max_fee_td = payload
        .fees
        .iter()
        .map(|f| f.trading_date)
        .max()
        .context("no fee history")?;
    let mut hs_inst = exchange_hms_timestamp(min_fee_td, 0, 0, 0)?;
    for f in &payload.fees {
        if f.trading_date == min_fee_td && f.effective_from < hs_inst {
            hs_inst = f.effective_from;
        }
    }
    for s in &payload.specs {
        if s.trading_date == min_fee_td && s.effective_from < hs_inst {
            hs_inst = s.effective_from;
        }
    }
    payload.history_start = min_fee_td;
    payload.last_fee_change_date = max_fee_td;
    payload.history_start_instant = hs_inst;
    Ok(())
}

fn stage(
    payload: &FeeArchive,
    bytes: &[u8],
    out: &Path,
    through: &str,
    changed: bool,
) -> Result<Value> {
    let manifest = daemon_manifest(payload, bytes)?;
    let report = json!({
        "changed": changed,
        "checked_through": through,
        "sha256": manifest.sha256,
        "contracts": payload.contracts.len(),
        "specification_versions": payload.specs.len(),
        "fee_versions": payload.fees.len(),
    });
    std::fs::create_dir_all(out)?;
    std::fs::write(out.join("latest.fmeta.zst"), bytes)?;
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    std::fs::write(
        out.join("update-report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(report)
}

fn validate(row: &AllowedRow, exchange: &str, observed: &str) -> Result<()> {
    let parsed = parse_futures_symbol(&row.symbol)?;
    ensure!(
        parsed.exchange().to_string() == exchange,
        "invalid exchange/symbol: {}",
        row.symbol
    );
    let listing = parse_flexible_trading_date(
        row.listing_date
            .as_deref()
            .context("missing listing date")?,
    )?;
    let expiry =
        parse_flexible_trading_date(row.expiry_date.as_deref().context("missing expiry date")?)?;
    let obs_td = parse_flexible_trading_date(observed)?;
    ensure!(
        listing <= obs_td && obs_td <= expiry,
        "observation outside official lifecycle: {} {observed}",
        row.symbol
    );
    ensure!(
        row.lot_size.is_finite()
            && row.lot_size > 0.0
            && row.tick_size.is_finite()
            && row.tick_size > 0.0,
        "invalid specification"
    );
    for margin in [row.buy_margin_percent, row.sell_margin_percent] {
        ensure!(
            margin.is_some_and(|v| {
                v.is_finite() && (0.0..=100.0).contains(&v) && !(v == 0.0 && v.is_sign_negative())
            }),
            "missing/invalid official margin"
        );
    }
    for fee in [
        &row.open_fee,
        &row.close_yesterday_fee,
        &row.close_today_fee,
    ]
    .into_iter()
    .chain(row.intraday_open_fee.iter())
    {
        let canonical = canonicalize_fee_spec(fee)?;
        ensure!(
            !matches!(canonical, FeeSpec::Unknown { .. }),
            "missing/invalid official fee"
        );
    }
    Ok(())
}

fn equal_canonical_fee(left: &FeeSpec, right: &FeeSpec) -> Result<bool> {
    let l = canonicalize_fee_spec(left)?;
    let r = canonicalize_fee_spec(right)?;
    Ok(l == r)
}

fn canonicalize_margin(v: Option<f64>) -> Option<f64> {
    v.map(|x| if x == 0.0 { 0.0 } else { x })
}

fn equal_state(current: &ContractFee, row: &AllowedRow) -> Result<bool> {
    Ok(equal_canonical_fee(&current.open_fee, &row.open_fee)?
        && equal_canonical_fee(&current.close_yesterday_fee, &row.close_yesterday_fee)?
        && equal_canonical_fee(&current.close_today_fee, &row.close_today_fee)?
        && match (&current.intraday_open_fee, &row.intraday_open_fee) {
            (None, None) => true,
            (Some(a), Some(b)) => equal_canonical_fee(a, b)?,
            _ => false,
        }
        && canonicalize_margin(current.buy_margin_percent)
            == canonicalize_margin(row.buy_margin_percent)
        && canonicalize_margin(current.sell_margin_percent)
            == canonicalize_margin(row.sell_margin_percent)
        && current.trading_status == row.trading_status)
}

fn find_contract_by_identity(
    archive: &FeeArchive,
    symbol: &ContractSymbol,
    listing_date: TradingDate,
) -> Option<usize> {
    for (idx, c) in archive.contracts.iter().enumerate() {
        if c.symbol == *symbol && c.listing_date == Some(listing_date) {
            return Some(idx);
        }
    }
    None
}

fn effective_from_for_date(
    target_td: TradingDate,
    prev_td_opt: Option<TradingDate>,
    closed_weekdays: &HashSet<TradingDate>,
) -> Result<Timestamp> {
    let prev_td = if let Some(p) = prev_td_opt {
        p
    } else {
        let mut d = weekday_neighbor_prev(target_td)?;
        while closed_weekdays.contains(&d) {
            d = weekday_neighbor_prev(d)?;
        }
        d
    };
    if weekday_neighbor_next(prev_td)? == target_td
        && weekdays_between(prev_td, target_td)?.is_empty()
    {
        exchange_hms_timestamp(prev_td, 21, 0, 0)
    } else {
        exchange_hms_timestamp(target_td, 0, 0, 0)
    }
}

fn parse_and_validate_spec_boundary(
    spec_effective_at: Option<&str>,
    spec_trade_date: Option<&str>,
    observed_td: TradingDate,
    prev_by_day: &HashMap<TradingDate, TradingDate>,
    closed_weekdays: &HashSet<TradingDate>,
) -> Result<(TradingDate, Timestamp)> {
    let explicit_td = spec_trade_date
        .map(parse_flexible_trading_date)
        .transpose()?;
    if let Some(raw_ts) = spec_effective_at {
        let inst = Timestamp::parse(raw_ts)?;
        let (inst_date, hour, minute, second) = timestamp_exchange_hms(inst)?;
        match (hour, minute, second) {
            (0, 0, 0) => {
                if let Some(td) = explicit_td {
                    ensure!(
                        td == inst_date,
                        "spec_trade_date `{td}` disagrees with midnight instant `{raw_ts}`"
                    );
                }
                Ok((inst_date, inst))
            }
            (21, 0, 0) => {
                let next_wd = weekday_neighbor_next(inst_date)?;
                if let Some(td) = explicit_td {
                    ensure!(
                        td == next_wd,
                        "spec_trade_date `{td}` disagrees with 21:00 boundary `{raw_ts}` (expected {next_wd})"
                    );
                }
                if !closed_weekdays.is_empty() {
                    ensure!(
                        !closed_weekdays.contains(&inst_date)
                            && !closed_weekdays.contains(&next_wd),
                        "21:00 spec boundary `{raw_ts}` touches closed weekday"
                    );
                }
                Ok((next_wd, inst))
            }
            _ => bail!("intra-day specification instant rejected under Schema 5: `{raw_ts}`"),
        }
    } else {
        let spec_td = explicit_td.unwrap_or(observed_td);
        let eff_from =
            effective_from_for_date(spec_td, prev_by_day.get(&spec_td).copied(), closed_weekdays)?;
        Ok((spec_td, eff_from))
    }
}

fn apply_expiry_revision(
    payload: &mut FeeArchive,
    cid: ContractId,
    new_expiry: TradingDate,
) -> Result<bool> {
    let contract_idx = payload
        .contracts
        .iter()
        .position(|c| c.id == cid)
        .context("missing contract for expiry revision")?;
    let old_expiry_opt = payload.contracts[contract_idx].expiry_date;
    if old_expiry_opt == Some(new_expiry) {
        return Ok(false);
    }
    if let Some(listing) = payload.contracts[contract_idx].listing_date {
        ensure!(
            listing <= new_expiry,
            "expiry revision violates contract lifecycle: {listing} > {new_expiry}"
        );
    }
    let old_cap = old_expiry_opt
        .map(|e| {
            Ok::<_, anyhow::Error>((
                e.next_day()
                    .ok_or_else(|| anyhow::anyhow!("date boundary out of range"))?,
                exchange_hms_timestamp(e, 21, 0, 0)?,
            ))
        })
        .transpose()?;
    let new_cap_td = new_expiry
        .next_day()
        .ok_or_else(|| anyhow::anyhow!("date boundary out of range"))?;
    let new_cap_inst = exchange_hms_timestamp(new_expiry, 21, 0, 0)?;

    // Check disjointness with any sibling generation if extending later
    let sym = payload.contracts[contract_idx].symbol.clone();
    let listing_opt = payload.contracts[contract_idx].listing_date;
    for other in &payload.contracts {
        if other.id != cid && other.symbol == sym {
            let (Some(l), Some(ol), Some(oe)) =
                (listing_opt, other.listing_date, other.expiry_date)
            else {
                bail!("expiry revision touches unbounded multi-generation symbol `{sym}`");
            };
            ensure!(
                new_expiry < ol || oe < l,
                "expiry revision for `{sym}` causes overlapping generation lifecycle"
            );
        }
    }

    payload.contracts[contract_idx].expiry_date = Some(new_expiry);

    for spec in payload.specs.iter_mut().filter(|s| s.contract_id == cid) {
        let should_move = match old_cap {
            Some((ot, oi)) => spec.trading_date_to == Some(ot) && spec.effective_to == Some(oi),
            None => spec.trading_date_to.is_none() && spec.effective_to.is_none(),
        };
        if should_move {
            ensure!(
                spec.trading_date < new_cap_td && spec.effective_from < new_cap_inst,
                "expiry revision violates version range (#8) on spec for `{sym}`"
            );
            spec.trading_date_to = Some(new_cap_td);
            spec.effective_to = Some(new_cap_inst);
        } else if let (Some(dt), Some(et)) = (spec.trading_date_to, spec.effective_to) {
            ensure!(
                dt <= new_cap_td
                    && et <= new_cap_inst
                    && (dt == new_cap_td) == (et == new_cap_inst),
                "expiry revision puts spec outside revised lifecycle (#12) for `{sym}`"
            );
        }
    }

    for fee in payload.fees.iter_mut().filter(|f| f.contract_id == cid) {
        let should_move = match old_cap {
            Some((ot, oi)) => fee.trading_date_to == Some(ot) && fee.effective_to == Some(oi),
            None => fee.trading_date_to.is_none() && fee.effective_to.is_none(),
        };
        if should_move {
            ensure!(
                fee.trading_date < new_cap_td && fee.effective_from < new_cap_inst,
                "expiry revision violates version range (#8) on fee for `{sym}`"
            );
            fee.trading_date_to = Some(new_cap_td);
            fee.effective_to = Some(new_cap_inst);
        } else if let (Some(dt), Some(et)) = (fee.trading_date_to, fee.effective_to) {
            ensure!(
                dt <= new_cap_td
                    && et <= new_cap_inst
                    && (dt == new_cap_td) == (et == new_cap_inst),
                "expiry revision puts fee outside revised lifecycle (#12) for `{sym}`"
            );
        }
    }

    // Ensure every revised fee remains covered on both date & instant axes by a spec of `cid` (#10).
    let contract_specs: Vec<&ContractSpec> = payload
        .specs
        .iter()
        .filter(|s| s.contract_id == cid)
        .collect();
    for fee in payload.fees.iter().filter(|f| f.contract_id == cid) {
        ensure_fee_covered_by_specs(fee, &contract_specs)?;
    }

    Ok(true)
}

fn ensure_fee_covered_by_specs(fee: &ContractFee, specs: &[&ContractSpec]) -> Result<()> {
    let mut covered_days = false;
    let mut day_cursor = fee.trading_date;
    let target_day_end = fee.trading_date_to;
    for s in specs {
        if let Some(end_s) = s.trading_date_to {
            if s.trading_date <= day_cursor && day_cursor < end_s {
                day_cursor = end_s;
                if target_day_end.is_some_and(|te| day_cursor >= te) {
                    covered_days = true;
                    break;
                }
            }
        } else if s.trading_date <= day_cursor {
            covered_days = true;
            break;
        }
    }
    ensure!(
        covered_days,
        "expiry revision violates date-axis spec coverage (#10) for contract {}",
        fee.contract_id
    );

    let mut covered_insts = false;
    let mut inst_cursor = fee.effective_from;
    let target_inst_end = fee.effective_to;
    for s in specs {
        if let Some(end_s) = s.effective_to {
            if s.effective_from <= inst_cursor && inst_cursor < end_s {
                inst_cursor = end_s;
                if target_inst_end.is_some_and(|te| inst_cursor >= te) {
                    covered_insts = true;
                    break;
                }
            }
        } else if s.effective_from <= inst_cursor {
            covered_insts = true;
            break;
        }
    }
    ensure!(
        covered_insts,
        "expiry revision violates instant-axis spec coverage (#10) for contract {}",
        fee.contract_id
    );
    Ok(())
}

fn verify_without_observations_invariant(
    payload: &FeeArchive,
    through_td: TradingDate,
    declared_opt: Option<&[String]>,
) -> Result<()> {
    let fee_cids: HashSet<ContractId> = payload.fees.iter().map(|f| f.contract_id).collect();
    let mut actual_feeless = BTreeSet::new();
    for c in &payload.contracts {
        if !fee_cids.contains(&c.id) {
            let listing = c.listing_date.with_context(|| {
                format!(
                    "feeless contract {} `{}` lacks listing_date",
                    c.id, c.symbol
                )
            })?;
            ensure!(
                listing > through_td,
                "contract {} `{}` listed on/before checkpoint {through_td} has no fees",
                c.id,
                c.symbol
            );
            actual_feeless.insert(format!("{}@{listing}", c.symbol));
        }
    }

    let mut expected_feeless = BTreeSet::new();
    if let Some(declared) = declared_opt {
        for key in declared {
            let (sym_raw, date_raw) = key
                .split_once('@')
                .with_context(|| format!("invalid without_observations key `{key}`"))?;
            let sym = parse_futures_symbol(sym_raw)?;
            let listing = TradingDate::parse(date_raw)?;
            let canonical = format!("{sym}@{listing}");
            ensure!(
                expected_feeless.insert(canonical),
                "duplicate without_observations key `{key}`"
            );
        }
    }

    ensure!(
        actual_feeless == expected_feeless,
        "without_observations mismatch: archive feeless={actual_feeless:?}, batch declared={expected_feeless:?}"
    );
    Ok(())
}

fn active_suspension_for(
    suspensions_by_identity: &HashMap<(ContractSymbol, TradingDate), Vec<SuspensionInterval>>,
    sym: &ContractSymbol,
    listing: TradingDate,
    obs_td: TradingDate,
) -> Option<SuspensionInterval> {
    suspensions_by_identity
        .get(&(sym.clone(), listing))
        .and_then(|list| {
            list.iter()
                .copied()
                .find(|interval| interval.is_active_on(obs_td))
        })
}

#[allow(clippy::too_many_lines)]
fn apply_snapshot(
    archive: &mut FeeArchive,
    snapshot: &Snapshot,
    obs_td: TradingDate,
    ctx: &SnapshotContext<'_>,
) -> Result<bool> {
    let prev_td = *ctx
        .prev_by_day
        .get(&obs_td)
        .context("snapshot trade_date missing from batch trading_days")?;
    let mut parsed_rows = Vec::with_capacity(snapshot.rows.len());
    let mut seen_identities = HashSet::with_capacity(snapshot.rows.len());
    for parameter in &snapshot.rows {
        let row = &parameter.row;
        validate(row, &snapshot.exchange, &snapshot.trade_date)?;
        let sym = parse_futures_symbol(&row.symbol)?;
        let listing =
            parse_flexible_trading_date(row.listing_date.as_deref().context("missing listing")?)?;
        let expiry =
            parse_flexible_trading_date(row.expiry_date.as_deref().context("missing expiry")?)?;
        ensure!(
            seen_identities.insert((sym.clone(), listing)),
            "duplicate identity row `{sym}@{listing}` in {} snapshot {}",
            snapshot.exchange,
            snapshot.trade_date
        );
        if let Some(susp) =
            active_suspension_for(ctx.suspensions_by_identity, &sym, listing, obs_td)
        {
            bail!(
                "observed contract `{sym}@{listing}` on {} during declared trading suspension (suspended_from={})",
                snapshot.trade_date,
                susp.suspended_from
            );
        }
        if let Some(&rev_exp) = ctx.revision_map.get(&(sym.clone(), listing)) {
            ensure!(
                rev_exp == expiry,
                "snapshot row expiry `{expiry}` disagrees with expiry_revisions `{rev_exp}` for `{sym}@{listing}`"
            );
        }
        parsed_rows.push((parameter, sym, listing, expiry));
    }
    ensure!(!parsed_rows.is_empty(), "empty parameter rows");

    let mut missing_contracts: Vec<(ContractSymbol, TradingDate)> = Vec::new();
    let mut suspended_to_close: Vec<(ContractId, ContractSymbol, TradingDate, SuspensionInterval)> =
        Vec::new();
    for contract in &archive.contracts {
        if contract.symbol.exchange().to_string() == snapshot.exchange
            && let Some(listing) = contract.listing_date
            && contract.expiry_date.is_some()
            && contract.is_active_on(obs_td)
            && !seen_identities.contains(&(contract.symbol.clone(), listing))
        {
            if let Some(susp) = active_suspension_for(
                ctx.suspensions_by_identity,
                &contract.symbol,
                listing,
                obs_td,
            ) {
                suspended_to_close.push((contract.id, contract.symbol.clone(), listing, susp));
            } else {
                missing_contracts.push((contract.symbol.clone(), listing));
            }
        }
    }
    if !missing_contracts.is_empty() {
        missing_contracts.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()).then(a.1.cmp(&b.1)));
        if missing_contracts.len() == 1 {
            let (sym, listing) = &missing_contracts[0];
            bail!(
                "missing active contract: {sym}@{listing} on {}",
                snapshot.trade_date
            );
        }
        let products: BTreeSet<String> = missing_contracts
            .iter()
            .map(|(sym, _)| sym.product().to_string())
            .collect();
        let preview_limit = 24;
        let preview: Vec<String> = missing_contracts
            .iter()
            .take(preview_limit)
            .map(|(sym, listing)| format!("{sym}@{listing}"))
            .collect();
        let suffix = if missing_contracts.len() > preview_limit {
            format!(", ... (+{} more)", missing_contracts.len() - preview_limit)
        } else {
            String::new()
        };
        bail!(
            "missing active contract(s) on {} ({} total across {}): {}{}",
            snapshot.trade_date,
            missing_contracts.len(),
            products.into_iter().collect::<Vec<_>>().join(", "),
            preview.join(", "),
            suffix
        );
    }

    let mut changed = false;
    let obs_fee_eff_from = effective_from_for_date(obs_td, Some(prev_td), ctx.closed_weekdays)?;
    for (cid, sym, listing, susp) in suspended_to_close {
        let latest_idx = archive
            .fees
            .iter()
            .rposition(|v| v.contract_id == cid)
            .with_context(|| {
                format!(
                    "cannot suspend contract `{sym}@{listing}` on {} without prior fee observations",
                    snapshot.trade_date
                )
            })?;
        let prior = &mut archive.fees[latest_idx];
        let already_closed = prior.trading_date_to.is_some_and(|dt| dt <= obs_td)
            && prior.effective_to.is_some_and(|et| et <= obs_fee_eff_from);
        if already_closed {
            if let Some(dt) = prior.trading_date_to
                && dt > susp.suspended_from
            {
                let mut cursor = susp.suspended_from;
                while cursor < dt {
                    let wd = td_to_time_date(cursor)?.weekday();
                    let is_weekend = matches!(wd, time::Weekday::Saturday | time::Weekday::Sunday);
                    let is_closed =
                        !ctx.closed_weekdays.is_empty() && ctx.closed_weekdays.contains(&cursor);
                    ensure!(
                        is_weekend || is_closed,
                        "prior fee for `{sym}@{listing}` remained open on trading day {cursor} during declared suspension starting {}",
                        susp.suspended_from
                    );
                    cursor = cursor
                        .next_day()
                        .ok_or_else(|| anyhow::anyhow!("date boundary out of range"))?;
                }
            }
            continue;
        }
        ensure!(
            prev_td < susp.suspended_from && susp.suspended_from <= obs_td,
            "trading suspension for `{sym}@{listing}` starts on {} before batch boundary {} (prev={prev_td}) while prior fee is still open; refusing historical rewrite",
            susp.suspended_from,
            obs_td
        );
        ensure!(
            prior.trading_date < obs_td && prior.effective_from < obs_fee_eff_from,
            "trading suspension on {obs_td} would create empty or inverted fee interval for `{sym}@{listing}`"
        );
        if let (Some(etd), Some(einst)) = (prior.trading_date_to, prior.effective_to) {
            ensure!(
                etd > obs_td && einst > obs_fee_eff_from,
                "trading suspension boundary ({obs_td}, {obs_fee_eff_from}) conflicts with prior fee end ({etd}, {einst}) for `{sym}@{listing}`"
            );
        }
        prior.trading_date_to = Some(obs_td);
        prior.effective_to = Some(obs_fee_eff_from);
        changed = true;
    }

    for (parameter, sym, listing, expiry) in parsed_rows {
        let row = &parameter.row;
        let cap_td = expiry
            .next_day()
            .ok_or_else(|| anyhow::anyhow!("date boundary out of range"))?;
        let cap_inst = exchange_hms_timestamp(expiry, 21, 0, 0)?;

        let index = if let Some(index) = find_contract_by_identity(archive, &sym, listing) {
            index
        } else {
            ensure_disjoint_generation(archive, &sym, listing, expiry)?;
            let next_raw = archive
                .contracts
                .iter()
                .map(|v| v.id.get())
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .context("contract id overflow")?;
            archive.contracts.push(
                Contract::builder(ContractId::new(next_raw), sym.clone())
                    .listing_date(listing)
                    .expiry_date(expiry)
                    .build(),
            );
            changed = true;
            archive.contracts.len() - 1
        };

        let id = archive.contracts[index].id;
        if archive.contracts[index].expiry_date != Some(expiry) {
            changed |= apply_expiry_revision(archive, id, expiry)?;
        }

        let spec_index = archive.specs.iter().rposition(|v| v.contract_id == id);
        let spec_changed = spec_index.is_none_or(|i| {
            let v = &archive.specs[i];
            v.lot_size != row.lot_size || v.tick_size != row.tick_size
        });
        if spec_changed {
            let (spec_td, spec_eff_from) = parse_and_validate_spec_boundary(
                parameter.spec_effective_at.as_deref(),
                parameter.spec_trade_date.as_deref(),
                obs_td,
                ctx.prev_by_day,
                ctx.closed_weekdays,
            )?;
            ensure!(
                spec_td >= listing && spec_td <= obs_td,
                "specification trading_date {spec_td} outside contract observation bounds {listing}..={obs_td}"
            );
            let (td_to, eff_to) = if let Some(index) = spec_index {
                ensure!(
                    spec_td > ctx.previous_through && spec_td <= obs_td,
                    "cannot rewrite historical specification"
                );
                let prior = &mut archive.specs[index];
                let cap = transition_cap(
                    prior.trading_date,
                    prior.effective_from,
                    prior.trading_date_to,
                    prior.effective_to,
                    spec_td,
                    spec_eff_from,
                )?;
                prior.trading_date_to = Some(spec_td);
                prior.effective_to = Some(spec_eff_from);
                cap
            } else {
                ensure!(
                    spec_td < cap_td && spec_eff_from < cap_inst,
                    "initial specification starts after contract expiry cap"
                );
                (Some(cap_td), Some(cap_inst))
            };
            archive.specs.push(
                ContractSpec::builder(id, spec_td, spec_eff_from)
                    .lot_size(row.lot_size)
                    .tick_size(row.tick_size)
                    .maybe_trading_date_to(td_to)
                    .maybe_effective_to(eff_to)
                    .build(),
            );
            changed = true;
        }

        let latest = archive.fees.iter().rposition(|v| v.contract_id == id);
        let prior_ended_by_obs = latest.is_some_and(|i| {
            let prior = &archive.fees[i];
            prior.trading_date_to.is_some_and(|dt| dt <= obs_td)
                || prior.effective_to.is_some_and(|et| et <= obs_fee_eff_from)
        });
        if latest.is_none_or(|i| {
            prior_ended_by_obs || !equal_state(&archive.fees[i], row).unwrap_or(false)
        }) {
            let (fee_td_to, fee_eff_to) = if let Some(index) = latest {
                if prior_ended_by_obs {
                    let prior = &archive.fees[index];
                    ensure!(
                        prior.trading_date < obs_td
                            && prior.effective_from < obs_fee_eff_from
                            && prior.trading_date_to.is_some_and(|dt| dt <= obs_td)
                            && prior.effective_to.is_some_and(|et| et <= obs_fee_eff_from),
                        "fee resumption boundary ({obs_td}, {obs_fee_eff_from}) conflicts with prior interval ({}..{:?}, {}..{:?}) for `{sym}`",
                        prior.trading_date,
                        prior.trading_date_to,
                        prior.effective_from,
                        prior.effective_to
                    );
                    ensure!(
                        obs_td < cap_td && obs_fee_eff_from < cap_inst,
                        "resumed fee starts after contract expiry cap"
                    );
                    (Some(cap_td), Some(cap_inst))
                } else {
                    let prior = &mut archive.fees[index];
                    let cap = transition_cap(
                        prior.trading_date,
                        prior.effective_from,
                        prior.trading_date_to,
                        prior.effective_to,
                        obs_td,
                        obs_fee_eff_from,
                    )?;
                    prior.trading_date_to = Some(obs_td);
                    prior.effective_to = Some(obs_fee_eff_from);
                    cap
                }
            } else {
                ensure!(
                    obs_td < cap_td && obs_fee_eff_from < cap_inst,
                    "initial fee starts after contract expiry cap"
                );
                (Some(cap_td), Some(cap_inst))
            };
            archive.fees.push(
                ContractFee::builder(id, obs_td, obs_fee_eff_from)
                    .maybe_buy_margin_percent(canonicalize_margin(row.buy_margin_percent))
                    .maybe_sell_margin_percent(canonicalize_margin(row.sell_margin_percent))
                    .open_fee(canonicalize_fee_spec(&row.open_fee)?)
                    .close_yesterday_fee(canonicalize_fee_spec(&row.close_yesterday_fee)?)
                    .close_today_fee(canonicalize_fee_spec(&row.close_today_fee)?)
                    .maybe_intraday_open_fee(
                        row.intraday_open_fee
                            .as_ref()
                            .map(canonicalize_fee_spec)
                            .transpose()?,
                    )
                    .trading_status(row.trading_status)
                    .maybe_trading_date_to(fee_td_to)
                    .maybe_effective_to(fee_eff_to)
                    .build(),
            );
            changed = true;
        }
    }
    Ok(changed)
}

fn transition_cap(
    from_td: TradingDate,
    from_inst: Timestamp,
    end_td: Option<TradingDate>,
    end_inst: Option<Timestamp>,
    boundary_td: TradingDate,
    boundary_inst: Timestamp,
) -> Result<(Option<TradingDate>, Option<Timestamp>)> {
    ensure!(
        from_td < boundary_td && from_inst < boundary_inst,
        "invalid version transition: ({from_td}, {from_inst}) >= ({boundary_td}, {boundary_inst})"
    );
    if let (Some(etd), Some(einst)) = (end_td, end_inst) {
        ensure!(
            etd > boundary_td && einst > boundary_inst,
            "transition after known interval end"
        );
    }
    Ok((end_td, end_inst))
}
