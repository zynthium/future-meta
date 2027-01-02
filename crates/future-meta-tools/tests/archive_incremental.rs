use future_meta::authoring::{Contract, ContractFee, ContractSpec};
use future_meta::{
    ContractId, ContractSymbol, FeeArchive, FeeSpec, FutureMeta, SCHEMA_VERSION, Timestamp,
    TradingDate, TradingStatus,
};
use future_meta_tools::model::sha256_hex;
use serde_json::{Value, json};
use std::process::Command;

const SYMBOLS: [&str; 6] = [
    "CFFEX.IF2611",
    "CZCE.SR701",
    "DCE.m2701",
    "GFEX.si2701",
    "INE.sc2701",
    "SHFE.cu2701",
];

fn td(raw: &str) -> TradingDate {
    TradingDate::parse(raw).unwrap()
}

fn ts(raw: &str) -> Timestamp {
    Timestamp::parse(raw).unwrap()
}

fn sym(raw: &str) -> ContractSymbol {
    ContractSymbol::parse(raw).unwrap()
}

fn cny(amount: f64) -> FeeSpec {
    FeeSpec::cny_per_lot(amount).unwrap()
}

fn baseline() -> FeeArchive {
    let fee = cny(1.0);
    let cap_date = td("2027-01-01");
    let cap_instant = ts("2026-12-31T21:00:00+08:00");
    FeeArchive::builder(
        ts("2026-10-30T11:00:00Z"),
        td("2026-10-29"),
        td("2026-10-29"),
        ts("2026-10-29T00:00:00+08:00"),
    )
    .contracts(
        SYMBOLS
            .iter()
            .enumerate()
            .map(|(id, symbol)| {
                Contract::builder(ContractId::new(u32::try_from(id + 1).unwrap()), sym(symbol))
                    .listing_date(td("2026-01-01"))
                    .expiry_date(td("2026-12-31"))
                    .build()
            })
            .collect(),
    )
    .specs(
        (1..=6)
            .map(|id| {
                ContractSpec::builder(
                    ContractId::new(id),
                    td("2026-01-01"),
                    ts("2026-01-01T00:00:00+08:00"),
                )
                .lot_size(10.0)
                .tick_size(1.0)
                .trading_date_to(cap_date)
                .effective_to(cap_instant)
                .build()
            })
            .collect(),
    )
    .fees(
        (1..=6)
            .map(|id| {
                ContractFee::builder(
                    ContractId::new(id),
                    td("2026-10-29"),
                    ts("2026-10-29T00:00:00+08:00"),
                )
                .buy_margin_percent(10.0)
                .sell_margin_percent(10.0)
                .open_fee(fee.clone())
                .close_yesterday_fee(fee.clone())
                .close_today_fee(fee.clone())
                .trading_status(TradingStatus::Unknown)
                .trading_date_to(cap_date)
                .effective_to(cap_instant)
                .build()
            })
            .collect(),
    )
    .build()
}

fn batch(bytes: &[u8], days: &[&str]) -> Value {
    json!({
        "baseline_sha256": sha256_hex(bytes),
        "previous_through": "2026-10-29",
        "trading_days": days,
        "generated_at": "2026-11-02T11:00:00.123456Z",
        "snapshots": days.iter().flat_map(|day| SYMBOLS.iter().map(move |symbol| {
            json!({
                "exchange": symbol.split('.').next().unwrap(),
                "trade_date": day,
                "rows": [{
                    "symbol": symbol,
                    "listing_date": "2026-01-01",
                    "expiry_date": "2026-12-31",
                    "lot_size": 10.0,
                    "tick_size": 1.0,
                    "buy_margin_percent": 10.0,
                    "sell_margin_percent": 10.0,
                    "open_fee": {"CnyPerLot": {"amount": 1.0}},
                    "close_yesterday_fee": {"CnyPerLot": {"amount": 1.0}},
                    "close_today_fee": {"CnyPerLot": {"amount": 1.0}},
                    "intraday_open_fee": null,
                    "trading_status": "Unknown",
                    "is_main_contract": false,
                    "source_updated_at": "2026-10-30T18:00:00+08:00",
                    "spec_effective_at": null,
                    "spec_trade_date": null
                }]
            })
        })).collect::<Vec<_>>()
    })
}

fn run(input: &Value, bytes: &[u8], success: bool) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("old.fmeta.zst");
    let batch_path = dir.path().join("batch.json");
    let out = dir.path().join("out");
    std::fs::write(&archive, bytes).unwrap();
    std::fs::write(&batch_path, serde_json::to_vec(input).unwrap()).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_future-meta-tools"))
        .args(["update-archive", "--archive"])
        .arg(archive)
        .arg("--input")
        .arg(batch_path)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(
        result.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    if !success {
        assert!(
            !out.exists(),
            "failed batches must not publish partial output"
        );
    }
    (dir, out)
}

