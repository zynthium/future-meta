use std::io::Write;

use future_meta::{
    Contract, ContractFee, ContractId, ContractSpec, ContractSymbol, Exchange, FeeArchive, FeeLeg,
    FeeSpec, FutureMetaError, InvalidArchiveError, NonContractKind, ParseSymbolError,
    ProductSymbol, SCHEMA_VERSION, TemporalQuery, Timestamp, TradingDate, TradingStatus, VERSION,
    VersionKind,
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
    let mut archive = FeeArchive::new(
        ts("2026-12-10T10:50:43.459459+00:00"),
        td("2026-01-05"),
        td("2026-01-05"),
        ts("2026-01-05T00:00:00+08:00"),
        vec![Contract::new(
            ContractId::new(1),
            csym("SHFE.cu2605"),
            Some(td("2025-12-01")),
            Some(td("2026-05-15")),
        )],
        vec![ContractSpec::new(
            ContractId::new(1),
            5.0,
            10.0,
            td("2025-12-01"),
            Some(td("2026-05-16")),
            ts("2025-11-28T21:00:00+08:00"),
            Some(ts("2026-05-15T21:00:00+08:00")),
        )],
        vec![ContractFee::new(
            ContractId::new(1),
            Some(10.0),
            Some(10.0),
            FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap(),
            FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap(),
            FeeSpec::zero(),
            None,
            TradingStatus::Trading,
            td("2026-01-05"),
            Some(td("2026-05-16")),
            ts("2026-01-05T00:00:00+08:00"),
            Some(ts("2026-05-15T21:00:00+08:00")),
        )],
    );
    archive.canonicalize();
    archive
}

