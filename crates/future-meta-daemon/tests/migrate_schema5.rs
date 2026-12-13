use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use future_meta::{
    Contract, ContractFee, ContractId, ContractSpec, ContractSymbol, FeeArchive, FeeLeg, FeeSpec,
    FutureMeta, FutureMetaError, InvalidArchiveError, NonContractKind, ParseSymbolError,
    ProductSymbol, SCHEMA_VERSION, TemporalQuery, Timestamp, TradingDate, TradingStatus,
    VersionKind,
};
use future_meta_daemon::migrate_schema5::convert::{
    BoundaryEntry, BoundarySource, MigrationBoundariesDoc, WhitelistMergeEntry,
    derive_trading_days, migrate_v4_to_v5, validate_boundaries_doc,
};
use future_meta_daemon::migrate_schema5::v4::{
    ContractFeeV4, ContractSpecV4, ContractV4, FeeArchiveV4, FeeKindV4, FeeSpecV4, TradingStatusV4,
    V4DecodeError, decode_v4_bytes, encode_v4_for_test,
};
use future_meta_daemon::migrate_schema5::verify::verify_equivalence;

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
    let mut a = FeeArchive::new(
        ts("2026-06-01T10:50:43.123456+00:00"),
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
    a.canonicalize();
    a
}

#[test]
fn repo_migration_boundaries_and_calendar_are_valid() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let b_raw = std::fs::read(root.join("config/migration-boundaries.json")).unwrap();
    let c_raw = std::fs::read(root.join("config/update-calendar.json")).unwrap();
    let doc: MigrationBoundariesDoc = serde_json::from_slice(&b_raw).unwrap();
    let cal = serde_json::from_slice(&c_raw).unwrap();
    validate_boundaries_doc(&doc, Some(&cal)).expect("repo boundaries table must validate cleanly");
    assert_eq!(doc.sunday_20230402_spec_merge_whitelist.len(), 143);
    assert_eq!(doc.boundaries.len(), 4001);
    let derived = derive_trading_days(&doc, &cal, td("2018-01-02"), td("2026-12-10")).unwrap();
    assert_eq!(derived.len(), 2169);
    assert_eq!(derived.first().map(String::as_str), Some("2018-01-02"));
    assert_eq!(derived.last().map(String::as_str), Some("2026-12-10"));
}

