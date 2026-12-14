//! `SQLite` schema and version maintenance.

use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use url::Url;

/// Minimal persisted history counts for inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryCounts {
    pub contracts: i64,
    pub fee_versions: i64,
}

/// Open a writable history database.
///
/// # Errors
/// Returns an error when the database cannot be opened.
pub fn connect(path: &Path) -> Result<Connection> {
    if let Some(parent) = non_empty_parent(path) {
        std::fs::create_dir_all(parent)?;
    }

    let conn = Connection::open(path)?;
    conn.execute_batch("pragma foreign_keys = on;")?;
    Ok(conn)
}

/// Open an existing daemon history database without permitting mutations.
///
/// # Errors
///
/// Returns an error when the database cannot be opened or configured.
pub fn connect_readonly(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute_batch("pragma foreign_keys = on;")?;
    Ok(conn)
}

/// Validate fee-history invariants required for a publishable archive.
///
/// # Errors
///
/// Returns an error when fee evidence cannot be linked to a fee version, an
/// observation timestamp is reversed, or persisted intervals overlap.
pub fn validate_fee_history_integrity(conn: &Connection) -> Result<()> {
    let orphan_evidence: i64 = conn.query_row(
        "select count(*)
         from fee_version_evidence evidence
         where not exists (
           select 1 from fee_versions version
           where version.contract_id = evidence.contract_id
             and version.valid_from = evidence.valid_from
             and version.rule_hash = evidence.rule_hash
         )",
        [],
        |row| row.get(0),
    )?;
    if orphan_evidence > 0 {
        return Err(anyhow!("orphan fee-version evidence: {orphan_evidence}"));
    }

    let missing_evidence: i64 = conn.query_row(
        "select count(*) from fee_versions version
         where not exists (
           select 1 from fee_version_evidence evidence
           where evidence.contract_id = version.contract_id
             and evidence.valid_from = version.valid_from
             and evidence.rule_hash = version.rule_hash
         )",
        [],
        |row| row.get(0),
    )?;
    if missing_evidence > 0 {
        return Err(anyhow!(
            "fee versions missing official evidence: {missing_evidence}"
        ));
    }

    let mut intervals = collect_fee_history_intervals(conn)?;

    if intervals.reverse_observations > 0 {
        return Err(anyhow!(
            "reverse fee observation times: {}",
            intervals.reverse_observations
        ));
    }

    if intervals.prelisting_versions > 0 {
        return Err(anyhow!(
            "fee versions before contract listing: {}",
            intervals.prelisting_versions
        ));
    }
    if intervals.invalid_intervals > 0 {
        return Err(anyhow!(
            "invalid fee intervals: {}",
            intervals.invalid_intervals
        ));
    }

    let mut open_before_later = 0usize;
    let mut overlaps = 0usize;
    for contract_intervals in intervals.by_contract.values_mut() {
        contract_intervals.sort_unstable_by_key(|(valid_from, _)| *valid_from);
        for pair in contract_intervals.windows(2) {
            let (_, earlier_to) = &pair[0];
            let (later_from, _) = &pair[1];
            match earlier_to {
                None => open_before_later += 1,
                Some(valid_to) if *valid_to > *later_from => overlaps += 1,
                Some(_) => {}
            }
        }
    }
    if open_before_later > 0 {
        return Err(anyhow!(
            "open fee intervals before later versions: {open_before_later}"
        ));
    }
    if overlaps > 0 {
        return Err(anyhow!("overlapping fee intervals: {overlaps}"));
    }

    Ok(())
}

#[derive(Default)]
struct FeeHistoryIntervals {
    by_contract: BTreeMap<i64, Vec<(OffsetDateTime, Option<OffsetDateTime>)>>,
    reverse_observations: usize,
    prelisting_versions: usize,
    invalid_intervals: usize,
}

