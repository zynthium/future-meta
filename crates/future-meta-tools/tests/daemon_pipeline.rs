use future_meta::{FeeArchive, FeeSpec, FutureMeta, Timestamp, TradingDate, TradingStatus};
use future_meta_tools::coverage::{
    CoverageBoundary, CoverageFindingKind, audit_history_coverage, audit_history_coverage_to_path,
};
use future_meta_tools::db::{
    connect, connect_readonly, ensure_schema, validate_fee_history_integrity,
};
use future_meta_tools::export::export_archive;
use future_meta_tools::hash::row_rule_hash;
use future_meta_tools::model::AllowedRow;
use time::{Date, Month};

fn attach_fixture_fee_evidence(connection: &rusqlite::Connection) {
    connection
        .execute(
            "insert or ignore into fee_version_evidence(
                contract_id, valid_from, rule_hash, evidence_level,
                canonical_url, body_sha256, recorded_at
             )
             select contract_id, valid_from, rule_hash, 'official_parameter',
                    'https://www.shfe.com.cn/fees/' || id,
                    lower(hex(zeroblob(32))), '2026-06-04T12:00:00+08:00'
             from fee_versions",
            [],
        )
        .unwrap();
}

/// Pre-create the core tables with a relaxed `source_kind text not null`
/// column, simulating a pre-existing external/legacy database. Fresh
/// `ensure_schema` is non-destructive and must preserve such rows so the
/// read-side non-official rejection paths remain reachable.
fn create_relaxed_source_kind_tables(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "create table if not exists contracts(
          id integer primary key,
          symbol text not null,
          listing_date text,
          expiry_date text,
          lot_size real not null check(lot_size > 0),
          tick_size real not null check(tick_size > 0),
          first_seen_at text not null,
          last_seen_at text not null,
          active integer not null check(active in (0, 1))
        );
        create table if not exists contract_spec_versions(
          id integer primary key,
          contract_id integer not null,
          lot_size real not null check(lot_size > 0),
          tick_size real not null check(tick_size > 0),
          valid_from text not null,
          valid_to text check(valid_to is null or julianday(valid_to) > julianday(valid_from)),
          source_kind text not null,
          source_url text,
          first_seen_at text not null,
          last_seen_at text not null,
          foreign key(contract_id) references contracts(id)
        );
        create table if not exists fee_versions(
          id integer primary key,
          contract_id integer not null,
          rule_hash text not null check(length(rule_hash) > 0),
          buy_margin_percent real,
          sell_margin_percent real,
          open_fee_json text not null check(json_valid(open_fee_json)),
          close_yesterday_fee_json text not null check(json_valid(close_yesterday_fee_json)),
          close_today_fee_json text not null check(json_valid(close_today_fee_json)),
          intraday_open_fee_json text check(intraday_open_fee_json is null or json_valid(intraday_open_fee_json)),
          trading_status text not null check(trading_status in ('Trading', 'NotTrading', 'Unknown')),
          is_main_contract integer not null check(is_main_contract in (0, 1)),
          source_kind text not null,
          source_updated_at text,
          valid_from text not null,
          valid_to text check(valid_to is null or julianday(valid_to) > julianday(valid_from)),
          first_seen_at text not null,
          last_seen_at text not null,
          foreign key(contract_id) references contracts(id)
        );",
    )
    .unwrap();
}

#[test]
fn schema_initialization_does_not_clamp_existing_fee_version_to_contract_listing() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let mut conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();

    let mut row = official_fixture_rows().remove(0);
    row.listing_date = Some("20260320".to_owned());
    row.source_updated_at = Some("2026-03-20 22:56:54".to_owned());
    insert_official_fixture_rows(&mut conn, &[row], "2026-03-20T23:00:00+08:00").unwrap();
    conn.execute(
        "update fee_versions set valid_from = '2026-03-19T00:00:00+08:00'",
        [],
    )
    .unwrap();

    ensure_schema(&conn).unwrap();

    let valid_from: String = conn
        .query_row("select valid_from from fee_versions", [], |record| {
            record.get(0)
        })
        .unwrap();
    assert_eq!(valid_from, "2026-03-19T00:00:00+08:00");
}

#[test]
fn export_rejects_fee_version_before_contract_listing() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let out = dir.path().join("public");
    let mut conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();

    let mut row = official_fixture_rows().remove(0);
    row.listing_date = Some("20260320".to_owned());
    row.source_updated_at = Some("2026-03-20 22:56:54".to_owned());
    insert_official_fixture_rows(&mut conn, &[row], "2026-03-20T23:00:00+08:00").unwrap();
    conn.execute(
        "update fee_versions set valid_from = '2026-03-19T00:00:00+08:00'",
        [],
    )
    .unwrap();
    attach_fixture_fee_evidence(&conn);
    drop(conn);

    let error = export_archive(&db_path, &out).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("fee versions before contract listing")
    );
}

