use future_meta::authoring::{Contract, ContractFee, ContractSpec};
use future_meta::{
    ContractId, ContractSymbol, FeeArchive, FeeSpec, FutureMeta, FutureMetaError, Timestamp,
    TradingDate, TradingStatus,
};
use future_meta_tools::model::sha256_hex;
use serde_json::Value;
use std::path::Path;
use std::process::Command;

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

fn build_fee(
    id: u32,
    from_date: &str,
    from_instant: &str,
    to_date: &str,
    to_instant: &str,
    margin: f64,
    fee: f64,
) -> ContractFee {
    ContractFee::builder(ContractId::new(id), td(from_date), ts(from_instant))
        .buy_margin_percent(margin)
        .sell_margin_percent(margin)
        .open_fee(cny(fee))
        .close_yesterday_fee(cny(fee))
        .close_today_fee(cny(fee))
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td(to_date))
        .effective_to(ts(to_instant))
        .build()
}

fn build_spec(
    id: u32,
    from_date: &str,
    from_instant: &str,
    to_date: &str,
    to_instant: &str,
    lot_size: f64,
    tick_size: f64,
) -> ContractSpec {
    ContractSpec::builder(ContractId::new(id), td(from_date), ts(from_instant))
        .lot_size(lot_size)
        .tick_size(tick_size)
        .trading_date_to(td(to_date))
        .effective_to(ts(to_instant))
        .build()
}

/// Baseline archive starting at 2018-01-02 with:
/// - id=1: SHFE.cu1803 (2017-03-16 .. 2018-03-15), cross-boundary contract with 2 fee versions:
///   [2018-01-02 .. 2018-02-01) fee=10.0 margin=8.0
///   [2018-02-01 .. 2018-03-16) fee=12.0 margin=9.0
/// - id=2: CZCE.SR601 (2025-01-16 .. 2026-01-15), modern 2026 generation.
fn baseline_archive() -> FeeArchive {
    let mut archive = FeeArchive::builder(
        ts("2026-01-06T11:00:00Z"),
        td("2018-01-02"),
        td("2026-01-05"),
        ts("2018-01-02T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
        Contract::builder(ContractId::new(2), sym("CZCE.SR601"))
            .listing_date(td("2025-01-16"))
            .expiry_date(td("2026-01-15"))
            .build(),
    ])
    .specs(vec![
        build_spec(
            1,
            "2017-03-16",
            "2017-03-16T00:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            5.0,
            10.0,
        ),
        build_spec(
            2,
            "2025-01-16",
            "2025-01-16T00:00:00+08:00",
            "2026-01-16",
            "2026-01-15T21:00:00+08:00",
            10.0,
            1.0,
        ),
    ])
    .fees(vec![
        build_fee(
            1,
            "2018-01-02",
            "2018-01-02T00:00:00+08:00",
            "2018-02-01",
            "2018-01-31T21:00:00+08:00",
            8.0,
            10.0,
        ),
        build_fee(
            1,
            "2018-02-01",
            "2018-01-31T21:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            9.0,
            12.0,
        ),
        build_fee(
            2,
            "2026-01-05",
            "2026-01-05T00:00:00+08:00",
            "2026-01-16",
            "2026-01-15T21:00:00+08:00",
            7.0,
            3.0,
        ),
    ])
    .build();
    archive.canonicalize();
    archive
}

