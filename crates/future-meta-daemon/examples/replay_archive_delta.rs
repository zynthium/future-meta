//! Offline acceptance: remove the last interval, replay official observations,
//! and compare the resulting business history to the approved published archive.

use anyhow::{Context, Result, ensure};
use future_meta::{ContractId, FeeArchive, SCHEMA_VERSION, Timestamp, TradingDate};
use future_meta_daemon::model::{exchange_hms_timestamp, sha256_hex};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[allow(clippy::too_many_lines)]
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(
        args.len() == 4,
        "usage: replay_archive_delta ARCHIVE BATCH_JSON OUT"
    );
    let original = FeeArchive::decode(&std::fs::read(&args[1])?)?;
    let mut batch: Value = serde_json::from_slice(&std::fs::read(&args[2])?)?;
    let first_day = batch["trading_days"][0]
        .as_str()
        .context("missing first day")?;
    let boundary_td = TradingDate::parse(first_day)?;

    let mut baseline = original.clone();
    let cap_by_cid: HashMap<ContractId, (TradingDate, Timestamp)> = baseline
        .contracts
        .iter()
        .filter_map(|c| {
            c.expiry_date.and_then(|e| {
                let next = e.next_day().ok()?;
                let cap = exchange_hms_timestamp(e, 21, 0, 0).ok()?;
                Some((c.id, (next, cap)))
            })
        })
        .collect();

    let removed: HashSet<(ContractId, TradingDate)> = original
        .fees
        .iter()
        .filter(|v| v.trading_date >= boundary_td)
        .map(|v| (v.contract_id, v.trading_date))
        .collect();
    baseline.fees.retain(|v| v.trading_date < boundary_td);
    for fee in &mut baseline.fees {
        if fee
            .trading_date_to
            .is_some_and(|end| removed.contains(&(fee.contract_id, end)))
        {
            if let Some(&(cap_td, cap_inst)) = cap_by_cid.get(&fee.contract_id) {
                fee.trading_date_to = Some(cap_td);
                fee.effective_to = Some(cap_inst);
            } else {
                fee.trading_date_to = None;
                fee.effective_to = None;
            }
        }
    }
    let min_td = baseline
        .fees
        .iter()
        .map(|f| f.trading_date)
        .min()
        .context("no history")?;
    let max_td = baseline
        .fees
        .iter()
        .map(|f| f.trading_date)
        .max()
        .context("no history")?;
    let mut hs_inst = exchange_hms_timestamp(min_td, 0, 0, 0)?;
    for f in &baseline.fees {
        if f.trading_date == min_td && f.effective_from < hs_inst {
            hs_inst = f.effective_from;
        }
    }
    for s in &baseline.specs {
        if s.trading_date == min_td && s.effective_from < hs_inst {
            hs_inst = s.effective_from;
        }
    }
    baseline.history_start = min_td;
    baseline.last_fee_change_date = max_td;
    baseline.history_start_instant = hs_inst;
    baseline.canonicalize();
    baseline.validate()?;

    let bytes = baseline.encode()?;
    batch["baseline_sha256"] = Value::String(sha256_hex(&bytes));
    let root = PathBuf::from(&args[3]);
    std::fs::create_dir(&root)?;
    let archive_path = root.join("baseline.fmeta.zst");
    let batch_path = root.join("batch.json");
    std::fs::write(&archive_path, &bytes)?;
    std::fs::write(&batch_path, serde_json::to_vec(&batch)?)?;
    let report = future_meta_daemon::archive_update::update(
        &archive_path,
        &batch_path,
        &root.join("result"),
    )?;
    let updated = FeeArchive::decode(&std::fs::read(root.join("result/latest.fmeta.zst"))?)?;
    ensure!(
        updated.fees == original.fees,
        "replayed Schema {SCHEMA_VERSION} fee history differs from approved archive"
    );
    ensure!(
        updated.specs == original.specs,
        "specification history changed"
    );
    ensure!(
        updated.contracts == original.contracts,
        "contract metadata changed"
    );
    println!("{}", serde_json::to_string_pretty(&report)?);
    println!("Approved business history matches Schema {SCHEMA_VERSION} exactly.");
    Ok(())
}