#[allow(clippy::too_many_lines)]
fn fixed_wire_v5_sample_archive() -> FeeArchive {
    let mut archive = FeeArchive::new(
        ts("2026-12-10T10:50:43.459459+00:00"),
        td("2018-01-02"),
        td("2026-12-10"),
        ts("2018-01-02T00:00:00+08:00"),
        vec![
            Contract::new(
                ContractId::new(10),
                csym("CZCE.SR801"),
                Some(td("2017-01-17")),
                Some(td("2018-01-15")),
            ),
            Contract::new(
                ContractId::new(20),
                csym("CZCE.SR801"),
                Some(td("2027-01-18")),
                Some(td("2028-01-17")),
            ),
            Contract::new(
                ContractId::new(30),
                csym("DCE.l2611F"),
                Some(td("2025-10-29")),
                Some(td("2026-11-16")),
            ),
            Contract::new(
                ContractId::new(35),
                csym("SHFE.cu2701"),
                Some(td("2026-01-16")),
                None,
            ),
        ],
        vec![
            ContractSpec::new(
                ContractId::new(10),
                10.0,
                1.0,
                td("2017-01-17"),
                Some(td("2018-01-16")),
                ts("2017-01-17T00:00:00+08:00"),
                Some(ts("2018-01-15T21:00:00+08:00")),
            ),
            ContractSpec::new(
                ContractId::new(20),
                10.0,
                1.0,
                td("2027-01-18"),
                Some(td("2028-01-18")),
                ts("2027-01-18T00:00:00+08:00"),
                Some(ts("2028-01-17T21:00:00+08:00")),
            ),
            ContractSpec::new(
                ContractId::new(30),
                5.0,
                5.0,
                td("2025-10-29"),
                Some(td("2026-11-17")),
                ts("2025-10-28T21:00:00+08:00"),
                Some(ts("2026-11-16T21:00:00+08:00")),
            ),
            ContractSpec::new(
                ContractId::new(35),
                5.0,
                10.0,
                td("2026-01-16"),
                None,
                ts("2026-01-15T21:00:00+08:00"),
                None,
            ),
        ],
        vec![
            ContractFee::new(
                ContractId::new(10),
                Some(7.0),
                Some(7.0),
                FeeSpec::cny_per_lot(3.0).unwrap(),
                FeeSpec::zero(),
                FeeSpec::zero(),
                None,
                TradingStatus::Trading,
                td("2018-01-02"),
                Some(td("2018-01-16")),
                ts("2018-01-02T00:00:00+08:00"),
                Some(ts("2018-01-15T21:00:00+08:00")),
            ),
            ContractFee::new(
                ContractId::new(30),
                Some(8.0),
                Some(8.0),
                FeeSpec::cny_per_lot(2.0).unwrap(),
                FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap(),
                FeeSpec::zero(),
                Some(FeeSpec::cny_per_lot(1.0).unwrap()),
                TradingStatus::Trading,
                td("2025-10-29"),
                Some(td("2026-01-05")),
                ts("2025-10-28T21:00:00+08:00"),
                Some(ts("2026-01-05T00:00:00+08:00")),
            ),
            ContractFee::new(
                ContractId::new(30),
                None,
                None,
                FeeSpec::zero(),
                FeeSpec::zero(),
                FeeSpec::zero(),
                None,
                TradingStatus::NotTrading,
                td("2026-01-05"),
                Some(td("2026-01-07")),
                ts("2026-01-05T00:00:00+08:00"),
                Some(ts("2026-01-06T21:00:00+08:00")),
            ),
            ContractFee::new(
                ContractId::new(30),
                Some(9.0),
                Some(9.0),
                FeeSpec::unknown(Some("pending exchange rule".to_owned())),
                FeeSpec::zero(),
                FeeSpec::zero(),
                Some(FeeSpec::unknown(None)),
                TradingStatus::Unknown,
                td("2026-01-12"),
                Some(td("2026-11-17")),
                ts("2026-01-09T21:00:00+08:00"),
                Some(ts("2026-11-16T21:00:00+08:00")),
            ),
            ContractFee::new(
                ContractId::new(35),
                Some(9.0),
                Some(10.0),
                FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap(),
                FeeSpec::zero(),
                FeeSpec::turnover_rate_per_ten_thousand(0.5).unwrap(),
                Some(FeeSpec::zero()),
                TradingStatus::Trading,
                td("2026-12-10"),
                None,
                ts("2026-12-09T21:00:00+08:00"),
                None,
            ),
        ],
    );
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
    archive.specs.push(ContractSpec::new(
        ContractId::new(35),
        10.0,
        10.0,
        td("2026-12-11"),
        None,
        ts("2026-12-10T21:00:00+08:00"),
        None,
    ));

    archive.fees[4].trading_date_to = Some(td("2026-12-11"));
    archive.fees[4].effective_to = Some(ts("2026-12-10T21:00:00+08:00"));
    archive.fees.push(ContractFee::new(
        ContractId::new(35),
        Some(10.0),
        Some(11.0),
        FeeSpec::cny_per_lot(12.5).unwrap(),
        FeeSpec::zero(),
        FeeSpec::cny_per_lot(25.0).unwrap(),
        Some(FeeSpec::cny_per_lot(10.0).unwrap()),
        TradingStatus::Trading,
        td("2026-12-11"),
        None,
        ts("2026-12-10T21:00:00+08:00"),
        None,
    ));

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
    assert!(TradingDate::from_ymd(1, 1, 1).unwrap().prev_day().is_err());
    assert!(
        TradingDate::from_ymd(9999, 12, 31)
            .unwrap()
            .next_day()
            .is_err()
    );
    assert!(matches!(
        TradingDate::from_ymd(0, 1, 1),
        Err(FutureMetaError::InvalidTradingDate(_))
    ));
    assert!(matches!(
        TradingDate::from_ymd(10_000, 1, 1),
        Err(FutureMetaError::InvalidTradingDate(_))
    ));
    assert!(matches!(
        TradingDate::parse("2026-02-29"),
        Err(FutureMetaError::InvalidTradingDate(_))
    ));
    assert!(matches!(
        TradingDate::parse("20261210"),
        Err(FutureMetaError::InvalidTradingDate(_))
    ));
    assert!(matches!(
        TradingDate::parse(" 2026-12-10"),
        Err(FutureMetaError::InvalidTradingDate(_))
    ));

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
        ContractSymbol::parse("KQ.m@SHFE.cu"),
        Err(ParseSymbolError::NotConcreteContract {
            kind: NonContractKind::MainContinuous,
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
    let open_start = Contract::new(
        ContractId::new(1),
        csym("SHFE.cu2701"),
        None,
        Some(td("2027-01-15")),
    );
    assert!(open_start.is_active_on(td("2020-01-01")));
    assert!(open_start.is_active_on(td("2027-01-15")));
    assert!(!open_start.is_active_on(td("2027-01-16")));

    let both_open = Contract::new(ContractId::new(2), csym("SHFE.cu2702"), None, None);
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
    let multi = FeeArchive::new(
        ts("2027-06-01T00:00:00+08:00"),
        td("2018-01-02"),
        td("2018-01-02"),
        ts("2018-01-02T00:00:00+08:00"),
        vec![
            Contract::new(
                ContractId::new(1),
                csym("CZCE.SR801"),
                Some(td("2017-01-17")),
                Some(td("2018-01-15")),
            ),
            Contract::new(
                ContractId::new(2),
                csym("CZCE.SR801"),
                Some(td("2027-01-18")),
                Some(td("2028-01-17")),
            ),
        ],
        vec![
            ContractSpec::new(
                ContractId::new(1),
                10.0,
                1.0,
                td("2017-01-17"),
                Some(td("2018-01-16")),
                ts("2017-01-17T00:00:00+08:00"),
                Some(ts("2018-01-15T21:00:00+08:00")),
            ),
            ContractSpec::new(
                ContractId::new(2),
                10.0,
                1.0,
                td("2027-01-18"),
                Some(td("2028-01-18")),
                ts("2027-01-18T00:00:00+08:00"),
                Some(ts("2028-01-17T21:00:00+08:00")),
            ),
        ],
        vec![ContractFee::new(
            ContractId::new(1),
            Some(7.0),
            Some(7.0),
            FeeSpec::cny_per_lot(3.0).unwrap(),
            FeeSpec::zero(),
            FeeSpec::zero(),
            None,
            TradingStatus::Trading,
            td("2018-01-02"),
            Some(td("2018-01-16")),
            ts("2018-01-02T00:00:00+08:00"),
            Some(ts("2018-01-15T21:00:00+08:00")),
        )],
    );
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
    neg_zero_margin.fees[0].buy_margin_rate = Some(-0.0);
    assert!(matches!(
        neg_zero_margin.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidNumber {
                field: "buy_margin_rate",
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
        ContractSpec::new(
            ContractId::new(1),
            5.0,
            10.0,
            td("2026-01-10"),
            Some(td("2026-01-12")),
            ts("2026-01-05T21:00:00+08:00"),
            Some(ts("2026-01-08T21:00:00+08:00")),
        ),
        ContractSpec::new(
            ContractId::new(1),
            5.0,
            20.0,
            td("2026-01-09"),
            Some(td("2026-05-16")),
            ts("2026-01-08T21:00:00+08:00"),
            Some(ts("2026-05-15T21:00:00+08:00")),
        ),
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
        ContractSpec::new(
            ContractId::new(1),
            5.0,
            10.0,
            td("2025-12-01"),
            Some(td("2026-02-01")),
            ts("2025-11-28T21:00:00+08:00"),
            Some(ts("2026-01-30T21:00:00+08:00")),
        ),
        ContractSpec::new(
            ContractId::new(1),
            5.0,
            20.0,
            td("2026-02-02"),
            Some(td("2026-05-16")),
            ts("2026-01-30T21:00:00+08:00"),
            Some(ts("2026-05-15T21:00:00+08:00")),
        ),
    ];
    assert!(matches!(
        date_gap.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::MissingSpecCoverage { contract }
        )) if contract.get() == 1
    ));

    let mut inst_gap = minimal_valid_archive();
    inst_gap.specs = vec![
        ContractSpec::new(
            ContractId::new(1),
            5.0,
            10.0,
            td("2025-12-01"),
            Some(td("2026-02-02")),
            ts("2025-11-28T21:00:00+08:00"),
            Some(ts("2026-01-30T21:00:00+08:00")),
        ),
        ContractSpec::new(
            ContractId::new(1),
            5.0,
            20.0,
            td("2026-02-02"),
            Some(td("2026-05-16")),
            ts("2026-01-31T21:00:00+08:00"),
            Some(ts("2026-05-15T21:00:00+08:00")),
        ),
    ];
    assert!(matches!(
        inst_gap.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::MissingSpecCoverage { contract }
        )) if contract.get() == 1
    ));

    // #11 NonCanonicalOrder rejected before validate, fixed cleanly by canonicalize()
    let mut unsorted = minimal_valid_archive();
    unsorted.contracts.push(Contract::new(
        ContractId::new(0),
        csym("SHFE.cu2604"),
        Some(td("2025-11-01")),
        Some(td("2026-04-15")),
    ));
    unsorted.specs.push(ContractSpec::new(
        ContractId::new(0),
        5.0,
        10.0,
        td("2025-11-01"),
        Some(td("2026-04-16")),
        ts("2025-10-31T21:00:00+08:00"),
        Some(ts("2026-04-15T21:00:00+08:00")),
    ));
    unsorted.fees.push(ContractFee::new(
        ContractId::new(0),
        Some(10.0),
        Some(10.0),
        FeeSpec::zero(),
        FeeSpec::zero(),
        FeeSpec::zero(),
        None,
        TradingStatus::Trading,
        td("2026-01-05"),
        Some(td("2026-04-16")),
        ts("2026-01-05T00:00:00+08:00"),
        Some(ts("2026-04-15T21:00:00+08:00")),
    ));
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
    no_fee_on_listed.contracts.push(Contract::new(
        ContractId::new(2),
        csym("CFFEX.IC2701"),
        Some(td("2026-01-05")),
        Some(td("2027-01-15")),
    ));
    no_fee_on_listed.specs.push(ContractSpec::new(
        ContractId::new(2),
        200.0,
        0.2,
        td("2026-01-05"),
        Some(td("2027-01-16")),
        ts("2026-01-05T00:00:00+08:00"),
        Some(ts("2027-01-15T21:00:00+08:00")),
    ));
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
fn fixed_wire_v5_sample_fixture_roundtrips_and_matches_bytes() {
    let fixture_bytes: &[u8] = include_bytes!("fixtures/wire_v5_sample.fmeta.zst");
    let expected = fixed_wire_v5_sample_archive();
    let decoded = FeeArchive::decode(fixture_bytes).expect("fixture must decode cleanly");
    assert_eq!(decoded, expected);
    assert_eq!(decoded.generated_at.unix_nanos(), 1_796_899_843_459_459_000);
    assert_eq!(decoded.encode().unwrap(), fixture_bytes);

    let v2 = fixed_wire_v5_sample_v2_archive();
    let v2_bytes: &[u8] = include_bytes!("fixtures/wire_v5_sample_v2.fmeta.zst");
    let decoded_v2 = FeeArchive::decode(v2_bytes).expect("v2 fixture must decode cleanly");
    assert_eq!(decoded_v2, v2);
    assert_eq!(decoded_v2.encode().unwrap(), v2_bytes);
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