fn run_prepend_cli(
    base_path: &Path,
    supp_path: &Path,
    baseline_sha256: &str,
    checked_through: &str,
    out: &Path,
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_future-meta-tools"))
        .arg("prepend-archive")
        .arg("--archive")
        .arg(base_path)
        .arg("--supplement")
        .arg(supp_path)
        .arg("--baseline-sha256")
        .arg(baseline_sha256)
        .arg("--checked-through")
        .arg(checked_through)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

#[test]
fn prepend_historical_expired_contract_enables_czce_multi_generation_coexistence() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);

    // 2016 generation of CZCE.SR601 (expired before baseline_start 2018-01-02).
    let mut supplement = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2016-01-04"),
        td("2016-01-04"),
        ts("2016-01-04T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("CZCE.SR601"))
            .listing_date(td("2015-01-16"))
            .expiry_date(td("2016-01-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2015-01-16",
        "2015-01-16T00:00:00+08:00",
        "2016-01-16",
        "2016-01-15T21:00:00+08:00",
        10.0,
        1.0,
    )])
    .fees(vec![build_fee(
        1,
        "2016-01-04",
        "2016-01-04T00:00:00+08:00",
        "2016-01-16",
        "2016-01-15T21:00:00+08:00",
        6.0,
        2.5,
    )])
    .build();
    supplement.canonicalize();

    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    let supp_path = dir.path().join("supp.fmeta.zst");
    let out = dir.path().join("out");
    std::fs::write(&base_path, &base_bytes).unwrap();
    std::fs::write(&supp_path, supplement.encode().unwrap()).unwrap();

    let output = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: Value =
        serde_json::from_slice(&std::fs::read(out.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report["changed"], true);
    assert_eq!(report["historical_contracts_added"], 1);
    assert_eq!(report["cross_boundary_contracts_merged"], 0);
    assert_eq!(report["coalesced_boundary_fees"], 0);

    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(merged.history_start, td("2016-01-04"));
    assert_eq!(merged.last_fee_change_date, td("2026-01-05"));
    assert_eq!(merged.contracts.len(), 3);
    // Baseline contract IDs 1 and 2 preserved, new historical generation allocated ID 3.
    assert_eq!(merged.contracts[0].id.get(), 1);
    assert_eq!(merged.contracts[1].id.get(), 2);
    assert_eq!(merged.contracts[2].id.get(), 3);
    assert_eq!(merged.contracts[2].symbol.as_str(), "CZCE.SR601");
    assert_eq!(merged.contracts[2].listing_date, Some(td("2015-01-16")));

    let meta = FutureMeta::from_archive(merged).unwrap();
    assert!(matches!(
        meta.resolve("CZCE.SR601"),
        Err(FutureMetaError::AmbiguousContract { .. })
    ));

    let h_2016 = meta.resolve_on("CZCE.SR601", td("2016-01-04")).unwrap();
    let h_2026 = meta.resolve_on("CZCE.SR601", td("2026-01-05")).unwrap();
    assert_ne!(h_2016, h_2026);
    assert_eq!(h_2016.contract_id().get(), 3);
    assert_eq!(h_2026.contract_id().get(), 2);

    let state_2016 = meta.get_on(h_2016, td("2016-01-04")).unwrap();
    assert_eq!(state_2016.open_fee, cny(2.5));
    assert_eq!(state_2016.buy_margin_percent, 6.0);
    assert_eq!(state_2016.expiry_date, Some(td("2016-01-15")));

    let state_2026 = meta.get_on(h_2026, td("2026-01-05")).unwrap();
    assert_eq!(state_2026.open_fee, cny(3.0));
    assert_eq!(state_2026.buy_margin_percent, 7.0);
    assert_eq!(state_2026.expiry_date, Some(td("2026-01-15")));
}

#[test]
fn prepend_cross_boundary_coalesces_equal_boundary_fee_without_fake_switch() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);

    // Supplement for SHFE.cu1803 with 2 fee versions; second matches baseline's 2018-01-02 state.
    let mut supplement = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2017-10-09"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(99), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        99,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![
        build_fee(
            99,
            "2017-06-01",
            "2017-06-01T00:00:00+08:00",
            "2017-10-09",
            "2017-10-09T00:00:00+08:00",
            7.0,
            8.0,
        ),
        build_fee(
            99,
            "2017-10-09",
            "2017-10-09T00:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            8.0,
            10.0,
        ),
    ])
    .build();
    supplement.canonicalize();

    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    let supp_path = dir.path().join("supp.fmeta.zst");
    let out = dir.path().join("out");
    std::fs::write(&base_path, &base_bytes).unwrap();
    std::fs::write(&supp_path, supplement.encode().unwrap()).unwrap();

    let output = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: Value =
        serde_json::from_slice(&std::fs::read(out.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report["historical_contracts_added"], 0);
    assert_eq!(report["cross_boundary_contracts_merged"], 1);
    assert_eq!(report["coalesced_boundary_fees"], 1);

    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(merged.contracts.len(), 2);
    assert_eq!(merged.history_start, td("2017-06-01"));
    assert_eq!(merged.last_fee_change_date, td("2026-01-05"));

    let cu_fees: Vec<&ContractFee> = merged
        .fees
        .iter()
        .filter(|f| f.contract_id.get() == 1)
        .collect();
    // 3 versions total: [2017-06-01..2017-10-09), [2017-10-09..2018-02-01), [2018-02-01..2018-03-16).
    assert_eq!(cu_fees.len(), 3);
    assert_eq!(cu_fees[0].trading_date, td("2017-06-01"));
    assert_eq!(cu_fees[0].trading_date_to, Some(td("2017-10-09")));
    assert_eq!(cu_fees[0].open_fee, cny(8.0));

    assert_eq!(cu_fees[1].trading_date, td("2017-10-09"));
    assert_eq!(cu_fees[1].effective_from, ts("2017-10-09T00:00:00+08:00"));
    assert_eq!(cu_fees[1].trading_date_to, Some(td("2018-02-01")));
    assert_eq!(
        cu_fees[1].effective_to,
        Some(ts("2018-01-31T21:00:00+08:00"))
    );
    assert_eq!(cu_fees[1].open_fee, cny(10.0));

    // Post-boundary version untouched.
    assert_eq!(cu_fees[2], &base.fees[1]);
}

