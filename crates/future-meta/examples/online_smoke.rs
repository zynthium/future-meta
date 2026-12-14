use std::path::PathBuf;

use future_meta::{DownloadConfig, TradingDate, load};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let symbol = args.next().unwrap_or_else(|| "SHFE.cu2701".to_owned());
    let trading_date_raw = args.next().unwrap_or_else(|| "2026-12-10".to_owned());
    let manifest_url = args.next();
    let cache_dir = args.next().map_or_else(
        || std::env::temp_dir().join("future-meta-online-smoke"),
        PathBuf::from,
    );

    let trading_date = TradingDate::parse(&trading_date_raw)?;
    let mut config = DownloadConfig::default().with_cache_dir(cache_dir);
    if let Some(url) = manifest_url {
        config = config.with_manifest_url(url);
    }

    let meta = load(config)?;
    let handle = meta.resolve_on(&symbol, trading_date)?;
    let fee = meta.get_on(handle, trading_date)?;

    println!(
        "contracts={} symbol={} date={} contract_id={} lot_size={} tick_size={} open_fee={:?} close_today_fee={:?} buy_margin={:?} last_fee_change_date={}",
        meta.diagnostics().contract_count,
        fee.symbol,
        trading_date,
        fee.contract_id,
        fee.lot_size,
        fee.tick_size,
        fee.open_fee,
        fee.close_today_fee,
        fee.buy_margin_percent,
        meta.last_fee_change_date(),
    );

    Ok(())
}