#[test]
fn unchanged_preserves_exact_archive_bytes_despite_observation_and_text_changes() {
    let bytes = baseline().encode().unwrap();
    let (_dir, out) = run(&batch(&bytes, &["2026-10-30"]), &bytes, true);
    assert_eq!(std::fs::read(out.join("latest.fmeta.zst")).unwrap(), bytes);
    let report: Value =
        serde_json::from_slice(&std::fs::read(out.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report["changed"], false);
    assert_eq!(report["checked_through"], "2026-10-30");
}

fn single_contract_supplement(symbol: &str, listing: &str, expiry: &str) -> FeeArchive {
    let mut supplement = baseline();
    supplement.contracts.truncate(1);
    supplement.specs.truncate(1);
    supplement.fees.truncate(1);
    supplement.contracts[0] = Contract::builder(ContractId::new(1), sym(symbol))
        .listing_date(td(listing))
        .expiry_date(td(expiry))
        .build();
    supplement
}

#[test]
fn extend_remaps_only_new_contract_ids_and_preserves_all_baseline_history() {
    let original = baseline();
    let bytes = original.encode().unwrap();
    let mut supplement = single_contract_supplement("DCE.l2611F", "2026-01-01", "2026-12-31");
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base.fmeta.zst");
    let extra = dir.path().join("extra.fmeta.zst");
    std::fs::write(&base, &bytes).unwrap();
    std::fs::write(&extra, supplement.encode().unwrap()).unwrap();
    let run_extend = |out: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_future-meta-tools"))
            .arg("extend-archive")
            .arg("--archive")
            .arg(&base)
            .arg("--supplement")
            .arg(&extra)
            .arg("--baseline-sha256")
            .arg(sha256_hex(&bytes))
            .args(["--checked-through", "2026-10-30", "--out"])
            .arg(out)
            .output()
            .unwrap()
    };
    let out = dir.path().join("out");
    let result = run_extend(&out);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(&merged.contracts[..6], original.contracts.as_slice());
    assert_eq!(&merged.fees[..6], original.fees.as_slice());
    assert_eq!(&merged.specs[..6], original.specs.as_slice());
    assert_eq!(merged.contracts[6].id.get(), 7);
    assert_eq!(merged.contracts[6].symbol.as_str(), "DCE.l2611F");
    assert_eq!(merged.fees[6].contract_id.get(), 7);
    assert_eq!(merged.specs[6].contract_id.get(), 7);

    // Overlapping symbol+lifecycle generation must fail.
    supplement.contracts[0] = original.contracts[0].clone();
    std::fs::write(&extra, supplement.encode().unwrap()).unwrap();
    let rejected = dir.path().join("overlap");
    assert!(!run_extend(&rejected).status.success());
    assert!(!rejected.exists());

    // Fee after checked_through must fail.
    supplement = single_contract_supplement("DCE.l2611F", "2026-01-01", "2026-12-31");
    let mut future_fee = supplement.fees[0].clone();
    future_fee.trading_date = td("2026-11-02");
    future_fee.effective_from = ts("2026-10-30T21:00:00+08:00");
    supplement.fees = vec![future_fee];
    supplement.history_start = td("2026-11-02");
    supplement.last_fee_change_date = td("2026-11-02");
    supplement.history_start_instant = ts("2026-10-30T21:00:00+08:00");
    std::fs::write(&extra, supplement.encode().unwrap()).unwrap();
    let rejected = dir.path().join("future");
    assert!(!run_extend(&rejected).status.success());
    assert!(!rejected.exists());

    // Spec ended before expiry cap (valid archive, incomplete supplement lifecycle) must fail.
    supplement = single_contract_supplement("DCE.l2611F", "2026-01-01", "2026-12-31");
    supplement.specs[0].trading_date_to = Some(td("2026-12-30"));
    supplement.specs[0].effective_to = Some(ts("2026-12-29T21:00:00+08:00"));
    supplement.fees[0].trading_date_to = Some(td("2026-12-30"));
    supplement.fees[0].effective_to = Some(ts("2026-12-29T21:00:00+08:00"));
    std::fs::write(&extra, supplement.encode().unwrap()).unwrap();
    let rejected = dir.path().join("uncapped-expired");
    assert!(!run_extend(&rejected).status.success());
    assert!(!rejected.exists());

    // Missing listing in supplement fails extend; unordered fees fail Schema 5 encode.
    supplement = single_contract_supplement("DCE.l2611F", "2026-01-01", "2026-12-31");
    supplement.contracts[0] = Contract::builder(ContractId::new(1), sym("DCE.l2611F"))
        .expiry_date(td("2026-12-31"))
        .build();
    std::fs::write(&extra, supplement.encode().unwrap()).unwrap();
    let rejected = dir.path().join("missing-listing");
    assert!(!run_extend(&rejected).status.success());
    assert!(!rejected.exists());

    supplement = single_contract_supplement("DCE.l2611F", "2026-01-01", "2026-12-31");
    let mut earlier = supplement.fees[0].clone();
    earlier.trading_date = td("2026-10-28");
    earlier.effective_from = ts("2026-10-28T00:00:00+08:00");
    earlier.trading_date_to = Some(td("2026-10-29"));
    earlier.effective_to = Some(ts("2026-10-29T00:00:00+08:00"));
    supplement.fees.push(earlier);
    supplement.history_start = td("2026-10-28");
    supplement.history_start_instant = ts("2026-10-28T00:00:00+08:00");
    assert!(supplement.encode().is_err());
}

#[test]
fn missed_days_preserve_change_then_reversion() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30", "2026-11-02"]);
    input["snapshots"][0]["rows"][0]["open_fee"] = json!({"CnyPerLot": {"amount": 2.0}});
    let (_dir, out) = run(&input, &bytes, true);
    let archive =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let versions: Vec<_> = archive
        .fees
        .iter()
        .filter(|v| v.contract_id.get() == 1)
        .collect();
    assert_eq!(versions.len(), 3);
    assert_eq!(versions[1].open_fee, cny(2.0));
    assert_eq!(versions[2].open_fee, cny(1.0));
    assert_eq!(versions[0].trading_date_to, Some(td("2026-10-30")));
    assert_eq!(
        versions[0].effective_to,
        Some(ts("2026-10-29T21:00:00+08:00"))
    );
    assert_eq!(versions[1].trading_date_to, Some(td("2026-11-02")));
    assert_eq!(
        versions[1].effective_to,
        Some(ts("2026-10-30T21:00:00+08:00"))
    );
}

#[test]
fn incomplete_exchange_or_missing_active_contract_never_publishes() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30"]);
    input["snapshots"].as_array_mut().unwrap().pop();
    run(&input, &bytes, false);
    let mut input = batch(&bytes, &["2026-10-30"]);
    input["snapshots"][0]["rows"] = json!([]);
    run(&input, &bytes, false);
}

#[test]
fn invalid_parameters_and_mismatched_baseline_fail_closed() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30"]);
    input["snapshots"][0]["rows"][0]["buy_margin_percent"] = Value::Null;
    run(&input, &bytes, false);
    input = batch(&bytes, &["2026-10-30"]);
    input["baseline_sha256"] = json!("0".repeat(64));
    run(&input, &bytes, false);
}