#[test]
fn prepend_cross_boundary_preserves_boundary_switch_when_fee_or_margin_changes() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);

    // Supplement for SHFE.cu1803 where last fee (9.0 / 7.5%) differs from baseline's 2018-01-02 (10.0 / 8.0%).
    let mut supplement = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2017-10-09"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![
        build_fee(
            1,
            "2017-06-01",
            "2017-06-01T00:00:00+08:00",
            "2017-10-09",
            "2017-10-09T00:00:00+08:00",
            7.0,
            8.0,
        ),
        build_fee(
            1,
            "2017-10-09",
            "2017-10-09T00:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            7.5,
            9.0,
        ),
    ])
    .build();
    supplement.canonicalize();

    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    let supp_path = dir.path().join("supp.fmeta.zst");
    let out = dir.path().join("out");
    std::fs::write(&base_path, &base_bytes).unwrap();
    std::fs::write(&supp_path, supplement.encode().unwrap()).unwrap();

    let output = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: Value =
        serde_json::from_slice(&std::fs::read(out.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report["cross_boundary_contracts_merged"], 1);
    assert_eq!(report["coalesced_boundary_fees"], 0);

    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let cu_fees: Vec<&ContractFee> = merged
        .fees
        .iter()
        .filter(|f| f.contract_id.get() == 1)
        .collect();
    assert_eq!(cu_fees.len(), 4);
    assert_eq!(cu_fees[1].trading_date, td("2017-10-09"));
    assert_eq!(cu_fees[1].trading_date_to, Some(td("2018-01-02")));
    assert_eq!(
        cu_fees[1].effective_to,
        Some(ts("2018-01-02T00:00:00+08:00"))
    );
    assert_eq!(cu_fees[1].open_fee, cny(9.0));
    assert_eq!(cu_fees[1].buy_margin_percent, Some(7.5));
    // Both baseline versions completely untouched.
    assert_eq!(cu_fees[2], &base.fees[0]);
    assert_eq!(cu_fees[3], &base.fees[1]);
}

#[test]
fn prepend_cross_boundary_handles_historical_spec_changes_and_rejects_conflicts() {
    // 1. Historical spec change before baseline_first_spec is prepended cleanly.
    let mut base = baseline_archive();
    base.specs[0] = build_spec(
        1,
        "2017-09-01",
        "2017-09-01T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        10.0,
        10.0,
    );
    base.canonicalize();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);

    let mut supp_spec_change = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2017-06-01"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![
        build_spec(
            1,
            "2017-03-16",
            "2017-03-16T00:00:00+08:00",
            "2017-09-01",
            "2017-09-01T00:00:00+08:00",
            5.0,
            10.0,
        ),
        build_spec(
            1,
            "2017-09-01",
            "2017-09-01T00:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            10.0,
            10.0,
        ),
    ])
    .fees(vec![build_fee(
        1,
        "2017-06-01",
        "2017-06-01T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        8.0,
        10.0,
    )])
    .build();
    supp_spec_change.canonicalize();

    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    let supp_path = dir.path().join("supp_change.fmeta.zst");
    let out_change = dir.path().join("out_change");
    std::fs::write(&base_path, &base_bytes).unwrap();
    std::fs::write(&supp_path, supp_spec_change.encode().unwrap()).unwrap();

    let output = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out_change);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let merged =
        FeeArchive::decode(&std::fs::read(out_change.join("latest.fmeta.zst")).unwrap()).unwrap();
    let cu_specs: Vec<&ContractSpec> = merged
        .specs
        .iter()
        .filter(|s| s.contract_id.get() == 1)
        .collect();
    assert_eq!(cu_specs.len(), 2);
    assert_eq!(cu_specs[0].trading_date, td("2017-03-16"));
    assert_eq!(cu_specs[0].trading_date_to, Some(td("2017-09-01")));
    assert_eq!(cu_specs[0].lot_size, 5.0);
    assert_eq!(cu_specs[1].trading_date, td("2017-09-01"));
    assert_eq!(cu_specs[1].lot_size, 10.0);

    let meta = FutureMeta::from_archive(merged).unwrap();
    let h = meta.resolve("SHFE.cu1803").unwrap();
    assert_eq!(meta.get_on(h, td("2017-06-01")).unwrap().lot_size, 5.0);
    assert_eq!(meta.get_on(h, td("2018-01-05")).unwrap().lot_size, 10.0);
}

