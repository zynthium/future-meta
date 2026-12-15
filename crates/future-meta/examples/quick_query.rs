use future_meta::prelude::*;

fn main() -> Result<(), FutureMetaError> {
    let mut args = std::env::args().skip(1);
    let symbol = args.next().unwrap_or_else(|| "SHFE.cu2701".to_owned());
    let trading_date_raw = args.next().unwrap_or_else(|| "2026-10-30".to_owned());
    let trading_date = TradingDate::parse(&trading_date_raw)?;

    let meta = load_default()?;
    let state = meta.get_on(symbol.as_str(), trading_date)?;
    let prepared = state.prepare()?;
    let ref_price = 80_000.0;
    let lots = 1.0;
    println!(
        "{} ({}): open fee @ {ref_price} x {lots} lot = {}",
        state.symbol,
        trading_date,
        prepared.open_amount(ref_price, lots)
    );
    Ok(())
}
