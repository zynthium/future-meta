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
    let contract = meta.contract(handle)?;
    let fee = meta.fee_on(handle, trading_date)?;
    let spec = meta.spec_on(handle, trading_date)?;

    println!(
        "contracts={} symbol={} date={} contract_id={} lot_size={} tick_size={} open_fee={:?} close_today_fee={:?} buy_margin={:?} last_fee_change_date={}",
        meta.contracts().len(),
        contract.symbol,
        trading_date,
        contract.id,
        spec.lot_size,
        spec.tick_size,
        fee.open_fee,
        fee.close_today_fee,
        fee.buy_margin_rate,
        meta.last_fee_change_date(),
    );

    Ok(())
}
