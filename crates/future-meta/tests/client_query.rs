use future_meta::authoring::{Contract, ContractFee, ContractSpec};

use future_meta::{
    ContractId, ContractInfo, ContractSymbol, FeeArchive, FeeLeg, FeeSpec, FutureMeta,
    FutureMetaError, PreparedContract, ProductSymbol, TemporalQuery, Timestamp, TradingDate,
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
        .buy_margin_percent(7.0)
        .sell_margin_percent(7.0)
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
        .buy_margin_percent(8.0)
        .sell_margin_percent(8.0)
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
        .buy_margin_percent(8.5)
        .sell_margin_percent(8.5)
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
        .buy_margin_percent(9.0)
        .sell_margin_percent(9.0)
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
        .buy_margin_percent(9.0)
        .sell_margin_percent(9.0)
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
        .buy_margin_percent(8.0)
        .sell_margin_percent(8.0)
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
        .buy_margin_percent(10.0)
        .sell_margin_percent(10.0)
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
        .buy_margin_percent(11.0)
        .sell_margin_percent(11.0)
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
        .buy_margin_percent(12.0)
        .sell_margin_percent(12.0)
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
        .buy_margin_percent(10.0)
        .sell_margin_percent(10.0)
        .open_fee(FeeSpec::cny_per_lot(1.0).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .intraday_open_fee(FeeSpec::unknown(Some("intraday tbd".to_owned())))
        .trading_status(TradingStatus::Unknown)
        .build(),
    ])
    .build();
    for fee in &mut archive.fees {
        fee.buy_margin_percent.get_or_insert(0.0);
        fee.sell_margin_percent.get_or_insert(0.0);
    }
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

fn assert_prepared_matches(pf: &PreparedContract, oracle: &(f64, f64, f64, f64, Option<f64>)) {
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
fn owned_state_intervals_and_history() {
    let meta = FutureMeta::from_archive(rich_archive()).unwrap();
    let history = meta.history("DCE.p2609").unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].trading_date_to, Some(td("2026-04-10")));
    assert_eq!(history[1].trading_date_from, td("2026-04-10"));
    assert_eq!(history[0].effective_to, Some(history[1].effective_from));
    assert_eq!(history[0].lot_size, 10.0);
    assert_eq!(history[1].lot_size, 20.0);
    assert_eq!(
        meta.get_at("DCE.p2609", history[1].effective_from).unwrap(),
        history[1]
    );
    assert_eq!(
        meta.history(meta.resolve_id(ContractId::new(20)).unwrap())
            .unwrap(),
        vec![]
    );
    match meta.resolve("CZCE.SR801").unwrap_err() {
        FutureMetaError::AmbiguousContract { candidates, .. } => assert_eq!(
            candidates.iter().map(|c| c.contract_id).collect::<Vec<_>>(),
            vec![ContractId::new(10), ContractId::new(20)]
        ),
        e => panic!("{e}"),
    }
    assert_eq!(history[0].exchange(), future_meta::Exchange::DCE);
    assert_eq!(history[0].product(), psym("DCE.p"));
    let p = history[0].prepare().unwrap();
    assert_eq!(p.contract_id(), history[0].contract_id);
    assert_eq!(
        p.buy_margin_amount(100.0, 2.0),
        history[0].buy_margin_amount(100.0, 2.0)
    );
}

