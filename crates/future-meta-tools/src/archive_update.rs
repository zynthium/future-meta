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

    for snapshot in snapshots {
        let obs_td = parse_flexible_trading_date(&snapshot.trade_date)?;
        changed |= apply_snapshot(
            &mut payload,
            snapshot,
            obs_td,
            &prev_by_day,
            previous,
            &closed_weekdays,
            &revision_map,
        )?;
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

#[allow(clippy::too_many_lines)]
fn apply_snapshot(
    archive: &mut FeeArchive,
    snapshot: &Snapshot,
    obs_td: TradingDate,
    prev_by_day: &HashMap<TradingDate, TradingDate>,
    previous_through: TradingDate,
    closed_weekdays: &HashSet<TradingDate>,
    revision_map: &HashMap<(ContractSymbol, TradingDate), TradingDate>,
) -> Result<bool> {
    let prev_td = *prev_by_day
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
        if let Some(&rev_exp) = revision_map.get(&(sym.clone(), listing)) {
            ensure!(
                rev_exp == expiry,
                "snapshot row expiry `{expiry}` disagrees with expiry_revisions `{rev_exp}` for `{sym}@{listing}`"
            );
        }
        parsed_rows.push((parameter, sym, listing, expiry));
    }
    ensure!(!parsed_rows.is_empty(), "empty parameter rows");

    for contract in &archive.contracts {
        if contract.symbol.exchange().to_string() == snapshot.exchange
            && let Some(listing) = contract.listing_date
            && contract.expiry_date.is_some()
            && contract.is_active_on(obs_td)
        {
            ensure!(
                seen_identities.contains(&(contract.symbol.clone(), listing)),
                "missing active contract: {}@{listing} on {}",
                contract.symbol,
                snapshot.trade_date
            );
        }
    }

    let mut changed = false;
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
                prev_by_day,
                closed_weekdays,
            )?;
            ensure!(
                spec_td >= listing && spec_td <= obs_td,
                "specification trading_date {spec_td} outside contract observation bounds {listing}..={obs_td}"
            );
            let (td_to, eff_to) = if let Some(index) = spec_index {
                ensure!(
                    spec_td > previous_through && spec_td <= obs_td,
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
        if latest.is_none_or(|i| !equal_state(&archive.fees[i], row).unwrap_or(false)) {
            let fee_eff_from = effective_from_for_date(obs_td, Some(prev_td), closed_weekdays)?;
            let (fee_td_to, fee_eff_to) = if let Some(index) = latest {
                let prior = &mut archive.fees[index];
                let cap = transition_cap(
                    prior.trading_date,
                    prior.effective_from,
                    prior.trading_date_to,
                    prior.effective_to,
                    obs_td,
                    fee_eff_from,
                )?;
                prior.trading_date_to = Some(obs_td);
                prior.effective_to = Some(fee_eff_from);
                cap
            } else {
                ensure!(
                    obs_td < cap_td && fee_eff_from < cap_inst,
                    "initial fee starts after contract expiry cap"
                );
                (Some(cap_td), Some(cap_inst))
            };
            archive.fees.push(
                ContractFee::builder(id, obs_td, fee_eff_from)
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