#[test]
fn prepend_cross_boundary_coalesces_identical_spec_and_rejects_conflicting_spec() {
    let dir = tempfile::tempdir().unwrap();

    // Adjacent identical spec before baseline_first_spec coalesces leftward (no fake version).
    let mut base_late_spec = baseline_archive();
    base_late_spec.specs[0] = build_spec(
        1,
        "2018-01-02",
        "2018-01-02T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    );
    base_late_spec.canonicalize();
    let late_bytes = base_late_spec.encode().unwrap();
    let late_sha = sha256_hex(&late_bytes);

    let mut supp_same_spec = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2017-06-01"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2017-06-01",
        "2017-06-01T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        8.0,
        10.0,
    )])
    .build();
    supp_same_spec.canonicalize();

    let late_base_path = dir.path().join("base_late.fmeta.zst");
    let same_supp_path = dir.path().join("supp_same.fmeta.zst");
    let out_coalesce = dir.path().join("out_coalesce");
    std::fs::write(&late_base_path, &late_bytes).unwrap();
    std::fs::write(&same_supp_path, supp_same_spec.encode().unwrap()).unwrap();

    let output = run_prepend_cli(
        &late_base_path,
        &same_supp_path,
        &late_sha,
        "2026-01-06",
        &out_coalesce,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let coalesced =
        FeeArchive::decode(&std::fs::read(out_coalesce.join("latest.fmeta.zst")).unwrap()).unwrap();
    let cu_specs: Vec<&ContractSpec> = coalesced
        .specs
        .iter()
        .filter(|s| s.contract_id.get() == 1)
        .collect();
    assert_eq!(cu_specs.len(), 1);
    assert_eq!(cu_specs[0].trading_date, td("2017-03-16"));
    assert_eq!(cu_specs[0].trading_date_to, Some(td("2018-03-16")));

    // Conflicting spec in overlapping < baseline_start window must be rejected.
    let mut supp_conflict = supp_same_spec;
    supp_conflict.specs[0].lot_size = 20.0;
    let base_orig = baseline_archive();
    let orig_bytes = base_orig.encode().unwrap();
    let orig_sha = sha256_hex(&orig_bytes);
    let orig_base_path = dir.path().join("base_orig.fmeta.zst");
    let conflict_supp_path = dir.path().join("supp_conflict.fmeta.zst");
    let out_conflict = dir.path().join("out_conflict");
    std::fs::write(&orig_base_path, &orig_bytes).unwrap();
    std::fs::write(&conflict_supp_path, supp_conflict.encode().unwrap()).unwrap();

    let output = run_prepend_cli(
        &orig_base_path,
        &conflict_supp_path,
        &orig_sha,
        "2026-01-06",
        &out_conflict,
    );
    assert!(!output.status.success());
    assert!(!out_conflict.exists());
}

fn valid_historical_supplement() -> FeeArchive {
    let mut s = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2016-01-04"),
        td("2016-01-04"),
        ts("2016-01-04T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1605"))
            .listing_date(td("2015-05-16"))
            .expiry_date(td("2016-05-16"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2015-05-16",
        "2015-05-16T00:00:00+08:00",
        "2016-05-17",
        "2016-05-16T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2016-01-04",
        "2016-01-04T00:00:00+08:00",
        "2016-05-17",
        "2016-05-16T21:00:00+08:00",
        7.0,
        5.0,
    )])
    .build();
    s.canonicalize();
    s
}