#[test]
fn batches_and_error_priority() {
    let meta = FutureMeta::from_archive(rich_archive()).unwrap();
    let day = td("2026-12-10");
    let at = ts("2026-12-10T10:00:00+08:00");
    let states = meta.all_on(day).unwrap();
    assert!(
        states
            .windows(2)
            .all(|w| w[0].contract_id < w[1].contract_id)
    );
    assert!(
        states
            .iter()
            .all(|s| s.trading_status != TradingStatus::NotTrading)
    );
    assert!(
        states
            .iter()
            .any(|s| s.trading_status == TradingStatus::Unknown)
    );
    assert_eq!(meta.product_on("SHFE.cu", day).unwrap(), states);
    assert_eq!(
        meta.product_at(psym("SHFE.cu"), at).unwrap(),
        meta.all_at(at).unwrap()
    );
    assert_eq!(
        meta.product_on("bad", td("2010-01-01")).unwrap_err().code(),
        future_meta::ErrorCode::ParseSymbol
    );
    assert_eq!(
        meta.product_on("SHFE.zz", td("2010-01-01"))
            .unwrap_err()
            .code(),
        future_meta::ErrorCode::UnknownProduct
    );
    assert!(
        meta.product_on("DCE.l", td("2025-11-11"))
            .unwrap()
            .iter()
            .any(|s| s.symbol.as_str().ends_with('F'))
    );
    let other = FutureMeta::from_archive(rich_archive()).unwrap();
    let foreign = other.resolve("SHFE.cu2701").unwrap();
    match meta.get_on(foreign, td("2010-01-01")).unwrap_err() {
        FutureMetaError::InvalidHandle {
            contract_id,
            symbol,
            handle_token,
            current_token,
        } => {
            assert_eq!(contract_id, foreign.contract_id());
            assert_eq!(symbol.as_deref(), Some("SHFE.cu2701"));
            assert_ne!(handle_token, current_token);
        }
        e => panic!("{e}"),
    }
}

#[test]
fn cursor_oracle_transitions_and_peek() {
    let archive = rich_archive();
    let meta = FutureMeta::from_archive(archive.clone()).unwrap();
    let ids = [30, 40, 50, 70].map(ContractId::new);
    let handles = ids.map(|id| meta.resolve_id(id).unwrap());
    let mut at = meta.history_start_instant();
    let mut cursors = meta.cursors(handles, at).unwrap();
    loop {
        for (slot, id) in ids.iter().enumerate() {
            match oracle_eval_slot(&archive, *id, at) {
                Ok(expected) => assert_prepared_matches(cursors.current(slot).unwrap(), &expected),
                Err(expected) => {
                    assert_eq!(cursors.current(slot).unwrap_err().code(), expected.code());
                }
            }
        }
        assert_eq!(
            cursors.next_change(),
            oracle_next_change(&archive, &ids, at)
        );
        let Some(next) = cursors.next_change() else {
            break;
        };
        at = next;
        cursors.advance_to(at).unwrap();
    }
    let earlier = ts("2026-04-01T10:00:00+08:00");
    let old_position = cursors.position();
    let old_next = cursors.next_change();
    assert_eq!(
        cursors.get_or_peek(1, earlier).unwrap(),
        meta.get_at(handles[1], earlier).unwrap().prepare().unwrap()
    );
    assert_eq!(cursors.position(), old_position);
    assert_eq!(cursors.next_change(), old_next);
    assert_eq!(
        cursors.get_or_peek(99, earlier).unwrap_err().code(),
        future_meta::ErrorCode::InvalidFeeSlot
    );
}

#[test]
fn unmapped_rebind_preserves_and_recovers_identity() {
    let archive = rich_archive();
    let meta = FutureMeta::from_archive(archive.clone()).unwrap();
    let h = meta.resolve("SHFE.cu2701").unwrap();
    let at = ts("2026-12-10T10:00:00+08:00");
    let cursors = meta.cursors([Some(h), None, Some(h)], at).unwrap();
    assert_eq!(
        cursors.current(1).unwrap_err().code(),
        future_meta::ErrorCode::UnmappedSlot
    );
    let mut reduced = archive.clone();
    reduced.contracts.retain(|c| c.id != h.contract_id());
    reduced.specs.retain(|s| s.contract_id != h.contract_id());
    reduced.fees.retain(|f| f.contract_id != h.contract_id());
    let reduced = FutureMeta::from_archive(reduced).unwrap();
    let missing = cursors.rebind_to(&reduced).unwrap();
    assert!(missing.has_unmapped());
    assert_eq!(missing.unmapped.len(), 3);
    assert_eq!(missing.cursors.position(), at);
    match missing.cursors.current(0).unwrap_err() {
        FutureMetaError::UnmappedSlot {
            contract_id,
            symbol,
            ..
        } => {
            assert_eq!(contract_id, Some(h.contract_id()));
            assert_eq!(symbol.as_deref(), Some("SHFE.cu2701"));
        }
        e => panic!("{e}"),
    }
    let restored = missing.cursors.rebind_to(&meta).unwrap();
    assert_eq!(restored.unmapped.len(), 1);
    assert_eq!(
        restored.cursors.current(0).unwrap(),
        cursors.current(0).unwrap()
    );
    let days = meta
        .trading_day_cursors([Some(h), None], td("2026-12-10"))
        .unwrap();
    let missing = days.rebind_to(&reduced).unwrap();
    assert_eq!(missing.unmapped.len(), 2);
    let restored = missing.cursors.rebind_to(&meta).unwrap();
    assert_eq!(restored.unmapped.len(), 1);
    assert_eq!(restored.cursors.position(), days.position());
}