#[test]
fn schema_initialization_does_not_remove_prelisting_fee_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let mut conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();

    let mut row = official_fixture_rows().remove(0);
    row.listing_date = Some("20260320".to_owned());
    row.source_updated_at = Some("2026-03-20 22:56:54".to_owned());
    insert_official_fixture_rows(&mut conn, &[row], "2026-03-20T23:00:00+08:00").unwrap();
    conn.execute(
        "insert into fee_versions(
           contract_id, rule_hash, buy_margin_percent, sell_margin_percent,
           open_fee_json, close_yesterday_fee_json, close_today_fee_json,
           trading_status, is_main_contract, source_kind, source_updated_at,
           valid_from, valid_to, first_seen_at, last_seen_at
         ) select contract_id, 'prelisting-rule', buy_margin_percent, sell_margin_percent,
           open_fee_json, close_yesterday_fee_json, close_today_fee_json,
           trading_status, is_main_contract, 'official', source_updated_at,
           '2026-03-19T00:00:00+08:00', '2026-03-20T00:00:00+08:00',
           first_seen_at, last_seen_at
         from fee_versions",
        [],
    )
    .unwrap();
    let contract_id: i64 = conn
        .query_row("select id from contracts", [], |record| record.get(0))
        .unwrap();
    conn.execute(
        "insert into fee_version_evidence(
           contract_id, valid_from, rule_hash, evidence_level,
           canonical_url, body_sha256, recorded_at
         ) values (?1, '2026-03-19T00:00:00+08:00', 'prelisting-rule',
           'official_parameter', 'https://www.shfe.com.cn/prelisting.html',
           ?2, '2026-03-20T23:00:00+08:00')",
        rusqlite::params![contract_id, "a".repeat(64)],
    )
    .unwrap();

    ensure_schema(&conn).unwrap();

    let versions: i64 = conn
        .query_row("select count(*) from fee_versions", [], |record| {
            record.get(0)
        })
        .unwrap();
    let evidence: i64 = conn
        .query_row("select count(*) from fee_version_evidence", [], |record| {
            record.get(0)
        })
        .unwrap();
    assert_eq!(versions, 2);
    assert_eq!(evidence, 1);
}

#[test]
fn schema_initialization_does_not_create_missing_specification_history() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let mut conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();
    insert_official_fixture_rows(
        &mut conn,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    conn.execute("delete from contract_spec_versions", [])
        .unwrap();

    ensure_schema(&conn).unwrap();

    let specifications: i64 = conn
        .query_row(
            "select count(*) from contract_spec_versions",
            [],
            |record| record.get(0),
        )
        .unwrap();
    assert_eq!(specifications, 0);
}

#[test]
fn schema_accepts_official_fee_version_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let mut conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();
    let seeded = official_fixture_rows();
    insert_official_fixture_rows(&mut conn, &seeded, "2026-06-05T22:00:00+08:00").unwrap();

    conn.execute("update fee_versions set source_kind = 'official'", [])
        .unwrap();

    let source: String = conn
        .query_row("select source_kind from fee_versions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(source, "official");
}

#[test]
fn readonly_history_connection_rejects_collection_writes() {
    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("future-meta.sqlite");
    let mut connection = connect(&db_path).unwrap();
    ensure_schema(&connection).unwrap();
    insert_official_fixture_rows(
        &mut connection,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    drop(connection);

    let readonly = connect_readonly(&db_path).unwrap();
    let error = readonly
        .execute(
            "insert into contracts(symbol, lot_size, tick_size, first_seen_at, last_seen_at, active) values ('SHFE.cu2608', 5, 10, '2026-06-04T12:00:00+08:00', '2026-06-04T12:00:00+08:00', 1)",
            [],
        )
        .unwrap_err();

    assert!(error.to_string().contains("readonly"));
}

#[test]
fn connect_enables_foreign_keys() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let conn = connect(&db_path).unwrap();

    let enabled: i64 = conn
        .query_row("pragma foreign_keys", [], |row| row.get(0))
        .unwrap();

    assert_eq!(enabled, 1);
}

#[test]
fn schema_enforces_core_constraints() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();

    let bad_contract = conn.execute(
        "insert into contracts(
          symbol, lot_size, tick_size, first_seen_at, last_seen_at, active
        ) values ('SHFE.bad2607', 0, 10, '2026-06-04T12:00:00+08:00', '2026-06-04T12:00:00+08:00', 1)",
        [],
    );

    assert!(bad_contract.is_err());
}