fn collect_fee_history_intervals(conn: &Connection) -> Result<FeeHistoryIntervals> {
    let mut intervals = FeeHistoryIntervals::default();
    let mut statement = conn.prepare(
        "select version.contract_id, version.valid_from, version.valid_to,
                version.first_seen_at, version.last_seen_at, contract.listing_date
         from fee_versions version
         join contracts contract on contract.id = version.contract_id",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let contract_id: i64 = row.get(0)?;
        let valid_from: String = row.get(1)?;
        let valid_from_at = parse_timestamp("fee valid_from", &valid_from)?;
        let valid_to: Option<String> = row.get(2)?;
        let valid_to_at = valid_to
            .as_deref()
            .map(|value| parse_timestamp("fee valid_to", value))
            .transpose()?;
        let first_seen_at: String = row.get(3)?;
        let first_seen_at = parse_timestamp("fee first_seen_at", &first_seen_at)?;
        let last_seen_at: String = row.get(4)?;
        let last_seen_at = parse_timestamp("fee last_seen_at", &last_seen_at)?;
        let listing_date: Option<String> = row.get(5)?;

        if first_seen_at > last_seen_at {
            intervals.reverse_observations += 1;
        }
        if valid_to_at.is_some_and(|valid_to| valid_to <= valid_from_at) {
            intervals.invalid_intervals += 1;
        }
        if listing_date
            .as_deref()
            .map(contract_listing_day_start)
            .transpose()?
            .is_some_and(|listing_at| valid_from_at < listing_at)
        {
            intervals.prelisting_versions += 1;
        }
        intervals
            .by_contract
            .entry(contract_id)
            .or_default()
            .push((valid_from_at, valid_to_at));
    }
    Ok(intervals)
}

/// Ensure the daemon history schema exists.
///
/// # Errors
///
/// Returns an error when `SQLite` schema creation fails.
#[allow(clippy::too_many_lines)]
pub fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        pragma foreign_keys = on;

        create table if not exists contracts(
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
          source_kind text not null check(source_kind in ('9qihuo', 'jin10', 'v11_baseline', 'official')),
          source_url text,
          first_seen_at text not null,
          last_seen_at text not null,
          foreign key(contract_id) references contracts(id)
        );
        create unique index if not exists idx_contract_spec_versions_open_contract
          on contract_spec_versions(contract_id)
          where valid_to is null;
        create unique index if not exists idx_contract_spec_versions_contract_valid_from
          on contract_spec_versions(contract_id, valid_from);

        create table if not exists fee_versions(
          id integer primary key,
          contract_id integer not null,
          rule_hash text not null check(length(rule_hash) > 0),
          buy_margin_rate real,
          sell_margin_rate real,
          open_fee_json text not null check(json_valid(open_fee_json)),
          close_yesterday_fee_json text not null check(json_valid(close_yesterday_fee_json)),
          close_today_fee_json text not null check(json_valid(close_today_fee_json)),
          trading_status text not null check(trading_status in ('Trading', 'NotTrading', 'Unknown')),
          is_main_contract integer not null check(is_main_contract in (0, 1)),
          source_kind text not null default '9qihuo' check(source_kind in ('9qihuo', 'jin10', 'v11_baseline', 'official')),
          source_updated_at text,
          valid_from text not null,
          valid_to text check(valid_to is null or julianday(valid_to) > julianday(valid_from)),
          first_seen_at text not null,
          last_seen_at text not null,
          foreign key(contract_id) references contracts(id)
        );

        create unique index if not exists idx_fee_versions_open_contract
          on fee_versions(contract_id)
          where valid_to is null;
        create unique index if not exists idx_fee_versions_contract_valid_from
          on fee_versions(contract_id, valid_from);

        create table if not exists fee_version_evidence(
          contract_id integer not null,
          valid_from text not null,
          rule_hash text not null,
          evidence_level text not null
            check(evidence_level in ('paired_official', 'official_parameter')),
          canonical_url text not null,
          body_sha256 text not null check(length(body_sha256) = 64),
          recorded_at text not null,
          primary key(contract_id, valid_from, rule_hash, canonical_url, body_sha256),
          foreign key(contract_id) references contracts(id)
        ) without rowid;
        create table if not exists contract_spec_evidence(
            contract_id integer not null,
            valid_from text not null,
            canonical_url text not null,
            body_sha256 text not null check(length(body_sha256) = 64),
            recorded_at text not null,
            primary key(contract_id, valid_from, canonical_url, body_sha256),
            foreign key(contract_id) references contracts(id)
        ) without rowid;
        create table if not exists contract_lifecycle_evidence(
            contract_id integer not null,
            listing_date text not null,
            expiry_date text not null,
            canonical_url text not null,
            body_sha256 text not null check(length(body_sha256) = 64),
            recorded_at text not null,
            primary key(contract_id, canonical_url, body_sha256),
            foreign key(contract_id) references contracts(id)
        ) without rowid;
        ",
    )?;

    migrate_contracts_table_for_multi_gen(conn)?;
    conn.execute_batch(
        "create unique index if not exists idx_contracts_symbol_listing
           on contracts(symbol, listing_date)
           where listing_date is not null;
         drop index if exists idx_fee_versions_contract;",
    )?;

    ensure_fee_version_source_kind_column(conn)?;
    if !conn.query_row("select exists(select 1 from pragma_table_info('contract_lifecycle_evidence') where name='provenance_kind')", [], |row| row.get::<_, bool>(0))? {
        conn.execute("alter table contract_lifecycle_evidence add column provenance_kind text not null default 'official'", [])?;
    }

    if !conn
        .prepare("pragma table_info(fee_versions)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|name| name == "intraday_open_fee_json")
    {
        conn.execute("alter table fee_versions add column intraday_open_fee_json text check(intraday_open_fee_json is null or json_valid(intraday_open_fee_json))", [])?;
    }

    Ok(())
}