#[test]
fn prepend_rejects_wrong_sha_and_post_boundary_fees() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);

    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    std::fs::write(&base_path, &base_bytes).unwrap();

    // Wrong baseline_sha256.
    let supp_path = dir.path().join("bad_sha.fmeta.zst");
    let out = dir.path().join("out_bad_sha");
    std::fs::write(&supp_path, valid_historical_supplement().encode().unwrap()).unwrap();
    let res = run_prepend_cli(&base_path, &supp_path, &"0".repeat(64), "2026-01-06", &out);
    assert!(!res.status.success());
    assert!(!out.exists());

    // Supplement contains fee on >= baseline_start (2018-01-02).
    let mut post_fee = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2018-01-02"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![
        build_fee(
            1,
            "2017-06-01",
            "2017-06-01T00:00:00+08:00",
            "2018-01-02",
            "2018-01-02T00:00:00+08:00",
            7.0,
            8.0,
        ),
        build_fee(
            1,
            "2018-01-02",
            "2018-01-02T00:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            8.0,
            10.0,
        ),
    ])
    .build();
    post_fee.canonicalize();
    let supp_path = dir.path().join("post_fee.fmeta.zst");
    let out = dir.path().join("out_post_fee");
    std::fs::write(&supp_path, post_fee.encode().unwrap()).unwrap();
    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(!res.status.success());
    assert!(!out.exists());
}
#[test]
fn prepend_rejects_missing_or_mismatched_cross_boundary_contracts() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);

    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    std::fs::write(&base_path, &base_bytes).unwrap();

    // Cross-boundary contract missing in baseline.
    let mut missing_cb = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2017-06-01"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.al1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        5.0,
    )])
    .fees(vec![build_fee(
        1,
        "2017-06-01",
        "2017-06-01T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        7.0,
        3.0,
    )])
    .build();
    missing_cb.canonicalize();
    let supp_path = dir.path().join("missing_cb.fmeta.zst");
    let out = dir.path().join("out_missing_cb");
    std::fs::write(&supp_path, missing_cb.encode().unwrap()).unwrap();
    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(!res.status.success());
    assert!(!out.exists());

    // Cross-boundary contract with mismatched expiry_date.
    let mut bad_expiry = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2017-06-01"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-16"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-17",
        "2018-03-16T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2017-06-01",
        "2017-06-01T00:00:00+08:00",
        "2018-03-17",
        "2018-03-16T21:00:00+08:00",
        8.0,
        10.0,
    )])
    .build();
    bad_expiry.canonicalize();
    let supp_path = dir.path().join("bad_expiry.fmeta.zst");
    let out = dir.path().join("out_bad_expiry");
    std::fs::write(&supp_path, bad_expiry.encode().unwrap()).unwrap();
    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(!res.status.success());
    assert!(!out.exists());
}
#[test]
fn prepend_rejects_post_boundary_listing_and_overlapping_historical_symbols() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);

    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    std::fs::write(&base_path, &base_bytes).unwrap();

    // Contract with listing_date >= baseline_start mixed into supplement.
    let mut late_listing = valid_historical_supplement();
    late_listing.contracts.push(
        Contract::builder(ContractId::new(2), sym("SHFE.cu1901"))
            .listing_date(td("2018-01-16"))
            .expiry_date(td("2019-01-15"))
            .build(),
    );
    late_listing.specs.push(build_spec(
        2,
        "2018-01-16",
        "2018-01-16T00:00:00+08:00",
        "2019-01-16",
        "2019-01-15T21:00:00+08:00",
        5.0,
        10.0,
    ));
    late_listing.canonicalize();
    let supp_path = dir.path().join("late_listing.fmeta.zst");
    let out = dir.path().join("out_late_listing");
    std::fs::write(&supp_path, late_listing.encode().unwrap()).unwrap();
    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(!res.status.success());
    assert!(!out.exists());

    // Historical expired contract overlapping an existing baseline symbol lifecycle.
    let mut overlap = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-06-01"),
        td("2017-06-01"),
        ts("2017-06-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-01-01"))
            .expiry_date(td("2017-12-29"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-01-01",
        "2017-01-01T00:00:00+08:00",
        "2017-12-30",
        "2017-12-29T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2017-06-01",
        "2017-06-01T00:00:00+08:00",
        "2017-12-30",
        "2017-12-29T21:00:00+08:00",
        7.0,
        5.0,
    )])
    .build();
    overlap.canonicalize();
    let supp_path = dir.path().join("overlap.fmeta.zst");
    let out = dir.path().join("out_overlap");
    std::fs::write(&supp_path, overlap.encode().unwrap()).unwrap();
    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(!res.status.success());
    assert!(!out.exists());
}

