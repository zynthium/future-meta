use future_meta::prelude::*;

fn main() -> Result<(), FutureMetaError> {
    let meta = load_default()?;
    let state = meta.get_on("SHFE.cu2701", TradingDate::parse("2026-10-30")?)?;
    let prepared = state.prepare()?;
    println!(
        "{}: open fee = {}",
        state.symbol,
        prepared.open_amount(80_000.0, 1.0)
    );
    Ok(())
}