fn migrate_contracts_table_for_multi_gen(conn: &Connection) -> Result<()> {
    let contracts_sql: Option<String> = conn
        .query_row(
            "select sql from sqlite_master where type='table' and name='contracts'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let needs_rebuild = contracts_sql.as_deref().is_some_and(|sql| {
        let lower = sql.to_ascii_lowercase();
        lower.contains("symbol text not null unique") || lower.contains("unique(symbol)")
    });
    if !needs_rebuild {
        return Ok(());
    }

    conn.execute_batch("pragma foreign_keys = off;")?;
    let migrate_result = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "create table contracts_v5(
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
             insert into contracts_v5(
               id, symbol, listing_date, expiry_date, lot_size, tick_size,
               first_seen_at, last_seen_at, active
             )
             select id, symbol, listing_date, expiry_date, lot_size, tick_size,
                    first_seen_at, last_seen_at, active
             from contracts;
             drop table contracts;
             alter table contracts_v5 rename to contracts;
             create unique index if not exists idx_contracts_symbol_listing
               on contracts(symbol, listing_date)
               where listing_date is not null;",
        )?;
        tx.commit()?;
        Ok(())
    })();
    conn.execute_batch("pragma foreign_keys = on;")?;
    migrate_result?;

    if let Some(bad_table) = conn
        .query_row("pragma foreign_key_check", [], |r| r.get::<_, String>(0))
        .optional()?
    {
        return Err(anyhow!(
            "foreign key violation after contracts multi-gen migration in table `{bad_table}`"
        ));
    }
    Ok(())
}

fn ensure_fee_version_source_kind_column(conn: &Connection) -> Result<()> {
    let exists = conn
        .query_row(
            "select 1 from pragma_table_info('fee_versions') where name = 'source_kind'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        conn.execute(
            "alter table fee_versions
             add column source_kind text not null default '9qihuo'",
            [],
        )?;
    }
    let definition = conn.query_row(
        "select sql from sqlite_master where type = 'table' and name = 'fee_versions'",
        [],
        |row| row.get::<_, String>(0),
    )?;
    if !definition.contains("'official'") {
        conn.execute_batch(
            "
            begin;
            drop index if exists idx_fee_versions_open_contract;
            drop index if exists idx_fee_versions_contract_valid_from;
            create table fee_versions_with_official_source(
              id integer primary key,
              contract_id integer not null,
              rule_hash text not null check(length(rule_hash) > 0),
              buy_margin_rate real,
              sell_margin_rate real,
              open_fee_json text not null check(json_valid(open_fee_json)),
              close_yesterday_fee_json text not null check(json_valid(close_yesterday_fee_json)),
              close_today_fee_json text not null check(json_valid(close_today_fee_json)),
              trading_status text not null check(trading_status in ('Trading', 'NotTrading', 'Unknown')),
              is_main_contract integer not null check(is_main_contract in (0, 1)),
              source_kind text not null default '9qihuo' check(source_kind in ('9qihuo', 'jin10', 'v11_baseline', 'official')),
              source_updated_at text,
              valid_from text not null,
              valid_to text check(valid_to is null or julianday(valid_to) > julianday(valid_from)),
              first_seen_at text not null,
              last_seen_at text not null,
              foreign key(contract_id) references contracts(id)
            );
            insert into fee_versions_with_official_source
              select id, contract_id, rule_hash, buy_margin_rate, sell_margin_rate,
                     open_fee_json, close_yesterday_fee_json, close_today_fee_json,
                     trading_status, is_main_contract, source_kind, source_updated_at,
                     valid_from, valid_to, first_seen_at, last_seen_at
              from fee_versions;
            drop table fee_versions;
            alter table fee_versions_with_official_source rename to fee_versions;
            create unique index idx_fee_versions_open_contract
              on fee_versions(contract_id) where valid_to is null;
            create unique index idx_fee_versions_contract_valid_from
              on fee_versions(contract_id, valid_from);
            commit;
            ",
        )?;
    }
    Ok(())
}

