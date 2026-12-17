use future_meta::authoring::{
    Contract, ContractBuilder, ContractFee, ContractFeeBuilder, ContractSpec, ContractSpecBuilder,
    FeeArchiveBuilder,
};
use std::io::Write;

use future_meta::{
    ContractId, ContractSymbol, Exchange, FeeArchive, FeeLeg, FeeSpec, FutureMetaError,
    InvalidArchiveError, NonContractKind, ParseSymbolError, ProductSymbol, SCHEMA_VERSION,
    TemporalQuery, Timestamp, TradingDate, TradingStatus, VERSION, VersionKind,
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

fn minimal_valid_archive() -> FeeArchive {
    let mut archive = FeeArchive::builder(
        ts("2026-12-10T10:50:43.459459+00:00"),
        td("2026-01-05"),
        td("2026-01-05"),
        ts("2026-01-05T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), csym("SHFE.cu2605"))
            .listing_date(td("2025-12-01"))
            .expiry_date(td("2026-05-15"))
            .build(),
    ])
    .specs(vec![
        ContractSpec::builder(
            ContractId::new(1),
            td("2025-12-01"),
            ts("2025-11-28T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .trading_date_to(td("2026-05-16"))
        .effective_to(ts("2026-05-15T21:00:00+08:00"))
        .build(),
    ])
    .fees(vec![
        ContractFee::builder(
            ContractId::new(1),
            td("2026-01-05"),
            ts("2026-01-05T00:00:00+08:00"),
        )
        .buy_margin_percent(10.0)
        .sell_margin_percent(10.0)
        .open_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .close_yesterday_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-05-16"))
        .effective_to(ts("2026-05-15T21:00:00+08:00"))
        .build(),
    ])
    .build();
    archive.canonicalize();
    archive
}

#[allow(clippy::too_many_lines)]
fn fixed_wire_v5_sample_archive() -> FeeArchive {
    let mut archive = FeeArchive::builder(
        ts("2026-12-10T10:50:43.459459+00:00"),
        td("2018-01-02"),
        td("2026-12-10"),
        ts("2018-01-02T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(10), csym("CZCE.SR801"))
            .listing_date(td("2017-01-17"))
            .expiry_date(td("2018-01-15"))
            .build(),
        Contract::builder(ContractId::new(20), csym("CZCE.SR801"))
            .listing_date(td("2027-01-18"))
            .expiry_date(td("2028-01-17"))
            .build(),
        Contract::builder(ContractId::new(30), csym("DCE.l2611F"))
            .listing_date(td("2025-10-29"))
            .expiry_date(td("2026-11-16"))
            .build(),
        Contract::builder(ContractId::new(35), csym("SHFE.cu2701"))
            .listing_date(td("2026-01-16"))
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
        .trading_date_to(td("2026-11-17"))
        .effective_to(ts("2026-11-16T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(35),
            td("2026-01-16"),
            ts("2026-01-15T21:00:00+08:00"),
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
        ContractFee::builder(
            ContractId::new(30),
            td("2025-10-29"),
            ts("2025-10-28T21:00:00+08:00"),
        )
        .buy_margin_percent(8.0)
        .sell_margin_percent(8.0)
        .open_fee(FeeSpec::cny_per_lot(2.0).unwrap())
        .close_yesterday_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .close_today_fee(FeeSpec::zero())
        .intraday_open_fee(FeeSpec::cny_per_lot(1.0).unwrap())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-01-05"))
        .effective_to(ts("2026-01-05T00:00:00+08:00"))
        .build(),
        ContractFee::builder(
            ContractId::new(30),
            td("2026-01-05"),
            ts("2026-01-05T00:00:00+08:00"),
        )
        .open_fee(FeeSpec::zero())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::NotTrading)
        .trading_date_to(td("2026-01-07"))
        .effective_to(ts("2026-01-06T21:00:00+08:00"))
        .build(),
        ContractFee::builder(
            ContractId::new(30),
            td("2026-01-12"),
            ts("2026-01-09T21:00:00+08:00"),
        )
        .buy_margin_percent(9.0)
        .sell_margin_percent(9.0)
        .open_fee(FeeSpec::unknown(Some("pending exchange rule".to_owned())))
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .intraday_open_fee(FeeSpec::unknown(None))
        .trading_status(TradingStatus::Unknown)
        .trading_date_to(td("2026-11-17"))
        .effective_to(ts("2026-11-16T21:00:00+08:00"))
        .build(),
        ContractFee::builder(
            ContractId::new(35),
            td("2026-12-10"),
            ts("2026-12-09T21:00:00+08:00"),
        )
        .buy_margin_percent(9.0)
        .sell_margin_percent(10.0)
        .open_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap())
        .intraday_open_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .build(),
    ])
    .build();
    archive.canonicalize();
    archive
}

fn fixed_wire_v5_sample_v2_archive() -> FeeArchive {
    let mut archive = fixed_wire_v5_sample_archive();
    archive.generated_at = ts("2026-12-11T10:50:43.459459+00:00");
    archive.last_fee_change_date = td("2026-12-11");

    // Contract 35 (SHFE.cu2701) switches spec lot_size 5.0 -> 10.0 and fee rule at 2026-12-10T21:00+08:00
    archive.specs[3].trading_date_to = Some(td("2026-12-11"));
    archive.specs[3].effective_to = Some(ts("2026-12-10T21:00:00+08:00"));
    archive.specs.push(
        ContractSpec::builder(
            ContractId::new(35),
            td("2026-12-11"),
            ts("2026-12-10T21:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(10.0)
        .build(),
    );

    archive.fees[4].trading_date_to = Some(td("2026-12-11"));
    archive.fees[4].effective_to = Some(ts("2026-12-10T21:00:00+08:00"));
    archive.fees.push(
        ContractFee::builder(
            ContractId::new(35),
            td("2026-12-11"),
            ts("2026-12-10T21:00:00+08:00"),
        )
        .buy_margin_percent(10.0)
        .sell_margin_percent(11.0)
        .open_fee(FeeSpec::cny_per_lot(12.5).unwrap())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::cny_per_lot(25.0).unwrap())
        .intraday_open_fee(FeeSpec::cny_per_lot(10.0).unwrap())
        .trading_status(TradingStatus::Trading)
        .build(),
    );

    archive.canonicalize();
    archive
}

#[test]
fn crate_constants_and_time_primitives_match_spec() {
    assert_eq!(SCHEMA_VERSION, 5);
    assert_ne!(VERSION, "");

    // TradingDate full Gregorian bounds & strict formatting
    assert_eq!(
        TradingDate::from_ymd(1, 1, 1).unwrap().to_string(),
        "0001-01-01"
    );
    assert_eq!(
        TradingDate::from_ymd(9999, 12, 31).unwrap().to_string(),
        "9999-12-31"
    );
    assert!(TradingDate::from_ymd(1, 1, 1).unwrap().prev_day().is_none());
    assert!(
        TradingDate::from_ymd(9999, 12, 31)
            .unwrap()
            .next_day()
            .is_none()
    );
    // Component accessors rely on the constructor-checked range invariant;
    // pin both endpoints so a regression cannot silently return wrong parts.
    let min_date = TradingDate::from_ymd(1, 1, 1).unwrap();
    assert_eq!(
        (min_date.year(), min_date.month(), min_date.day()),
        (1, 1, 1)
    );
    let max_date = TradingDate::from_ymd(9999, 12, 31).unwrap();
    assert_eq!(
        (max_date.year(), max_date.month(), max_date.day()),
        (9999, 12, 31)
    );
    // Public epoch-days bridge: Unix epoch = 0, endpoints pinned to the constants above.
    assert_eq!(TradingDate::parse("1970-01-01").unwrap().epoch_days(), 0);
    assert_eq!(min_date.epoch_days(), -719_162);
    assert_eq!(max_date.epoch_days(), 2_932_896);
    assert_eq!(
        TradingDate::parse("2026-01-19").unwrap().epoch_days(),
        20_472
    );
    assert!(TradingDate::from_ymd(0, 1, 1).is_err());
    assert!(TradingDate::from_ymd(10_000, 1, 1).is_err());
    assert!(TradingDate::parse("2026-02-29").is_err());
    assert!(TradingDate::parse("20261210").is_err());
    assert!(TradingDate::parse(" 2026-12-10").is_err());

    // Timestamp offsets, nanoseconds formatting, Euclidean secs/subsecs, extremes
    let z = ts("2026-10-30T02:00:00.500000000Z");
    assert_eq!(z.to_string(), "2026-10-30T10:00:00.5+08:00");
    assert_eq!(
        ts("2026-10-30T10:00:00+08:00").to_string(),
        "2026-10-30T10:00:00+08:00"
    );
    assert_eq!(
        ts("2026-10-30T04:30:00+02:30").to_string(),
        "2026-10-30T10:00:00+08:00"
    );
    assert!(Timestamp::parse("2026-10-30T10:00:00").is_err());
    assert!(Timestamp::parse(" 2026-10-30T10:00:00+08:00").is_err());
    assert!(Timestamp::parse("2026-10-30T10:00:00.+08:00").is_err());
    assert!(Timestamp::parse("2026-10-30T10:00:00.1234567890Z").is_err());
    assert!(Timestamp::parse("1677-09-21T00:12:43.145224191Z").is_err());
    assert!(Timestamp::parse("2262-04-11T23:47:16.854775808Z").is_err());

    let neg = Timestamp::from_unix_nanos(-1);
    assert_eq!(neg.unix_secs(), -1);
    assert_eq!(neg.subsec_nanos(), 999_999_999);
    assert_eq!(
        Timestamp::from_unix_nanos(i64::MIN).to_string(),
        Timestamp::parse(&Timestamp::from_unix_nanos(i64::MIN).to_string())
            .unwrap()
            .to_string()
    );
    assert_eq!(
        Timestamp::from_unix_nanos(i64::MAX).to_string(),
        Timestamp::parse(&Timestamp::from_unix_nanos(i64::MAX).to_string())
            .unwrap()
            .to_string()
    );
    assert!(Timestamp::from_unix_secs(i64::MAX).is_err());
    assert!(Timestamp::from_unix_secs(i64::MIN).is_err());
}

#[test]
fn symbols_and_contract_helpers_follow_spec() {
    assert_eq!(Exchange::SHFE.as_str(), "SHFE");
    assert_eq!(Exchange::CFFEX.to_string(), "CFFEX");

    let f = csym("DCE.l2611F");
    assert!(f.is_monthly_average());
    assert_eq!(f.exchange(), Exchange::DCE);
    assert_eq!(f.local(), "l2611F");
    assert_eq!(f.product(), ProductSymbol::parse("DCE.l").unwrap());

    assert!(matches!(
        ContractSymbol::parse("SHFE.au2004C308"),
        Err(ParseSymbolError::NotConcreteContract {
            kind: NonContractKind::Option,
            ..
        })
    ));
    assert!(matches!(
        ContractSymbol::parse("DCE.SP l2701&l2705"),
        Err(ParseSymbolError::NotConcreteContract {
            kind: NonContractKind::Spread,
            ..
        })
    ));
    assert!(matches!(
        ContractSymbol::parse("CZCE.SR2701"),
        Err(ParseSymbolError::Malformed { .. })
    ));

    // Contract::is_active_on pure boundary behavior
    let open_start = Contract::builder(ContractId::new(1), csym("SHFE.cu2701"))
        .expiry_date(td("2027-01-15"))
        .build();
    assert!(open_start.is_active_on(td("2020-01-01")));
    assert!(open_start.is_active_on(td("2027-01-15")));
    assert!(!open_start.is_active_on(td("2027-01-16")));

    let both_open = Contract::builder(ContractId::new(2), csym("SHFE.cu2702")).build();
    assert!(both_open.is_active_on(td("2020-01-01")));

    // FeeSpec canonical constructors
    assert_eq!(FeeSpec::cny_per_lot(0.0), Some(FeeSpec::Zero));
    assert_eq!(FeeSpec::cny_per_lot(-0.0), Some(FeeSpec::Zero));
    assert_eq!(
        FeeSpec::turnover_rate_per_ten_thousand(-0.0),
        Some(FeeSpec::Zero)
    );
    assert_eq!(FeeSpec::cny_per_lot(-1.0), None);
    assert_eq!(FeeSpec::cny_per_lot(f64::NAN), None);
    assert_eq!(FeeSpec::turnover_rate_per_ten_thousand(f64::INFINITY), None);
}

#[test]
#[allow(clippy::too_many_lines)]
fn validates_all_thirteen_invariants_positive_and_negative() {
    minimal_valid_archive().validate().expect("baseline valid");

    // #1 DuplicateContractId
    let mut dup = minimal_valid_archive();
    dup.contracts.push(dup.contracts[0].clone());
    assert!(matches!(
        dup.validate(),
        Err(FutureMetaError::InvalidArchive(InvalidArchiveError::DuplicateContractId(id))) if id.get() == 1
    ));

    // #1 ConflictingIdentity (disjoint succeeds vs overlapping dates/instants fail)
    let multi = FeeArchive::builder(
        ts("2027-06-01T00:00:00+08:00"),
        td("2018-01-02"),
        td("2018-01-02"),
        ts("2018-01-02T00:00:00+08:00"),
    )
    .contracts(vec![
        Contract::builder(ContractId::new(1), csym("CZCE.SR801"))
            .listing_date(td("2017-01-17"))
            .expiry_date(td("2018-01-15"))
            .build(),
        Contract::builder(ContractId::new(2), csym("CZCE.SR801"))
            .listing_date(td("2027-01-18"))
            .expiry_date(td("2028-01-17"))
            .build(),
    ])
    .specs(vec![
        ContractSpec::builder(
            ContractId::new(1),
            td("2017-01-17"),
            ts("2017-01-17T00:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(1.0)
        .trading_date_to(td("2018-01-16"))
        .effective_to(ts("2018-01-15T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(2),
            td("2027-01-18"),
            ts("2027-01-18T00:00:00+08:00"),
        )
        .lot_size(10.0)
        .tick_size(1.0)
        .trading_date_to(td("2028-01-18"))
        .effective_to(ts("2028-01-17T21:00:00+08:00"))
        .build(),
    ])
    .fees(vec![
        ContractFee::builder(
            ContractId::new(1),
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
    ])
    .build();
    multi.validate().expect("disjoint generations valid");

    let mut conflict = multi.clone();
    conflict.contracts[1].listing_date = Some(td("2018-01-15"));
    conflict.specs[1].trading_date = td("2018-01-15");
    conflict.specs[1].effective_from = ts("2018-01-14T21:00:00+08:00");
    assert!(matches!(
        conflict.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::ConflictingIdentity { symbol }
        )) if symbol == csym("CZCE.SR801")
    ));

    // #2 InvalidLifecycle (`listing > expiry` AND `E 21:00` overflow)
    let mut bad_life = minimal_valid_archive();
    bad_life.contracts[0].listing_date = Some(td("2026-06-01"));
    assert!(matches!(
        bad_life.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidLifecycle { contract }
        )) if contract.get() == 1
    ));

    let mut exp_overflow = minimal_valid_archive();
    exp_overflow.contracts[0].expiry_date = Some(td("9999-12-31"));
    assert!(matches!(
        exp_overflow.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidLifecycle { contract }
        )) if contract.get() == 1
    ));

    // #3 UnknownContractId
    let mut bad_ref = minimal_valid_archive();
    bad_ref.specs[0].contract_id = ContractId::new(999);
    assert!(matches!(
        bad_ref.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::UnknownContractId(id)
        )) if id.get() == 999
    ));

    // #4 InvalidNumber (`lot_size <= 0`, `-0.0` margin, `> 100.0`)
    let mut neg_zero_margin = minimal_valid_archive();
    neg_zero_margin.fees[0].buy_margin_percent = Some(-0.0);
    assert!(matches!(
        neg_zero_margin.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidNumber {
                field: "buy_margin_percent",
                ..
            }
        ))
    ));
    let mut bad_lot = minimal_valid_archive();
    bad_lot.specs[0].lot_size = 0.0;
    assert!(matches!(
        bad_lot.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidNumber {
                field: "lot_size",
                ..
            }
        ))
    ));

    // #5 NonCanonicalFeeSpec
    let mut non_canon_fee = minimal_valid_archive();
    non_canon_fee.fees[0].close_today_fee = FeeSpec::CnyPerLot { amount: 0.0 };
    assert!(matches!(
        non_canon_fee.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::NonCanonicalFeeSpec {
                leg: FeeLeg::CloseToday,
                ..
            }
        ))
    ));

    // #6 SubsecondTimestamp on business boundaries vs allowed generated_at nanos
    let mut subsec = minimal_valid_archive();
    subsec.fees[0].effective_from = ts("2026-01-05T00:00:00.1+08:00");
    assert!(matches!(
        subsec.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::SubsecondTimestamp {
                field: "effective_from",
                ..
            }
        ))
    ));
    let mut subsec_hs = minimal_valid_archive();
    subsec_hs.history_start_instant = ts("2026-01-05T00:00:00.000000001+08:00");
    assert!(matches!(
        subsec_hs.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::SubsecondTimestamp {
                contract: None,
                field: "history_start_instant"
            }
        ))
    ));

    // #7 InvalidHistoryRange & InvalidHistoryStartInstant
    let mut empty_fees = minimal_valid_archive();
    empty_fees.fees.clear();
    assert!(matches!(
        empty_fees.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidHistoryRange
        ))
    ));
    let mut bad_hs_inst = minimal_valid_archive();
    bad_hs_inst.history_start_instant = ts("2026-01-04T21:00:00+08:00");
    assert!(matches!(
        bad_hs_inst.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidHistoryStartInstant
        ))
    ));

    // #8 InvalidVersionRange (mismatched endpoints & anti-drift)
    let mut drift = minimal_valid_archive();
    drift.fees[0].effective_from = ts("2025-11-30T00:00:00+08:00");
    assert!(matches!(
        drift.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidVersionRange {
                kind: VersionKind::Fee,
                ..
            }
        ))
    ));

    // #9 OverlappingVersions (including cross-axis reversal)
    let mut cross_rev = minimal_valid_archive();
    cross_rev.specs = vec![
        ContractSpec::builder(
            ContractId::new(1),
            td("2026-01-10"),
            ts("2026-01-05T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .trading_date_to(td("2026-01-12"))
        .effective_to(ts("2026-01-08T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(1),
            td("2026-01-09"),
            ts("2026-01-08T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(20.0)
        .trading_date_to(td("2026-05-16"))
        .effective_to(ts("2026-05-15T21:00:00+08:00"))
        .build(),
    ];
    assert!(matches!(
        cross_rev.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::OverlappingVersions {
                kind: VersionKind::Spec,
                ..
            }
        ))
    ));

    // #10 MissingSpecCoverage (date gap & instant gap tested separately)
    let mut date_gap = minimal_valid_archive();
    date_gap.specs = vec![
        ContractSpec::builder(
            ContractId::new(1),
            td("2025-12-01"),
            ts("2025-11-28T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .trading_date_to(td("2026-02-01"))
        .effective_to(ts("2026-01-30T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(1),
            td("2026-02-02"),
            ts("2026-01-30T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(20.0)
        .trading_date_to(td("2026-05-16"))
        .effective_to(ts("2026-05-15T21:00:00+08:00"))
        .build(),
    ];
    assert!(matches!(
        date_gap.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::MissingSpecCoverage { contract }
        )) if contract.get() == 1
    ));

    let mut inst_gap = minimal_valid_archive();
    inst_gap.specs = vec![
        ContractSpec::builder(
            ContractId::new(1),
            td("2025-12-01"),
            ts("2025-11-28T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .trading_date_to(td("2026-02-02"))
        .effective_to(ts("2026-01-30T21:00:00+08:00"))
        .build(),
        ContractSpec::builder(
            ContractId::new(1),
            td("2026-02-02"),
            ts("2026-01-31T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(20.0)
        .trading_date_to(td("2026-05-16"))
        .effective_to(ts("2026-05-15T21:00:00+08:00"))
        .build(),
    ];
    assert!(matches!(
        inst_gap.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::MissingSpecCoverage { contract }
        )) if contract.get() == 1
    ));

    // #11 NonCanonicalOrder rejected before validate, fixed cleanly by canonicalize()
    let mut unsorted = minimal_valid_archive();
    unsorted.contracts.push(
        Contract::builder(ContractId::new(0), csym("SHFE.cu2604"))
            .listing_date(td("2025-11-01"))
            .expiry_date(td("2026-04-15"))
            .build(),
    );
    unsorted.specs.push(
        ContractSpec::builder(
            ContractId::new(0),
            td("2025-11-01"),
            ts("2025-10-31T21:00:00+08:00"),
        )
        .lot_size(5.0)
        .tick_size(10.0)
        .trading_date_to(td("2026-04-16"))
        .effective_to(ts("2026-04-15T21:00:00+08:00"))
        .build(),
    );
    unsorted.fees.push(
        ContractFee::builder(
            ContractId::new(0),
            td("2026-01-05"),
            ts("2026-01-05T00:00:00+08:00"),
        )
        .buy_margin_percent(10.0)
        .sell_margin_percent(10.0)
        .open_fee(FeeSpec::zero())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .trading_date_to(td("2026-04-16"))
        .effective_to(ts("2026-04-15T21:00:00+08:00"))
        .build(),
    );
    assert!(matches!(
        unsorted.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::NonCanonicalOrder { field: "contracts" }
        ))
    ));
    unsorted.canonicalize();
    let roundtrip = FeeArchive::decode(&unsorted.encode().unwrap()).unwrap();
    assert_eq!(roundtrip, unsorted);

    // #12 OutsideLifecycle (open fee on known expiry OR cap mismatch)
    let mut open_exp = minimal_valid_archive();
    open_exp.fees[0].trading_date_to = None;
    open_exp.fees[0].effective_to = None;
    assert!(matches!(
        open_exp.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::OutsideLifecycle {
                kind: VersionKind::Fee,
                ..
            }
        ))
    ));
    let mut mismatch_cap = minimal_valid_archive();
    mismatch_cap.fees[0].effective_to = Some(ts("2026-05-15T20:00:00+08:00"));
    assert!(matches!(
        mismatch_cap.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::OutsideLifecycle {
                kind: VersionKind::Fee,
                ..
            }
        ))
    ));

    // #13 MissingSpec & MissingFee
    let mut no_spec = minimal_valid_archive();
    no_spec.specs.clear();
    assert!(matches!(
        no_spec.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::MissingSpec { contract }
        )) if contract.get() == 1
    ));

    let mut no_fee_on_listed = minimal_valid_archive();
    no_fee_on_listed.contracts.push(
        Contract::builder(ContractId::new(2), csym("CFFEX.IC2701"))
            .listing_date(td("2026-01-05"))
            .expiry_date(td("2027-01-15"))
            .build(),
    );
    no_fee_on_listed.specs.push(
        ContractSpec::builder(
            ContractId::new(2),
            td("2026-01-05"),
            ts("2026-01-05T00:00:00+08:00"),
        )
        .lot_size(200.0)
        .tick_size(0.2)
        .trading_date_to(td("2027-01-16"))
        .effective_to(ts("2027-01-15T21:00:00+08:00"))
        .build(),
    );
    assert!(matches!(
        no_fee_on_listed.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::MissingFee { contract }
        )) if contract.get() == 2
    ));
    // Advancing listing_date past last_fee_change_date makes pending contract valid
    no_fee_on_listed.contracts[1].listing_date = Some(td("2026-01-06"));
    no_fee_on_listed.specs[1].trading_date = td("2026-01-06");
    no_fee_on_listed.specs[1].effective_from = ts("2026-01-06T00:00:00+08:00");
    no_fee_on_listed.validate().expect("pending contract valid");
}