#[test]
fn schema_rejects_non_official_source_kind_on_fresh_database() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();

    let mut contract_id = 0_i64;
    let mut insert_contract = |conn: &rusqlite::Connection| {
        contract_id += 1;
        conn.execute(
            "insert into contracts(id, symbol, listing_date, expiry_date, lot_size, tick_size, first_seen_at, last_seen_at, active)
             values (?1, ?2, '20260716', '20270715', 5, 10, '2026-06-04T12:00:00+08:00', '2026-06-04T12:00:00+08:00', 1)",
            rusqlite::params![contract_id, format!("SHFE.cu{contract_id:04}")],
        )
        .unwrap();
        contract_id
    };

    // Defaults on a fresh database are official in both tables.
    let default_contract = insert_contract(&conn);
    conn.execute(
        "insert into contract_spec_versions(contract_id, lot_size, tick_size, valid_from, first_seen_at, last_seen_at)
         values (?1, 5, 10, '2026-06-04T00:00:00+08:00', '2026-06-04T12:00:00+08:00', '2026-06-04T12:00:00+08:00')",
        [default_contract],
    )
    .unwrap();
    let spec_source: String = conn
        .query_row(
            "select source_kind from contract_spec_versions",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(spec_source, "official");
    conn.execute(
        "insert into fee_versions(contract_id, rule_hash, buy_margin_percent, sell_margin_percent, open_fee_json, close_yesterday_fee_json, close_today_fee_json, trading_status, is_main_contract, valid_from, first_seen_at, last_seen_at)
         values (?1, 'official-rule', 0.12, 0.12, '\"Zero\"', '\"Zero\"', '\"Zero\"', 'Trading', 1, '2026-06-04T00:00:00+08:00', '2026-06-04T12:00:00+08:00', '2026-06-04T12:00:00+08:00')",
        [default_contract],
    )
    .unwrap();
    let fee_source: String = conn
        .query_row("select source_kind from fee_versions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(fee_source, "official");

    for bad_source in ["9qihuo", "jin10", "v11_baseline"] {
        let spec_contract = insert_contract(&conn);
        let spec_result = conn.execute(
            "insert into contract_spec_versions(contract_id, lot_size, tick_size, valid_from, source_kind, first_seen_at, last_seen_at)
             values (?1, 5, 10, '2026-06-04T00:00:00+08:00', ?2, '2026-06-04T12:00:00+08:00', '2026-06-04T12:00:00+08:00')",
            rusqlite::params![spec_contract, bad_source],
        );
        assert!(
            spec_result.is_err(),
            "contract_spec_versions accepted {bad_source}"
        );

        let fee_contract = insert_contract(&conn);
        let fee_result = conn.execute(
            "insert into fee_versions(contract_id, rule_hash, buy_margin_percent, sell_margin_percent, open_fee_json, close_yesterday_fee_json, close_today_fee_json, trading_status, is_main_contract, source_kind, valid_from, first_seen_at, last_seen_at)
             values (?1, 'bad-rule', 0.12, 0.12, '\"Zero\"', '\"Zero\"', '\"Zero\"', 'Trading', 1, ?2, '2026-06-04T00:00:00+08:00', '2026-06-04T12:00:00+08:00', '2026-06-04T12:00:00+08:00')",
            rusqlite::params![fee_contract, bad_source],
        );
        assert!(fee_result.is_err(), "fee_versions accepted {bad_source}");
    }
}

#[test]
fn export_rejects_orphan_fee_evidence() {
    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("future-meta.sqlite");
    let out = directory.path().join("public");
    let mut connection = connect(&db_path).unwrap();
    ensure_schema(&connection).unwrap();
    insert_official_fixture_rows(
        &mut connection,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    attach_fixture_fee_evidence(&connection);
    let contract_id: i64 = connection
        .query_row(
            "select id from contracts where symbol = 'SHFE.cu2607'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    connection
        .execute(
            "insert into fee_version_evidence(
                contract_id, valid_from, rule_hash, evidence_level,
                canonical_url, body_sha256, recorded_at
             ) values(?1, '2026-06-05T00:00:00+08:00', 'missing-rule',
                      'paired_official', 'https://www.shfe.com.cn/evidence', ?2,
                      '2026-06-06T00:00:00+08:00')",
            rusqlite::params![contract_id, "a".repeat(64)],
        )
        .unwrap();
    drop(connection);

    let error = export_archive(&db_path, &out).unwrap_err();

    assert!(error.to_string().contains("orphan fee-version evidence"));
}

#[test]
fn export_rejects_reverse_fee_observation_times() {
    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("future-meta.sqlite");
    let out = directory.path().join("public");
    let mut connection = connect(&db_path).unwrap();
    ensure_schema(&connection).unwrap();
    insert_official_fixture_rows(
        &mut connection,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    attach_fixture_fee_evidence(&connection);
    connection
        .execute(
            "update fee_versions
             set first_seen_at = '2026-06-05T00:00:00+08:00',
                 last_seen_at = '2026-06-04T00:00:00+08:00'",
            [],
        )
        .unwrap();
    drop(connection);

    let error = export_archive(&db_path, &out).unwrap_err();

    assert!(error.to_string().contains("reverse fee observation times"));
}

#[test]
fn exports_archive_loadable_by_client() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let out = dir.path().join("public");
    let mut conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();
    insert_official_fixture_rows(
        &mut conn,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    attach_fixture_fee_evidence(&conn);
    let fee_effective_from: String = conn
        .query_row("select max(valid_from) from fee_versions", [], |row| {
            row.get(0)
        })
        .unwrap();
    drop(conn);

    export_archive(&db_path, &out).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["schema_version"], 5);
    assert_eq!(manifest["artifact"], "latest.fmeta.zst");
    assert_eq!(manifest["mirrors"], serde_json::json!([]));
    assert!(!out.join("artifacts").exists());
    assert!(manifest.get("fee_effective_from").is_none());
    assert_eq!(manifest["history_end"], fee_effective_from);

    let bytes = std::fs::read(out.join("latest.fmeta.zst")).unwrap();
    let archive = FeeArchive::decode(&bytes).unwrap();
    assert_eq!(
        format!("{}T00:00:00+08:00", archive.last_fee_change_date),
        fee_effective_from
    );
    assert_ne!(
        archive.generated_at,
        Timestamp::parse(&fee_effective_from).unwrap()
    );
    let meta = FutureMeta::from_archive(archive).unwrap();

    assert!(
        meta.get_on("SHFE.cu2607", TradingDate::from_ymd(2026, 6, 4).unwrap())
            .is_ok()
    );
}

#[test]
fn export_refuses_untrusted_jin10_fee_versions() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("future-meta.sqlite");
    let out = dir.path().join("public");
    let mut conn = connect(&db_path).unwrap();
    create_relaxed_source_kind_tables(&conn);
    ensure_schema(&conn).unwrap();
    insert_official_fixture_rows(
        &mut conn,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    attach_fixture_fee_evidence(&conn);
    conn.execute("update fee_versions set source_kind = 'jin10'", [])
        .unwrap();
    drop(conn);

    let err = export_archive(&db_path, &out).unwrap_err();

    assert!(
        err.to_string()
            .contains("refusing to export non-official fee versions")
    );
}

#[test]
fn export_refuses_every_non_official_fee_source() {
    for source_kind in ["9qihuo", "jin10", "v11_baseline"] {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("future-meta.sqlite");
        let out = directory.path().join("public");
        let mut connection = connect(&db_path).unwrap();
        create_relaxed_source_kind_tables(&connection);
        ensure_schema(&connection).unwrap();
        insert_official_fixture_rows(
            &mut connection,
            &official_fixture_rows(),
            "2026-06-04T12:00:00+08:00",
        )
        .unwrap();
        connection
            .execute("update fee_versions set source_kind = ?1", [source_kind])
            .unwrap();
        drop(connection);

        let error = export_archive(&db_path, &out).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("refusing to export non-official fee versions"),
            "{source_kind}: {error:#}"
        );
    }
}

#[test]
fn export_rejects_official_fee_versions_without_retained_evidence() {
    let directory = tempfile::tempdir().unwrap();
    let db_path = directory.path().join("future-meta.sqlite");
    let out = directory.path().join("public");
    let mut connection = connect(&db_path).unwrap();
    ensure_schema(&connection).unwrap();
    insert_official_fixture_rows(
        &mut connection,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    drop(connection);

    let error = export_archive(&db_path, &out).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("fee versions missing official evidence")
    );
}

#[test]
fn integrity_rejects_malformed_fee_timestamps() {
    for (column, expected_field) in [
        ("valid_from", "valid_from"),
        ("valid_to", "valid_to"),
        ("first_seen_at", "first_seen_at"),
        ("last_seen_at", "last_seen_at"),
    ] {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        ensure_schema(&connection).unwrap();
        let mut row = official_fixture_rows().remove(0);
        row.listing_date = None;
        insert_official_fixture_rows(&mut connection, &[row], "2026-06-04T12:00:00+08:00").unwrap();
        attach_fixture_fee_evidence(&connection);
        connection
            .execute(
                &format!("update fee_versions set {column} = 'not-rfc3339'"),
                [],
            )
            .unwrap();
        if column == "valid_from" {
            connection
                .execute(
                    "update fee_version_evidence set valid_from = 'not-rfc3339'",
                    [],
                )
                .unwrap();
        }

        let error = validate_fee_history_integrity(&connection).unwrap_err();

        assert!(
            error
                .to_string()
                .contains(&format!("invalid fee {expected_field} timestamp")),
            "{column}: {error:#}"
        );
    }
}

#[test]
fn integrity_rejects_open_fee_interval_before_a_later_version() {
    let mut connection = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&connection).unwrap();
    insert_official_fixture_rows(
        &mut connection,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    insert_official_fixture_rows(
        &mut connection,
        &changed_fixture_rows(),
        "2026-06-04T13:00:00+08:00",
    )
    .unwrap();
    attach_fixture_fee_evidence(&connection);
    connection
        .execute_batch(
            "drop index idx_fee_versions_open_contract;
             update fee_versions set valid_to = null where valid_to is not null;",
        )
        .unwrap();

    let error = validate_fee_history_integrity(&connection).unwrap_err();

    assert!(
        error
            .to_string()
            .contains("open fee intervals before later versions")
    );
}

#[test]
fn coverage_audit_reports_unknown_lifecycle_and_missing_histories() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    conn.execute(
        "insert into contracts(
           symbol, listing_date, expiry_date, lot_size, tick_size,
           first_seen_at, last_seen_at, active
         ) values (
           'SHFE.cu2001', null, null, 5.0, 10.0,
           '2019-01-01T00:00:00+08:00', '2020-01-15T00:00:00+08:00', 0
         )",
        [],
    )
    .unwrap();

    let report = audit_history_coverage(
        &conn,
        CoverageBoundary {
            from: Date::from_calendar_date(2020, Month::January, 1).unwrap(),
            through: Date::from_calendar_date(2020, Month::December, 31).unwrap(),
        },
    )
    .unwrap();
    let kinds = report
        .findings
        .iter()
        .map(|finding| finding.kind)
        .collect::<Vec<_>>();

    assert_eq!(report.contracts, 1);
    assert_eq!(report.complete_contracts, 0);
    assert!(kinds.contains(&CoverageFindingKind::MissingListingDate));
    assert!(kinds.contains(&CoverageFindingKind::MissingExpiryDate));
    assert!(kinds.contains(&CoverageFindingKind::MissingFeeHistory));
    assert!(kinds.contains(&CoverageFindingKind::MissingSpecificationHistory));
}