#[test]
fn prepend_preserves_explicit_pre_boundary_gap() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    std::fs::write(&base_path, &base_bytes).unwrap();

    // Both axes end at 2017-12-30 / 2017-12-29 21:00 (explicit suspension gap before
    // baseline's 2018-01-02 00:00) with IDENTICAL fee state (margin=8.0, fee=10.0).
    let mut gap_equal = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-12-01"),
        td("2017-12-01"),
        ts("2017-12-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2017-12-01",
        "2017-12-01T00:00:00+08:00",
        "2017-12-30",
        "2017-12-29T21:00:00+08:00",
        8.0,
        10.0,
    )])
    .build();
    gap_equal.canonicalize();

    let supp_path = dir.path().join("gap_equal.fmeta.zst");
    let out = dir.path().join("out_gap_equal");
    std::fs::write(&supp_path, gap_equal.encode().unwrap()).unwrap();
    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2026-01-06", &out);
    assert!(
        res.status.success(),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let report: Value =
        serde_json::from_slice(&std::fs::read(out.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report["coalesced_boundary_fees"], 0);

    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let meta = FutureMeta::from_archive(merged).unwrap();
    let h = meta.resolve("SHFE.cu1803").unwrap();
    assert_eq!(
        meta.get_on(h, td("2017-12-29")).unwrap().open_fee,
        cny(10.0)
    );
    assert!(matches!(
        meta.get_on(h, td("2017-12-31")),
        Err(FutureMetaError::NoVersionAt { .. })
    ));
    assert!(matches!(
        meta.get_at(h, ts("2017-12-30T10:00:00+08:00")),
        Err(FutureMetaError::NoVersionAt { .. })
    ));
    assert_eq!(
        meta.get_on(h, td("2018-01-02")).unwrap().open_fee,
        cny(10.0)
    );
}

#[test]
fn prepend_preserves_explicit_instant_gap_even_when_trading_date_touches() {
    let base = baseline_archive();
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fmeta.zst");
    std::fs::write(&base_path, &base_bytes).unwrap();

    // trading_date_to reaches 2018-01-02, but effective_to ends early at 2017-12-29 21:00.
    let mut instant_gap = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-12-01"),
        td("2017-12-01"),
        ts("2017-12-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2017-12-01",
        "2017-12-01T00:00:00+08:00",
        "2018-01-02",
        "2017-12-29T21:00:00+08:00",
        8.0,
        9.0,
    )])
    .build();
    instant_gap.canonicalize();

    let supp_path2 = dir.path().join("instant_gap.fmeta.zst");
    let out2 = dir.path().join("out_instant_gap");
    std::fs::write(&supp_path2, instant_gap.encode().unwrap()).unwrap();
    let res2 = run_prepend_cli(&base_path, &supp_path2, &base_sha, "2026-01-06", &out2);
    assert!(
        res2.status.success(),
        "{}",
        String::from_utf8_lossy(&res2.stderr)
    );
    let merged2 =
        FeeArchive::decode(&std::fs::read(out2.join("latest.fmeta.zst")).unwrap()).unwrap();
    let meta2 = FutureMeta::from_archive(merged2).unwrap();
    let h2 = meta2.resolve("SHFE.cu1803").unwrap();
    assert!(matches!(
        meta2.get_at(h2, ts("2017-12-30T10:00:00+08:00")),
        Err(FutureMetaError::NoVersionAt { .. })
    ));
    assert_eq!(
        meta2.get_on(h2, td("2018-01-02")).unwrap().open_fee,
        cny(10.0)
    );
}

fn cu1803_open_supplement() -> FeeArchive {
    let mut supp_open = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td("2017-12-01"),
        td("2017-12-01"),
        ts("2017-12-01T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2017-12-01",
        "2017-12-01T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        8.0,
        10.0,
    )])
    .build();
    supp_open.canonicalize();
    supp_open
}