/// Return current history table counts.
///
/// # Errors
///
/// Returns an error when schema creation or count queries fail.
pub fn history_counts(conn: &Connection) -> Result<HistoryCounts> {
    ensure_schema(conn)?;
    let contracts = conn.query_row("select count(*) from contracts", [], |row| row.get(0))?;
    let fee_versions = conn.query_row("select count(*) from fee_versions", [], |row| row.get(0))?;
    Ok(HistoryCounts {
        contracts,
        fee_versions,
    })
}

/// Inspect database contents.
///
/// # Errors
///
/// Returns an error if inspection fails.
pub fn inspect(db: &Path) -> Result<()> {
    let conn = connect(db)?;
    let counts = history_counts(&conn)?;
    println!(
        "contracts={} fee_versions={}",
        counts.contracts, counts.fee_versions
    );
    Ok(())
}

fn official_domain_for_exchange(exchange: &str) -> Result<&'static str> {
    match exchange {
        "SHFE" => Ok("shfe.com.cn"),
        "INE" => Ok("ine.cn"),
        "DCE" => Ok("dce.com.cn"),
        "CZCE" => Ok("czce.com.cn"),
        "CFFEX" => Ok("cffex.com.cn"),
        "GFEX" => Ok("gfex.com.cn"),
        _ => Err(anyhow!("unsupported exchange {exchange}")),
    }
}

pub(crate) fn validate_official_canonical_url(exchange: &str, value: &str) -> Result<()> {
    validate_canonical_url(value, official_domain_for_exchange(exchange)?)
}

fn validate_canonical_url(value: &str, allowed_domain: &str) -> Result<()> {
    let url = Url::parse(value)?;
    // Some exchanges retain historical originals only on HTTP. Preserve their
    // canonical URL rather than inventing an HTTPS variant that cannot be
    // authenticated or retrieved.
    let allows_http = matches!(
        allowed_domain,
        "cffex.com.cn" | "dce.com.cn" | "gfex.com.cn"
    );
    if (url.scheme() != "https" && !(allows_http && url.scheme() == "http"))
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        bail!(
            "evidence URL must be an absolute HTTPS URL without credentials, except for CFFEX/DCE/GFEX HTTP originals"
        );
    }
    let Some(host) = url.host_str() else {
        bail!("official evidence URL has no host");
    };
    let host = host.to_ascii_lowercase();
    if host != allowed_domain && host != format!("www.{allowed_domain}") {
        bail!("official evidence URL must use the {allowed_domain} primary domain");
    }
    Ok(())
}

fn non_empty_parent(path: &Path) -> Option<PathBuf> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

fn contract_listing_day_start(value: &str) -> Result<OffsetDateTime> {
    let value = value.trim();
    let rfc3339 = if value.len() == 8 && value.bytes().all(|byte| byte.is_ascii_digit()) {
        format!(
            "{}-{}-{}T00:00:00+08:00",
            &value[..4],
            &value[4..6],
            &value[6..]
        )
    } else {
        format!("{value}T00:00:00+08:00")
    };
    Ok(exchange_day_start(parse_timestamp(
        "listing_date",
        &rfc3339,
    )?))
}

fn exchange_day_start(at: OffsetDateTime) -> OffsetDateTime {
    at.to_offset(exchange_offset())
        .date()
        .midnight()
        .assume_offset(exchange_offset())
}

fn exchange_offset() -> UtcOffset {
    UtcOffset::from_hms(8, 0, 0).expect("valid exchange offset")
}

fn parse_timestamp(field: &str, value: &str) -> Result<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|err| anyhow!("invalid {field} timestamp {value}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::validate_official_canonical_url;

    #[test]
    fn canonical_url_rejects_explicit_non_default_port() {
        assert!(
            validate_official_canonical_url("SHFE", "https://www.shfe.com.cn:8443/doc").is_err()
        );
        assert!(validate_official_canonical_url("DCE", "https://www.dce.com.cn:8443/doc").is_err());
        assert!(
            validate_official_canonical_url("GFEX", "http://www.gfex.com.cn:8080/doc").is_err()
        );
    }

    #[test]
    fn canonical_url_accepts_default_port() {
        assert!(validate_official_canonical_url("SHFE", "https://www.shfe.com.cn/doc").is_ok());
        assert!(validate_official_canonical_url("SHFE", "https://www.shfe.com.cn:443/doc").is_ok());
        assert!(validate_official_canonical_url("CFFEX", "http://www.cffex.com.cn:80/doc").is_ok());
    }
}