fn insert_complete_coverage_contract(conn: &rusqlite::Connection) {
    conn.execute(
        "insert into contracts(
           id, symbol, listing_date, expiry_date, lot_size, tick_size,
           first_seen_at, last_seen_at, active
         ) values (
           1, 'SHFE.cu2001', '20200102', '20200131', 5.0, 10.0,
           '2020-01-02T00:00:00+08:00', '2020-01-31T00:00:00+08:00', 0
         )",
        [],
    )
    .unwrap();
    conn.execute(
        "insert into fee_version_evidence(
           contract_id, valid_from, rule_hash, evidence_level,
           canonical_url, body_sha256, recorded_at
         ) values(
           1, '2020-01-02T00:00:00+08:00', 'official-rule', 'official_parameter',
           'https://www.shfe.com.cn/fees/cu.html', ?1, '2020-01-02T00:00:00+08:00'
         )",
        ["1".repeat(64)],
    )
    .unwrap();
    let fee = r#"{"kind":"CnyPerLot","value":5.0,"raw_text":"5元/手"}"#;
    conn.execute(
        "insert into fee_versions(
           contract_id, rule_hash, buy_margin_percent, sell_margin_percent,
           open_fee_json, close_yesterday_fee_json, close_today_fee_json,
           trading_status, is_main_contract, source_kind, source_updated_at,
           valid_from, valid_to, first_seen_at, last_seen_at
         ) values (
           1, 'official-rule', null, null, ?1, ?1, ?1,
           'Trading', 0, 'official', null,
           '2020-01-02T00:00:00+08:00', null,
           '2020-01-02T00:00:00+08:00', '2020-01-31T00:00:00+08:00'
         )",
        [fee],
    )
    .unwrap();
    conn.execute(
        "insert into contract_spec_versions(
           contract_id, lot_size, tick_size, valid_from, valid_to,
           source_kind, source_url, first_seen_at, last_seen_at
         ) values (
           1, 5.0, 10.0, '2020-01-02T00:00:00+08:00', null,
           'official', 'https://www.shfe.com.cn/rules/cu.html',
           '2020-01-02T00:00:00+08:00', '2020-01-31T00:00:00+08:00'
         )",
        [],
    )
    .unwrap();
    conn.execute(
        "insert into contract_spec_evidence(
           contract_id, valid_from, canonical_url, body_sha256, recorded_at
         ) values(
           1, '2020-01-02T00:00:00+08:00',
           'https://www.shfe.com.cn/rules/cu.html', ?1,
           '2020-01-02T00:00:00+08:00'
         )",
        ["2".repeat(64)],
    )
    .unwrap();
    conn.execute(
        "insert into contract_lifecycle_evidence(
           contract_id, listing_date, expiry_date, canonical_url,
           body_sha256, recorded_at
         ) values(
           1, '20200102', '20200131',
           'https://www.shfe.com.cn/calendar/cu.html', ?1,
           '2020-01-02T00:00:00+08:00'
         )",
        ["3".repeat(64)],
    )
    .unwrap();
}