#[test]
fn zero_fees_always_return_positive_zero_for_finite_inputs() {
    let mut archive = rich_archive();
    for f in &mut archive.fees {
        f.open_fee = FeeSpec::Zero;
        f.close_yesterday_fee = FeeSpec::Zero;
        f.close_today_fee = FeeSpec::Zero;
        f.intraday_open_fee = Some(FeeSpec::Zero);
    }
    let meta = FutureMeta::from_archive(archive).unwrap();
    let state = meta.get_on("SHFE.cu2701", td("2026-12-10")).unwrap();
    let prepared = state.prepare().unwrap();
    for lots in [-2.0, -0.0, 0.0, 2.0] {
        for price in [-100.0, -0.0, 0.0, 100.0] {
            for amount in [
                state.open_amount(price, lots).unwrap(),
                state.close_yesterday_amount(price, lots).unwrap(),
                state.close_today_amount(price, lots).unwrap(),
                state.intraday_open_amount(price, lots).unwrap().unwrap(),
                state.effective_intraday_open_amount(price, lots).unwrap(),
                prepared.open_amount(price, lots),
                prepared.close_yesterday_amount(price, lots),
                prepared.close_today_amount(price, lots),
                prepared.intraday_open_amount(price, lots).unwrap(),
                prepared.effective_intraday_open_amount(price, lots),
            ] {
                assert_eq!(amount.to_bits(), 0);
            }
        }
    }
    assert!(prepared.open_amount(f64::INFINITY, 1.0).is_nan());
}

#[test]
fn compressed_digest_matches_bytes_file_and_stream() {
    use sha2::{Digest, Sha256};
    let archive = rich_archive();
    let bytes = archive.encode().unwrap();
    let expected: [u8; 32] = Sha256::digest(&bytes).into();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.zst");
    std::fs::write(&path, &bytes).unwrap();
    for meta in [
        FutureMeta::from_encoded_bytes(&bytes).unwrap(),
        FutureMeta::from_encoded_file(&path).unwrap(),
        FutureMeta::from_reader(bytes.as_slice()).unwrap(),
    ] {
        assert_eq!(meta.diagnostics().archive_sha256, Some(expected));
    }
    assert_eq!(
        FutureMeta::from_archive(archive)
            .unwrap()
            .diagnostics()
            .archive_sha256,
        None
    );
    assert_eq!(
        future_meta::ops::validate_archive_bytes(&bytes).unwrap(),
        future_meta::ops::validate_archive_file(&path).unwrap()
    );
    let mut trailing = bytes;
    trailing.push(0xff);
    assert!(FutureMeta::from_encoded_bytes(&trailing).is_err());
}

#[cfg(feature = "update-state")]
fn checkpoint_json(sha: &str) -> serde_json::Value {
    serde_json::json!({"schema":2,"archive_sha256":sha,"checked_through":{"CFFEX":"2026-12-10","CZCE":"2026-12-10","DCE":"2026-12-10","GFEX":"2026-12-10","INE":"2026-12-10","SHFE":"2026-12-10"},"last_success_at":"2026-12-10T12:00:00Z","exceptions":{"assumed_expiry":{"SHFE.cu2701@2026-01-16":"approved assumption"},"without_observations":["CZCE.SR801@2027-01-18"]},"source_versions":{"specifications":{"approved_through":"2026-12-01"},"new_products":{"ignored":true}},"last_attempt":{"result":"ignored"}})
}