#[test]
fn prepend_never_fills_post_baseline_start_gap() {
    let dir = tempfile::tempdir().unwrap();

    // Baseline starts at 2018-01-02 (via contract 2), while cross-boundary contract 1
    // starts on 2018-01-10 (so 2018-01-02..2018-01-10 is NoVersionAt).
    let mut base_delayed = FeeArchive::builder(
        ts("2026-01-06T11:00:00Z"),
        td("2018-01-02"),
        td("2018-01-10"),
        ts("2018-01-02T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
        Contract::builder(ContractId::new(2), sym("SHFE.cu1805"))
            .listing_date(td("2017-05-16"))
            .expiry_date(td("2018-05-15"))
            .build(),
    ])
    .specs(vec![
        build_spec(
            1,
            "2017-03-16",
            "2017-03-16T00:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            5.0,
            10.0,
        ),
        build_spec(
            2,
            "2017-05-16",
            "2017-05-16T00:00:00+08:00",
            "2018-05-16",
            "2018-05-15T21:00:00+08:00",
            5.0,
            10.0,
        ),
    ])
    .fees(vec![
        build_fee(
            1,
            "2018-01-10",
            "2018-01-10T00:00:00+08:00",
            "2018-03-16",
            "2018-03-15T21:00:00+08:00",
            8.0,
            10.0,
        ),
        build_fee(
            2,
            "2018-01-02",
            "2018-01-02T00:00:00+08:00",
            "2018-05-16",
            "2018-05-15T21:00:00+08:00",
            8.0,
            10.0,
        ),
    ])
    .build();
    base_delayed.canonicalize();
    let base_bytes = base_delayed.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);
    let base_path = dir.path().join("base_delayed.fmeta.zst");
    let supp_path = dir.path().join("supp_open.fmeta.zst");
    let out = dir.path().join("out_delayed");
    std::fs::write(&base_path, &base_bytes).unwrap();
    std::fs::write(&supp_path, cu1803_open_supplement().encode().unwrap()).unwrap();

    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2018-01-10", &out);
    assert!(
        res.status.success(),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    let meta = FutureMeta::from_archive(merged).unwrap();
    let h = meta.resolve("SHFE.cu1803").unwrap();
    assert_eq!(
        meta.get_on(h, td("2017-12-29")).unwrap().open_fee,
        cny(10.0)
    );
    assert!(matches!(
        meta.get_on(h, td("2018-01-05")),
        Err(FutureMetaError::NoVersionAt { .. })
    ));
    assert_eq!(
        meta.get_on(h, td("2018-01-10")).unwrap().open_fee,
        cny(10.0)
    );
}