fn january_2020_coverage() -> CoverageBoundary {
    CoverageBoundary {
        from: Date::from_calendar_date(2020, Month::January, 1).unwrap(),
        through: Date::from_calendar_date(2020, Month::January, 31).unwrap(),
    }
}

#[test]
fn coverage_audit_accepts_complete_official_interval_chains() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert_eq!(report.contracts, 1);
    assert_eq!(report.complete_contracts, 1);
    assert_eq!(report.findings.len(), 0, "{:?}", report.findings);
}

#[test]
fn coverage_audit_rejects_official_rows_without_retained_evidence() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute_batch(
        "delete from fee_version_evidence;
         delete from contract_spec_evidence;
         delete from contract_lifecycle_evidence;",
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();
    let kinds = report
        .findings
        .iter()
        .map(|finding| finding.kind)
        .collect::<Vec<_>>();

    assert!(kinds.contains(&CoverageFindingKind::MissingFeeEvidence));
    assert!(kinds.contains(&CoverageFindingKind::MissingSpecificationEvidence));
    assert!(kinds.contains(&CoverageFindingKind::MissingLifecycleEvidence));
}

#[test]
fn coverage_audit_treats_legacy_schema_as_missing_evidence() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute_batch(
        "drop table fee_version_evidence;
         drop table contract_spec_evidence;
         drop table contract_lifecycle_evidence;",
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();
    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::MissingFeeEvidence })
    );
    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::MissingSpecificationEvidence })
    );
    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::MissingLifecycleEvidence })
    );
}

#[test]
fn coverage_audit_rejects_fee_chain_starting_after_listing() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute(
        "update fee_versions set valid_from = '2020-01-03T00:00:00+08:00'",
        [],
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::FeeCoverageGap })
    );
}

#[test]
fn coverage_audit_rejects_non_official_specification_source() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    create_relaxed_source_kind_tables(&conn);
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute(
        "update contract_spec_versions set source_kind = 'v11_baseline'",
        [],
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::NonOfficialSpecificationSource })
    );
}

#[test]
fn coverage_audit_rejects_non_official_fee_source() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    create_relaxed_source_kind_tables(&conn);
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute("update fee_versions set source_kind = 'v11_baseline'", [])
        .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.kind == CoverageFindingKind::NonOfficialFeeSource)
    );
}

#[test]
fn coverage_audit_rejects_specification_chain_starting_after_listing() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute(
        "update contract_spec_versions set valid_from = '2020-01-03T00:00:00+08:00'",
        [],
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::SpecificationCoverageGap })
    );
}

#[test]
fn coverage_audit_rejects_overlapping_fee_intervals() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute(
        "update fee_versions set valid_to = '2020-01-20T00:00:00+08:00'",
        [],
    )
    .unwrap();
    let fee = r#"{"kind":"CnyPerLot","value":6.0,"raw_text":"6元/手"}"#;
    conn.execute(
        "insert into fee_versions(
           contract_id, rule_hash, buy_margin_percent, sell_margin_percent,
           open_fee_json, close_yesterday_fee_json, close_today_fee_json,
           trading_status, is_main_contract, source_kind, source_updated_at,
           valid_from, valid_to, first_seen_at, last_seen_at
         ) values (
           1, 'overlap', null, null, ?1, ?1, ?1,
           'Trading', 0, 'official', null,
           '2020-01-10T00:00:00+08:00', null,
           '2020-01-10T00:00:00+08:00', '2020-01-31T00:00:00+08:00'
         )",
        [fee],
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.kind == CoverageFindingKind::FeeIntervalOverlap)
    );
}

#[test]
fn coverage_audit_rejects_invalid_contract_specification_value() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    conn.execute_batch(
        "pragma ignore_check_constraints = on;
         update contract_spec_versions set tick_size = 0.0;
         pragma ignore_check_constraints = off;",
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::InvalidSpecificationValue })
    );
}

#[test]
fn coverage_audit_rejects_unknown_fee_value() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_schema(&conn).unwrap();
    insert_complete_coverage_contract(&conn);
    let unknown = r#"{"kind":"Unknown","value":null,"raw_text":"unknown"}"#;
    conn.execute(
        "update fee_versions set close_today_fee_json = ?1",
        [unknown],
    )
    .unwrap();

    let report = audit_history_coverage(&conn, january_2020_coverage()).unwrap();

    assert!(
        report
            .findings
            .iter()
            .any(|finding| { finding.kind == CoverageFindingKind::InvalidFeeValue })
    );
}