#[test]
fn specification_and_margin_changes_are_versions_without_renumbering_contracts() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30"]);
    let row = &mut input["snapshots"][0]["rows"][0];
    row["lot_size"] = json!(20.0);
    row["spec_effective_at"] = json!("2026-10-30T00:00:00+08:00");
    row["buy_margin_percent"] = json!(12.0);
    let (_dir, out) = run(&input, &bytes, true);
    let archive =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(archive.contracts[0].id.get(), 1);
    assert_eq!(
        archive
            .specs
            .iter()
            .filter(|v| v.contract_id.get() == 1)
            .count(),
        2
    );
    assert_eq!(
        archive
            .fees
            .iter()
            .filter(|v| v.contract_id.get() == 1)
            .count(),
        2
    );
    let meta = FutureMeta::from_archive(archive).unwrap();
    let h = meta.resolve("CFFEX.IF2611").unwrap();
    assert_eq!(meta.get_on(h, td("2026-10-30")).unwrap().lot_size, 20.0);
}

#[test]
fn finite_lifecycle_caps_survive_fee_and_specification_transitions() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30"]);
    let row = &mut input["snapshots"][0]["rows"][0];
    row["tick_size"] = json!(0.5);
    row["spec_effective_at"] = json!("2026-10-30T00:00:00+08:00");
    row["open_fee"] = json!({"CnyPerLot": {"amount": 2.0}});
    let (_dir, out) = run(&input, &bytes, true);
    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let spec = updated
        .specs
        .iter()
        .rev()
        .find(|v| v.contract_id.get() == 1)
        .unwrap();
    let fee = updated
        .fees
        .iter()
        .rev()
        .find(|v| v.contract_id.get() == 1)
        .unwrap();
    assert_eq!(spec.trading_date_to, Some(td("2027-01-01")));
    assert_eq!(spec.effective_to, Some(ts("2026-12-31T21:00:00+08:00")));
    assert_eq!(fee.trading_date_to, Some(td("2027-01-01")));
    assert_eq!(fee.effective_to, Some(ts("2026-12-31T21:00:00+08:00")));
}

#[test]
fn official_expiry_correction_moves_only_lifecycle_derived_caps() {
    let mut archive = baseline();
    archive.contracts[0].expiry_date = Some(td("2026-12-30"));
    archive.specs[0].trading_date_to = Some(td("2026-12-31"));
    archive.specs[0].effective_to = Some(ts("2026-12-30T21:00:00+08:00"));
    archive.fees[0].trading_date_to = Some(td("2026-12-31"));
    archive.fees[0].effective_to = Some(ts("2026-12-30T21:00:00+08:00"));
    let bytes = archive.encode().unwrap();
    let input = batch(&bytes, &["2026-10-30"]);
    let (_dir, out) = run(&input, &bytes, true);
    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(updated.specs[0].trading_date_to, Some(td("2027-01-01")));
    assert_eq!(
        updated.specs[0].effective_to,
        Some(ts("2026-12-31T21:00:00+08:00"))
    );
    assert_eq!(updated.fees[0].trading_date_to, Some(td("2027-01-01")));
    assert_eq!(
        updated.fees[0].effective_to,
        Some(ts("2026-12-31T21:00:00+08:00"))
    );
    let meta = FutureMeta::from_archive(updated).unwrap();
    let h = meta.resolve("CFFEX.IF2611").unwrap();
    assert!(meta.get_on(h, td("2026-12-31")).is_ok());
}

#[test]
fn new_contract_specification_is_unavailable_after_its_confirmed_expiry() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30"]);
    let mut added = input["snapshots"][2]["rows"][0].clone();
    added["symbol"] = json!("DCE.m2711");
    input["snapshots"][2]["rows"]
        .as_array_mut()
        .unwrap()
        .push(added);
    let (_dir, out) = run(&input, &bytes, true);
    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(
        updated
            .contracts
            .iter()
            .find(|c| c.symbol.as_str() == "DCE.m2711")
            .unwrap()
            .id
            .get(),
        7
    );
    let meta = FutureMeta::from_archive(updated).unwrap();
    let h = meta.resolve("DCE.m2711").unwrap();
    assert!(meta.get_on(h, td("2027-01-01")).is_err());
}

#[test]
fn explicit_next_trading_day_allows_a_verified_night_specification_boundary() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-11-03"]);
    input["previous_through"] = json!("2026-11-02");
    let row = &mut input["snapshots"][5]["rows"][0];
    row["lot_size"] = json!(20.0);
    row["spec_effective_at"] = json!("2026-11-02T21:00:00+08:00");
    row["spec_trade_date"] = json!("2026-11-03");
    let (_dir, out) = run(&input, &bytes, true);
    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let spec = updated
        .specs
        .iter()
        .rev()
        .find(|v| v.contract_id.get() == 6)
        .unwrap();
    assert_eq!(spec.trading_date, td("2026-11-03"));
    assert_eq!(spec.effective_from, ts("2026-11-02T21:00:00+08:00"));
}

#[test]
fn new_product_launch_preserves_ids_and_every_daily_fee_transition() {
    let original = baseline();
    let bytes = original.encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30", "2026-11-02", "2026-11-03"]);
    for snapshot in input["snapshots"].as_array_mut().unwrap() {
        if snapshot["exchange"] != "GFEX" {
            continue;
        }
        let mut row = snapshot["rows"][0].clone();
        row["symbol"] = json!("GFEX.aa2706");
        row["listing_date"] = json!("2026-10-30");
        row["expiry_date"] = json!("2027-06-14");
        row["lot_size"] = json!(1.0);
        row["tick_size"] = json!(20.0);
        row["spec_effective_at"] = Value::Null;
        row["spec_trade_date"] = json!("2026-10-30");
        row["open_fee"] = json!({
            "CnyPerLot": {
                "amount": if snapshot["trade_date"] == "2026-11-02" { 2.0 } else { 1.0 }
            }
        });
        snapshot["rows"].as_array_mut().unwrap().push(row);
    }
    let (_dir, out) = run(&input, &bytes, true);
    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(&merged.contracts[..6], original.contracts.as_slice());
    let new = &merged.contracts[6];
    assert_eq!(new.id.get(), 7);
    assert_eq!(new.symbol.as_str(), "GFEX.aa2706");
    assert_eq!(new.listing_date, Some(td("2026-10-30")));
    let new_spec = merged
        .specs
        .iter()
        .find(|s| s.contract_id == new.id)
        .unwrap();
    assert_eq!((new_spec.lot_size, new_spec.tick_size), (1.0, 20.0));
    let versions: Vec<_> = merged
        .fees
        .iter()
        .filter(|version| version.contract_id == new.id)
        .collect();
    assert_eq!(
        versions.iter().map(|v| &v.open_fee).collect::<Vec<_>>(),
        vec![&cny(1.0), &cny(2.0), &cny(1.0)]
    );
    assert_eq!(versions[0].trading_date, td("2026-10-30"));
    assert_eq!(versions[0].effective_from, ts("2026-10-29T21:00:00+08:00"));
    assert_eq!(versions[0].trading_date_to, Some(td("2026-11-02")));
    assert_eq!(
        versions[0].effective_to,
        Some(ts("2026-10-30T21:00:00+08:00"))
    );
}

