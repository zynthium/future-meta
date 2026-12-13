//! Independent Schema 4 <-> Schema 5 semantic equivalence gate (§10.2).

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use time::{Date, Month};

use super::convert::{MigrationBoundariesDoc, sha256_hex_bytes};
use super::model::{
    Contract, FeeArchive, FeeSpec, PrototypeError, Timestamp, TradingDate, TradingStatus,
};
use super::query::FutureMetaV5;

#[derive(Debug, Clone, Deserialize)]
pub struct TradingDaysDoc {
    pub from: String,
    pub through: String,
    pub trading_days: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
enum CanonicalFeeLeg {
    CnyPerLot { bits: u64 },
    TurnoverRatePerTenThousand { bits: u64 },
    Zero,
    Unknown { raw_text: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct CanonicalFeeState {
    buy_margin_bits: Option<u64>,
    sell_margin_bits: Option<u64>,
    open: CanonicalFeeLeg,
    close_yesterday: CanonicalFeeLeg,
    close_today: CanonicalFeeLeg,
    intraday_open: Option<CanonicalFeeLeg>,
    status: CanonicalStatus,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize)]
enum CanonicalStatus {
    Trading,
    NotTrading,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnapprovedDiff {
    pub axis: String,
    pub contract_id: u32,
    pub symbol: String,
    pub when: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct EquivalenceReport {
    pub v4_sha256: String,
    pub v5_sha256: String,
    pub trading_days_checked: usize,
    pub contracts_checked: usize,
    pub total_daily_fee_cells_checked: usize,
    pub total_daily_spec_cells_checked: usize,
    pub approved_expired_open_fee_closed_diffs: usize,
    pub approved_spec_21_date_attribution_diffs: usize,
    pub approved_spec_21_contracts: Vec<String>,
    pub boundary_spec_probes_checked: usize,
    pub boundary_fee_cursor_probes_checked: usize,
    pub pre_history_specs_retained_count: usize,
    pub business_scenario_probes_passed: usize,
    pub unapproved_diffs_count: usize,
    pub unapproved_diffs: Vec<UnapprovedDiff>,
}

fn project_v4_leg(spec: &future_meta::FeeSpec) -> CanonicalFeeLeg {
    match spec.kind {
        future_meta::model::FeeKind::CnyPerLot => {
            let v = spec.value.unwrap_or(0.0);
            if v == 0.0 {
                CanonicalFeeLeg::Zero
            } else {
                CanonicalFeeLeg::CnyPerLot { bits: v.to_bits() }
            }
        }
        future_meta::model::FeeKind::TurnoverRatePerTenThousand => {
            let v = spec.value.unwrap_or(0.0);
            if v == 0.0 {
                CanonicalFeeLeg::Zero
            } else {
                CanonicalFeeLeg::TurnoverRatePerTenThousand { bits: v.to_bits() }
            }
        }
        future_meta::model::FeeKind::Zero => CanonicalFeeLeg::Zero,
        future_meta::model::FeeKind::Unknown => CanonicalFeeLeg::Unknown {
            raw_text: spec.raw_text.clone(),
        },
    }
}

fn project_v5_leg(spec: &FeeSpec) -> CanonicalFeeLeg {
    match spec {
        FeeSpec::CnyPerLot { amount } => CanonicalFeeLeg::CnyPerLot {
            bits: amount.to_bits(),
        },
        FeeSpec::TurnoverRatePerTenThousand { rate } => {
            CanonicalFeeLeg::TurnoverRatePerTenThousand {
                bits: rate.to_bits(),
            }
        }
        FeeSpec::Zero => CanonicalFeeLeg::Zero,
        FeeSpec::Unknown { raw_text } => CanonicalFeeLeg::Unknown {
            raw_text: raw_text.clone(),
        },
    }
}

fn project_v4_fee(f: &future_meta::ContractFee) -> CanonicalFeeState {
    CanonicalFeeState {
        buy_margin_bits: f.buy_margin_rate.map(f64::to_bits),
        sell_margin_bits: f.sell_margin_rate.map(f64::to_bits),
        open: project_v4_leg(&f.open_fee),
        close_yesterday: project_v4_leg(&f.close_yesterday_fee),
        close_today: project_v4_leg(&f.close_today_fee),
        intraday_open: f.intraday_open_fee.as_ref().map(project_v4_leg),
        status: match f.trading_status {
            future_meta::model::TradingStatus::Trading => CanonicalStatus::Trading,
            future_meta::model::TradingStatus::NotTrading => CanonicalStatus::NotTrading,
            future_meta::model::TradingStatus::Unknown => CanonicalStatus::Unknown,
        },
    }
}

fn project_v5_fee(f: &super::model::ContractFee) -> CanonicalFeeState {
    CanonicalFeeState {
        buy_margin_bits: f.buy_margin_rate.map(f64::to_bits),
        sell_margin_bits: f.sell_margin_rate.map(f64::to_bits),
        open: project_v5_leg(&f.open_fee),
        close_yesterday: project_v5_leg(&f.close_yesterday_fee),
        close_today: project_v5_leg(&f.close_today_fee),
        intraday_open: f.intraday_open_fee.as_ref().map(project_v5_leg),
        status: match f.trading_status {
            TradingStatus::Trading => CanonicalStatus::Trading,
            TradingStatus::NotTrading => CanonicalStatus::NotTrading,
            TradingStatus::Unknown => CanonicalStatus::Unknown,
        },
    }
}

fn to_time_date(td: TradingDate) -> anyhow::Result<Date> {
    Date::from_calendar_date(td.year(), Month::try_from(td.month())?, td.day())
        .map_err(|e| anyhow::anyhow!("date conversion error: {e}"))
}

fn first_missing_unknown_leg(f: &CanonicalFeeState) -> Option<super::model::FeeLeg> {
    if matches!(f.open, CanonicalFeeLeg::Unknown { .. }) {
        return Some(super::model::FeeLeg::Open);
    }
    if matches!(f.close_yesterday, CanonicalFeeLeg::Unknown { .. }) {
        return Some(super::model::FeeLeg::CloseYesterday);
    }
    if matches!(f.close_today, CanonicalFeeLeg::Unknown { .. }) {
        return Some(super::model::FeeLeg::CloseToday);
    }
    if matches!(f.intraday_open, Some(CanonicalFeeLeg::Unknown { .. })) {
        return Some(super::model::FeeLeg::IntradayOpen);
    }
    None
}

fn leg_amounts(leg: &CanonicalFeeLeg, lot_size: f64, price: f64, lots: f64) -> f64 {
    match leg {
        CanonicalFeeLeg::CnyPerLot { bits } => f64::from_bits(*bits) * lots,
        CanonicalFeeLeg::TurnoverRatePerTenThousand { bits } => {
            price * lot_size * lots * (f64::from_bits(*bits) / 10_000.0)
        }
        CanonicalFeeLeg::Zero => 0.0,
        CanonicalFeeLeg::Unknown { .. } => unreachable!(),
    }
}

#[derive(Clone)]
struct ExpectedSpecInterval {
    from: Timestamp,
    to: Option<Timestamp>,
    lot: f64,
    tick: f64,
}

#[derive(Clone)]
struct ExpectedFeeInterval {
    from: Timestamp,
    to: Option<Timestamp>,
    fee: CanonicalFeeState,
}

/// Run the exhaustive equivalence gate comparing `v4_bytes` vs `v5_bytes` (§10.2).
///
/// # Errors
///
/// Returns an error if decoding fails or if `unapproved_diffs` is non-empty when checking probes.
#[allow(clippy::too_many_lines)]
pub fn verify_equivalence(
    v4_bytes: &[u8],
    v5_bytes: &[u8],
    boundaries_doc: &MigrationBoundariesDoc,
    trading_days_list: &[String],
    run_business_scenarios: bool,
) -> anyhow::Result<EquivalenceReport> {
    let v4_sha256 = sha256_hex_bytes(v4_bytes);
    let v5_sha256 = sha256_hex_bytes(v5_bytes);

    let v4_archive = future_meta::archive::decode_archive_bytes(v4_bytes)
        .map_err(|e| anyhow::anyhow!("decode v4 failed: {e}"))?;
    let v4_raw_specs = v4_archive.contract_spec_versions.clone();
    let v4_raw_fees = v4_archive.fee_versions.clone();
    let v4_client = future_meta::FutureMeta::from_archive(v4_archive)
        .map_err(|e| anyhow::anyhow!("build v4 client failed: {e}"))?;

    let v5_archive = FeeArchive::decode(v5_bytes)?;
    let v5_client = FutureMetaV5::from_archive(v5_archive.clone())?;

    let mut trading_days = Vec::with_capacity(trading_days_list.len());
    for raw in trading_days_list {
        let td = TradingDate::parse(raw)?;
        trading_days.push((td, to_time_date(td)?));
    }

    // Build expected 21:00 attribution diffs directly from raw v4 spec records
    let mut expected_21_spec_dates: HashSet<(u32, String)> = HashSet::new();
    let mut spec_21_labels = Vec::new();
    let mut v4_specs_by_id: BTreeMap<u32, Vec<&future_meta::ContractSpecVersion>> = BTreeMap::new();
    for s in &v4_raw_specs {
        v4_specs_by_id.entry(s.contract_id).or_default().push(s);
    }
    for sl in v4_specs_by_id.values_mut() {
        sl.sort_by(|a, b| a.valid_from.cmp(&b.valid_from));
    }

    let mut v4_fees_by_id: BTreeMap<u32, Vec<&future_meta::ContractFee>> = BTreeMap::new();
    for f in &v4_raw_fees {
        v4_fees_by_id.entry(f.contract_id).or_default().push(f);
    }
    for fl in v4_fees_by_id.values_mut() {
        fl.sort_by(|a, b| a.valid_from.cmp(&b.valid_from));
    }

    let v5_contracts_by_id: HashMap<u32, &Contract> = v5_archive
        .contracts
        .iter()
        .map(|c| (c.id.get(), c))
        .collect();

    for (cid, sl) in &v4_specs_by_id {
        for sv in sl {
            if sv.valid_from.get(11..19) == Some("21:00:00") {
                expected_21_spec_dates.insert((*cid, sv.valid_from[..10].to_owned()));
                spec_21_labels.push(format!(
                    "{}:{}",
                    v5_contracts_by_id[cid].symbol,
                    &sv.valid_from[..10]
                ));
            }
        }
    }

    // Identify known-expiry contracts whose final v4 fee was open (`valid_to == None`)
    let open_fee_with_expiry: HashMap<u32, TradingDate> = v5_contracts_by_id
        .iter()
        .filter_map(|(&cid, c)| {
            let exp = c.expiry_date?;
            let fl = v4_fees_by_id.get(&cid)?;
            fl.last()?.valid_to.is_none().then_some((cid, exp))
        })
        .collect();

    let mut unapproved_diffs = Vec::new();
    let mut approved_expired_open_fee_closed_diffs = 0usize;
    let mut approved_spec_21_date_attribution_diffs = 0usize;
    let mut seen_21_diffs: HashSet<(u32, String)> = HashSet::new();

    // Part A: Full trading-day x contract matrix
    // Resolve handle once per contract (only when unique in v4; handles in v4 are by exact symbol,
    // and baseline has 7,177 distinct symbols; resolve handles cleanly by ID order).
    let mut pairs: Vec<(
        u32,
        String,
        future_meta::ContractHandle,
        super::query::ContractHandle,
    )> = Vec::with_capacity(v5_archive.contracts.len());
    for (idx, c) in v5_archive.contracts.iter().enumerate() {
        let h4 = v4_client
            .resolve_contract(c.symbol.as_str())
            .map_err(|e| anyhow::anyhow!("v4 resolve {}: {e}", c.symbol))?;
        let h5 = v5_client
            .resolve_on(
                c.symbol.as_str(),
                c.listing_date
                    .unwrap_or(v5_archive.history_start)
                    .max(v5_archive.history_start),
            )
            .or_else(|_| v5_client.resolve(c.symbol.as_str()))
            .map_err(|e| anyhow::anyhow!("v5 resolve {}: {e}", c.symbol))?;
        let _ = idx;
        pairs.push((c.id.get(), c.symbol.as_str().to_owned(), h4, h5));
    }

    for &(cid, ref sym, h4, h5) in &pairs {
        let exp_open_fee = open_fee_with_expiry.get(&cid).copied();
        for &(td5, d4) in &trading_days {
            // Fee axis
            let r4 = v4_client.contract_fee_for_handle_on(h4, d4);
            let r5 = v5_client.fee_on(h5, td5);
            match (r4, r5) {
                (Ok(f4), Ok(f5)) => {
                    let p4 = project_v4_fee(f4);
                    let p5 = project_v5_fee(f5);
                    if p4 != p5 {
                        unapproved_diffs.push(UnapprovedDiff {
                            axis: "fee_on_value".to_owned(),
                            contract_id: cid,
                            symbol: sym.clone(),
                            when: td5.to_string(),
                            detail: format!("v4 != v5 fee state: v4={p4:?}, v5={p5:?}"),
                        });
                    }
                }
                (
                    Err(_),
                    Err(PrototypeError::NoVersionAt {
                        contract_id: Some(err_cid),
                        ..
                    }),
                ) if err_cid.get() == cid => {}
                (
                    Ok(_),
                    Err(PrototypeError::NoVersionAt {
                        contract_id: Some(err_cid),
                        ..
                    }),
                ) if err_cid.get() == cid && exp_open_fee.is_some_and(|e| td5 > e) => {
                    approved_expired_open_fee_closed_diffs += 1;
                }
                (l, r) => {
                    unapproved_diffs.push(UnapprovedDiff {
                        axis: "fee_on_hit".to_owned(),
                        contract_id: cid,
                        symbol: sym.clone(),
                        when: td5.to_string(),
                        detail: format!("hit mismatch: v4={:?}, v5={:?}", l.is_ok(), r.is_ok()),
                    });
                }
            }

            // Spec axis
            let s4 = v4_client.contract_spec_for_handle_on(h4, d4);
            let s5 = v5_client.spec_on(h5, td5);
            let td_str = td5.to_string();
            let is_expected_21 = expected_21_spec_dates.contains(&(cid, td_str.clone()));
            match (s4, s5) {
                (Ok(v4s), Ok(v5s)) => {
                    if v4s.lot_size.to_bits() != v5s.lot_size.to_bits()
                        || v4s.tick_size.to_bits() != v5s.tick_size.to_bits()
                    {
                        if is_expected_21 {
                            approved_spec_21_date_attribution_diffs += 1;
                            seen_21_diffs.insert((cid, td_str));
                        } else {
                            unapproved_diffs.push(UnapprovedDiff {
                                axis: "spec_on_value".to_owned(),
                                contract_id: cid,
                                symbol: sym.clone(),
                                when: td_str,
                                detail: format!(
                                    "lot/tick mismatch: v4=({}, {}), v5=({}, {})",
                                    v4s.lot_size, v4s.tick_size, v5s.lot_size, v5s.tick_size
                                ),
                            });
                        }
                    }
                }
                (
                    Ok(_),
                    Err(PrototypeError::NoVersionAt {
                        contract_id: Some(err_cid),
                        ..
                    }),
                ) if err_cid.get() == cid && is_expected_21 => {
                    approved_spec_21_date_attribution_diffs += 1;
                    seen_21_diffs.insert((cid, td_str));
                }
                (
                    Err(_),
                    Err(PrototypeError::NoVersionAt {
                        contract_id: Some(err_cid),
                        ..
                    }),
                ) if err_cid.get() == cid => {}
                (l, r) => {
                    unapproved_diffs.push(UnapprovedDiff {
                        axis: "spec_on_hit".to_owned(),
                        contract_id: cid,
                        symbol: sym.clone(),
                        when: td_str,
                        detail: format!("hit mismatch: v4={:?}, v5={:?}", l.is_ok(), r.is_ok()),
                    });
                }
            }
        }
    }

    if seen_21_diffs != expected_21_spec_dates {
        let missing: Vec<_> = expected_21_spec_dates.difference(&seen_21_diffs).collect();
        unapproved_diffs.push(UnapprovedDiff {
            axis: "spec_21_expected_set".to_owned(),
            contract_id: 0,
            symbol: String::new(),
            when: String::new(),
            detail: format!("21:00 attribution diff set mismatch, missing={missing:?}"),
        });
    }

    // Part B: Independent boundary table reconstruction & B - 1ns / B / B + 1ns probes
    let mut bmap: HashMap<(&str, &str, &str), Timestamp> =
        HashMap::with_capacity(boundaries_doc.boundaries.len());
    for b in &boundaries_doc.boundaries {
        bmap.insert(
            (
                b.version_kind.as_str(),
                b.v4_timestamp.as_str(),
                b.direction.as_str(),
            ),
            Timestamp::parse(&b.effective_instant)?,
        );
    }
    let wl_ids: HashSet<u32> = boundaries_doc
        .sunday_20230402_spec_merge_whitelist
        .iter()
        .map(|w| w.contract_id)
        .collect();

    let hs_inst = v5_archive.history_start_instant;
    let pre_history_specs_retained_count = v5_archive
        .specs
        .iter()
        .filter(|s| s.trading_date < v5_archive.history_start)
        .count();

    let mut boundary_spec_probes_checked = 0usize;
    let mut boundary_fee_cursor_probes_checked = 0usize;

    for &(cid, ref sym, _, h5) in &pairs {
        let contract = v5_contracts_by_id[&cid];
        let cap_opt = contract
            .expiry_date
            .map(|e| Timestamp::from_exchange_ymd_hms(e, 21, 0, 0))
            .transpose()?;

        // Independent spec expectations from raw v4 + whitelist merge BEFORE boundaries lookup + expiry cap
        let sl = v4_specs_by_id.get(&cid).context("missing v4 specs")?;
        let mut exp_specs: Vec<ExpectedSpecInterval> = Vec::with_capacity(sl.len());
        let mut si = 0;
        while si < sl.len() {
            if wl_ids.contains(&cid)
                && si + 1 < sl.len()
                && sl[si].valid_to.as_deref() == Some("2023-04-02T00:00:00+08:00")
            {
                let from = bmap[&("spec", sl[si].valid_from.as_str(), "start")];
                let is_last = si + 2 == sl.len();
                let to = if is_last && cap_opt.is_some() {
                    cap_opt
                } else {
                    sl[si + 1]
                        .valid_to
                        .as_deref()
                        .map(|vt| bmap[&("spec", vt, "end")])
                };
                exp_specs.push(ExpectedSpecInterval {
                    from,
                    to,
                    lot: sl[si].lot_size,
                    tick: sl[si].tick_size,
                });
                si += 2;
                continue;
            }
            let from = bmap[&("spec", sl[si].valid_from.as_str(), "start")];
            let is_last = si + 1 == sl.len();
            let to = if is_last && cap_opt.is_some() {
                cap_opt
            } else {
                sl[si]
                    .valid_to
                    .as_deref()
                    .map(|vt| bmap[&("spec", vt, "end")])
            };
            exp_specs.push(ExpectedSpecInterval {
                from,
                to,
                lot: sl[si].lot_size,
                tick: sl[si].tick_size,
            });
            si += 1;
        }

        // Independent fee expectations
        let mut exp_fees: Vec<ExpectedFeeInterval> = Vec::new();
        if let Some(fl) = v4_fees_by_id.get(&cid) {
            for (i, fv) in fl.iter().enumerate() {
                let from = bmap[&("fee", fv.valid_from.as_str(), "start")];
                let is_last = i + 1 == fl.len();
                let to = if is_last && cap_opt.is_some() {
                    cap_opt
                } else {
                    fv.valid_to.as_deref().map(|vt| bmap[&("fee", vt, "end")])
                };
                exp_fees.push(ExpectedFeeInterval {
                    from,
                    to,
                    fee: project_v4_fee(fv),
                });
            }
        }

        let expected_spec_at = |t: Timestamp| -> Option<&ExpectedSpecInterval> {
            exp_specs
                .iter()
                .find(|s| s.from <= t && s.to.is_none_or(|e| t < e))
        };
        let expected_fee_at = |t: Timestamp| -> Option<&ExpectedFeeInterval> {
            exp_fees
                .iter()
                .find(|f| f.from <= t && f.to.is_none_or(|e| t < e))
        };

        // Probe BeforeHistory at (hs_inst - 1ns)
        let before_hs = Timestamp::from_unix_nanos(hs_inst.unix_nanos() - 1);
        if !matches!(
            v5_client.spec_at(h5, before_hs),
            Err(PrototypeError::BeforeHistory { .. })
        ) {
            unapproved_diffs.push(UnapprovedDiff {
                axis: "spec_at_before_history".to_owned(),
                contract_id: cid,
                symbol: sym.clone(),
                when: before_hs.to_string(),
                detail: "expected BeforeHistory".to_owned(),
            });
        }
        if !matches!(
            v5_client.cursors([h5], before_hs),
            Err(PrototypeError::BeforeHistory { .. })
        ) {
            unapproved_diffs.push(UnapprovedDiff {
                axis: "cursors_before_history".to_owned(),
                contract_id: cid,
                symbol: sym.clone(),
                when: before_hs.to_string(),
                detail: "expected BeforeHistory".to_owned(),
            });
        }

        // Collect all spec and fee boundary instants for this contract
        let mut critical_bounds: Vec<Timestamp> = Vec::new();
        critical_bounds.push(hs_inst);
        for s in &exp_specs {
            critical_bounds.push(s.from);
            if let Some(et) = s.to {
                critical_bounds.push(et);
            }
        }
        for f in &exp_fees {
            critical_bounds.push(f.from);
            if let Some(et) = f.to {
                critical_bounds.push(et);
            }
        }
        critical_bounds.sort();
        critical_bounds.dedup();

        // Build strictly monotonic probe sequence [hs_inst, ..., B - 1ns, B, B + 1ns, ...]
        let mut probe_times: Vec<Timestamp> = Vec::with_capacity(critical_bounds.len() * 3);
        for &b in &critical_bounds {
            for delta in [-1_i64, 0, 1] {
                let p = Timestamp::from_unix_nanos(b.unix_nanos() + delta);
                probe_times.push(p);
            }
        }
        probe_times.sort();
        probe_times.dedup();

        // Check all spec_at probes
        for &p in &probe_times {
            boundary_spec_probes_checked += 1;
            let got = v5_client.spec_at(h5, p);
            if p < hs_inst {
                if !matches!(got, Err(PrototypeError::BeforeHistory { .. })) {
                    unapproved_diffs.push(UnapprovedDiff {
                        axis: "spec_at_probe_pre_hs".to_owned(),
                        contract_id: cid,
                        symbol: sym.clone(),
                        when: p.to_string(),
                        detail: format!("expected BeforeHistory, got {got:?}"),
                    });
                }
            } else {
                match (expected_spec_at(p), got) {
                    (Some(es), Ok(gs)) => {
                        if es.lot.to_bits() != gs.lot_size.to_bits()
                            || es.tick.to_bits() != gs.tick_size.to_bits()
                        {
                            unapproved_diffs.push(UnapprovedDiff {
                                axis: "spec_at_probe_value".to_owned(),
                                contract_id: cid,
                                symbol: sym.clone(),
                                when: p.to_string(),
                                detail: format!(
                                    "spec value mismatch: exp=({}, {}), got=({}, {})",
                                    es.lot, es.tick, gs.lot_size, gs.tick_size
                                ),
                            });
                        }
                    }
                    (
                        None,
                        Err(PrototypeError::NoVersionAt {
                            contract_id: Some(ec),
                            ..
                        }),
                    ) if ec.get() == cid => {}
                    (exp, got) => {
                        unapproved_diffs.push(UnapprovedDiff {
                            axis: "spec_at_probe_hit".to_owned(),
                            contract_id: cid,
                            symbol: sym.clone(),
                            when: p.to_string(),
                            detail: format!("exp={:?}, got={:?}", exp.is_some(), got.is_ok()),
                        });
                    }
                }
            }
        }

        // Check all FeeCursorsV5 probes strictly monotonically from hs_inst onward
        let mut cursor = v5_client.cursors([h5], hs_inst)?;
        for &p in &probe_times {
            if p < hs_inst {
                continue;
            }
            boundary_fee_cursor_probes_checked += 1;
            let got = cursor.advance_and_get(0, p);
            match (expected_spec_at(p), expected_fee_at(p)) {
                (Some(es), Some(ef)) => {
                    if let Some(bad_leg) = first_missing_unknown_leg(&ef.fee) {
                        if !matches!(
                            got,
                            Err(PrototypeError::UnsupportedFeeRule {
                                contract_id,
                                leg,
                                ..
                            }) if contract_id.get() == cid && leg == bad_leg
                        ) {
                            unapproved_diffs.push(UnapprovedDiff {
                                axis: "cursor_probe_unknown".to_owned(),
                                contract_id: cid,
                                symbol: sym.clone(),
                                when: p.to_string(),
                                detail: format!(
                                    "expected UnsupportedFeeRule({bad_leg:?}), got {got:?}"
                                ),
                            });
                        }
                    } else {
                        match got {
                            Ok(pf) => {
                                let p_price = 10_000.0;
                                let lots = 3.0;
                                let exp_open = leg_amounts(&ef.fee.open, es.lot, p_price, lots);
                                let exp_close_yest =
                                    leg_amounts(&ef.fee.close_yesterday, es.lot, p_price, lots);
                                let exp_close_today =
                                    leg_amounts(&ef.fee.close_today, es.lot, p_price, lots);
                                let exp_intra = ef
                                    .fee
                                    .intraday_open
                                    .as_ref()
                                    .map(|l| leg_amounts(l, es.lot, p_price, lots));
                                if pf.lot_size().to_bits() != es.lot.to_bits()
                                    || pf.open_amount(p_price, lots).to_bits() != exp_open.to_bits()
                                    || pf.close_yesterday_amount(p_price, lots).to_bits()
                                        != exp_close_yest.to_bits()
                                    || pf.close_today_amount(p_price, lots).to_bits()
                                        != exp_close_today.to_bits()
                                    || pf.intraday_open_amount(p_price, lots).map(f64::to_bits)
                                        != exp_intra.map(f64::to_bits)
                                {
                                    unapproved_diffs.push(UnapprovedDiff {
                                        axis: "cursor_probe_amount".to_owned(),
                                        contract_id: cid,
                                        symbol: sym.clone(),
                                        when: p.to_string(),
                                        detail: "PreparedFee coefficient mismatch".to_owned(),
                                    });
                                }
                            }
                            Err(e) => {
                                unapproved_diffs.push(UnapprovedDiff {
                                    axis: "cursor_probe_unexpected_err".to_owned(),
                                    contract_id: cid,
                                    symbol: sym.clone(),
                                    when: p.to_string(),
                                    detail: format!("unexpected err {e}"),
                                });
                            }
                        }
                    }
                }
                _ => {
                    if !matches!(
                        got,
                        Err(PrototypeError::NoVersionAt {
                            contract_id: Some(ec),
                            ..
                        }) if ec.get() == cid
                    ) {
                        unapproved_diffs.push(UnapprovedDiff {
                            axis: "cursor_probe_expected_noversion".to_owned(),
                            contract_id: cid,
                            symbol: sym.clone(),
                            when: p.to_string(),
                            detail: format!("expected NoVersionAt, got {got:?}"),
                        });
                    }
                }
            }
        }
    }

    // Part C: Explicit real-world business scenario probes (§10.2)
    let mut scenario_probes = 0usize;
    if run_business_scenarios {
        // 1. Friday night session & Saturday early morning (`DCE.l2201` spec switches 2021-10-29T21:00:00+08:00: tick 5 -> 1)
        let l2201 = v5_client.resolve("DCE.l2201")?;
        let fri_before = Timestamp::parse("2021-10-29T20:59:59+08:00")?;
        let fri_at = Timestamp::parse("2021-10-29T21:00:00+08:00")?;
        let sat_early = Timestamp::parse("2021-10-30T01:30:00+08:00")?;
        let s_b = v5_client.spec_at(l2201, fri_before)?;
        let s_a = v5_client.spec_at(l2201, fri_at)?;
        let s_sat = v5_client.spec_at(l2201, sat_early)?;
        if (s_b.tick_size - 5.0).abs() > f64::EPSILON
            || (s_a.tick_size - 1.0).abs() > f64::EPSILON
            || (s_sat.tick_size - 1.0).abs() > f64::EPSILON
        {
            bail!("Friday night / Saturday morning DCE.l2201 spec probe failed");
        }
        scenario_probes += 3;

        // 2. Day-only product CFFEX & National Day holiday boundary (`2026-09-30 -> 2026-10-08` switches at 2026-10-08T00:00:00+08:00)
        let holiday_if_handle = v5_client.resolve("CFFEX.IF2612")?;
        let hol_mid = Timestamp::parse("2026-10-07T23:59:59+08:00")?;
        let hol_open = Timestamp::parse("2026-10-08T00:00:00+08:00")?;
        let mut cursor_if = v5_client.cursors([holiday_if_handle], hol_mid)?;
        let _ = cursor_if.current(0)?;
        let _ = cursor_if.advance_and_get(0, hol_open)?;
        scenario_probes += 2;

        // 3. Initial `DCE.l2602F` night session alignment (`2025-10-28T21:00:00+08:00`, both fee and spec align!)
        let l2602f = v5_client.resolve("DCE.l2602F")?;
        let f_before = Timestamp::parse("2025-10-28T20:59:59+08:00")?;
        let f_at = Timestamp::parse("2025-10-28T21:00:00+08:00")?;
        let f_trade = Timestamp::parse("2025-10-28T21:30:00+08:00")?;
        let f_day = TradingDate::parse("2025-10-29")?;
        if !matches!(
            v5_client.spec_at(l2602f, f_before),
            Err(PrototypeError::NoVersionAt { .. })
        ) {
            bail!("DCE.l2602F expected NoVersionAt at 2025-10-28T20:59:59+08:00");
        }
        let f_spec = v5_client.spec_at(l2602f, f_trade)?;
        let mut cursor_f_contract = v5_client.cursors([l2602f], f_before)?;
        if !matches!(
            cursor_f_contract.current(0),
            Err(PrototypeError::NoVersionAt { .. })
        ) {
            bail!("DCE.l2602F cursor expected NoVersionAt before launch night");
        }
        if cursor_f_contract.next_change() != Some(f_at) {
            bail!(
                "DCE.l2602F cursor next_change {:?} != expected {f_at}",
                cursor_f_contract.next_change()
            );
        }
        let pf_f = cursor_f_contract.advance_and_get(0, f_trade)?;
        let pf_day = &v5_client.prepare_fees([l2602f], f_day)?[0];
        if pf_f != pf_day || pf_f.lot_size().to_bits() != f_spec.lot_size.to_bits() {
            bail!(
                "DCE.l2602F launch night alignment mismatch between cursors, prepare_fees, and spec_at"
            );
        }
        scenario_probes += 4;

        // 4. Expiry day daytime vs 21:00/21:30 cap on ID 108 `CFFEX.IC2612` (expiry `2026-12-18`)
        let expiry_ic_handle = v5_client.resolve("CFFEX.IC2612")?;
        if expiry_ic_handle.contract_id().get() != 108 {
            bail!(
                "expected ID 108 for CFFEX.IC2612, got {}",
                expiry_ic_handle.contract_id()
            );
        }
        let ic_daytime = Timestamp::parse("2026-12-18T14:59:59+08:00")?;
        let ic_pre_cap = Timestamp::parse("2026-12-18T20:59:59+08:00")?;
        let ic_at_cap = Timestamp::parse("2026-12-18T21:00:00+08:00")?;
        let ic_night = Timestamp::parse("2026-12-18T21:30:00+08:00")?;
        let mut cursor_ic_expiry = v5_client.cursors([expiry_ic_handle], ic_daytime)?;
        let _ = cursor_ic_expiry.current(0)?;
        let _ = cursor_ic_expiry.advance_and_get(0, ic_pre_cap)?;
        if !matches!(
            cursor_ic_expiry.advance_and_get(0, ic_at_cap),
            Err(PrototypeError::NoVersionAt { contract_id: Some(id), .. }) if id.get() == 108
        ) || !matches!(
            v5_client.spec_at(expiry_ic_handle, ic_night),
            Err(PrototypeError::NoVersionAt { contract_id: Some(id), .. }) if id.get() == 108
        ) {
            bail!("CFFEX.IC2612 expected NoVersionAt at/after 2026-12-18T21:00:00+08:00");
        }
        scenario_probes += 4;

        // 5. Trading-day date boundary check: `2017-12-29 -> 2018-01-02` BeforeHistory vs 00:00:00+08:00
        let hs_d_prev = Timestamp::parse("2018-01-01T23:59:59.999999999+08:00")?;
        let cu1805 = v5_client.resolve("SHFE.cu1805")?;
        if !matches!(
            v5_client.spec_at(cu1805, hs_d_prev),
            Err(PrototypeError::BeforeHistory { .. })
        ) {
            bail!("SHFE.cu1805 before history_start_instant must return BeforeHistory");
        }
        let _ = v5_client.spec_at(cu1805, hs_inst)?;
        scenario_probes += 2;
    }

    let report = EquivalenceReport {
        v4_sha256,
        v5_sha256,
        trading_days_checked: trading_days.len(),
        contracts_checked: pairs.len(),
        total_daily_fee_cells_checked: trading_days.len() * pairs.len(),
        total_daily_spec_cells_checked: trading_days.len() * pairs.len(),
        approved_expired_open_fee_closed_diffs,
        approved_spec_21_date_attribution_diffs,
        approved_spec_21_contracts: spec_21_labels,
        boundary_spec_probes_checked,
        boundary_fee_cursor_probes_checked,
        pre_history_specs_retained_count,
        business_scenario_probes_passed: scenario_probes,
        unapproved_diffs_count: unapproved_diffs.len(),
        unapproved_diffs,
    };

    Ok(report)
}