#[test]
fn coverage_report_writes_json_before_strict_failure() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("history.sqlite");
    let report_path = dir.path().join("coverage.json");
    let conn = connect(&db_path).unwrap();
    ensure_schema(&conn).unwrap();
    conn.execute(
        "insert into contracts(
           symbol, listing_date, expiry_date, lot_size, tick_size,
           first_seen_at, last_seen_at, active
         ) values (
           'SHFE.cu2001', null, null, 5.0, 10.0,
           '2020-01-01T00:00:00+08:00', '2020-01-31T00:00:00+08:00', 0
         )",
        [],
    )
    .unwrap();
    drop(conn);

    let error =
        audit_history_coverage_to_path(&db_path, january_2020_coverage(), &report_path, true)
            .unwrap_err();
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();

    assert!(error.to_string().contains("strict coverage failed"));
    assert_eq!(json["boundary"]["from"], "2020-01-01");
    assert_eq!(json["contracts"], 1);
    assert_eq!(json["complete_contracts"], 0);
    assert_eq!(json["findings"][0]["symbol"], "SHFE.cu2001");
    assert_eq!(json["findings"][0]["kind"], "missing_listing_date");
}

fn official_fixture_rows() -> Vec<AllowedRow> {
    let fee = FeeSpec::cny_per_lot(0.1).unwrap();
    vec![AllowedRow {
        symbol: "SHFE.cu2607".to_owned(),
        listing_date: Some("20250716".to_owned()),
        expiry_date: Some("20260715".to_owned()),
        trading_status: TradingStatus::Trading,
        buy_margin_percent: Some(0.12),
        sell_margin_percent: Some(0.12),
        open_fee: fee.clone(),
        close_yesterday_fee: fee.clone(),
        close_today_fee: fee,
        intraday_open_fee: None,
        lot_size: 5.0,
        tick_size: 10.0,
        source_updated_at: Some("2026-03-27 22:56:54".to_owned()),
        is_main_contract: true,
    }]
}
fn changed_fixture_rows() -> Vec<AllowedRow> {
    let mut rows = source_updated_fixture_rows();
    rows[0].open_fee = FeeSpec::cny_per_lot(0.2).unwrap();
    rows
}
fn source_updated_fixture_rows() -> Vec<AllowedRow> {
    let mut rows = official_fixture_rows();
    rows[0].source_updated_at = Some("2026-03-28 22:56:54".to_owned());
    rows
}

// Explicit official setup only. Tests select evidence and legacy corruption
// separately, rather than exercising a retired display-source ingest path.
fn insert_official_fixture_rows(
    conn: &mut rusqlite::Connection,
    rows: &[AllowedRow],
    observed: &str,
) -> anyhow::Result<()> {
    use rusqlite::{OptionalExtension, params};
    for row in rows {
        let source = row.source_updated_at.as_deref().unwrap_or(observed);
        let day = &source[..10];
        let listing = row.listing_date.as_deref().map(|day| {
            if day.len() == 8 {
                format!("{}-{}-{}", &day[..4], &day[4..6], &day[6..])
            } else {
                day.to_owned()
            }
        });
        let from = format!(
            "{}T00:00:00+08:00",
            listing.as_deref().map_or(day, |listing| day.max(listing))
        );
        let existing: Option<i64> = conn
            .query_row(
                "select id from contracts where symbol=?1 and listing_date is ?2 limit 1",
                params![row.symbol, row.listing_date],
                |r| r.get(0),
            )
            .optional()?;
        let contract: i64 = if let Some(id) = existing {
            conn.execute(
                "update contracts set listing_date=?1,expiry_date=?2,lot_size=?3,tick_size=?4,last_seen_at=?5 where id=?6",
                params![row.listing_date, row.expiry_date, row.lot_size, row.tick_size, observed, id],
            )?;
            id
        } else {
            conn.execute(
                "insert into contracts(symbol,listing_date,expiry_date,lot_size,tick_size,first_seen_at,last_seen_at,active) values(?1,?2,?3,?4,?5,?6,?6,0)",
                params![row.symbol, row.listing_date, row.expiry_date, row.lot_size, row.tick_size, observed],
            )?;
            conn.last_insert_rowid()
        };
        conn.execute("insert or ignore into contract_spec_versions(contract_id,lot_size,tick_size,valid_from,valid_to,source_kind,source_url,first_seen_at,last_seen_at) values(?1,?2,?3,?4,null,'official','https://www.shfe.com.cn/specification',?5,?5)",params![contract,row.lot_size,row.tick_size,from,observed])?;
        conn.execute("update fee_versions set valid_to=?1 where contract_id=?2 and valid_to is null and julianday(valid_from)<julianday(?1)",params![from,contract])?;
        let status = match row.trading_status {
            TradingStatus::Trading => "Trading",
            TradingStatus::NotTrading => "NotTrading",
            TradingStatus::Unknown => "Unknown",
            other => anyhow::bail!("unsupported trading status {other:?}"),
        };
        conn.execute("insert into fee_versions(contract_id,rule_hash,buy_margin_percent,sell_margin_percent,open_fee_json,close_yesterday_fee_json,close_today_fee_json,intraday_open_fee_json,trading_status,is_main_contract,source_kind,source_updated_at,valid_from,valid_to,first_seen_at,last_seen_at) values(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'official',?11,?12,null,?13,?13)",params![contract,row_rule_hash(row),row.buy_margin_percent,row.sell_margin_percent,serde_json::to_string(&row.open_fee)?,serde_json::to_string(&row.close_yesterday_fee)?,serde_json::to_string(&row.close_today_fee)?,row.intraday_open_fee.as_ref().map(serde_json::to_string).transpose()?,status,i64::from(row.is_main_contract),row.source_updated_at,from,observed])?;
    }
    Ok(())
}