#[test]
fn unchanged_day_after_contract_expiry_keeps_archive_bytes_and_manifest_identical() {
    let mut archive = baseline();
    archive.contracts.push(
        Contract::builder(ContractId::new(7), sym("CFFEX.IF2612"))
            .listing_date(td("2026-01-01"))
            .expiry_date(td("2026-12-31"))
            .build(),
    );
    archive.specs.push(
        ContractSpec::builder(
            ContractId::new(7),
            td("2026-01-01"),
            ts("2026-01-01T00:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(1.0)
        .trading_date_to(td("2027-01-01"))
        .effective_to(ts("2026-12-31T21:00:00+08:00"))
        .build(),
    );
    archive.fees.push(
        ContractFee::builder(
            ContractId::new(7),
            td("2026-10-29"),
            ts("2026-10-29T00:00:00+08:00"),
        )
        .buy_margin_percent(10.0)
        .sell_margin_percent(10.0)
        .open_fee(cny(1.0))
        .close_yesterday_fee(cny(1.0))
        .close_today_fee(cny(1.0))
        .trading_status(TradingStatus::Unknown)
        .trading_date_to(td("2027-01-01"))
        .effective_to(ts("2026-12-31T21:00:00+08:00"))
        .build(),
    );
    archive.contracts[0].expiry_date = Some(td("2026-10-29"));
    archive.specs[0].trading_date_to = Some(td("2026-10-30"));
    archive.specs[0].effective_to = Some(ts("2026-10-29T21:00:00+08:00"));
    archive.fees[0].trading_date_to = Some(td("2026-10-30"));
    archive.fees[0].effective_to = Some(ts("2026-10-29T21:00:00+08:00"));
    let bytes = archive.encode().unwrap();

    let mut input = batch(&bytes, &["2026-10-30"]);
    input["snapshots"][0]["rows"][0]["symbol"] = json!("CFFEX.IF2612");
    let (_dir, out) = run(&input, &bytes, true);

    assert_eq!(std::fs::read(out.join("latest.fmeta.zst")).unwrap(), bytes);
    let report: Value =
        serde_json::from_slice(&std::fs::read(out.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report["changed"], false);
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["schema_version"], SCHEMA_VERSION);
    assert!(manifest.get("fee_effective_from").is_none());
}

#[test]
fn multi_generation_same_symbol_czce_sr801_coexists_and_updates_independently() {
    let mut archive = baseline();
    archive.contracts.push(
        Contract::builder(ContractId::new(7), sym("CZCE.SR801"))
            .listing_date(td("2017-01-16"))
            .expiry_date(td("2018-01-12"))
            .build(),
    );
    archive.specs.push(
        ContractSpec::builder(
            ContractId::new(7),
            td("2017-01-16"),
            ts("2017-01-16T00:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(1.0)
        .trading_date_to(td("2018-01-13"))
        .effective_to(ts("2018-01-12T21:00:00+08:00"))
        .build(),
    );
    archive.fees.push(
        ContractFee::builder(
            ContractId::new(7),
            td("2018-01-02"),
            ts("2018-01-02T00:00:00+08:00"),
        )
        .buy_margin_percent(7.0)
        .sell_margin_percent(7.0)
        .open_fee(cny(3.0))
        .close_yesterday_fee(cny(3.0))
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Unknown)
        .trading_date_to(td("2018-01-13"))
        .effective_to(ts("2018-01-12T21:00:00+08:00"))
        .build(),
    );
    archive.history_start = td("2018-01-02");
    archive.history_start_instant = ts("2018-01-02T00:00:00+08:00");
    archive.canonicalize();
    let bytes = archive.encode().unwrap();

    let mut input = batch(&bytes, &["2026-10-30"]);
    let mut new_sr = input["snapshots"][1]["rows"][0].clone();
    new_sr["symbol"] = json!("CZCE.SR801");
    new_sr["listing_date"] = json!("2026-10-30");
    new_sr["expiry_date"] = json!("2028-01-14");
    new_sr["lot_size"] = json!(10.0);
    new_sr["tick_size"] = json!(2.0);
    new_sr["open_fee"] = json!({"CnyPerLot": {"amount": 4.5}});
    input["snapshots"][1]["rows"]
        .as_array_mut()
        .unwrap()
        .push(new_sr);
    let (_dir, out) = run(&input, &bytes, true);

    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let sr_gens: Vec<_> = updated
        .contracts
        .iter()
        .filter(|c| c.symbol.as_str() == "CZCE.SR801")
        .collect();
    assert_eq!(sr_gens.len(), 2);
    assert_ne!(sr_gens[0].id, sr_gens[1].id);
    let meta = FutureMeta::from_archive(updated).unwrap();
    let h_old = meta.resolve_on("CZCE.SR801", td("2018-01-05")).unwrap();
    let h_new = meta.resolve_on("CZCE.SR801", td("2026-10-30")).unwrap();
    assert_ne!(h_old, h_new);
    assert_eq!(
        meta.get_on(h_old, td("2018-01-05")).unwrap().open_fee,
        cny(3.0)
    );
    let new_state = meta.get_on(h_new, td("2026-10-30")).unwrap();
    assert_eq!(new_state.open_fee, cny(4.5));
    assert_eq!(new_state.tick_size, 2.0);
}

#[test]
fn expiry_revisions_update_observed_and_without_observations_and_reject_invariant_violations() {
    let mut archive = baseline();
    archive.contracts.push(
        Contract::builder(ContractId::new(7), sym("CFFEX.IF2703"))
            .listing_date(td("2026-11-16"))
            .expiry_date(td("2027-03-19"))
            .build(),
    );
    archive.specs.push(
        ContractSpec::builder(
            ContractId::new(7),
            td("2026-11-16"),
            ts("2026-11-16T00:00:00+08:00"),
        )
        .lot_size(300.0)
        .tick_size(0.2)
        .trading_date_to(td("2027-03-20"))
        .effective_to(ts("2027-03-19T21:00:00+08:00"))
        .build(),
    );
    archive.canonicalize();
    let bytes = archive.encode().unwrap();

    // Positive: revise both observed CFFEX.IF2611 and pending CFFEX.IF2703
    let mut input = batch(&bytes, &["2026-10-30"]);
    input["snapshots"][0]["rows"][0]["expiry_date"] = json!("2027-01-15");
    input["without_observations"] = json!(["CFFEX.IF2703@2026-11-16"]);
    input["expiry_revisions"] = json!([
        {"symbol": "CFFEX.IF2611", "listing_date": "2026-01-01", "expiry_date": "2027-01-15"},
        {"symbol": "CFFEX.IF2703", "listing_date": "2026-11-16", "expiry_date": "2027-03-26"}
    ]);
    let (_dir, out) = run(&input, &bytes, true);
    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let meta = FutureMeta::from_archive(updated.clone()).unwrap();
    let h1 = meta.resolve("CFFEX.IF2611").unwrap();
    let h7 = meta.resolve("CFFEX.IF2703").unwrap();
    let s1 = meta.get_on(h1, td("2027-01-15")).unwrap();
    assert_eq!(s1.expiry_date, Some(td("2027-01-15")));
    let c7 = updated
        .contracts
        .iter()
        .find(|c| c.id == h7.contract_id())
        .unwrap();
    assert_eq!(c7.expiry_date, Some(td("2027-03-26")));
    assert_eq!(
        meta.resolve_on("CFFEX.IF2703", td("2027-03-26")).unwrap(),
        h7
    );
    let spec7 = updated
        .specs
        .iter()
        .find(|s| s.contract_id == h7.contract_id())
        .unwrap();
    assert_eq!(spec7.trading_date_to, Some(td("2027-03-27")));

    // Reject #8 violation (new expiry cap <= active fee start 2026-10-29)
    let mut bad8 = batch(&bytes, &["2026-10-30"]);
    bad8["snapshots"][0]["rows"][0]["expiry_date"] = json!("2026-10-28");
    bad8["without_observations"] = json!(["CFFEX.IF2703@2026-11-16"]);
    bad8["expiry_revisions"] = json!([
        {"symbol": "CFFEX.IF2611", "listing_date": "2026-01-01", "expiry_date": "2026-10-28"}
    ]);
    run(&bad8, &bytes, false);

    // Reject #12 violation (historical fee ends after revised expiry cap)
    let mut with_gap_end = baseline();
    with_gap_end.fees[0].trading_date_to = Some(td("2026-12-20"));
    with_gap_end.fees[0].effective_to = Some(ts("2026-12-19T21:00:00+08:00"));
    let gap_bytes = with_gap_end.encode().unwrap();
    let mut bad12 = batch(&gap_bytes, &["2026-10-30"]);
    bad12["snapshots"][0]["rows"][0]["expiry_date"] = json!("2026-12-10");
    bad12["expiry_revisions"] = json!([
        {"symbol": "CFFEX.IF2611", "listing_date": "2026-01-01", "expiry_date": "2026-12-10"}
    ]);
    run(&bad12, &gap_bytes, false);

    // Reject #10 violation (spec had an explicit interior boundary mismatch / fee loses coverage)
    // Case: spec has 2 segments [2026-01-01..2026-11-01) and [2026-11-01..2026-12-31),
    // fee ends at 2026-12-31 (covered across both), revision tries to move expiry to 2026-10-31
    // leaving spec[1] at #8; alternatively revision moves listing > new_expiry.
    let mut bad_lifecycle = batch(&bytes, &["2026-10-30"]);
    bad_lifecycle["without_observations"] = json!(["CFFEX.IF2703@2026-11-16"]);
    bad_lifecycle["expiry_revisions"] = json!([
        {"symbol": "CFFEX.IF2703", "listing_date": "2026-11-16", "expiry_date": "2026-11-15"}
    ]);
    run(&bad_lifecycle, &bytes, false);
}

#[test]
fn without_observations_pending_backfill_and_missing_observation_rejection() {
    let mut archive = baseline();
    archive.contracts.push(
        Contract::builder(ContractId::new(7), sym("CFFEX.IC2612"))
            .listing_date(td("2026-11-02"))
            .expiry_date(td("2026-12-18"))
            .build(),
    );
    archive.specs.push(
        ContractSpec::builder(
            ContractId::new(7),
            td("2026-11-02"),
            ts("2026-10-30T21:00:00+08:00"),
        )
        .lot_size(200.0)
        .tick_size(0.2)
        .trading_date_to(td("2026-12-19"))
        .effective_to(ts("2026-12-18T21:00:00+08:00"))
        .build(),
    );
    let bytes = archive.encode().unwrap();

    // 1. On 2026-10-30 (< listing_date 2026-11-02): must declare CFFEX.IC2612@2026-11-02
    let mut ok_pending = batch(&bytes, &["2026-10-30"]);
    ok_pending["without_observations"] = json!(["CFFEX.IC2612@2026-11-02"]);
    run(&ok_pending, &bytes, true);

    // Omitting it or adding an extra unknown key must fail
    let mut missing_decl = batch(&bytes, &["2026-10-30"]);
    missing_decl["without_observations"] = json!([]);
    run(&missing_decl, &bytes, false);

    let mut extra_decl = batch(&bytes, &["2026-10-30"]);
    extra_decl["without_observations"] =
        json!(["CFFEX.IC2612@2026-11-02", "CFFEX.IH2703@2026-12-01"]);
    run(&extra_decl, &bytes, false);

    // 2. On 2026-11-02 (== listing_date): observation backfills first fee and clears without_observations
    let mut backfill = batch(&bytes, &["2026-10-30", "2026-11-02"]);
    backfill["without_observations"] = json!([]);
    let mut ic_row = backfill["snapshots"][0]["rows"][0].clone();
    ic_row["symbol"] = json!("CFFEX.IC2612");
    ic_row["listing_date"] = json!("2026-11-02");
    ic_row["expiry_date"] = json!("2026-12-18");
    ic_row["lot_size"] = json!(200.0);
    ic_row["tick_size"] = json!(0.2);
    ic_row["open_fee"] = json!({"TurnoverRatePerTenThousand": {"rate": 0.23}});
    // Push IC2612 to the 2026-11-02 CFFEX snapshot (index 6)
    backfill["snapshots"][6]["rows"]
        .as_array_mut()
        .unwrap()
        .push(ic_row);
    let (_dir, out) = run(&backfill, &bytes, true);
    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let ic_fees: Vec<_> = updated
        .fees
        .iter()
        .filter(|f| f.contract_id.get() == 7)
        .collect();
    assert_eq!(ic_fees.len(), 1);
    assert_eq!(ic_fees[0].trading_date, td("2026-11-02"));
    assert_eq!(ic_fees[0].effective_from, ts("2026-10-30T21:00:00+08:00"));
    assert_eq!(ic_fees[0].trading_date_to, Some(td("2026-12-19")));
    assert_eq!(
        ic_fees[0].effective_to,
        Some(ts("2026-12-18T21:00:00+08:00"))
    );

    // Missing observation on 2026-11-02 must fail even if declared in without_observations
    let mut missing_obs = batch(&bytes, &["2026-10-30", "2026-11-02"]);
    missing_obs["without_observations"] = json!(["CFFEX.IC2612@2026-11-02"]);
    run(&missing_obs, &bytes, false);
}

#[test]
fn intraday_spec_effective_at_is_rejected() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30"]);
    let row = &mut input["snapshots"][0]["rows"][0];
    row["lot_size"] = json!(20.0);
    row["spec_effective_at"] = json!("2026-10-30T10:30:00+08:00");
    run(&input, &bytes, false);
}

#[test]
fn schema5_manifest_omits_fee_effective_from_and_preserves_microsecond_generated_at() {
    let bytes = baseline().encode().unwrap();
    let mut input = batch(&bytes, &["2026-10-30"]);
    input["snapshots"][0]["rows"][0]["open_fee"] = json!({"CnyPerLot": {"amount": 2.5}});
    let (_dir, out) = run(&input, &bytes, true);
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["schema_version"], SCHEMA_VERSION);
    assert_eq!(manifest["history_start"], "2026-10-29T00:00:00+08:00");
    assert_eq!(manifest["history_end"], "2026-10-30T00:00:00+08:00");
    assert!(manifest.get("fee_effective_from").is_none());
    let gen_str = manifest["generated_at"].as_str().unwrap();
    assert!(
        gen_str.contains(".123456"),
        "expected preserved microseconds in {gen_str}"
    );
    let updated =
        FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(updated.generated_at, ts("2026-11-02T11:00:00.123456Z"));
}

fn run_output(
    input: &Value,
    bytes: &[u8],
) -> (tempfile::TempDir, std::path::PathBuf, std::process::Output) {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("old.fmeta.zst");
    let batch_path = dir.path().join("batch.json");
    let out = dir.path().join("out");
    std::fs::write(&archive, bytes).unwrap();
    std::fs::write(&batch_path, serde_json::to_vec(input).unwrap()).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_future-meta-tools"))
        .args(["update-archive", "--archive"])
        .arg(archive)
        .arg("--input")
        .arg(batch_path)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    (dir, out, result)
}

fn suspension_baseline() -> FeeArchive {
    let mut archive = baseline();
    let fee = cny(1.0);
    let cap_date = td("2027-01-16");
    let cap_instant = ts("2027-01-15T21:00:00+08:00");
    for (id, symbol) in [(7u32, "CZCE.JR701"), (8u32, "CZCE.WH701")] {
        archive.contracts.push(
            Contract::builder(ContractId::new(id), sym(symbol))
                .listing_date(td("2026-01-19"))
                .expiry_date(td("2027-01-15"))
                .build(),
        );
        archive.specs.push(
            ContractSpec::builder(
                ContractId::new(id),
                td("2026-01-19"),
                ts("2026-01-19T00:00:00+08:00"),
            )
            .lot_size(20.0)
            .tick_size(1.0)
            .trading_date_to(cap_date)
            .effective_to(cap_instant)
            .build(),
        );
        archive.fees.push(
            ContractFee::builder(
                ContractId::new(id),
                td("2026-10-29"),
                ts("2026-10-29T00:00:00+08:00"),
            )
            .buy_margin_percent(10.0)
            .sell_margin_percent(10.0)
            .open_fee(fee.clone())
            .close_yesterday_fee(fee.clone())
            .close_today_fee(fee.clone())
            .trading_status(TradingStatus::Unknown)
            .trading_date_to(cap_date)
            .effective_to(cap_instant)
            .build(),
        );
    }
    archive.canonicalize();
    archive
}

fn czce_row(symbol: &str, expiry: &str, open_fee: f64) -> Value {
    json!({
        "symbol": symbol,
        "listing_date": "2026-01-19",
        "expiry_date": expiry,
        "lot_size": 20.0,
        "tick_size": 1.0,
        "buy_margin_percent": 10.0,
        "sell_margin_percent": 10.0,
        "open_fee": {"CnyPerLot": {"amount": open_fee}},
        "close_yesterday_fee": {"CnyPerLot": {"amount": open_fee}},
        "close_today_fee": {"CnyPerLot": {"amount": open_fee}},
        "intraday_open_fee": null,
        "trading_status": "Unknown",
        "is_main_contract": false,
        "source_updated_at": null,
        "spec_effective_at": null,
        "spec_trade_date": null
    })
}

#[test]
#[allow(clippy::too_many_lines)]
fn trading_suspension_closes_fee_gap_stays_idempotent_and_resumes_cleanly() {
    let base_bytes = suspension_baseline().encode().unwrap();

    // 1. Without suspension declaration, missing JR701 + WH701 reports all missing products/contracts.
    let undeclared = batch(&base_bytes, &["2026-10-30"]);
    let (_d0, out0, res0) = run_output(&undeclared, &base_bytes);
    assert!(!res0.status.success());
    assert!(!out0.exists());
    let stderr0 = String::from_utf8_lossy(&res0.stderr);
    assert!(stderr0.contains("2 total"), "unexpected stderr: {stderr0}");
    assert!(stderr0.contains("CZCE.JR"), "unexpected stderr: {stderr0}");
    assert!(stderr0.contains("CZCE.WH"), "unexpected stderr: {stderr0}");
    assert!(
        stderr0.contains("CZCE.JR701@2026-01-19"),
        "unexpected stderr: {stderr0}"
    );
    assert!(
        stderr0.contains("CZCE.WH701@2026-01-19"),
        "unexpected stderr: {stderr0}"
    );

    // 2. Declared suspension on 2026-10-30 closes fee intervals cleanly without altering expiry_date.
    let mut day1 = batch(&base_bytes, &["2026-10-30"]);
    day1["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null},
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    let (_d1, out1) = run(&day1, &base_bytes, true);
    let report1: Value =
        serde_json::from_slice(&std::fs::read(out1.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report1["changed"], true);
    let bytes1 = std::fs::read(out1.join("latest.fmeta.zst")).unwrap();
    let meta1 = FutureMeta::from_encoded_bytes(&bytes1).unwrap();
    let jr_handle = meta1.resolve("CZCE.JR701").unwrap();
    let jr_info = meta1.contract(jr_handle).unwrap();
    assert_eq!(jr_info.expiry_date, Some(td("2027-01-15")));
    assert!(meta1.get_on(jr_handle, td("2026-10-29")).is_ok());
    assert_eq!(
        meta1
            .get_on(jr_handle, td("2026-10-30"))
            .unwrap_err()
            .code(),
        future_meta::ErrorCode::NoVersionAt
    );
    assert_eq!(
        meta1
            .get_at(jr_handle, ts("2026-10-29T21:00:00+08:00"))
            .unwrap_err()
            .code(),
        future_meta::ErrorCode::NoVersionAt
    );
    assert!(
        meta1
            .all_on(td("2026-10-29"))
            .unwrap()
            .iter()
            .any(|s| s.symbol.as_str() == "CZCE.JR701")
    );
    assert!(
        !meta1
            .all_on(td("2026-10-30"))
            .unwrap()
            .iter()
            .any(|s| s.symbol.as_str() == "CZCE.JR701" || s.symbol.as_str() == "CZCE.WH701")
    );

    // 3. Subsequent suspended trading day (2026-11-02) is bit-for-bit idempotent.
    let mut day2 = batch(&bytes1, &["2026-11-02"]);
    day2["previous_through"] = json!("2026-10-30");
    day2["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null},
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    let (_d2, out2) = run(&day2, &bytes1, true);
    let report2: Value =
        serde_json::from_slice(&std::fs::read(out2.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report2["changed"], false);
    assert_eq!(
        std::fs::read(out2.join("latest.fmeta.zst")).unwrap(),
        bytes1
    );

    // 4. Resumption on 2026-11-03: JR701 keeps identical fee + extends expiry via expiry_revisions;
    //    WH701 changes fee to 2.0. Both must reopen fresh intervals while preserving the gap.
    let mut day3 = batch(&bytes1, &["2026-11-03"]);
    day3["previous_through"] = json!("2026-11-02");
    day3["expiry_revisions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "expiry_date": "2027-01-20"}
    ]);
    day3["snapshots"][1]["rows"]
        .as_array_mut()
        .unwrap()
        .push(czce_row("CZCE.JR701", "2027-01-20", 1.0));
    day3["snapshots"][1]["rows"]
        .as_array_mut()
        .unwrap()
        .push(czce_row("CZCE.WH701", "2027-01-15", 2.0));
    let (_d3, out3) = run(&day3, &bytes1, true);
    let bytes3 = std::fs::read(out3.join("latest.fmeta.zst")).unwrap();
    let archive3 = FeeArchive::decode(&bytes3).unwrap();
    archive3.validate().unwrap();
    let reencoded = archive3.encode().unwrap();
    let meta3 = FutureMeta::from_encoded_bytes(&reencoded).unwrap();

    let jr_h = meta3.resolve("CZCE.JR701").unwrap();
    let wh_h = meta3.resolve("CZCE.WH701").unwrap();
    let jr_hist = meta3.history(jr_h).unwrap();
    assert_eq!(jr_hist.len(), 2);
    assert_eq!(jr_hist[0].trading_date_from, td("2026-10-29"));
    assert_eq!(jr_hist[0].trading_date_to, Some(td("2026-10-30")));
    assert_eq!(jr_hist[1].trading_date_from, td("2026-11-03"));
    assert_eq!(jr_hist[1].trading_date_to, Some(td("2027-01-21")));
    assert_eq!(jr_hist[1].open_fee, cny(1.0));
    let wh_hist = meta3.history(wh_h).unwrap();
    assert_eq!(wh_hist.len(), 2);
    assert_eq!(wh_hist[1].open_fee, cny(2.0));

    // Verify both instant Cursors and TradingDayCursors traverse active -> gap -> resumed cleanly.
    let mut inst_cursors = meta3
        .cursors([Some(jr_h), Some(wh_h)], ts("2026-10-29T09:00:00+08:00"))
        .unwrap();
    assert!(inst_cursors.current(0).is_ok());
    inst_cursors
        .advance_to(ts("2026-10-29T21:00:00+08:00"))
        .unwrap();
    assert_eq!(
        inst_cursors.current(0).unwrap_err().code(),
        future_meta::ErrorCode::NoVersionAt
    );
    inst_cursors
        .advance_to(ts("2026-11-02T21:00:00+08:00"))
        .unwrap();
    assert!(inst_cursors.current(0).is_ok());
    assert!(inst_cursors.current(1).is_ok());

    let mut day_cursors = meta3
        .trading_day_cursors([Some(jr_h), Some(wh_h)], td("2026-10-29"))
        .unwrap();
    assert!(day_cursors.current(0).is_ok());
    day_cursors.advance_to(td("2026-10-30")).unwrap();
    assert_eq!(
        day_cursors.current(0).unwrap_err().code(),
        future_meta::ErrorCode::NoVersionAt
    );
    day_cursors.advance_to(td("2026-11-02")).unwrap();
    assert_eq!(
        day_cursors.current(0).unwrap_err().code(),
        future_meta::ErrorCode::NoVersionAt
    );
    day_cursors.advance_to(td("2026-11-03")).unwrap();
    assert!(day_cursors.current(0).is_ok());
    assert!(day_cursors.current(1).is_ok());

    // 5. Next unchanged day after resumption (2026-11-04) is idempotent.
    let mut day4 = batch(&bytes3, &["2026-11-04"]);
    day4["previous_through"] = json!("2026-11-03");
    day4["snapshots"][1]["rows"]
        .as_array_mut()
        .unwrap()
        .push(czce_row("CZCE.JR701", "2027-01-20", 1.0));
    day4["snapshots"][1]["rows"]
        .as_array_mut()
        .unwrap()
        .push(czce_row("CZCE.WH701", "2027-01-15", 2.0));
    let (_d4, out4) = run(&day4, &bytes3, true);
    let report4: Value =
        serde_json::from_slice(&std::fs::read(out4.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report4["changed"], false);
    assert_eq!(
        std::fs::read(out4.join("latest.fmeta.zst")).unwrap(),
        bytes3
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn trading_suspension_edge_cases_and_fail_closed_guards() {
    let base_bytes = suspension_baseline().encode().unwrap();

    // 1. Observing a contract during declared suspension fails closed.
    let mut observed_during = batch(&base_bytes, &["2026-10-30"]);
    observed_during["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null},
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    observed_during["snapshots"][1]["rows"]
        .as_array_mut()
        .unwrap()
        .push(czce_row("CZCE.JR701", "2027-01-15", 1.0));
    let (_d, _o, res) = run_output(&observed_during, &base_bytes);
    assert!(!res.status.success());
    assert!(String::from_utf8_lossy(&res.stderr).contains("during declared trading suspension"));

    // 2. Retroactive suspension starting on/before previous_through while fee is still open fails closed.
    let mut retroactive = batch(&base_bytes, &["2026-10-30"]);
    retroactive["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-29", "resumed_from": null},
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    let (_d, _o, res) = run_output(&retroactive, &base_bytes);
    assert!(!res.status.success());
    assert!(String::from_utf8_lossy(&res.stderr).contains("refusing historical rewrite"));

    // 3. Holiday/weekend suspended_from strictly between prev_td and obs_td closes cleanly on obs_td.
    let mut holiday_start = batch(&base_bytes, &["2026-11-02"]);
    holiday_start["closed_weekdays"] = json!(["2026-10-30"]);
    holiday_start["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null},
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    let (_d, out_hol) = run(&holiday_start, &base_bytes, true);
    let hol_bytes = std::fs::read(out_hol.join("latest.fmeta.zst")).unwrap();
    let hol_arc = FeeArchive::decode(&hol_bytes).unwrap();
    let jr_fee = hol_arc
        .fees
        .iter()
        .find(|f| f.contract_id.get() == 7)
        .unwrap();
    assert_eq!(jr_fee.trading_date_to, Some(td("2026-11-02")));
    assert_eq!(jr_fee.effective_to, Some(ts("2026-11-02T00:00:00+08:00")));

    // 4. Already-closed fee whose close date skipped an open trading day inside declared suspension fails closed.
    let mut gap_mismatch = batch(&hol_bytes, &["2026-11-03"]);
    gap_mismatch["previous_through"] = json!("2026-11-02");
    gap_mismatch["closed_weekdays"] = json!(["2026-10-30"]);
    gap_mismatch["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-29", "resumed_from": null},
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    let (_d, _o, res) = run_output(&gap_mismatch, &hol_bytes);
    assert!(!res.status.success());
    assert!(
        String::from_utf8_lossy(&res.stderr).contains("remained open on trading day 2026-10-29")
    );

    // 5. Same-day listing + suspension without prior fee observations fails closed (#8/#13 protection).
    let mut feeless = baseline();
    feeless.contracts.push(
        Contract::builder(ContractId::new(7), sym("CZCE.JR701"))
            .listing_date(td("2026-10-30"))
            .expiry_date(td("2027-01-15"))
            .build(),
    );
    feeless.specs.push(
        ContractSpec::builder(
            ContractId::new(7),
            td("2026-10-30"),
            ts("2026-10-29T21:00:00+08:00"),
        )
        .lot_size(20.0)
        .tick_size(1.0)
        .trading_date_to(td("2027-01-16"))
        .effective_to(ts("2027-01-15T21:00:00+08:00"))
        .build(),
    );
    let feeless_bytes = feeless.encode().unwrap();
    let mut same_day = batch(&feeless_bytes, &["2026-10-30"]);
    same_day["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-10-30", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    let (_d, _o, res) = run_output(&same_day, &feeless_bytes);
    assert!(!res.status.success());
    assert!(String::from_utf8_lossy(&res.stderr).contains("without prior fee observations"));

    // 6. Missing contract on resumed_from day fails closed; shortening expiry past suspension close fails closed.
    let mut missing_resume = batch(&hol_bytes, &["2026-11-03"]);
    missing_resume["previous_through"] = json!("2026-11-02");
    missing_resume["trading_suspensions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": "2026-11-03"},
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    let (_d, _o, res) = run_output(&missing_resume, &hol_bytes);
    assert!(!res.status.success());
    assert!(String::from_utf8_lossy(&res.stderr).contains("CZCE.JR701"));

    let mut shorten_past_close = batch(&hol_bytes, &["2026-11-03"]);
    shorten_past_close["previous_through"] = json!("2026-11-02");
    shorten_past_close["expiry_revisions"] = json!([
        {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "expiry_date": "2026-10-30"}
    ]);
    shorten_past_close["trading_suspensions"] = json!([
        {"symbol": "CZCE.WH701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}
    ]);
    run(&shorten_past_close, &hol_bytes, false);

    // 7. Unknown contract / invalid resumed_from <= suspended_from / overlapping suspensions fail closed.
    for invalid in [
        json!([{"symbol": "CZCE.XX701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": null}]),
        json!([{"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": "2026-10-30"}]),
        json!([
            {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-10-30", "resumed_from": "2026-11-10"},
            {"symbol": "CZCE.JR701", "listing_date": "2026-01-19", "suspended_from": "2026-11-05", "resumed_from": null}
        ]),
    ] {
        let mut bad = batch(&base_bytes, &["2026-10-30"]);
        bad["trading_suspensions"] = invalid;
        run(&bad, &base_bytes, false);
    }
}