#[test]
fn fixed_wire_v5_sample_rejects_unset_margins_without_changing_format() {
    for bytes in [
        include_bytes!("fixtures/wire_v5_sample.fmeta.zst").as_slice(),
        include_bytes!("fixtures/wire_v5_sample_v2.fmeta.zst").as_slice(),
    ] {
        assert!(matches!(
            FeeArchive::decode(bytes),
            Err(FutureMetaError::InvalidArchive(
                InvalidArchiveError::InvalidNumber {
                    field: "buy_margin_percent",
                    ..
                }
            ))
        ));
    }
    for mut archive in [
        fixed_wire_v5_sample_archive(),
        fixed_wire_v5_sample_v2_archive(),
    ] {
        for fee in &mut archive.fees {
            fee.buy_margin_percent.get_or_insert(0.0);
            fee.sell_margin_percent.get_or_insert(0.0);
        }
        let bytes = archive.encode().unwrap();
        assert_eq!(FeeArchive::decode(&bytes).unwrap(), archive);
    }
}

#[test]
fn compressed_wire_v5_protocol_rejects_corrupt_and_unsupported_inputs() {
    let sample = minimal_valid_archive();
    let encoded = sample.encode().unwrap();
    let raw_orig = zstd::stream::decode_all(encoded.as_slice()).unwrap();

    // Version 4 compressed -> UnsupportedSchemaVersion { found: 4, supported: 5 }
    let mut v4_raw = raw_orig.clone();
    v4_raw[0] = 4;
    let v4_zst = zstd::stream::encode_all(v4_raw.as_slice(), 3).unwrap();
    assert!(matches!(
        FeeArchive::decode(&v4_zst),
        Err(FutureMetaError::UnsupportedSchemaVersion {
            found: 4,
            supported: 5
        })
    ));

    // >= 5 bad magic -> CorruptArchive
    let mut bad_magic = raw_orig.clone();
    bad_magic[0] = 6;
    bad_magic[1..5].copy_from_slice(b"NOPE");
    let bad_magic_zst = zstd::stream::encode_all(bad_magic.as_slice(), 3).unwrap();
    assert!(matches!(
        FeeArchive::decode(&bad_magic_zst),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    // >= 5 good magic -> UnsupportedSchemaVersion
    let mut future_raw = raw_orig.clone();
    future_raw[0] = 6;
    let future_zst = zstd::stream::encode_all(future_raw.as_slice(), 3).unwrap();
    assert!(matches!(
        FeeArchive::decode(&future_zst),
        Err(FutureMetaError::UnsupportedSchemaVersion {
            found: 6,
            supported: 5
        })
    ));

    // Non-zero flags -> CorruptArchive
    let mut bad_flags = raw_orig.clone();
    bad_flags[5] = 1;
    let bad_flags_zst = zstd::stream::encode_all(bad_flags.as_slice(), 3).unwrap();
    assert!(matches!(
        FeeArchive::decode(&bad_flags_zst),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    // Trailing bytes -> CorruptArchive
    let mut trailing = raw_orig;
    trailing.push(0xAA);
    let trailing_zst = zstd::stream::encode_all(trailing.as_slice(), 3).unwrap();
    assert!(matches!(
        FeeArchive::decode(&trailing_zst),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    // Decompression bomb > 64 MiB -> CorruptArchive
    let mut bomb_writer = zstd::stream::Encoder::new(Vec::new(), 1).unwrap();
    let chunk = vec![0u8; 1024 * 1024];
    for _ in 0..66 {
        bomb_writer.write_all(&chunk).unwrap();
    }
    let bomb = bomb_writer.finish().unwrap();
    assert!(matches!(
        FeeArchive::decode(&bomb),
        Err(FutureMetaError::CorruptArchive(_))
    ));
}

#[test]
fn json_serde_contract_and_non_exhaustive_error_coverage() {
    let archive = fixed_wire_v5_sample_archive();
    let json = serde_json::to_string(&archive).unwrap();
    let from_json: FeeArchive = serde_json::from_str(&json).unwrap();
    assert_eq!(from_json, archive);

    // Externally tagged FeeSpec JSON shape (§3.3)
    assert_eq!(
        serde_json::to_string(&FeeSpec::cny_per_lot(2.5).unwrap()).unwrap(),
        r#"{"CnyPerLot":{"amount":2.5}}"#
    );
    assert_eq!(
        serde_json::to_string(&FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap()).unwrap(),
        r#"{"TurnoverRatePerTenThousand":{"rate":0.5}}"#
    );
    assert_eq!(
        serde_json::to_string(&FeeSpec::zero()).unwrap(),
        r#""Zero""#
    );
    assert_eq!(
        serde_json::to_string(&FeeSpec::unknown(Some("raw".to_owned()))).unwrap(),
        r#"{"Unknown":{"raw_text":"raw"}}"#
    );

    // Serde Deserialize validates ContractSymbol, ProductSymbol, TradingDate, Timestamp
    assert!(serde_json::from_str::<ContractSymbol>(r#""CZCE.SR2701""#).is_err());
    assert!(serde_json::from_str::<ProductSymbol>(r#""DCE.l2611""#).is_err());
    assert!(serde_json::from_str::<TradingDate>(r#""2026-02-30""#).is_err());
    assert!(serde_json::from_str::<Timestamp>(r#""2026-10-30T10:00:00""#).is_err());

    // Ensure TemporalQuery & error payloads compile cleanly
    let q = TemporalQuery::Date(td("2026-12-10"));
    assert_eq!(q, TemporalQuery::Date(td("2026-12-10")));

    assert_send_sync::<FutureMetaError>();
}

fn assert_send_sync<T: Send + Sync + 'static>() {}

#[cfg(feature = "download")]
#[test]
fn download_feature_error_variants_compile() {
    let e1 = FutureMetaError::InvalidManifest("bad".into());
    let e2 = FutureMetaError::ChecksumMismatch {
        path: "latest.fmeta.zst".to_owned(),
        expected: "aaa".to_owned(),
        actual: "bbb".to_owned(),
    };
    let e3 = FutureMetaError::Download("timeout".into());
    assert_ne!(e1.to_string(), "");
    assert_ne!(e2.to_string(), "");
    assert_ne!(e3.to_string(), "");
}

#[test]
fn standard_conversions_and_typed_parse_errors() {
    use future_meta::{Exchange, ParseDateError, ParseTimestampError, ProductSymbol};
    use std::collections::HashMap;
    let symbol = ContractSymbol::try_from("SHFE.cu2701").unwrap();
    assert_eq!(
        ContractSymbol::try_from(String::from("SHFE.cu2701")).unwrap(),
        symbol
    );
    let map = HashMap::from([(symbol, 42)]);
    assert_eq!(map.get("SHFE.cu2701"), Some(&42));
    assert!(ContractSymbol::try_from("invalid").is_err());
    assert_eq!(
        ProductSymbol::try_from("SHFE.cu").unwrap(),
        ProductSymbol::try_from(String::from("SHFE.cu")).unwrap()
    );
    assert!(ProductSymbol::try_from(String::from("invalid")).is_err());
    assert_eq!(u32::from(ContractId::from(42)), 42);
    assert_eq!(
        Exchange::ALL,
        [
            Exchange::SHFE,
            Exchange::INE,
            Exchange::DCE,
            Exchange::CZCE,
            Exchange::GFEX,
            Exchange::CFFEX
        ]
    );
    for exchange in Exchange::ALL {
        assert_eq!(exchange.as_ref(), exchange.to_string());
    }
    let date_error: ParseDateError = "2026-02-29".parse::<TradingDate>().unwrap_err();
    assert_eq!(date_error, date_error.clone());
    assert!(matches!(
        FutureMetaError::from(date_error),
        FutureMetaError::InvalidTradingDate(_)
    ));
    let timestamp_error: ParseTimestampError = "invalid".parse::<Timestamp>().unwrap_err();
    assert_eq!(timestamp_error, timestamp_error.clone());
    assert!(matches!(
        FutureMetaError::from(timestamp_error),
        FutureMetaError::InvalidTimestamp(_)
    ));
    assert!(Timestamp::from_unix_secs(i64::MAX).is_err());
    let day = td("2026-02-28");
    assert_eq!(day.next_day(), Some(td("2026-03-01")));
    assert_eq!(day.next_day().unwrap().prev_day(), Some(day));
}

#[test]
fn reader_decoding_validates_and_preserves_error_sources() {
    use future_meta::FutureMeta;
    use std::error::Error;
    use std::io::{self, Cursor, Read};
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("reader failed"))
        }
    }
    let archive = minimal_valid_archive();
    let bytes = archive.encode().unwrap();
    assert_eq!(
        FeeArchive::decode_reader(Cursor::new(&bytes)).unwrap(),
        archive
    );
    let meta = FutureMeta::from_reader(Cursor::new(&bytes)).unwrap();
    assert!(meta.resolve(archive.contracts[0].symbol.as_str()).is_ok());
    let err = FeeArchive::decode_reader(Broken).unwrap_err();
    assert!(matches!(err, FutureMetaError::CorruptArchive(_)));
    assert!(err.source().unwrap().downcast_ref::<io::Error>().is_some());
    assert!(FutureMeta::from_reader(Cursor::new(b"invalid")).is_err());
}

#[test]
fn contract_builder_defaults_and_optional_dates() {
    let builder: ContractBuilder = Contract::builder(ContractId::new(1), csym("SHFE.cu2605"));
    let empty = builder.clone().build();
    assert_eq!((empty.listing_date, empty.expiry_date), (None, None));
    let date = td("2026-01-05");
    let bounded = builder.listing_date(date).expiry_date(date);
    assert_eq!(bounded.clone().build().listing_date, Some(date));
    assert_eq!(bounded.clone().build().expiry_date, Some(date));
    assert_eq!(
        bounded
            .clone()
            .maybe_listing_date(Some(date))
            .maybe_expiry_date(Some(date))
            .build(),
        bounded.clone().build()
    );
    assert_eq!(
        bounded
            .maybe_listing_date(None)
            .maybe_expiry_date(None)
            .build(),
        empty
    );
}

#[test]
fn spec_builder_defaults_require_validation_and_support_endpoints() {
    let archive = minimal_valid_archive();
    let original = &archive.specs[0];
    let builder: ContractSpecBuilder = ContractSpec::builder(
        original.contract_id,
        original.trading_date,
        original.effective_from,
    );
    let empty = builder.clone().build();
    assert_eq!((empty.lot_size, empty.tick_size), (0.0, 0.0));
    assert_eq!((empty.trading_date_to, empty.effective_to), (None, None));
    for (spec, expected_field) in [
        (empty, "lot_size"),
        (builder.clone().lot_size(5.0).build(), "tick_size"),
    ] {
        let mut invalid = archive.clone();
        invalid.specs[0] = spec;
        assert!(
            matches!(invalid.validate(), Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidNumber { field, .. }
        )) if field == expected_field)
        );
    }
    let end_date = original.trading_date_to.unwrap();
    let end_at = original.effective_to.unwrap();
    let bounded = builder
        .lot_size(original.lot_size)
        .tick_size(original.tick_size)
        .until(end_date, end_at);
    assert_eq!(bounded.clone().build(), *original);
    assert_eq!(
        bounded
            .clone()
            .trading_date_to(end_date)
            .effective_to(end_at)
            .build(),
        *original
    );
    assert_eq!(
        bounded
            .clone()
            .maybe_trading_date_to(Some(end_date))
            .maybe_effective_to(Some(end_at))
            .build(),
        *original
    );
    let cleared = bounded
        .maybe_trading_date_to(None)
        .maybe_effective_to(None)
        .build();
    assert_eq!(
        (cleared.trading_date_to, cleared.effective_to),
        (None, None)
    );
}

#[test]
fn builder_single_endpoint_fails_validation() {
    let archive = minimal_valid_archive();
    let spec = &archive.specs[0];
    for built in [
        ContractSpec::builder(spec.contract_id, spec.trading_date, spec.effective_from)
            .lot_size(spec.lot_size)
            .tick_size(spec.tick_size)
            .trading_date_to(spec.trading_date_to.unwrap())
            .build(),
        ContractSpec::builder(spec.contract_id, spec.trading_date, spec.effective_from)
            .lot_size(spec.lot_size)
            .tick_size(spec.tick_size)
            .effective_to(spec.effective_to.unwrap())
            .build(),
    ] {
        let mut invalid = archive.clone();
        invalid.specs[0] = built;
        assert!(matches!(
            invalid.validate(),
            Err(FutureMetaError::InvalidArchive(
                InvalidArchiveError::InvalidVersionRange {
                    kind: VersionKind::Spec,
                    ..
                }
            ))
        ));
    }

    let fee = &archive.fees[0];
    let fee_date_only = ContractFee::builder(fee.contract_id, fee.trading_date, fee.effective_from)
        .maybe_buy_margin_percent(fee.buy_margin_percent)
        .maybe_sell_margin_percent(fee.sell_margin_percent)
        .open_fee(fee.open_fee.clone())
        .close_yesterday_fee(fee.close_yesterday_fee.clone())
        .close_today_fee(fee.close_today_fee.clone())
        .maybe_intraday_open_fee(fee.intraday_open_fee.clone())
        .trading_status(fee.trading_status)
        .trading_date_to(fee.trading_date_to.unwrap())
        .build();
    let mut invalid = archive;
    invalid.fees[0] = fee_date_only;
    assert!(matches!(
        invalid.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidVersionRange {
                kind: VersionKind::Fee,
                ..
            }
        ))
    ));
}

#[test]
fn fee_builder_preserves_unknown_defaults_and_optional_values() {
    let builder: ContractFeeBuilder = ContractFee::builder(
        ContractId::new(1),
        td("2026-01-05"),
        ts("2026-01-05T00:00:00+08:00"),
    );
    let empty = builder.clone().build();
    let unknown = FeeSpec::Unknown { raw_text: None };
    assert_eq!(empty.open_fee, unknown);
    assert_eq!(empty.close_yesterday_fee, unknown);
    assert_eq!(empty.close_today_fee, unknown);
    assert_eq!(empty.trading_status, TradingStatus::Unknown);
    assert_eq!(
        (empty.buy_margin_percent, empty.sell_margin_percent),
        (None, None)
    );
    assert_eq!(empty.intraday_open_fee, None);
    assert_eq!((empty.trading_date_to, empty.effective_to), (None, None));
    let end_date = td("2026-05-16");
    let end_at = ts("2026-05-15T21:00:00+08:00");
    let configured = builder
        .buy_margin_percent(10.0)
        .sell_margin_percent(12.0)
        .open_fee(FeeSpec::zero())
        .close_yesterday_fee(FeeSpec::zero())
        .close_today_fee(FeeSpec::zero())
        .intraday_open_fee(FeeSpec::zero())
        .trading_status(TradingStatus::Trading)
        .until(end_date, end_at);
    let fee = configured.clone().build();
    assert_eq!(
        (fee.buy_margin_percent, fee.sell_margin_percent),
        (Some(10.0), Some(12.0))
    );
    assert_eq!(fee.intraday_open_fee, Some(FeeSpec::zero()));
    assert_eq!(
        (fee.open_fee, fee.close_yesterday_fee, fee.close_today_fee),
        (FeeSpec::zero(), FeeSpec::zero(), FeeSpec::zero())
    );
    assert_eq!(fee.trading_status, TradingStatus::Trading);
    assert_eq!(
        (fee.trading_date_to, fee.effective_to),
        (Some(end_date), Some(end_at))
    );
    assert_eq!(
        configured
            .clone()
            .maybe_buy_margin_percent(Some(10.0))
            .maybe_sell_margin_percent(Some(12.0))
            .maybe_intraday_open_fee(Some(FeeSpec::zero()))
            .trading_date_to(end_date)
            .effective_to(end_at)
            .build(),
        configured.clone().build()
    );
    assert_eq!(
        configured
            .clone()
            .maybe_trading_date_to(Some(end_date))
            .maybe_effective_to(Some(end_at))
            .build(),
        configured.clone().build()
    );
    let cleared = configured
        .maybe_buy_margin_percent(None)
        .maybe_sell_margin_percent(None)
        .maybe_intraday_open_fee(None)
        .maybe_trading_date_to(None)
        .maybe_effective_to(None)
        .build();
    assert_eq!(
        (cleared.buy_margin_percent, cleared.sell_margin_percent),
        (None, None)
    );
    assert_eq!(cleared.intraday_open_fee, None);
    assert_eq!(
        (cleared.trading_date_to, cleared.effective_to),
        (None, None)
    );
}

#[test]
fn archive_builder_defaults_and_tables() {
    let archive = minimal_valid_archive();
    let builder: FeeArchiveBuilder = FeeArchive::builder(
        archive.generated_at,
        archive.history_start,
        archive.last_fee_change_date,
        archive.history_start_instant,
    );
    let empty = builder.clone().build();
    assert!(empty.contracts.is_empty() && empty.specs.is_empty() && empty.fees.is_empty());
    assert_eq!(
        builder
            .contracts(archive.contracts.clone())
            .specs(archive.specs.clone())
            .fees(archive.fees.clone())
            .build(),
        archive
    );
}

#[test]
fn semantic_modules_and_margin_units() {
    use future_meta::authoring::*;
    use future_meta::prelude::*;
    let fee = ContractFee::builder(
        ContractId::new(1),
        TradingDate::parse("2026-01-05").unwrap(),
        Timestamp::parse("2026-01-05T00:00:00+08:00").unwrap(),
    )
    .buy_margin_percent(8.0)
    .sell_margin_percent(12.5)
    .build();
    assert_eq!(fee.buy_margin_ratio(), Some(0.08));
    assert_eq!(fee.sell_margin_ratio(), Some(0.125));
    let cleared = ContractFee::builder(fee.contract_id, fee.trading_date, fee.effective_from)
        .buy_margin_percent(0.0)
        .build();
    assert_eq!(cleared.buy_margin_ratio(), Some(0.0));
    assert_eq!(cleared.sell_margin_ratio(), None);
    assert_eq!(ErrorCode::InvalidHandle.as_str(), "INVALID_HANDLE");
}

#[test]
fn archive_margins_are_mandatory_finite_unsigned_percentages() {
    for field in ["buy_margin_percent", "sell_margin_percent"] {
        for value in [
            None,
            Some(-0.0),
            Some(-1.0),
            Some(100.01),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            let mut archive = minimal_valid_archive();
            if field == "buy_margin_percent" {
                archive.fees[0].buy_margin_percent = value;
            } else {
                archive.fees[0].sell_margin_percent = value;
            }
            assert!(
                matches!(archive.validate(),Err(FutureMetaError::InvalidArchive(InvalidArchiveError::InvalidNumber{field:actual,..}))if actual==field)
            );
        }
    }
    for value in [0.0, 100.0] {
        let mut archive = minimal_valid_archive();
        archive.fees[0].buy_margin_percent = Some(value);
        archive.fees[0].sell_margin_percent = Some(value);
        archive.validate().unwrap();
    }
}
