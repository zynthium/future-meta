use std::collections::BTreeSet;
use std::io::Write;
use std::path::PathBuf;

use future_meta::{
    Contract, ContractFee, ContractHandle, ContractId, ContractSpec, ContractSymbol, FeeArchive,
    FeeCursors, FeeLeg, FeeSpec, FutureMeta, FutureMetaError, NonContractKind, ParseSymbolError,
    PreparedFee, ProductSymbol, TemporalQuery, Timestamp, TradingDate, TradingDayCursors,
    TradingStatus,
};

fn td(s: &str) -> TradingDate {
    TradingDate::parse(s).unwrap()
}

fn ts(s: &str) -> Timestamp {
    Timestamp::parse(s).unwrap()
}

fn csym(s: &str) -> ContractSymbol {
    ContractSymbol::parse(s).unwrap()
}

fn psym(s: &str) -> ProductSymbol {
    ProductSymbol::parse(s).unwrap()
}

/// Rich archive exercising multi-generation `CZCE.SR801`, DCE `F` contracts, 21:00 spec switch
/// without fee change, gaps, multi-version jumps, pending listing activation, Unknown rules,
/// `NotTrading` status, Known Zero vs None `intraday_open_fee`, and known-expiry caps.
#[allow(clippy::too_many_lines)]
fn rich_archive() -> FeeArchive {
    let mut archive = FeeArchive::builder(
        ts("2026-12-10T10:50:43.459459+00:00"),
        td("2018-01-02"),
        td("2026-12-10"),
        ts("2018-01-02T00:00:00+08:00"),
    )
    .contracts(vec![
        // ID 10: Generation 1 CZCE.SR801 (2017-01-17..=2018-01-15)
        Contract::builder(ContractId::new(10), csym("CZCE.SR801"))
            .listing_date(td("2017-01-17"))
            .expiry_date(td("2018-01-15"))
            .build(),
        // ID 20: Generation 2 CZCE.SR801 (2027-01-18..=2028-01-17, pending post-checkpoint)
        Contract::builder(ContractId::new(20), csym("CZCE.SR801"))
            .listing_date(td("2027-01-18"))
            .expiry_date(td("2028-01-17"))
            .build(),
        // ID 30: DCE.l2602F launch night alignment + multi-version fee + gap + Unknown + expiry
        Contract::builder(ContractId::new(30), csym("DCE.l2602F"))
            .listing_date(td("2025-10-29"))
            .expiry_date(td("2026-02-13"))
            .build(),
        // ID 40: Spec-only switch at 2026-04-09T21:00 while fee spans continuously
        // Also has NotTrading middle fee version? No: NotTrading tested on ID 50 so ID 40 stays clean
        Contract::builder(ContractId::new(40), csym("DCE.p2609"))
            .listing_date(td("2025-09-16"))
            .expiry_date(td("2026-09-14"))
            .build(),
        // ID 50: SHFE.cu2701 open-ended, post-listing fee activation within history, multiple versions
        Contract::builder(ContractId::new(50), csym("SHFE.cu2701"))
            .listing_date(td("2026-01-16"))
            .build(),
        // ID 60: SHFE.cu2612 NotTrading on 2026-01-06 for fees_on filtering
        Contract::builder(ContractId::new(60), csym("SHFE.cu2612"))
            .listing_date(td("2025-12-16"))
            .expiry_date(td("2026-12-15"))
            .build(),
        // ID 70: SHFE.cu2702 Unknown intraday_open_fee, TradingStatus::Unknown on 2026-12-10
        Contract::builder(ContractId::new(70), csym("SHFE.cu2702"))
            .listing_date(td("2026-02-16"))
            .build(),
    ])
    .specs(vec![
        ContractSpec::builder(
            ContractId::new(10),
            td("2017-01-17"),
            ts("2017-01-17T00:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(1.0)
        .trading_date_to(td("2018-01-16"))
        .effective_to(ts("2018-01-15T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(20),
            td("2027-01-18"),
            ts("2027-01-18T00:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(1.0)
        .trading_date_to(td("2028-01-18"))
        .effective_to(ts("2028-01-17T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(30),
            td("2025-10-29"),
            ts("2025-10-28T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(5.0)
        .trading_date_to(td("2026-02-14"))
        .effective_to(ts("2026-02-13T21:00:00+08:00"))
        .build(),
        // ID 40: spec splits at 2026-04-09T21:00:00+08:00 (lot_size changes 10.0 -> 20.0)
        ContractSpec::builder(
            ContractId::new(40),
            td("2025-09-16"),
            ts("2025-09-15T21:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(2.0)
        .trading_date_to(td("2026-04-10"))
        .effective_to(ts("2026-04-09T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(40),
            td("2026-04-10"),
            ts("2026-04-09T21:00:00+08:00"),
        )
        .lot_size(20.0)
        .tick_size(1.0)
        .trading_date_to(td("2026-09-15"))
        .effective_to(ts("2026-09-14T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(50),
            td("2026-01-16"),
            ts("2026-01-15T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .build(),
        ContractSpec::builder(
            ContractId::new(60),
            td("2025-12-16"),
            ts("2025-12-15T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .trading_date_to(td("2026-12-16"))
        .effective_to(ts("2026-12-15T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(70),
            td("2026-02-16"),
            ts("2026-02-15T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .build(),
    ])
    .fees(vec![
        ContractFee::builder(
            ContractId::new(10),
            td("2018-01-02"),
            ts("2018-01-02T00:00:00+08:00"),
        )
        .buy_margin_rate(7.0)
        .sell_margin_rate(7.0)
        .open_fee(FeeSpec::cny_per_lot(3.0).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2018-01-16"))
        .effective_to(ts("2018-01-15T21:00:00+08:00"))
        .build(),
        // ID 30: v0 [2025-10-28T21:00, 2025-11-10T21:00)
        ContractFee::builder(
            ContractId::new(30),
            td("2025-10-29"),
            ts("2025-10-28T21:00:00+08:00"),
        )
        .buy_margin_rate(8.0)
        .sell_margin_rate(8.0)
        .open_fee(FeeSpec::cny_per_lot(2.0).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2025-11-11"))
        .effective_to(ts("2025-11-10T21:00:00+08:00"))
        .build(),
        // ID 30: v1 [2025-11-10T21:00, 2025-11-12T21:00) followed by gap
        ContractFee::builder(
            ContractId::new(30),
            td("2025-11-11"),
            ts("2025-11-10T21:00:00+08:00"),
        )
        .buy_margin_rate(8.5)
        .sell_margin_rate(8.5)
        .open_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .close_yesterday_fee(FeeSpec::cny_per_lot(1.0).unwrap())
        .close_today_fee(FeeSpec::zero())
        .intraday_open_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2025-11-13"))
        .effective_to(ts("2025-11-12T21:00:00+08:00"))
        .build(),
        // ID 30: v2 after gap [2025-11-20T00:00, 2026-01-05T00:00) Unknown open_fee
        ContractFee::builder(
            ContractId::new(30),
            td("2025-11-20"),
            ts("2025-11-20T00:00:00+08:00"),
        )
        .buy_margin_rate(9.0)
        .sell_margin_rate(9.0)
        .open_fee(FeeSpec::unknown(Some("pending exchange notice".to_owned())))
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-01-05"))
        .effective_to(ts("2026-01-05T00:00:00+08:00"))
        .build(),
        // ID 30: v3 [2026-01-05T00:00, 2026-02-13T21:00) recovered through expiry
        ContractFee::builder(
            ContractId::new(30),
            td("2026-01-05"),
            ts("2026-01-05T00:00:00+08:00"),
        )
        .buy_margin_rate(9.0)
        .sell_margin_rate(9.0)
        .open_fee(FeeSpec::cny_per_lot(4.0).unwrap())
        .close_yesterday_fee(FeeSpec::cny_per_lot(4.0).unwrap())
        .close_today_fee(FeeSpec::zero())
        .intraday_open_fee(FeeSpec::cny_per_lot(2.5).unwrap())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-02-14"))
        .effective_to(ts("2026-02-13T21:00:00+08:00"))
        .build(),
        // ID 40: single fee spanning 2025-09-15T21:00..2026-09-14T21:00 across spec split
        ContractFee::builder(
            ContractId::new(40),
            td("2025-09-16"),
            ts("2025-09-15T21:00:00+08:00"),
        )
        .buy_margin_rate(8.0)
        .sell_margin_rate(8.0)
        .open_fee(FeeSpec::turnover_rate_per_ten_thousand(1.0).unwrap())
        .close_yesterday_fee(FeeSpec::turnover_rate_per_ten_thousand(1.0).unwrap())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-09-15"))
        .effective_to(ts("2026-09-14T21:00:00+08:00"))
        .build(),
        // ID 50: post-listing activation at 2026-01-15T21:00, switches 3 times
        ContractFee::builder(
            ContractId::new(50),
            td("2026-01-16"),
            ts("2026-01-15T21:00:00+08:00"),
        )
        .buy_margin_rate(10.0)
        .sell_margin_rate(10.0)
        .open_fee(FeeSpec::cny_per_lot(1.0).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-02-02"))
        .effective_to(ts("2026-01-30T21:00:00+08:00"))
        .build(),
        ContractFee::builder(
            ContractId::new(50),
            td("2026-02-02"),
            ts("2026-01-30T21:00:00+08:00"),
        )
        .buy_margin_rate(11.0)
        .sell_margin_rate(11.0)
        .open_fee(FeeSpec::cny_per_lot(2.0).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-03-02"))
        .effective_to(ts("2026-02-27T21:00:00+08:00"))
        .build(),
        ContractFee::builder(
            ContractId::new(50),
            td("2026-03-02"),
            ts("2026-02-27T21:00:00+08:00"),
        )
        .buy_margin_rate(12.0)
        .sell_margin_rate(12.0)
        .open_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .close_yesterday_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .close_today_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .trading_status(TradingStatus::Trading)
        .build(),
        // ID 60: NotTrading during entire range (excluded from fees_on, allowed by fee_on)
        ContractFee::builder(
            ContractId::new(60),
            td("2026-01-05"),
            ts("2026-01-05T00:00:00+08:00"),
        )
        .open_fee(FeeSpec::zero())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::NotTrading)
        .trading_date_to(td("2026-12-16"))
        .effective_to(ts("2026-12-15T21:00:00+08:00"))
        .build(),
        // ID 70: TradingStatus::Unknown on 2026-12-10 + Unknown IntradayOpen leg
        ContractFee::builder(
            ContractId::new(70),
            td("2026-12-10"),
            ts("2026-12-09T21:00:00+08:00"),
        )
        .buy_margin_rate(10.0)
        .sell_margin_rate(10.0)
        .open_fee(FeeSpec::cny_per_lot(1.0).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .intraday_open_fee(FeeSpec::unknown(Some("intraday tbd".to_owned())))
        .trading_status(TradingStatus::Unknown)
        .build(),
    ])
    .build();
    archive.canonicalize();
    archive
}

fn oracle_compile_leg(
    contract: &Contract,
    leg: FeeLeg,
    spec: &FeeSpec,
) -> Result<(f64, f64), FutureMetaError> {
    match spec {
        FeeSpec::CnyPerLot { amount } => Ok((*amount, 0.0)),
        FeeSpec::TurnoverRatePerTenThousand { rate } => Ok((0.0, *rate / 10_000.0)),
        FeeSpec::Zero => Ok((0.0, 0.0)),
        FeeSpec::Unknown { .. } => Err(FutureMetaError::UnsupportedFeeRule {
            contract_id: contract.id,
            symbol: contract.symbol.clone(),
            leg,
            spec: spec.clone(),
        }),
        _ => unreachable!("unhandled non_exhaustive FeeSpec"),
    }
}

fn oracle_eval_slot(
    archive: &FeeArchive,
    cid: ContractId,
    at: Timestamp,
) -> Result<(f64, f64, f64, f64, Option<f64>), FutureMetaError> {
    let contract = archive.contracts.iter().find(|c| c.id == cid).unwrap();
    let fee = archive.fees.iter().find(|f| {
        f.contract_id == cid && f.effective_from <= at && f.effective_to.is_none_or(|et| at < et)
    });
    let spec = archive.specs.iter().find(|s| {
        s.contract_id == cid && s.effective_from <= at && s.effective_to.is_none_or(|et| at < et)
    });
    let (Some(fee), Some(spec)) = (fee, spec) else {
        return Err(FutureMetaError::NoVersionAt {
            contract_id: Some(cid),
            symbol: contract.symbol.clone(),
            when: TemporalQuery::Instant(at),
        });
    };
    let (of, or) = oracle_compile_leg(contract, FeeLeg::Open, &fee.open_fee)?;
    let (cyf, cyr) =
        oracle_compile_leg(contract, FeeLeg::CloseYesterday, &fee.close_yesterday_fee)?;
    let (ctf, ctr) = oracle_compile_leg(contract, FeeLeg::CloseToday, &fee.close_today_fee)?;
    let intra = fee
        .intraday_open_fee
        .as_ref()
        .map(|s| oracle_compile_leg(contract, FeeLeg::IntradayOpen, s))
        .transpose()?;

    let price = 60_000.0;
    let lots = 3.0;
    Ok((
        spec.lot_size,
        of * lots + price * spec.lot_size * lots * or,
        cyf * lots + price * spec.lot_size * lots * cyr,
        ctf * lots + price * spec.lot_size * lots * ctr,
        intra.map(|(f, r)| f * lots + price * spec.lot_size * lots * r),
    ))
}

fn oracle_next_change(
    archive: &FeeArchive,
    cids: &[ContractId],
    at: Timestamp,
) -> Option<Timestamp> {
    let mut best: Option<Timestamp> = None;
    let mut consider = |t: Timestamp| {
        if t > at {
            best = Some(best.map_or(t, |b| b.min(t)));
        }
    };
    for &cid in cids {
        for f in archive.fees.iter().filter(|f| f.contract_id == cid) {
            consider(f.effective_from);
            if let Some(et) = f.effective_to {
                consider(et);
            }
        }
        for s in archive.specs.iter().filter(|s| s.contract_id == cid) {
            consider(s.effective_from);
            if let Some(et) = s.effective_to {
                consider(et);
            }
        }
    }
    best
}

fn assert_prepared_matches(pf: &PreparedFee, oracle: &(f64, f64, f64, f64, Option<f64>)) {
    let price = 60_000.0;
    let lots = 3.0;
    assert_eq!(pf.lot_size().to_bits(), oracle.0.to_bits());
    assert_eq!(pf.open_amount(price, lots).to_bits(), oracle.1.to_bits());
    assert_eq!(
        pf.close_yesterday_amount(price, lots).to_bits(),
        oracle.2.to_bits()
    );
    assert_eq!(
        pf.close_today_amount(price, lots).to_bits(),
        oracle.3.to_bits()
    );
    assert_eq!(
        pf.intraday_open_amount(price, lots).map(f64::to_bits),
        oracle.4.map(f64::to_bits)
    );
}

#[test]
fn multi_generation_disambiguation_and_precedence() {
    let meta = FutureMeta::from_archive(rich_archive()).unwrap();

    // Unique resolves, duplicate symbol errors AmbiguousContract
    assert!(matches!(
        meta.resolve("CZCE.SR801"),
        Err(FutureMetaError::AmbiguousContract { symbol }) if symbol == csym("CZCE.SR801")
    ));
    let h_unique = meta.resolve("DCE.l2602F").unwrap();
    assert_eq!(h_unique.contract_id(), ContractId::new(30));

    // resolve_on picks each generation cleanly and returns NoVersionAt{contract_id: None} in gap
    let h_sr_2018 = meta.resolve_on("CZCE.SR801", td("2018-01-05")).unwrap();
    assert_eq!(h_sr_2018.contract_id(), ContractId::new(10));
    let h_sr_2028 = meta.resolve_on("CZCE.SR801", td("2027-02-01")).unwrap();
    assert_eq!(h_sr_2028.contract_id(), ContractId::new(20));
    assert!(matches!(
        meta.resolve_on("CZCE.SR801", td("2020-01-02")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: None,
            ..
        })
    ));

    // Generation handles are strictly bound: querying 2018 handle in 2027 yields NoVersionAt with Some(10)
    assert!(matches!(
        meta.fee_on(h_sr_2018, td("2027-02-01")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: Some(id),
            ..
        }) if id == ContractId::new(10)
    ));
    assert!(matches!(
        meta.spec_at(h_sr_2018, ts("2027-02-01T10:00:00+08:00")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: Some(id),
            ..
        }) if id == ContractId::new(10)
    ));

    // Pending generation 2028 has spec in 2027 but no fees -> fee_on returns Some(20) while spec_on/at succeed
    assert!(matches!(
        meta.fee_on_by_symbol("CZCE.SR801", td("2027-02-01")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: Some(id),
            when: TemporalQuery::Date(_),
            ..
        }) if id == ContractId::new(20)
    ));
    assert_eq!(
        meta.spec_on_by_symbol("CZCE.SR801", td("2027-02-01"))
            .unwrap()
            .contract_id,
        ContractId::new(20)
    );
    assert_eq!(
        meta.spec_at_by_symbol("CZCE.SR801", ts("2027-01-18T10:00:00+08:00"))
            .unwrap()
            .contract_id,
        ContractId::new(20)
    );
    assert!(matches!(
        meta.spec_at_by_symbol("CZCE.SR801", ts("2020-01-02T10:00:00+08:00")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: None,
            ..
        })
    ));

    assert_error_precedence_and_handles(&meta, h_unique);
}

fn assert_error_precedence_and_handles(meta: &FutureMeta, h_unique: future_meta::ContractHandle) {
    // Parameter errors precede BeforeHistory (§4.1)
    let early_date = td("2010-01-01");
    let early_instant = ts("2010-01-01T00:00:00+08:00");
    assert!(matches!(
        meta.resolve_on("KQ.m@SHFE.cu", early_date),
        Err(FutureMetaError::ParseSymbol(
            ParseSymbolError::NotConcreteContract {
                kind: NonContractKind::MainContinuous,
                ..
            }
        ))
    ));
    assert!(matches!(
        meta.resolve_on("SHFE.cu9999", early_date),
        Err(FutureMetaError::UnknownContract(_))
    ));
    assert!(matches!(
        meta.spec_at_by_symbol("SHFE.cu9999", early_instant),
        Err(FutureMetaError::UnknownContract(_))
    ));
    assert!(matches!(
        meta.fees_on(&psym("CZCE.TA"), early_date),
        Err(FutureMetaError::UnknownProduct(_))
    ));
    assert!(matches!(
        meta.resolve_on("DCE.l2602F", early_date),
        Err(FutureMetaError::BeforeHistory { .. })
    ));

    // Foreign snapshot handle fails InvalidHandle even with BeforeHistory date
    let meta2 = FutureMeta::from_archive(rich_archive()).unwrap();
    let foreign_h = meta2.resolve("DCE.l2602F").unwrap();
    assert!(matches!(
        meta.fee_on(foreign_h, early_date),
        Err(FutureMetaError::InvalidHandle)
    ));
    assert!(matches!(
        meta.spec_at(foreign_h, early_instant),
        Err(FutureMetaError::InvalidHandle)
    ));
    assert!(matches!(
        meta.contract(foreign_h),
        Err(FutureMetaError::InvalidHandle)
    ));

    // Cloned FutureMeta shares token & storage so handles work interchangeably
    let cloned = meta.clone();
    assert_eq!(cloned.contract(h_unique).unwrap().id, ContractId::new(30));
}

#[test]
fn prepare_fees_and_fees_on_follow_batch_and_filter_rules() {
    let meta = FutureMeta::from_archive(rich_archive()).unwrap();
    let h30 = meta.resolve("DCE.l2602F").unwrap();
    let h40 = meta.resolve("DCE.p2609").unwrap();
    let h50 = meta.resolve("SHFE.cu2701").unwrap();
    let h60 = meta.resolve("SHFE.cu2612").unwrap();
    let h70 = meta.resolve("SHFE.cu2702").unwrap();

    // Empty & duplicate handle preservation
    assert_eq!(meta.prepare_fees([], td("2026-01-05")).unwrap(), Vec::new());
    let dup = meta
        .prepare_fees([h40, h50, h40], td("2026-01-16"))
        .unwrap();
    assert_eq!(dup.len(), 3);
    assert_eq!(dup[0], dup[2]);
    assert_eq!(dup[0].lot_size(), 10.0);
    assert_eq!(dup[0].close_today_amount(60_000.0, 2.0), 0.0);
    assert_eq!(dup[0].intraday_open_amount(60_000.0, 2.0), None);
    // Spec updated lot_size on 2026-04-10 affects prepare_fees turnover calculation
    let after_split = meta.prepare_fees([h40], td("2026-04-10")).unwrap();
    assert_eq!(after_split[0].lot_size(), 20.0);
    assert_eq!(after_split[0].open_amount(60_000.0, 2.0), 240.0);

    // Known Zero intraday_open returns Some(0.0)
    let h30_v1 = meta.prepare_fees([h30], td("2025-11-11")).unwrap();
    assert_eq!(h30_v1[0].intraday_open_amount(60_000.0, 2.0), Some(0.0));

    // Handle validation precedes BeforeHistory in prepare_fees
    let meta2 = FutureMeta::from_archive(rich_archive()).unwrap();
    let foreign_h = meta2.resolve("DCE.p2609").unwrap();
    assert!(matches!(
        meta.prepare_fees([h40, foreign_h], td("2010-01-01")),
        Err(FutureMetaError::InvalidHandle)
    ));

    // Batch first-error ordering: [h40 (expired on 2026-12-10), h70] fails on h40 first
    assert!(matches!(
        meta.prepare_fees([h40, h70], td("2026-12-10")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: Some(id),
            ..
        }) if id == ContractId::new(40)
    ));

    // Any Unknown leg fails prepare_fees completely with exact payload on first Unknown slot
    assert!(matches!(
        meta.prepare_fees([h50, h70], td("2026-12-10")),
        Err(FutureMetaError::UnsupportedFeeRule {
            contract_id,
            symbol,
            leg: FeeLeg::IntradayOpen,
            spec: FeeSpec::Unknown { raw_text: Some(txt) },
        }) if contract_id == ContractId::new(70) && symbol == csym("SHFE.cu2702") && txt == "intraday tbd"
    ));

    // Suspension gap in prepare_fees returns NoVersionAt with Some(30)
    assert!(matches!(
        meta.prepare_fees([h30], td("2025-11-15")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: Some(id),
            when: TemporalQuery::Date(d),
            ..
        }) if id == ContractId::new(30) && d == td("2025-11-15")
    ));

    // fees_on filters NotTrading (h60) & post-expiry, keeps Unknown status (h70) & ascending IDs, preserves DCE.l...F
    let shfe_cu_dec10: Vec<_> = meta
        .fees_on(&psym("SHFE.cu"), td("2026-12-10"))
        .unwrap()
        .map(|(c, f)| (c.id.get(), f.trading_status))
        .collect();
    assert_eq!(
        shfe_cu_dec10,
        vec![(50, TradingStatus::Trading), (70, TradingStatus::Unknown)]
    );

    // raw fee_on on NotTrading contract h60 still returns the record
    assert_eq!(
        meta.fee_on(h60, td("2026-01-06")).unwrap().trading_status,
        TradingStatus::NotTrading
    );

    // Valid product with no active contracts on date yields empty iterator
    assert_eq!(
        meta.fees_on(&psym("SHFE.cu"), td("2018-01-02"))
            .unwrap()
            .count(),
        0
    );

    // DCE.l includes F monthly-average contracts
    let dce_l_nov11: Vec<_> = meta
        .fees_on(&psym("DCE.l"), td("2025-11-11"))
        .unwrap()
        .map(|(c, _)| c.symbol.as_str())
        .collect();
    assert_eq!(dce_l_nov11, vec!["DCE.l2602F"]);
}

#[test]
#[allow(clippy::too_many_lines)]
fn cursor_state_machine_isolates_errors_and_tracks_boundaries() {
    let archive = rich_archive();
    let meta = FutureMeta::from_archive(archive.clone()).unwrap();
    let h30 = meta.resolve("DCE.l2602F").unwrap();
    let h40 = meta.resolve("DCE.p2609").unwrap();
    let h50 = meta.resolve("SHFE.cu2701").unwrap();

    // Empty cursor list & invalid BeforeHistory start
    let mut empty = meta.cursors([], ts("2026-01-01T00:00:00+08:00")).unwrap();
    let later = ts("2026-01-02T00:00:00+08:00");
    empty.advance_to(later).unwrap();
    assert_eq!(empty.position(), later);
    assert_eq!(empty.handles(), []);
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert_eq!(empty.next_change(), None);
    assert!(matches!(
        empty.current(0),
        Err(FutureMetaError::InvalidFeeSlot(0))
    ));
    empty.advance_to(ts("2026-01-02T00:00:00+08:00")).unwrap();
    assert!(matches!(
        meta.cursors([], ts("2018-01-01T23:59:59.999999999+08:00")),
        Err(FutureMetaError::BeforeHistory { .. })
    ));

    // Handle check before BeforeHistory in cursors()
    let meta2 = FutureMeta::from_archive(archive.clone()).unwrap();
    let foreign_h = meta2.resolve("DCE.l2602F").unwrap();
    assert!(matches!(
        meta.cursors([h40, foreign_h], ts("2010-01-01T00:00:00+08:00")),
        Err(FutureMetaError::InvalidHandle)
    ));

    // InvalidFeeSlot checked BEFORE NonMonotonicTimestamp in advance_and_get, state remains unchanged
    let mut cur_oob = meta
        .cursors([h40], ts("2025-10-01T00:00:00+08:00"))
        .unwrap();
    assert!(matches!(
        cur_oob.advance_and_get(9, ts("2020-01-01T00:00:00+08:00")),
        Err(FutureMetaError::InvalidFeeSlot(9))
    ));
    assert!(matches!(
        cur_oob.advance_to(ts("2025-09-30T23:59:59+08:00")),
        Err(FutureMetaError::NonMonotonicTimestamp { .. })
    ));
    assert!(cur_oob.current(0).is_ok());

    // Spec-only change at 2026-04-09T21:00:00+08:00 updates PreparedFee & next_change without fee change
    let mut cur_spec = meta
        .cursors([h40], ts("2026-04-09T20:59:59.999999999+08:00"))
        .unwrap();
    let t_split = ts("2026-04-09T21:00:00+08:00");
    assert_eq!(cur_spec.next_change(), Some(t_split));
    assert_eq!(cur_spec.current(0).unwrap().lot_size(), 10.0);
    assert_eq!(
        cur_spec.current(0).unwrap().open_amount(60_000.0, 1.0),
        60.0
    );
    // B - 1ns still old spec
    assert_eq!(
        cur_spec
            .advance_and_get(0, ts("2026-04-09T20:59:59.999999999+08:00"))
            .unwrap()
            .lot_size(),
        10.0
    );
    // At exact B -> switches immediately!
    let pf_split = cur_spec.advance_and_get(0, t_split).unwrap();
    assert_eq!(pf_split.lot_size(), 20.0);
    assert_eq!(pf_split.open_amount(60_000.0, 1.0), 120.0);

    // Error slot does NOT poison sibling slot, and advance_and_get commits position on slot error
    let mut cur_mix = meta
        .cursors([h30, h50, h30], ts("2025-11-21T00:00:00+08:00"))
        .unwrap();
    assert_eq!(cur_mix.len(), 3);
    assert!(matches!(
        cur_mix.current(0),
        Err(FutureMetaError::UnsupportedFeeRule {
            contract_id,
            leg: FeeLeg::Open,
            ..
        }) if contract_id == ContractId::new(30)
    ));
    assert!(matches!(
        cur_mix.current(1),
        Err(FutureMetaError::NoVersionAt {
            contract_id: Some(id),
            when: TemporalQuery::Instant(t),
            ..
        }) if id == ContractId::new(50) && t == ts("2025-11-21T00:00:00+08:00")
    ));
    // Advance via slot 0 encountering Unknown error commits time; earlier seek then rejects NonMonotonic
    let t_gap = ts("2025-12-01T00:00:00+08:00");
    assert!(matches!(
        cur_mix.advance_and_get(0, t_gap),
        Err(FutureMetaError::UnsupportedFeeRule { .. })
    ));
    assert!(matches!(
        cur_mix.advance_to(ts("2025-11-30T23:59:59+08:00")),
        Err(FutureMetaError::NonMonotonicTimestamp { previous, .. }) if previous == t_gap
    ));

    // Multi-version jump + post-listing activation + expiry + recovery on dense tick-by-tick oracle
    let cids = [
        ContractId::new(30),
        ContractId::new(40),
        ContractId::new(50),
    ];
    let handles = [h30, h40, h50];
    let start = ts("2025-09-15T20:00:00+08:00");
    let mut cur_oracle = meta.cursors(handles, start).unwrap();
    assert_eq!(cur_oracle.position(), start);
    assert_eq!(cur_oracle.handles(), &handles);

    // Collect every boundary across all 3 contracts + generate B - 1ns, B, B + 1ns + midpoints
    let mut probe_nanos = BTreeSet::new();
    probe_nanos.insert(start.unix_nanos());
    for &cid in &cids {
        for f in archive.fees.iter().filter(|f| f.contract_id == cid) {
            for b in [Some(f.effective_from), f.effective_to]
                .into_iter()
                .flatten()
            {
                let ns = b.unix_nanos();
                probe_nanos.insert(ns - 1);
                probe_nanos.insert(ns);
                probe_nanos.insert(ns + 1);
            }
        }
        for s in archive.specs.iter().filter(|s| s.contract_id == cid) {
            for b in [Some(s.effective_from), s.effective_to]
                .into_iter()
                .flatten()
            {
                let ns = b.unix_nanos();
                probe_nanos.insert(ns - 1);
                probe_nanos.insert(ns);
                probe_nanos.insert(ns + 1);
            }
        }
    }
    probe_nanos.insert(ts("2026-09-14T21:00:01+08:00").unix_nanos());
    probe_nanos.insert(ts("2026-12-31T00:00:00+08:00").unix_nanos());

    for &ns in &probe_nanos {
        let at = Timestamp::from_unix_nanos(ns);
        cur_oracle.advance_to(at).unwrap();
        assert_eq!(
            cur_oracle.next_change(),
            oracle_next_change(&archive, &cids, at)
        );
        for (slot, &cid) in cids.iter().enumerate() {
            let expected = oracle_eval_slot(&archive, cid, at);
            let actual = cur_oracle.current(slot);
            match (actual, expected) {
                (Ok(pf), Ok(ord)) => assert_prepared_matches(pf, &ord),
                (
                    Err(FutureMetaError::NoVersionAt {
                        contract_id: Some(aid),
                        when: TemporalQuery::Instant(aw),
                        ..
                    }),
                    Err(FutureMetaError::NoVersionAt {
                        contract_id: Some(eid),
                        when: TemporalQuery::Instant(ew),
                        ..
                    }),
                ) => {
                    assert_eq!(aid, eid);
                    assert_eq!(aw, at);
                    assert_eq!(ew, at);
                }
                (
                    Err(FutureMetaError::UnsupportedFeeRule {
                        contract_id: aid,
                        leg: aleg,
                        spec: aspec,
                        ..
                    }),
                    Err(FutureMetaError::UnsupportedFeeRule {
                        contract_id: eid,
                        leg: eleg,
                        spec: espec,
                        ..
                    }),
                ) => {
                    assert_eq!(aid, eid);
                    assert_eq!(aleg, eleg);
                    assert_eq!(aspec, espec);
                }
                (a, e) => {
                    panic!("oracle mismatch at {at} slot {slot}: actual={a:?}, expected={e:?}")
                }
            }
        }
    }

    // Jump directly across v0, v1, gap, v2 to 2026-01-16T10:00 (all 3 active), then straight to 2026-04-10T10:00
    let mut jump = meta.cursors(handles, start).unwrap();
    for t_step in [
        ts("2026-01-16T10:00:00+08:00"),
        ts("2026-04-10T10:00:00+08:00"),
    ] {
        jump.advance_to(t_step).unwrap();
        assert_eq!(
            jump.next_change(),
            oracle_next_change(&archive, &cids, t_step)
        );
        for (slot, &cid) in cids.iter().enumerate() {
            match (jump.current(slot), oracle_eval_slot(&archive, cid, t_step)) {
                (Ok(pf), Ok(ord)) => assert_prepared_matches(pf, &ord),
                (
                    Err(FutureMetaError::NoVersionAt {
                        contract_id: Some(aid),
                        when: TemporalQuery::Instant(aw),
                        ..
                    }),
                    Err(FutureMetaError::NoVersionAt {
                        contract_id: Some(eid),
                        when: TemporalQuery::Instant(ew),
                        ..
                    }),
                ) => {
                    assert_eq!(aid, eid);
                    assert_eq!(aw, t_step);
                    assert_eq!(ew, t_step);
                }
                (a, e) => {
                    panic!("jump mismatch at {t_step} slot {slot}: actual={a:?}, expected={e:?}")
                }
            }
        }
    }
}

#[test]
fn streaming_from_encoded_file_and_thread_safety() {
    let fixture_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wire_v5_sample.fmeta.zst");
    let meta = FutureMeta::from_encoded_file(&fixture_path).unwrap();
    assert_eq!(meta.contracts().len(), 4);
    assert_eq!(meta.history_start(), td("2018-01-02"));
    assert_eq!(meta.last_fee_change_date(), td("2026-12-10"));
    assert_eq!(
        meta.history_start_instant(),
        ts("2018-01-02T00:00:00+08:00")
    );
    assert_eq!(meta.generated_at().unix_nanos(), 1_796_899_843_459_459_000);

    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        FutureMeta::from_encoded_file(dir.path().join("missing.fmeta.zst")),
        Err(FutureMetaError::Io(_))
    ));

    let corrupt_path = dir.path().join("corrupt.fmeta.zst");
    std::fs::write(&corrupt_path, b"not a zstd archive").unwrap();
    assert!(matches!(
        FutureMeta::from_encoded_file(&corrupt_path),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    // > 64 MiB zstd decompression bomb from disk hits streaming limit cleanly
    let bomb_path = dir.path().join("bomb.fmeta.zst");
    let file = std::fs::File::create(&bomb_path).unwrap();
    let mut writer = zstd::stream::Encoder::new(file, 1).unwrap();
    let chunk = vec![0u8; 1024 * 1024];
    for _ in 0..66 {
        writer.write_all(&chunk).unwrap();
    }
    writer.finish().unwrap();
    assert!(matches!(
        FutureMeta::from_encoded_file(&bomb_path),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    assert_send_sync::<FutureMeta>();
    assert_send_sync::<FeeCursors>();
    assert_send_sync::<PreparedFee>();
    assert_send_sync::<ContractHandle>();
}

fn assert_send_sync<T: Send + Sync + 'static>() {}

#[test]
fn prepared_trading_snapshot_arithmetic() {
    let mut archive = rich_archive();
    let fee = archive
        .fees
        .iter_mut()
        .find(|f| f.contract_id == ContractId::new(40))
        .unwrap();
    fee.buy_margin_rate = Some(0.0);
    fee.sell_margin_rate = None;
    let meta = FutureMeta::from_archive(archive).unwrap();
    let h = meta.resolve("DCE.p2609").unwrap();
    let prepared = meta.prepare_fees([h], td("2026-01-05")).unwrap()[0];
    let spec = meta.spec_on(h, td("2026-01-05")).unwrap();
    assert_eq!(prepared.tick_size(), spec.tick_size);
    assert_eq!(prepared.tick_value(), spec.tick_value());
    assert_eq!(prepared.trading_status(), TradingStatus::Trading);
    assert_eq!(prepared.buy_margin_ratio(), Some(0.0));
    assert_eq!(prepared.sell_margin_ratio(), None);
    assert_eq!(prepared.buy_margin_amount(100.0, 2.0), Some(0.0));
    assert_eq!(prepared.sell_margin_amount(100.0, 2.0), None);
    assert_eq!(
        prepared.effective_intraday_open_amount(100.0, 2.0),
        prepared.open_amount(100.0, 2.0)
    );
    let h = meta.resolve("DCE.l2602F").unwrap();
    for date in ["2025-11-11", "2026-01-05"] {
        let prepared = meta.prepare_fees([h], td(date)).unwrap()[0];
        assert_eq!(
            prepared.effective_intraday_open_amount(100.0, 2.0),
            prepared.intraday_open_amount(100.0, 2.0).unwrap()
        );
        let rate = meta.fee_on(h, td(date)).unwrap().buy_margin_rate.unwrap() / 100.0;
        assert_eq!(prepared.buy_margin_ratio(), Some(rate));
        assert_eq!(prepared.sell_margin_ratio(), Some(rate));
        assert_eq!(
            prepared.buy_margin_amount(100.0, 2.0),
            Some(2.0 * 100.0 * prepared.lot_size() * rate)
        );
        assert_eq!(
            prepared.sell_margin_amount(100.0, 2.0),
            prepared.buy_margin_amount(100.0, 2.0)
        );
    }
}

#[test]
fn identity_history_and_pool_queries() {
    let meta = FutureMeta::from_archive(rich_archive()).unwrap();
    for id in [10, 20, 30, 40, 50, 60, 70] {
        let h = meta.resolve_id(ContractId::new(id)).unwrap();
        assert_eq!(meta.contract(h).unwrap().id, ContractId::new(id));
    }
    assert_eq!(meta.resolve_id(ContractId::new(999)), None);
    let foreign = FutureMeta::from_archive(rich_archive())
        .unwrap()
        .resolve_id(ContractId::new(30))
        .unwrap();
    assert!(matches!(
        meta.fee_history(foreign),
        Err(FutureMetaError::InvalidHandle)
    ));
    assert!(matches!(
        meta.spec_history(foreign),
        Err(FutureMetaError::InvalidHandle)
    ));
    let h = meta.resolve_id(ContractId::new(30)).unwrap();
    let fees = meta.fee_history(h).unwrap();
    assert_eq!(fees.len(), 4);
    assert!(
        fees.windows(2)
            .all(|w| w[0].trading_date < w[1].trading_date)
    );
    let h = meta.resolve_id(ContractId::new(40)).unwrap();
    let specs = meta.spec_history(h).unwrap();
    assert_eq!(specs.len(), 2);
    assert!(specs[0].trading_date < specs[1].trading_date);
    assert_eq!(
        meta.fee_history(meta.resolve_id(ContractId::new(20)).unwrap())
            .unwrap(),
        []
    );
    for (product, date) in [
        ("SHFE.cu", "2026-12-10"),
        ("DCE.l", "2025-11-11"),
        ("SHFE.cu", "2018-01-02"),
    ] {
        let product = psym(product);
        let date = td(date);
        let expected: Vec<_> = meta
            .fees_on(&product, date)
            .unwrap()
            .map(|(c, _)| c.id)
            .collect();
        let actual: Vec<_> = meta
            .handles_on(&product, date)
            .unwrap()
            .map(ContractHandle::contract_id)
            .collect();
        assert_eq!(actual, expected);
    }
    assert!(matches!(
        meta.handles_on(&psym("CZCE.TA"), td("2010-01-01")),
        Err(FutureMetaError::UnknownProduct(_))
    ));
    assert!(matches!(
        meta.handles_on(&psym("DCE.l"), td("2010-01-01")),
        Err(FutureMetaError::BeforeHistory { .. })
    ));
}

#[test]
fn fee_instant_boundaries_and_precedence() {
    let meta = FutureMeta::from_archive(rich_archive()).unwrap();
    let h = meta.resolve("SHFE.cu2701").unwrap();
    let boundary = ts("2026-01-30T21:00:00+08:00");
    assert_eq!(
        meta.fee_at(h, Timestamp::from_unix_nanos(boundary.unix_nanos() - 1))
            .unwrap()
            .trading_date,
        td("2026-01-16")
    );
    assert_eq!(
        meta.fee_at(h, boundary).unwrap().trading_date,
        td("2026-02-02")
    );
    assert_eq!(
        meta.fee_at_by_symbol("SHFE.cu2701", boundary).unwrap(),
        meta.fee_at(h, boundary).unwrap()
    );
    assert_eq!(
        meta.fee_at_by_symbol("CZCE.SR801", ts("2018-01-05T00:00:00+08:00"))
            .unwrap()
            .contract_id,
        ContractId::new(10)
    );
    assert!(matches!(
        meta.fee_at_by_symbol("CZCE.SR801", ts("2027-02-01T00:00:00+08:00")),
        Err(FutureMetaError::NoVersionAt {
            contract_id: None,
            when: TemporalQuery::Instant(_),
            ..
        })
    ));
    let early = ts("2010-01-01T00:00:00+08:00");
    assert!(matches!(
        meta.fee_at_by_symbol("KQ.m@SHFE.cu", early),
        Err(FutureMetaError::ParseSymbol(_))
    ));
    assert!(matches!(
        meta.fee_at_by_symbol("SHFE.cu9999", early),
        Err(FutureMetaError::UnknownContract(_))
    ));
    assert!(matches!(
        meta.fee_at(h, early),
        Err(FutureMetaError::BeforeHistory { .. })
    ));
    let foreign = FutureMeta::from_archive(rich_archive())
        .unwrap()
        .resolve("SHFE.cu2701")
        .unwrap();
    assert!(matches!(
        meta.fee_at(foreign, early),
        Err(FutureMetaError::InvalidHandle)
    ));
}

#[test]
fn trading_day_cursor_oracle_and_state_contract() {
    assert_send_sync::<TradingDayCursors>();
    let archive = rich_archive();
    let meta = FutureMeta::from_archive(archive.clone()).unwrap();
    let handles: Vec<_> = meta
        .contracts()
        .iter()
        .map(|c| meta.resolve_id(c.id).unwrap())
        .collect();
    let start = td("2025-09-01");
    let mut cursors = meta.trading_day_cursors(handles.clone(), start).unwrap();
    assert_eq!(cursors.handles(), handles);
    assert_eq!(cursors.position(), start);
    assert_eq!(cursors.len(), handles.len());
    let mut date = start;
    while date <= td("2028-01-20") {
        cursors.advance_to(date).unwrap();
        assert_eq!(cursors.position(), date);
        for (slot, &handle) in handles.iter().enumerate() {
            let expected = meta.prepare_fees([handle], date);
            match (cursors.current(slot), expected) {
                (Ok(actual), Ok(expected)) => assert_eq!(*actual, expected[0]),
                (Err(actual), Err(expected)) => {
                    // Debug carries the variant payloads (contract id, leg,
                    // queried date/instant); Display alone could equate
                    // distinct errors that render the same message.
                    assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
                }
                (actual, expected) => panic!("{date} slot {slot}: {actual:?} != {expected:?}"),
            }
        }
        let expected_next = archive
            .fees
            .iter()
            .flat_map(|f| [Some(f.trading_date), f.trading_date_to])
            .chain(
                archive
                    .specs
                    .iter()
                    .flat_map(|s| [Some(s.trading_date), s.trading_date_to]),
            )
            .flatten()
            .filter(|&boundary| boundary > date)
            .min();
        assert_eq!(cursors.next_change(), expected_next);
        date = date.next_day().unwrap();
    }
    let position = cursors.position();
    let before = cursors.clone();
    assert!(
        matches!(cursors.advance_to(start), Err(FutureMetaError::NonMonotonicTradingDate { previous, requested }) if previous == position && requested == start)
    );
    assert_eq!(cursors.position(), before.position());
    assert_eq!(cursors.next_change(), before.next_change());
    assert!(matches!(
        cursors.advance_and_get(999, start),
        Err(FutureMetaError::InvalidFeeSlot(999))
    ));
    let mut gap = meta.trading_day_cursors([handles[0]], start).unwrap();
    let later = td("2026-01-01");
    assert!(
        matches!(gap.advance_and_get(0, later), Err(FutureMetaError::NoVersionAt { when: TemporalQuery::Date(d), .. }) if d == later)
    );
    assert_eq!(gap.position(), later);
    let foreign = FutureMeta::from_archive(rich_archive())
        .unwrap()
        .resolve("DCE.l2602F")
        .unwrap();
    assert!(matches!(
        meta.trading_day_cursors([foreign], td("2010-01-01")),
        Err(FutureMetaError::InvalidHandle)
    ));
    assert!(matches!(
        meta.trading_day_cursors([], td("2010-01-01")),
        Err(FutureMetaError::BeforeHistory { .. })
    ));
    let mut empty = meta.trading_day_cursors([], start).unwrap();
    assert!(empty.is_empty());
    assert_eq!(empty.next_change(), None);
    empty.advance_to(later).unwrap();
    assert_eq!(empty.position(), later);
}

#[test]
fn trading_day_cursor_subset_next_change_is_isolated() {
    let archive = rich_archive();
    let meta = FutureMeta::from_archive(archive.clone()).unwrap();
    let wanted = [ContractId::new(30), ContractId::new(50)];
    let handles: Vec<_> = wanted
        .iter()
        .map(|&id| meta.resolve_id(id).unwrap())
        .collect();
    let expected_next = |date: TradingDate, only: Option<&[ContractId]>| {
        archive
            .fees
            .iter()
            .filter(|f| only.is_none_or(|ids| ids.contains(&f.contract_id)))
            .flat_map(|f| [Some(f.trading_date), f.trading_date_to])
            .chain(
                archive
                    .specs
                    .iter()
                    .filter(|s| only.is_none_or(|ids| ids.contains(&s.contract_id)))
                    .flat_map(|s| [Some(s.trading_date), s.trading_date_to]),
            )
            .flatten()
            .filter(|&boundary| boundary > date)
            .min()
    };
    let mut cursors = meta.trading_day_cursors(handles, td("2025-09-01")).unwrap();
    let mut saw_global_difference = false;
    let mut date = td("2025-09-01");
    while date <= td("2028-01-20") {
        cursors.advance_to(date).unwrap();
        let subset_next = expected_next(date, Some(&wanted));
        assert_eq!(cursors.next_change(), subset_next, "date {date}");
        if subset_next != expected_next(date, None) {
            saw_global_difference = true;
        }
        date = date.next_day().unwrap();
    }
    assert!(
        saw_global_difference,
        "fixture must exercise subset isolation"
    );
}

#[test]
fn every_unknown_fee_leg_rejects_preparation() {
    for leg in [
        FeeLeg::Open,
        FeeLeg::CloseYesterday,
        FeeLeg::CloseToday,
        FeeLeg::IntradayOpen,
    ] {
        let mut archive = rich_archive();
        let fee = archive
            .fees
            .iter_mut()
            .find(|f| f.contract_id == ContractId::new(40))
            .unwrap();
        let unknown = FeeSpec::unknown(Some("unpublished".to_owned()));
        match leg {
            FeeLeg::Open => fee.open_fee = unknown,
            FeeLeg::CloseYesterday => fee.close_yesterday_fee = unknown,
            FeeLeg::CloseToday => fee.close_today_fee = unknown,
            FeeLeg::IntradayOpen => fee.intraday_open_fee = Some(unknown),
            _ => unreachable!(),
        }
        let meta = FutureMeta::from_archive(archive).unwrap();
        let handle = meta.resolve("DCE.p2609").unwrap();
        let date = td("2026-01-05");
        assert!(
            matches!(meta.prepare_fees([handle], date), Err(FutureMetaError::UnsupportedFeeRule { leg: actual, .. }) if actual == leg)
        );
        let mut cursors = meta.trading_day_cursors([handle], date).unwrap();
        assert!(
            matches!(cursors.current(0), Err(FutureMetaError::UnsupportedFeeRule { leg: actual, .. }) if actual == leg)
        );
        let later = td("2026-01-06");
        assert!(
            matches!(cursors.advance_and_get(0, later), Err(FutureMetaError::UnsupportedFeeRule { leg: actual, .. }) if actual == leg)
        );
        assert_eq!(cursors.position(), later);
    }
}
