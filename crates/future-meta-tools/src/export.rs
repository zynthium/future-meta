//! Archive and manifest export (Schema 5).

use crate::model::{
    canonicalize_fee_spec, daemon_manifest, exchange_hms_timestamp, parse_fee_spec_json,
    parse_flexible_trading_date, parse_futures_symbol, timestamp_exchange_hms,
    weekday_neighbor_next,
};
use anyhow::{Context, Result, anyhow};
use future_meta::authoring::{Contract, ContractFee, ContractSpec};
use future_meta::{ContractId, FeeArchive, FutureMeta, Timestamp, TradingDate, TradingStatus};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::Path;
use time::OffsetDateTime;

/// Export a validated Schema 5 archive and manifest from the database.
///
/// # Errors
///
/// Returns an error if untrusted versions exist, validation fails, or I/O fails.
pub fn export_archive(db: &Path, out: &Path) -> Result<()> {
    let conn = crate::db::connect_readonly(db)?;
    ensure_only_official_fee_versions(&conn)?;
    crate::db::validate_fee_history_integrity(&conn)?;
    std::fs::create_dir_all(out)?;
    let archive = load_archive(&conn, OffsetDateTime::now_utc())?;
    let bytes = archive.encode()?;
    std::fs::write(out.join("latest.fmeta.zst"), &bytes)?;

    let manifest = daemon_manifest(&archive, &bytes)?;
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}

fn ensure_only_official_fee_versions(conn: &Connection) -> Result<()> {
    let untrusted_versions: i64 = conn.query_row(
        "select count(*) from fee_versions where source_kind <> 'official'",
        [],
        |row| row.get(0),
    )?;
    if untrusted_versions > 0 {
        return Err(anyhow!(
            "refusing to export non-official fee versions: {untrusted_versions} present"
        ));
    }
    Ok(())
}

fn sqlite_boundary_to_v5(raw: &str) -> Result<(TradingDate, Timestamp)> {
    let ts = Timestamp::parse(raw)?;
    let (date, hour, minute, second) = timestamp_exchange_hms(ts)?;
    let td = if (hour, minute, second) == (21, 0, 0) {
        weekday_neighbor_next(date)?
    } else {
        date
    };
    Ok((td, ts))
}

fn convert_interval_end(
    raw_valid_to: Option<&str>,
    is_last_for_contract: bool,
    cap_opt: Option<(TradingDate, TradingDate, Timestamp)>,
) -> Result<(Option<TradingDate>, Option<Timestamp>)> {
    if is_last_for_contract && let Some((_exp, cap_td, cap_inst)) = cap_opt {
        let cap_v4 = format!("{cap_td}T00:00:00+08:00");
        match raw_valid_to {
            None => return Ok((Some(cap_td), Some(cap_inst))),
            Some(vt) if vt == cap_v4 => return Ok((Some(cap_td), Some(cap_inst))),
            Some(_) => {}
        }
    }
    if let Some(vt) = raw_valid_to {
        let (td, ts) = sqlite_boundary_to_v5(vt)?;
        Ok((Some(td), Some(ts)))
    } else {
        Ok((None, None))
    }
}

type RawSpecRow = (f64, f64, String, Option<String>);