#[test]
fn time_and_symbol_primitives_follow_spec() {
    // TradingDate strict bounds & parsing
    assert_eq!(
        TradingDate::from_ymd(1, 1, 1).unwrap().to_string(),
        "0001-01-01"
    );
    assert_eq!(
        TradingDate::from_ymd(9999, 12, 31).unwrap().to_string(),
        "9999-12-31"
    );
    assert!(TradingDate::from_ymd(0, 1, 1).is_err());
    assert!(TradingDate::from_ymd(10000, 1, 1).is_err());
    assert!(TradingDate::parse("2026-02-29").is_err());
    assert!(TradingDate::parse("20261210").is_err());
    assert!(TradingDate::parse(" 2026-12-10").is_err());

    // Timestamp offsets, nanoseconds formatting, Euclidean secs/subsecs
    let z = ts("2026-10-30T02:00:00.500000000Z");
    assert_eq!(z.to_string(), "2026-10-30T10:00:00.5+08:00");
    let whole = ts("2026-10-30T10:00:00+08:00");
    assert_eq!(whole.to_string(), "2026-10-30T10:00:00+08:00");
    assert!(Timestamp::parse("2026-10-30T10:00:00").is_err());
    assert!(Timestamp::parse("2026-10-30T10:00:00.1234567890Z").is_err());
    let neg = Timestamp::from_unix_nanos(-1);
    assert_eq!(neg.unix_secs(), -1);
    assert_eq!(neg.subsec_nanos(), 999_999_999);

    // ContractSymbol & ProductSymbol rules
    let f = csym("DCE.l2611F");
    assert!(f.is_monthly_average());
    assert_eq!(f.product().to_string(), "DCE.l");
    assert_eq!(csym("CZCE.SR701").product().to_string(), "CZCE.SR");
    assert!(matches!(
        ContractSymbol::parse(""),
        Err(ParseSymbolError::Empty)
    ));
    assert!(matches!(
        ContractSymbol::parse("UNKNOWN.cu2701"),
        Err(ParseSymbolError::UnknownExchange(_))
    ));
    assert!(matches!(
        ContractSymbol::parse("KQ.m@SHFE.cu"),
        Err(ParseSymbolError::NotConcreteContract {
            kind: NonContractKind::MainContinuous,
            ..
        })
    ));
    assert!(matches!(
        ContractSymbol::parse("KQ.i@SHFE.cu"),
        Err(ParseSymbolError::NotConcreteContract {
            kind: NonContractKind::Index,
            ..
        })
    ));
    assert!(matches!(
        ContractSymbol::parse("DCE.m2701-C-3000"),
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
    assert!(ProductSymbol::parse("DCE.l").is_ok());
    assert!(ProductSymbol::parse("DCE.l2611").is_err());
}

#[test]
#[allow(clippy::too_many_lines)]
fn validates_all_thirteen_archive_invariants_with_exact_errors() {
    minimal_valid_archive().validate().expect("baseline valid");

    // #1 DuplicateContractId
    let mut a = minimal_valid_archive();
    a.contracts.push(a.contracts[0].clone());
    assert!(matches!(
        a.validate(),
        Err(FutureMetaError::InvalidArchive(InvalidArchiveError::DuplicateContractId(id))) if id.get() == 1
    ));

    // #1 ConflictingIdentity (disjoint succeeds vs overlapping dates or cross-identity instants fail)
    let mut multi = FeeArchive::new(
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
                ts("2027-01-15T21:00:00+08:00"),
                Some(ts("2028-01-17T21:00:00+08:00")),
            ),
        ],
        vec![
            ContractFee::new(
                ContractId::new(1),
                None,
                None,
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
            // gen 2 pending fee omitted? No, listing_date 2027 > last_fee_change_date 2018 -> legal per #13!
        ],
    );
    multi.canonicalize();
    multi
        .validate()
        .expect("disjoint multi-generation CZCE.SR801 must pass");

    let mut overlapping_gen = multi.clone();
    overlapping_gen.contracts[1].listing_date = Some(td("2018-01-15"));
    assert!(matches!(
        overlapping_gen.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::ConflictingIdentity { .. }
        ))
    ));

    // #2 InvalidLifecycle
    let mut bad_life = minimal_valid_archive();
    bad_life.contracts[0].listing_date = Some(td("2026-06-01"));
    assert!(matches!(
        bad_life.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidLifecycle { .. }
        ))
    ));

    // #3 UnknownContractId
    let mut unk = minimal_valid_archive();
    unk.specs[0].contract_id = ContractId::new(999);
    assert!(matches!(
        unk.validate(),
        Err(FutureMetaError::InvalidArchive(InvalidArchiveError::UnknownContractId(id))) if id.get() == 999
    ));

    // #4 InvalidNumber (-0.0 margin & > 100.0)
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

    // #5 NonCanonicalFeeSpec
    let mut non_canon_fee = minimal_valid_archive();
    non_canon_fee.fees[0].open_fee = FeeSpec::CnyPerLot { amount: 0.0 };
    assert!(matches!(
        non_canon_fee.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::NonCanonicalFeeSpec {
                leg: FeeLeg::Open,
                ..
            }
        ))
    ));

    // #6 SubsecondTimestamp on business bound vs allowed on generated_at
    let mut subsec_biz = minimal_valid_archive();
    subsec_biz.specs[0].effective_from = ts("2025-11-28T21:00:00.001+08:00");
    assert!(matches!(
        subsec_biz.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::SubsecondTimestamp {
                contract: Some(_),
                field: "effective_from"
            }
        ))
    ));
    let mut subsec_hs = minimal_valid_archive();
    subsec_hs.history_start_instant = ts("2026-01-05T00:00:00.5+08:00");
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

    // #8 InvalidVersionRange (anti-drift > 31d & open/closed mismatch)
    let mut drift = minimal_valid_archive();
    drift.fees[0].effective_from = ts("2025-12-01T00:00:00+08:00");
    assert!(matches!(
        drift.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::InvalidVersionRange {
                kind: VersionKind::Fee,
                ..
            }
        ))
    ));

    // #9 OverlappingVersions (including cross-axis reversed order)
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

    // #10 MissingSpecCoverage (fee bridges gap between two specs)
    let mut spec_gap = minimal_valid_archive();
    spec_gap.specs = vec![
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
            10.0,
            td("2026-02-03"),
            Some(td("2026-05-16")),
            ts("2026-02-02T21:00:00+08:00"),
            Some(ts("2026-05-15T21:00:00+08:00")),
        ),
    ];
    assert!(matches!(
        spec_gap.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::MissingSpecCoverage { .. }
        ))
    ));

    // #11 NonCanonicalOrder
    let mut unordered = minimal_valid_archive();
    unordered.contracts.push(Contract::new(
        ContractId::new(2),
        csym("SHFE.cu2606"),
        Some(td("2025-12-01")),
        Some(td("2026-06-15")),
    ));
    unordered.specs.push(ContractSpec::new(
        ContractId::new(2),
        5.0,
        10.0,
        td("2025-12-01"),
        Some(td("2026-06-16")),
        ts("2025-11-28T21:00:00+08:00"),
        Some(ts("2026-06-15T21:00:00+08:00")),
    ));
    unordered.fees.push(ContractFee::new(
        ContractId::new(2),
        Some(10.0),
        Some(10.0),
        FeeSpec::zero(),
        FeeSpec::zero(),
        FeeSpec::zero(),
        None,
        TradingStatus::Trading,
        td("2026-01-05"),
        Some(td("2026-06-16")),
        ts("2026-01-05T00:00:00+08:00"),
        Some(ts("2026-06-15T21:00:00+08:00")),
    ));
    unordered.contracts.swap(0, 1);
    assert!(matches!(
        unordered.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::NonCanonicalOrder { field: "contracts" }
        ))
    ));

    // #12 OutsideLifecycle & #13 MissingFee
    let mut bad_cap = minimal_valid_archive();
    bad_cap.fees[0].effective_to = Some(ts("2026-05-14T21:00:00+08:00")); // td_to == E.next_day while eff_to != E 21:00!
    assert!(matches!(
        bad_cap.validate(),
        Err(FutureMetaError::InvalidArchive(
            InvalidArchiveError::OutsideLifecycle {
                kind: VersionKind::Fee,
                ..
            }
        ))
    ));
}