#[test]
fn schema_initialization_preserves_legacy_source_labels_and_audit_records() {
    let directory = tempfile::tempdir().unwrap();
    let mut conn = connect(&directory.path().join("history.sqlite")).unwrap();
    create_relaxed_source_kind_tables(&conn);
    ensure_schema(&conn).unwrap();
    insert_official_fixture_rows(
        &mut conn,
        &official_fixture_rows(),
        "2026-06-04T12:00:00+08:00",
    )
    .unwrap();
    conn.execute_batch(
        "create table if not exists source_state(
           source_url text primary key,
           last_probe_hash text,
           last_rule_set_hash text,
           last_success_at text,
           last_error_at text,
           last_error_message text
         );
         create table if not exists baseline_state(
           baseline_version text primary key,
           source_sha256 text not null check(length(source_sha256) = 64),
           row_count integer not null check(row_count > 0),
           contract_count integer not null check(contract_count > 0),
           imported_at text not null
         );",
    )
    .unwrap();
    conn.execute("insert into source_state(source_url,last_error_message) values('legacy-source','retained audit')",[]).unwrap();
    conn.execute(
        "insert into baseline_state values('legacy-baseline',?1,1,1,'2026-06-04T12:00:00+08:00')",
        ["a".repeat(64)],
    )
    .unwrap();
    for legacy in ["9qihuo", "jin10", "v11_baseline"] {
        conn.execute("update fee_versions set source_kind=?1", [legacy])
            .unwrap();
        ensure_schema(&conn).unwrap();
        let persisted: String = conn
            .query_row("select source_kind from fee_versions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(persisted, legacy);
    }
    let audit: String = conn
        .query_row(
            "select last_error_message from source_state where source_url='legacy-source'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(audit, "retained audit");
    let baselines: i64 = conn
        .query_row("select count(*) from baseline_state", [], |row| row.get(0))
        .unwrap();
    assert_eq!(baselines, 1);
}

fn seed_legacy_compacted_provenance_db(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "pragma foreign_keys = on;
         create table contracts(
           id integer primary key,
           symbol text not null unique,
           listing_date text,
           expiry_date text,
           lot_size real not null check(lot_size > 0),
           tick_size real not null check(tick_size > 0),
           first_seen_at text not null,
           last_seen_at text not null,
           active integer not null check(active in (0, 1))
         );
         create table contract_spec_versions(
           id integer primary key,
           contract_id integer not null,
           lot_size real not null check(lot_size > 0),
           tick_size real not null check(tick_size > 0),
           valid_from text not null,
           valid_to text check(valid_to is null or julianday(valid_to) > julianday(valid_from)),
           source_kind text not null check(source_kind in ('9qihuo', 'jin10', 'v11_baseline', 'official')),
           source_url text,
           first_seen_at text not null,
           last_seen_at text not null,
           foreign key(contract_id) references contracts(id)
         );
         create table fee_versions(
           id integer primary key,
           contract_id integer not null,
           rule_hash text not null check(length(rule_hash) > 0),
           buy_margin_percent real,
           sell_margin_percent real,
           open_fee_json text not null check(json_valid(open_fee_json)),
           close_yesterday_fee_json text not null check(json_valid(close_yesterday_fee_json)),
           close_today_fee_json text not null check(json_valid(close_today_fee_json)),
           intraday_open_fee_json text check(intraday_open_fee_json is null or json_valid(intraday_open_fee_json)),
           trading_status text not null check(trading_status in ('Trading', 'NotTrading', 'Unknown')),
           is_main_contract integer not null check(is_main_contract in (0, 1)),
           source_kind text not null default 'official' check(source_kind in ('9qihuo', 'jin10', 'v11_baseline', 'official')),
           source_updated_at text,
           valid_from text not null,
           valid_to text check(valid_to is null or julianday(valid_to) > julianday(valid_from)),
           first_seen_at text not null,
           last_seen_at text not null,
           foreign key(contract_id) references contracts(id)
         );
         create table provenance_json_values(
           id integer primary key,
           value text not null check(json_valid(value))
         );
         create table rebuild_spec_provenance_parts(
           spec_id integer primary key references contract_spec_versions(id),
           p0 integer not null references provenance_json_values(id)
         );
         insert into provenance_json_values(id, value) values (1, '\"official\"');
         insert into contracts(id, symbol, listing_date, expiry_date, lot_size, tick_size, first_seen_at, last_seen_at, active)
         values
           (4487, 'DCE.y2605', '20250520', '20260519', 10.0, 1.0, '2026-10-19T00:00:00+08:00', '2026-10-19T00:00:00+08:00', 0),
           (2062, 'CZCE.SR801', '20170117', '20180115', 10.0, 1.0, '2026-10-19T00:00:00+08:00', '2026-10-19T00:00:00+08:00', 0);
         insert into contract_spec_versions(id, contract_id, lot_size, tick_size, valid_from, valid_to, source_kind, source_url, first_seen_at, last_seen_at)
         values
           (4540, 4487, 10.0, 2.0, '2025-05-20T00:00:00+08:00', '2026-04-09T21:00:00+08:00', 'official', 'http://www.dce.com.cn/dce/his/doc', '2026-10-19T00:00:00+08:00', '2026-10-19T00:00:00+08:00'),
           (4541, 4487, 10.0, 1.0, '2026-04-09T21:00:00+08:00', '2026-05-20T00:00:00+08:00', 'official', 'http://www.dce.com.cn/dce/content/clientDf.do?id=8004932', '2026-10-19T00:00:00+08:00', '2026-10-19T00:00:00+08:00'),
           (2100, 2062, 10.0, 1.0, '2017-01-17T00:00:00+08:00', '2018-01-16T00:00:00+08:00', 'official', 'https://www.czce.com.cn/spec', '2026-10-19T00:00:00+08:00', '2026-10-19T00:00:00+08:00');
         insert into rebuild_spec_provenance_parts(spec_id, p0) values (4540, 1), (4541, 1), (2100, 1);
         insert into fee_versions(id, contract_id, rule_hash, buy_margin_percent, sell_margin_percent, open_fee_json, close_yesterday_fee_json, close_today_fee_json, intraday_open_fee_json, trading_status, is_main_contract, source_kind, source_updated_at, valid_from, valid_to, first_seen_at, last_seen_at)
         values
           (1, 4487, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 10.0, 10.0, '{\"CnyPerLot\":{\"amount\":2.5}}', '{\"CnyPerLot\":{\"amount\":2.5}}', '{\"CnyPerLot\":{\"amount\":2.5}}', null, 'Trading', 0, 'official', null, '2025-05-20T00:00:00+08:00', '2026-05-20T00:00:00+08:00', '2026-10-19T00:00:00+08:00', '2026-10-19T00:00:00+08:00'),
           (2, 2062, 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 8.0, 8.0, '{\"CnyPerLot\":{\"amount\":3.0}}', '{\"CnyPerLot\":{\"amount\":3.0}}', '\"Zero\"', null, 'Trading', 0, 'official', null, '2018-01-02T00:00:00+08:00', '2018-01-16T00:00:00+08:00', '2026-10-19T00:00:00+08:00', '2026-10-19T00:00:00+08:00');",
    )
    .unwrap();
}