#[allow(clippy::too_many_lines)]
fn load_archive(conn: &Connection, generated_at: OffsetDateTime) -> Result<FeeArchive> {
    let mut contracts_stmt = conn.prepare(
        "select id, symbol, listing_date, expiry_date
         from contracts
         order by id",
    )?;
    let raw_contracts = contracts_stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut contracts = Vec::with_capacity(raw_contracts.len());
    let mut cap_by_cid: HashMap<ContractId, Option<(TradingDate, TradingDate, Timestamp)>> =
        HashMap::with_capacity(raw_contracts.len());
    for (raw_id, raw_sym, raw_listing, raw_expiry) in raw_contracts {
        let cid = ContractId::new(u32::try_from(raw_id)?);
        let symbol = parse_futures_symbol(&raw_sym)?;
        let listing_date = raw_listing
            .as_deref()
            .map(parse_flexible_trading_date)
            .transpose()?;
        let expiry_date = raw_expiry
            .as_deref()
            .map(parse_flexible_trading_date)
            .transpose()?;
        let cap_opt = expiry_date
            .map(|e| {
                let next = e
                    .next_day()
                    .ok_or_else(|| anyhow::anyhow!("date boundary out of range"))?;
                let cap_inst = exchange_hms_timestamp(e, 21, 0, 0)?;
                Ok::<_, anyhow::Error>((e, next, cap_inst))
            })
            .transpose()?;
        cap_by_cid.insert(cid, cap_opt);
        contracts.push(
            Contract::builder(cid, symbol)
                .maybe_listing_date(listing_date)
                .maybe_expiry_date(expiry_date)
                .build(),
        );
    }

    let mut spec_stmt = conn.prepare(
        "select contract_id, lot_size, tick_size, valid_from, valid_to
         from contract_spec_versions
         order by contract_id, valid_from, id",
    )?;
    let raw_specs = spec_stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, f64>(1)?,
                row.get::<_, f64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut specs_by_cid: HashMap<ContractId, Vec<RawSpecRow>> = HashMap::new();
    for (raw_cid, lot_size, tick_size, valid_from, valid_to) in raw_specs {
        let cid = ContractId::new(u32::try_from(raw_cid)?);
        specs_by_cid
            .entry(cid)
            .or_default()
            .push((lot_size, tick_size, valid_from, valid_to));
    }
    let mut specs = Vec::new();
    for (cid, list) in specs_by_cid {
        let cap_opt = cap_by_cid.get(&cid).copied().flatten();
        let len = list.len();
        for (idx, (lot_size, tick_size, valid_from, valid_to)) in list.into_iter().enumerate() {
            let (td, eff_from) = sqlite_boundary_to_v5(&valid_from)?;
            let (td_to, eff_to) =
                convert_interval_end(valid_to.as_deref(), idx + 1 == len, cap_opt)?;
            specs.push(
                ContractSpec::builder(cid, td, eff_from)
                    .lot_size(lot_size)
                    .tick_size(tick_size)
                    .maybe_trading_date_to(td_to)
                    .maybe_effective_to(eff_to)
                    .build(),
            );
        }
    }

    let mut fee_stmt = conn.prepare(
        "select contract_id, buy_margin_percent, sell_margin_percent,
                open_fee_json, close_yesterday_fee_json, close_today_fee_json,
                trading_status, valid_from, valid_to, intraday_open_fee_json
         from fee_versions
         order by contract_id, valid_from, id",
    )?;
    let raw_fees = fee_stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<f64>>(1)?,
                row.get::<_, Option<f64>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut fees_by_cid: HashMap<ContractId, Vec<_>> = HashMap::new();
    for item in raw_fees {
        let cid = ContractId::new(u32::try_from(item.0)?);
        fees_by_cid.entry(cid).or_default().push(item);
    }

    let mut fees = Vec::new();
    for (cid, list) in fees_by_cid {
        let cap_opt = cap_by_cid.get(&cid).copied().flatten();
        let len = list.len();
        for (idx, item) in list.into_iter().enumerate() {
            let (
                _,
                buy_margin,
                sell_margin,
                open_json,
                close_yest_json,
                close_today_json,
                status_text,
                valid_from,
                valid_to,
                intraday_json,
            ) = item;
            let (td, eff_from) = sqlite_boundary_to_v5(&valid_from)?;
            let (td_to, eff_to) =
                convert_interval_end(valid_to.as_deref(), idx + 1 == len, cap_opt)?;
            let buy_margin_percent = buy_margin.map(|v| if v == 0.0 { 0.0 } else { v });
            let sell_margin_percent = sell_margin.map(|v| if v == 0.0 { 0.0 } else { v });
            fees.push(
                ContractFee::builder(cid, td, eff_from)
                    .maybe_buy_margin_percent(buy_margin_percent)
                    .maybe_sell_margin_percent(sell_margin_percent)
                    .open_fee(canonicalize_fee_spec(&parse_fee_spec_json(&open_json)?)?)
                    .close_yesterday_fee(canonicalize_fee_spec(&parse_fee_spec_json(
                        &close_yest_json,
                    )?)?)
                    .close_today_fee(canonicalize_fee_spec(&parse_fee_spec_json(
                        &close_today_json,
                    )?)?)
                    .maybe_intraday_open_fee(
                        intraday_json
                            .as_deref()
                            .map(|raw| canonicalize_fee_spec(&parse_fee_spec_json(raw)?))
                            .transpose()?,
                    )
                    .trading_status(parse_status_str(&status_text)?)
                    .maybe_trading_date_to(td_to)
                    .maybe_effective_to(eff_to)
                    .build(),
            );
        }
    }

    let generated_nanos = i64::try_from(generated_at.unix_timestamp_nanos())
        .context("generated_at nanoseconds out of range")?;
    let gen_ts = Timestamp::from_unix_nanos(generated_nanos);
    let min_fee_td = fees
        .iter()
        .map(|f| f.trading_date)
        .min()
        .context("cannot export archive with zero fee versions")?;
    let max_fee_td = fees
        .iter()
        .map(|f| f.trading_date)
        .max()
        .context("cannot export archive with zero fee versions")?;
    let mut hs_inst = exchange_hms_timestamp(min_fee_td, 0, 0, 0)?;
    for f in &fees {
        if f.trading_date == min_fee_td && f.effective_from < hs_inst {
            hs_inst = f.effective_from;
        }
    }
    for s in &specs {
        if s.trading_date == min_fee_td && s.effective_from < hs_inst {
            hs_inst = s.effective_from;
        }
    }

    let mut archive = FeeArchive::builder(gen_ts, min_fee_td, max_fee_td, hs_inst)
        .contracts(contracts)
        .specs(specs)
        .fees(fees)
        .build();
    archive.canonicalize();
    archive.validate()?;
    FutureMeta::from_archive(archive.clone())?;
    Ok(archive)
}

fn parse_status_str(text: &str) -> Result<TradingStatus> {
    match text {
        "Trading" => Ok(TradingStatus::Trading),
        "NotTrading" => Ok(TradingStatus::NotTrading),
        "Unknown" => Ok(TradingStatus::Unknown),
        other => Err(anyhow!("unknown trading status: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::sqlite_boundary_to_v5;
    use future_meta::TradingDate;

    #[test]
    fn sqlite_2100_boundary_maps_to_next_weekday_trading_date() {
        let (td, ts) = sqlite_boundary_to_v5("2026-10-30T21:00:00+08:00").unwrap();
        assert_eq!(td, TradingDate::parse("2026-11-02").unwrap());
        assert_eq!(ts.to_string(), "2026-10-30T21:00:00+08:00");
        let (td_mid, _) = sqlite_boundary_to_v5("2026-10-30T00:00:00+08:00").unwrap();
        assert_eq!(td_mid, TradingDate::parse("2026-10-30").unwrap());
    }
}