#[cfg(feature = "update-state")]
#[test]
#[allow(clippy::too_many_lines)]
fn checkpoint_parsing_coverage_and_invalid_formats() {
    use future_meta::ops::{CoverageDateStatus, UpdateState};
    let archive = rich_archive();
    let bytes = archive.encode().unwrap();
    let meta = FutureMeta::from_encoded_bytes(&bytes).unwrap();
    let sha = meta.diagnostics().archive_sha256_hex().unwrap();
    let json = checkpoint_json(&sha);
    let state = UpdateState::from_json_bytes(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(state.schema(), 2);
    assert_eq!(state.archive_sha256_hex(), sha);
    assert_eq!(
        state.archive_sha256(),
        meta.diagnostics().archive_sha256.unwrap()
    );
    assert_eq!(state.checked_through(), td("2026-12-10"));
    assert_eq!(state.last_success_at(), Some(ts("2026-12-10T12:00:00Z")));
    assert_eq!(state.specs_approved_through(), Some(td("2026-12-01")));
    assert_eq!(state.matches_snapshot(&meta), Some(true));
    assert_eq!(
        state.matches_snapshot(&FutureMeta::from_archive(archive).unwrap()),
        None
    );
    let report = state.check(&meta, "SHFE.cu2701", td("2010-01-01")).unwrap();
    assert!(report.assumed_expiry);
    assert!(!report.is_fully_verified());
    assert!(matches!(
        report.date_status,
        CoverageDateStatus::BeforeHistory { .. }
    ));
    assert!(matches!(
        state
            .check(&meta, "SHFE.cu2701", td("2026-12-11"))
            .unwrap()
            .date_status,
        CoverageDateStatus::BeyondCheckedThrough { .. }
    ));
    assert!(
        state
            .check(&meta, "DCE.p2609", td("2026-04-10"))
            .unwrap()
            .is_fully_verified()
    );
    assert!(
        state
            .check(&meta, "CZCE.SR801", td("2027-02-01"))
            .unwrap()
            .without_observations
    );
    let pending = meta.resolve_id(ContractId::new(20)).unwrap();
    assert!(
        state
            .check(&meta, pending, td("2010-01-01"))
            .unwrap()
            .without_observations
    );
    assert_eq!(
        state
            .check(&meta, "CZCE.SR801", td("2020-01-01"))
            .unwrap_err()
            .code(),
        future_meta::ErrorCode::NoVersionAt
    );
    let cu_state = meta.get_on("SHFE.cu2701", td("2026-12-10")).unwrap();
    let cs_report = state
        .check(&meta, cu_state.handle, td("2026-01-01"))
        .unwrap();
    assert!(cs_report.assumed_expiry);
    assert_eq!(cs_report.date_status, CoverageDateStatus::Covered);
    assert_eq!(cs_report.archive_matches, Some(true));
    assert!(!cs_report.is_fully_verified());
    assert_eq!(
        state
            .check(&meta, cu_state.handle, td("2026-12-11"))
            .unwrap()
            .date_status,
        CoverageDateStatus::BeyondCheckedThrough {
            checked_through: td("2026-12-10")
        }
    );
    // handles() enumerates the full contract universe in ascending ContractId order,
    // including pending contracts without fee observations, and validate_handle() checks snapshot ownership.
    let all_handles = meta.handles();
    assert_eq!(all_handles.len(), meta.diagnostics().contract_count);
    assert!(
        all_handles
            .windows(2)
            .all(|w| w[0].contract_id() < w[1].contract_id())
    );
    assert!(all_handles.contains(&pending));
    assert!(meta.validate_handle(pending).is_ok());
    let other_meta = FutureMeta::from_encoded_bytes(&bytes).unwrap();
    assert_eq!(
        other_meta.validate_handle(pending).unwrap_err().code(),
        future_meta::ErrorCode::InvalidHandle
    );
    // Simultaneous assumed_expiry + without_observations (real live production case).
    let mut both_json = json.clone();
    both_json["exceptions"]["assumed_expiry"]["CZCE.SR801@2027-01-18"] =
        serde_json::json!("calendar-assumed");
    let both_state =
        UpdateState::from_json_bytes(&serde_json::to_vec(&both_json).unwrap()).unwrap();
    let both_report = both_state.check(&meta, pending, td("2026-12-10")).unwrap();
    assert!(both_report.assumed_expiry && both_report.without_observations);
    assert!(!both_report.is_fully_verified());
    // Extra bogus exchange key in checked_through must fail.
    let mut extra_ex = json.clone();
    extra_ex["checked_through"]["BOGUS"] = serde_json::json!("2026-12-10");
    assert_eq!(
        UpdateState::from_json_bytes(&serde_json::to_vec(&extra_ex).unwrap())
            .unwrap_err()
            .code(),
        future_meta::ErrorCode::InvalidUpdateState
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(
        UpdateState::from_file(path).unwrap().archive_sha256(),
        state.archive_sha256()
    );
    for (pointer, value) in [
        ("/schema", serde_json::json!(1)),
        ("/archive_sha256", serde_json::json!("A".repeat(64))),
        ("/checked_through/DCE", serde_json::json!("2026-12-09")),
        ("/checked_through/GFEX", serde_json::Value::Null),
        ("/last_success_at", serde_json::json!("bad")),
        ("/exceptions/assumed_expiry", serde_json::json!([])),
        ("/exceptions/without_observations", serde_json::json!([1])),
        (
            "/source_versions/specifications/approved_through",
            serde_json::json!("2026-02-30"),
        ),
    ] {
        let mut invalid = json.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        assert_eq!(
            UpdateState::from_json_bytes(&serde_json::to_vec(&invalid).unwrap())
                .unwrap_err()
                .code(),
            future_meta::ErrorCode::InvalidUpdateState,
            "{pointer}"
        );
    }
}

#[test]
fn contract_metadata_lookup_and_lifecycle() {
    use future_meta::prelude::ContractInfo as PreludeContractInfo;

    let bytes = rich_archive().encode().unwrap();
    let meta = FutureMeta::from_encoded_bytes(&bytes).unwrap();

    // Unique symbol lookup via &str, &String, &ContractSymbol, ContractHandle, &ContractHandle.
    let cu_handle = meta.resolve("SHFE.cu2701").unwrap();
    let cu_handle_ref = &cu_handle;
    let cu_info: PreludeContractInfo = meta.contract("SHFE.cu2701").unwrap();
    let cu_string = String::from("SHFE.cu2701");
    let cu_sym = csym("SHFE.cu2701");
    assert_eq!(cu_info, meta.contract(&cu_string).unwrap());
    assert_eq!(cu_info, meta.contract(&cu_sym).unwrap());
    assert_eq!(cu_info, meta.contract(cu_handle).unwrap());
    assert_eq!(cu_info, meta.contract(cu_handle_ref).unwrap());
    assert_eq!(cu_info.contract_id, ContractId::new(50));
    assert_eq!(cu_info.handle, cu_handle);
    assert_eq!(cu_info.symbol, cu_sym);
    assert_eq!(cu_info.exchange(), future_meta::Exchange::SHFE);
    assert_eq!(cu_info.product(), psym("SHFE.cu"));
    assert!(!cu_info.is_monthly_average());
    assert_eq!(cu_info.listing_date, Some(td("2026-01-16")));
    assert_eq!(cu_info.expiry_date, None);
    assert!(!cu_info.is_active_on(td("2026-01-15")));
    assert!(cu_info.is_active_on(td("2026-01-16")));
    assert!(cu_info.is_active_on(td("2099-12-31")));

    // DCE monthly-average F contract metadata.
    let f_info = meta.contract("DCE.l2602F").unwrap();
    assert_eq!(f_info.contract_id, ContractId::new(30));
    assert_eq!(f_info.exchange(), future_meta::Exchange::DCE);
    assert_eq!(f_info.product(), psym("DCE.l"));
    assert!(f_info.is_monthly_average());
    assert_eq!(f_info.listing_date, Some(td("2025-10-29")));
    assert_eq!(f_info.expiry_date, Some(td("2026-02-13")));
    assert!(!f_info.is_active_on(td("2025-10-28")));
    assert!(f_info.is_active_on(td("2025-10-29")));
    assert!(f_info.is_active_on(td("2026-02-13")));
    assert!(!f_info.is_active_on(td("2026-02-14")));

    // Pending-listing contract (empty fee history, unreachable via get_on/history/all_on).
    let pending_handle = meta.resolve_id(ContractId::new(20)).unwrap();
    assert_eq!(meta.history(pending_handle).unwrap().len(), 0);
    assert!(matches!(
        meta.get_on(pending_handle, td("2027-01-18")),
        Err(FutureMetaError::NoVersionAt { .. })
    ));
    let pending_info = meta.contract(pending_handle).unwrap();
    assert_eq!(pending_info.contract_id, ContractId::new(20));
    assert_eq!(pending_info.handle, pending_handle);
    assert_eq!(pending_info.symbol, csym("CZCE.SR801"));
    assert_eq!(pending_info.exchange(), future_meta::Exchange::CZCE);
    assert_eq!(pending_info.product(), psym("CZCE.SR"));
    assert!(!pending_info.is_monthly_average());
    assert_eq!(pending_info.listing_date, Some(td("2027-01-18")));
    assert_eq!(pending_info.expiry_date, Some(td("2028-01-17")));
    assert!(!pending_info.is_active_on(td("2027-01-17")));
    assert!(pending_info.is_active_on(td("2027-01-18")));
    assert!(pending_info.is_active_on(td("2028-01-17")));
    assert!(!pending_info.is_active_on(td("2028-01-18")));
}

#[test]
fn contracts_universe_disambiguation_and_errors() {
    use std::collections::HashSet;

    let bytes = rich_archive().encode().unwrap();
    let meta = FutureMeta::from_encoded_bytes(&bytes).unwrap();
    let other_meta = FutureMeta::from_encoded_bytes(&bytes).unwrap();
    let cu_handle = meta.resolve("SHFE.cu2701").unwrap();
    let cu_info = meta.contract(cu_handle).unwrap();

    // Multi-generation symbol string returns AmbiguousContract; resolved handle disambiguates.
    match meta.contract("CZCE.SR801") {
        Err(FutureMetaError::AmbiguousContract { symbol, candidates }) => {
            assert_eq!(symbol, csym("CZCE.SR801"));
            assert_eq!(candidates.len(), 2);
            assert_eq!(candidates[0].contract_id, ContractId::new(10));
            assert_eq!(candidates[1].contract_id, ContractId::new(20));
        }
        other => panic!("expected AmbiguousContract, got {other:?}"),
    }
    let gen1_handle = meta.resolve_on("CZCE.SR801", td("2018-01-02")).unwrap();
    let gen1_info = meta.contract(gen1_handle).unwrap();
    assert_eq!(gen1_info.contract_id, ContractId::new(10));
    assert_eq!(gen1_info.listing_date, Some(td("2017-01-17")));
    assert_eq!(gen1_info.expiry_date, Some(td("2018-01-15")));

    // Error cases: ParseSymbol, UnknownContract, InvalidHandle.
    assert_eq!(
        meta.contract("SHFE.au2004C308").unwrap_err().code(),
        future_meta::ErrorCode::ParseSymbol
    );
    assert_eq!(
        meta.contract("SHFE.cu2999").unwrap_err().code(),
        future_meta::ErrorCode::UnknownContract
    );
    assert_eq!(
        other_meta.contract(cu_handle).unwrap_err().code(),
        future_meta::ErrorCode::InvalidHandle
    );

    // contracts() enumerates the full universe in ascending ContractId order matching handles().
    let all_infos: Vec<ContractInfo> = meta.contracts();
    let all_handles = meta.handles();
    assert_eq!(all_infos.len(), all_handles.len());
    assert_eq!(all_infos.len(), meta.diagnostics().contract_count);
    for (info, handle) in all_infos.iter().zip(&all_handles) {
        assert_eq!(info.handle, *handle);
        assert_eq!(info.contract_id, handle.contract_id());
        assert_eq!(*info, meta.contract(*handle).unwrap());
    }
    assert!(
        all_infos
            .iter()
            .any(|c| c.contract_id == ContractId::new(20))
    );

    // Same-snapshot hashing and cross-snapshot inequality (handle carries snapshot token).
    let mut set = HashSet::new();
    assert!(set.insert(cu_info.clone()));
    assert!(!set.insert(meta.contract(cu_handle).unwrap()));
    let other_cu_info = other_meta.contract("SHFE.cu2701").unwrap();
    assert_eq!(cu_info.contract_id, other_cu_info.contract_id);
    assert_eq!(cu_info.symbol, other_cu_info.symbol);
    assert_eq!(cu_info.listing_date, other_cu_info.listing_date);
    assert_eq!(cu_info.expiry_date, other_cu_info.expiry_date);
    assert_ne!(cu_info, other_cu_info);
}