#[test]
fn prepend_preserves_single_snapshot_last_fee_change_date() {
    let dir = tempfile::tempdir().unwrap();

    let mut base_single = FeeArchive::builder(
        ts("2018-01-02T11:00:00Z"),
        td("2018-01-02"),
        td("2018-01-02"),
        ts("2018-01-02T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), sym("SHFE.cu1803"))
            .listing_date(td("2017-03-16"))
            .expiry_date(td("2018-03-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        1,
        "2017-03-16",
        "2017-03-16T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        5.0,
        10.0,
    )])
    .fees(vec![build_fee(
        1,
        "2018-01-02",
        "2018-01-02T00:00:00+08:00",
        "2018-03-16",
        "2018-03-15T21:00:00+08:00",
        8.0,
        10.0,
    )])
    .build();
    base_single.canonicalize();
    let single_bytes = base_single.encode().unwrap();
    let single_sha = sha256_hex(&single_bytes);
    let single_path = dir.path().join("base_single.fmeta.zst");
    let supp_path = dir.path().join("supp_open.fmeta.zst");
    let out_single = dir.path().join("out_single");
    std::fs::write(&single_path, &single_bytes).unwrap();
    std::fs::write(&supp_path, cu1803_open_supplement().encode().unwrap()).unwrap();

    let res_single = run_prepend_cli(
        &single_path,
        &supp_path,
        &single_sha,
        "2018-01-02",
        &out_single,
    );
    assert!(
        res_single.status.success(),
        "{}",
        String::from_utf8_lossy(&res_single.stderr)
    );
    let merged_single =
        FeeArchive::decode(&std::fs::read(out_single.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(merged_single.history_start, td("2017-12-01"));
    assert_eq!(merged_single.last_fee_change_date, td("2018-01-02"));
    let meta_single = FutureMeta::from_archive(merged_single).unwrap();
    let hs = meta_single.resolve("SHFE.cu1803").unwrap();
    assert_eq!(
        meta_single.get_on(hs, td("2017-12-29")).unwrap().open_fee,
        cny(10.0)
    );
    assert_eq!(
        meta_single.get_on(hs, td("2018-01-02")).unwrap().open_fee,
        cny(10.0)
    );
}

fn sr901_single_archive(
    id: u32,
    listing: &str,
    fees: Vec<ContractFee>,
    history_start: &str,
    last_fee: &str,
) -> FeeArchive {
    let mut archive = FeeArchive::builder(
        ts("2026-01-06T12:00:00Z"),
        td(history_start),
        td(last_fee),
        ts(&format!("{history_start}T00:00:00+08:00")),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(id), sym("CZCE.SR901"))
            .listing_date(td(listing))
            .expiry_date(td("2019-01-15"))
            .build(),
    ])
    .specs(vec![build_spec(
        id,
        listing,
        &format!("{listing}T00:00:00+08:00"),
        "2019-01-16",
        "2019-01-15T21:00:00+08:00",
        10.0,
        1.0,
    )])
    .fees(fees)
    .build();
    archive.canonicalize();
    archive
}

#[test]
fn prepend_refines_clamped_cross_boundary_listing_date_leftward_only() {
    let dir = tempfile::tempdir().unwrap();

    // Baseline has CZCE.SR901 with listing_date clamped at baseline_start=2018-01-02.
    let base = sr901_single_archive(
        10,
        "2018-01-02",
        vec![
            build_fee(
                10,
                "2018-01-02",
                "2018-01-02T00:00:00+08:00",
                "2018-06-01",
                "2018-06-01T00:00:00+08:00",
                6.0,
                3.0,
            ),
            build_fee(
                10,
                "2018-06-01",
                "2018-06-01T00:00:00+08:00",
                "2019-01-16",
                "2019-01-15T21:00:00+08:00",
                5.0,
                3.0,
            ),
        ],
        "2018-01-02",
        "2018-06-01",
    );
    let base_bytes = base.encode().unwrap();
    let base_sha = sha256_hex(&base_bytes);
    let base_path = dir.path().join("base.fmeta.zst");
    std::fs::write(&base_path, &base_bytes).unwrap();

    // Supplement proves true earlier listing_date=2017-07-17 with identical expiry=2019-01-15.
    let supp = sr901_single_archive(
        1,
        "2017-07-17",
        vec![build_fee(
            1,
            "2017-07-17",
            "2017-07-17T00:00:00+08:00",
            "2019-01-16",
            "2019-01-15T21:00:00+08:00",
            6.0,
            3.0,
        )],
        "2017-07-17",
        "2017-07-17",
    );
    let supp_path = dir.path().join("supp.fmeta.zst");
    let out = dir.path().join("out");
    std::fs::write(&supp_path, supp.encode().unwrap()).unwrap();

    let res = run_prepend_cli(&base_path, &supp_path, &base_sha, "2018-06-01", &out);
    assert!(
        res.status.success(),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    let report: Value =
        serde_json::from_slice(&std::fs::read(out.join("update-report.json")).unwrap()).unwrap();
    assert_eq!(report["listing_dates_refined"], 1);
    assert_eq!(report["coalesced_boundary_fees"], 1);

    let merged = FeeArchive::decode(&std::fs::read(out.join("latest.fmeta.zst")).unwrap()).unwrap();
    assert_eq!(merged.contracts.len(), 1);
    assert_eq!(merged.contracts[0].id.get(), 10);
    assert_eq!(merged.contracts[0].listing_date, Some(td("2017-07-17")));
    assert_eq!(merged.contracts[0].expiry_date, Some(td("2019-01-15")));
    let meta = FutureMeta::from_archive(merged).unwrap();
    let h = meta.resolve("CZCE.SR901").unwrap();
    assert_eq!(meta.get_on(h, td("2017-07-17")).unwrap().open_fee, cny(3.0));
    assert_eq!(
        meta.get_on(h, td("2018-06-01")).unwrap().buy_margin_percent,
        5.0
    );
}