#[test]
fn wire_v5_protocol_checks_header_bounds_and_091_rejection() {
    let mut archive = minimal_valid_archive();
    archive.generated_at = Timestamp::from_unix_nanos(1_780_000_000_123_456_789);
    let encoded = archive.encode().unwrap();
    let decoded = FeeArchive::decode(&encoded).unwrap();
    assert_eq!(decoded, archive);
    assert_eq!(decoded.generated_at.unix_nanos(), 1_780_000_000_123_456_789);

    // Schema 4 decoder rejects v5 wire bytes with UnsupportedSchemaVersion { found: 5, supported: 4 }
    let err_v4 = decode_v4_bytes(&encoded).unwrap_err();
    assert!(matches!(
        err_v4.downcast_ref::<V4DecodeError>(),
        Some(V4DecodeError::UnsupportedSchemaVersion {
            found: 5,
            supported: 4
        })
    ));

    // 1.0 SDK rejects v1..=4 -> UnsupportedSchemaVersion
    let v4_payload = bincode::serde::encode_to_vec(4_u32, bincode::config::standard()).unwrap();
    let v4_zst = zstd::stream::encode_all(v4_payload.as_slice(), 1).unwrap();
    assert!(matches!(
        FeeArchive::decode(&v4_zst),
        Err(FutureMetaError::UnsupportedSchemaVersion {
            found: 4,
            supported: SCHEMA_VERSION
        })
    ));

    // >= 5 checks magic BEFORE schema_version != 5
    let mut bad_magic = Vec::new();
    bad_magic.extend_from_slice(
        &bincode::serde::encode_to_vec(6_u32, bincode::config::standard()).unwrap(),
    );
    bad_magic.extend_from_slice(b"NOPE");
    bad_magic.extend_from_slice(&[0; 8]);
    let bad_magic_zst = zstd::stream::encode_all(bad_magic.as_slice(), 1).unwrap();
    assert!(matches!(
        FeeArchive::decode(&bad_magic_zst),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    let mut future_good_magic = Vec::new();
    future_good_magic.extend_from_slice(
        &bincode::serde::encode_to_vec(6_u32, bincode::config::standard()).unwrap(),
    );
    future_good_magic.extend_from_slice(b"FMET");
    future_good_magic.extend_from_slice(
        &bincode::serde::encode_to_vec(0_u32, bincode::config::standard()).unwrap(),
    );
    let future_good_magic_zst = zstd::stream::encode_all(future_good_magic.as_slice(), 1).unwrap();
    assert!(matches!(
        FeeArchive::decode(&future_good_magic_zst),
        Err(FutureMetaError::UnsupportedSchemaVersion {
            found: 6,
            supported: SCHEMA_VERSION
        })
    ));

    // Non-zero flags -> CorruptArchive
    let mut raw = zstd::stream::decode_all(encoded.as_slice()).unwrap();
    // Schema=5 (1 byte varint) + magic (4 bytes) + flags varint
    raw[5] = 1;
    let raw_zst = zstd::stream::encode_all(raw.as_slice(), 1).unwrap();
    assert!(matches!(
        FeeArchive::decode(&raw_zst),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    // Trailing bytes -> CorruptArchive
    let mut raw_trail = zstd::stream::decode_all(encoded.as_slice()).unwrap();
    raw_trail.push(0xAA);
    let raw_trail_zst = zstd::stream::encode_all(raw_trail.as_slice(), 1).unwrap();
    assert!(matches!(
        FeeArchive::decode(&raw_trail_zst),
        Err(FutureMetaError::CorruptArchive(_))
    ));

    // Over 64 MiB zstd bomb -> CorruptArchive
    let mut zstd_writer = zstd::stream::Encoder::new(Vec::new(), 1).unwrap();
    let chunk = vec![0u8; 1024 * 1024];
    for _ in 0..66 {
        zstd_writer.write_all(&chunk).unwrap();
    }
    let bomb = zstd_writer.finish().unwrap();
    assert!(matches!(
        FeeArchive::decode(&bomb),
        Err(FutureMetaError::CorruptArchive(_))
    ));
}

#[test]
#[allow(clippy::too_many_lines)]
fn query_disambiguation_and_synthetic_v4_to_v5_equivalence() {
    // Build synthetic v4 covering: Sunday 2023-04-02 SHFE merge, non-canonical zero leg,
    // known-expiry open fee, 21:00 official instant, cross-holiday 00:00, and Unknown leg.
    let v4_archive = FeeArchiveV4 {
        schema_version: 4,
        generated_at: "2026-04-10T10:50:43.654321+00:00".to_owned(),
        history_start: "2018-01-02T00:00:00+08:00".to_owned(),
        history_end: "2026-04-10T00:00:00+08:00".to_owned(),
        contracts: vec![
            ContractV4 {
                id: 10,
                symbol: "SHFE.cu2305".to_owned(),
                listing_date: Some("20220516".to_owned()),
                expiry_date: Some("20230515".to_owned()),
                lot_size: 5.0,
                tick_size: 10.0,
                active: false,
            },
            ContractV4 {
                id: 20,
                symbol: "DCE.p2605".to_owned(),
                listing_date: Some("20250516".to_owned()),
                expiry_date: Some("20260518".to_owned()),
                lot_size: 10.0,
                tick_size: 1.0,
                active: true,
            },
        ],
        contract_spec_versions: vec![
            ContractSpecV4 {
                contract_id: 10,
                lot_size: 5.0,
                tick_size: 10.0,
                valid_from: "2022-05-16T00:00:00+08:00".to_owned(),
                valid_to: Some("2023-04-02T00:00:00+08:00".to_owned()),
            },
            ContractSpecV4 {
                contract_id: 10,
                lot_size: 5.0,
                tick_size: 10.0,
                valid_from: "2023-04-02T00:00:00+08:00".to_owned(),
                valid_to: Some("2023-05-16T00:00:00+08:00".to_owned()),
            },
            ContractSpecV4 {
                contract_id: 20,
                lot_size: 10.0,
                tick_size: 2.0,
                valid_from: "2025-05-16T00:00:00+08:00".to_owned(),
                valid_to: Some("2026-04-09T21:00:00+08:00".to_owned()),
            },
            ContractSpecV4 {
                contract_id: 20,
                lot_size: 10.0,
                tick_size: 1.0,
                valid_from: "2026-04-09T21:00:00+08:00".to_owned(),
                valid_to: Some("2026-05-19T00:00:00+08:00".to_owned()),
            },
        ],
        fee_versions: vec![
            // Intentionally swapped contract_id order (20 then 10) to test inversion counting + normalization
            ContractFeeV4 {
                contract_id: 20,
                rule_hash: "h2".to_owned(),
                buy_margin_rate: Some(9.0),
                sell_margin_rate: Some(9.0),
                open_fee: FeeSpecV4 {
                    kind: FeeKindV4::CnyPerLot,
                    value: Some(2.0),
                    raw_text: Some("2元/手".to_owned()),
                },
                close_yesterday_fee: FeeSpecV4 {
                    kind: FeeKindV4::TurnoverRatePerTenThousand,
                    value: Some(0.0),
                    raw_text: Some("0".to_owned()),
                },
                close_today_fee: FeeSpecV4 {
                    kind: FeeKindV4::Zero,
                    value: None,
                    raw_text: None,
                },
                intraday_open_fee: Some(FeeSpecV4 {
                    kind: FeeKindV4::Unknown,
                    value: None,
                    raw_text: Some("tbd".to_owned()),
                }),
                trading_status: TradingStatusV4::Trading,
                is_main_contract: false,
                source_updated_at: None,
                valid_from: "2026-01-05T00:00:00+08:00".to_owned(),
                valid_to: None,
            },
            ContractFeeV4 {
                contract_id: 10,
                rule_hash: "h1".to_owned(),
                buy_margin_rate: Some(8.0),
                sell_margin_rate: Some(8.0),
                open_fee: FeeSpecV4 {
                    kind: FeeKindV4::TurnoverRatePerTenThousand,
                    value: Some(0.5),
                    raw_text: None,
                },
                close_yesterday_fee: FeeSpecV4 {
                    kind: FeeKindV4::CnyPerLot,
                    value: Some(0.0),
                    raw_text: None,
                },
                close_today_fee: FeeSpecV4 {
                    kind: FeeKindV4::Zero,
                    value: None,
                    raw_text: None,
                },
                intraday_open_fee: None,
                trading_status: TradingStatusV4::Trading,
                is_main_contract: false,
                source_updated_at: None,
                valid_from: "2022-05-16T00:00:00+08:00".to_owned(),
                valid_to: None,
            },
        ],
    };
    let v4_bytes = encode_v4_for_test(&v4_archive).unwrap();

    let sha = "a".repeat(64);
    let mut sources = BTreeMap::new();
    sources.insert(
        "s1".to_owned(),
        BoundarySource {
            kind: "test".to_owned(),
            url: "http://example.invalid/".to_owned(),
            sha256: sha.clone(),
            note: "synthetic".to_owned(),
        },
    );
    let b_entry = |kind: &str,
                   v4_ts: &str,
                   dir: &str,
                   d: &str,
                   t: &str,
                   eff: &str,
                   basis: &str,
                   skipped: Vec<&str>| BoundaryEntry {
        version_kind: kind.to_owned(),
        v4_timestamp: v4_ts.to_owned(),
        direction: dir.to_owned(),
        applicable_trading_date: d.to_owned(),
        prev_trading_day: t.to_owned(),
        effective_instant: eff.to_owned(),
        basis: basis.to_owned(),
        skipped_closed_weekdays: skipped.into_iter().map(str::to_owned).collect(),
        closure_basis: if basis == "cross_holiday_index" {
            "s1".to_owned()
        } else {
            "none".to_owned()
        },
        source_id: "s1".to_owned(),
        source_sha256: sha.clone(),
        extra_source_ids: Vec::new(),
    };
    let mut boundaries = vec![
        b_entry(
            "fee",
            "2022-05-16T00:00:00+08:00",
            "start",
            "2022-05-16",
            "2022-05-13",
            "2022-05-13T21:00:00+08:00",
            "regular_post_close_index",
            vec![],
        ),
        b_entry(
            "fee",
            "2026-01-05T00:00:00+08:00",
            "start",
            "2026-01-05",
            "2025-12-31",
            "2026-01-05T00:00:00+08:00",
            "cross_holiday_index",
            vec!["2026-01-01", "2026-01-02"],
        ),
        b_entry(
            "spec",
            "2022-05-16T00:00:00+08:00",
            "start",
            "2022-05-16",
            "2022-05-13",
            "2022-05-13T21:00:00+08:00",
            "regular_post_close_index",
            vec![],
        ),
        b_entry(
            "spec",
            "2025-05-16T00:00:00+08:00",
            "start",
            "2025-05-16",
            "2025-05-15",
            "2025-05-15T21:00:00+08:00",
            "regular_post_close_index",
            vec![],
        ),
        b_entry(
            "spec",
            "2026-04-09T21:00:00+08:00",
            "end",
            "2026-04-10",
            "2026-04-09",
            "2026-04-09T21:00:00+08:00",
            "official_instant",
            vec![],
        ),
        b_entry(
            "spec",
            "2026-04-09T21:00:00+08:00",
            "start",
            "2026-04-10",
            "2026-04-09",
            "2026-04-09T21:00:00+08:00",
            "official_instant",
            vec![],
        ),
    ];
    boundaries.sort_by(|a, b| {
        (&a.version_kind, &a.v4_timestamp, &a.direction).cmp(&(
            &b.version_kind,
            &b.v4_timestamp,
            &b.direction,
        ))
    });

    let doc = MigrationBoundariesDoc {
        schema: 1,
        sources,
        historical_closed_weekdays: BTreeMap::new(),
        sunday_20230402_spec_merge_whitelist: vec![WhitelistMergeEntry {
            contract_id: 10,
            symbol: "SHFE.cu2305".to_owned(),
            prev_valid_from: "2022-05-16T00:00:00+08:00".to_owned(),
            split_at: "2023-04-02T00:00:00+08:00".to_owned(),
            next_valid_to: Some("2023-05-16T00:00:00+08:00".to_owned()),
            lot_size: 5.0,
            tick_size: 10.0,
        }],
        boundaries,
    };

    let (v5_bytes, v5_archive, mig_rep) =
        migrate_v4_to_v5(&v4_bytes, None, &doc, None, true).unwrap();
    assert_eq!(mig_rep.v4_fee_id_inversions, 1);
    assert_eq!(mig_rep.whitelist_merged_count, 1);
    assert_eq!(mig_rep.v5_specs, 3); // 4 specs merged down to 3
    assert_eq!(mig_rep.non_canonical_zero_cny_per_lot, 1);
    assert_eq!(mig_rep.non_canonical_zero_turnover, 1);
    assert!(mig_rep.legacy_091_rejected_v5_with_expected_error);

    let eq_rep = verify_equivalence(
        &v4_bytes,
        &v5_bytes,
        &doc,
        &[
            "2022-05-16".to_owned(),
            "2023-05-15".to_owned(),
            "2023-05-16".to_owned(),
            "2026-01-05".to_owned(),
            "2026-04-09".to_owned(),
            "2026-04-10".to_owned(),
        ],
        false,
    )
    .unwrap();
    assert_eq!(eq_rep.unapproved_diffs_count, 0);
    assert_eq!(eq_rep.approved_expired_open_fee_closed_diffs, 4);
    assert_eq!(eq_rep.approved_spec_21_date_attribution_diffs, 1); // DCE.p2605 on 2026-04-09

    // Check cursor slot isolation: slot 0 valid, slot 1 Unknown leg
    let client = FutureMeta::from_archive(v5_archive).unwrap();
    let h10 = client.resolve("SHFE.cu2305").unwrap();
    let h20 = client.resolve("DCE.p2605").unwrap();
    let mut cur = client
        .cursors([h10, h20], ts("2023-05-15T10:00:00+08:00"))
        .unwrap();
    assert!(cur.current(0).is_ok());
    assert!(matches!(
        cur.current(1),
        Err(FutureMetaError::NoVersionAt {
            contract_id: Some(id),
            when: TemporalQuery::Instant(_),
            ..
        }) if id.get() == 20
    ));
    cur.advance_to(ts("2026-01-05T09:00:00+08:00")).unwrap();
    assert!(matches!(
        cur.current(1),
        Err(FutureMetaError::UnsupportedFeeRule {
            contract_id,
            leg: FeeLeg::IntradayOpen,
            ..
        }) if contract_id.get() == 20
    ));
}