#[test]
fn multi_gen_sqlite_migration_preserves_rebuild_provenance_and_exports_v5() {
    use rusqlite::OptionalExtension;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("compacted-legacy.sqlite");
    let export_dir = dir.path().join("exported");
    let conn = connect(&db_path).unwrap();
    seed_legacy_compacted_provenance_db(&conn);

    ensure_schema(&conn).unwrap();

    let fk_bad: Option<String> = conn
        .query_row("pragma foreign_key_check", [], |r| r.get(0))
        .optional()
        .unwrap();
    assert_eq!(fk_bad, None);

    let preserved_from: String = conn
        .query_row(
            "select valid_from from contract_spec_versions where id = 4541",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(preserved_from, "2026-04-09T21:00:00+08:00");

    let provenance_count: i64 = conn
        .query_row(
            "select count(*) from rebuild_spec_provenance_parts",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(provenance_count, 3);

    // Confirm contracts UNIQUE(symbol) was migrated to UNIQUE(symbol, listing_date).
    conn.execute(
        "insert into contracts(id, symbol, listing_date, expiry_date, lot_size, tick_size, first_seen_at, last_seen_at, active)
         values (9001, 'CZCE.SR801', '20270118', '20280114', 10.0, 1.0, '2026-12-10T00:00:00+08:00', '2026-12-10T00:00:00+08:00', 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "insert into contract_spec_versions(id, contract_id, lot_size, tick_size, valid_from, valid_to, source_kind, source_url, first_seen_at, last_seen_at)
         values (9001, 9001, 10.0, 1.0, '2027-01-18T00:00:00+08:00', '2028-01-15T00:00:00+08:00', 'official', 'https://www.czce.com.cn/spec', '2026-12-10T00:00:00+08:00', '2026-12-10T00:00:00+08:00')",
        [],
    )
    .unwrap();
    conn.execute(
        "insert into fee_versions(id, contract_id, rule_hash, buy_margin_percent, sell_margin_percent, open_fee_json, close_yesterday_fee_json, close_today_fee_json, intraday_open_fee_json, trading_status, is_main_contract, source_kind, source_updated_at, valid_from, valid_to, first_seen_at, last_seen_at)
         values (9001, 9001, 'cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc', 9.0, 9.0, '{\"CnyPerLot\":{\"amount\":3.5}}', '{\"CnyPerLot\":{\"amount\":3.5}}', '\"Zero\"', null, 'Trading', 0, 'official', null, '2027-01-18T00:00:00+08:00', '2028-01-15T00:00:00+08:00', '2026-12-10T00:00:00+08:00', '2026-12-10T00:00:00+08:00')",
        [],
    )
    .unwrap();
    conn.execute_batch(
        "insert into fee_version_evidence(contract_id, valid_from, rule_hash, evidence_level, canonical_url, body_sha256, recorded_at)
         values
           (4487, '2025-05-20T00:00:00+08:00', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'official_parameter', 'https://www.dce.com.cn/param', '1111111111111111111111111111111111111111111111111111111111111111', '2026-10-19T00:00:00+08:00'),
           (2062, '2018-01-02T00:00:00+08:00', 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 'official_parameter', 'https://www.czce.com.cn/param', '2222222222222222222222222222222222222222222222222222222222222222', '2026-10-19T00:00:00+08:00'),
           (9001, '2027-01-18T00:00:00+08:00', 'cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc', 'official_parameter', 'https://www.czce.com.cn/param2', '3333333333333333333333333333333333333333333333333333333333333333', '2026-12-10T00:00:00+08:00');",
    )
    .unwrap();
    let dup = conn.execute(
        "insert into contracts(id, symbol, listing_date, expiry_date, lot_size, tick_size, first_seen_at, last_seen_at, active)
         values (9002, 'CZCE.SR801', '20270118', '20280114', 10.0, 1.0, '2026-12-10T00:00:00+08:00', '2026-12-10T00:00:00+08:00', 1)",
        [],
    );
    assert!(dup.is_err());

    drop(conn);
    future_meta_tools::export::export_archive(&db_path, &export_dir).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(export_dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["schema_version"], 5);
    assert!(manifest.get("fee_effective_from").is_none());

    let meta =
        future_meta::FutureMeta::from_encoded_file(export_dir.join("latest.fmeta.zst")).unwrap();
    assert_eq!(meta.diagnostics().contract_count, 3);
    let h_2018 = meta
        .resolve_on(
            "CZCE.SR801",
            future_meta::TradingDate::parse("2018-01-05").unwrap(),
        )
        .unwrap();
    let h_2028 = meta
        .resolve_on(
            "CZCE.SR801",
            future_meta::TradingDate::parse("2027-02-01").unwrap(),
        )
        .unwrap();
    assert_eq!(h_2018.contract_id().get(), 2062);
    assert_eq!(h_2028.contract_id().get(), 9001);
}
