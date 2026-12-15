use std::collections::HashSet;
use std::env;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use future_meta::{
    ContractHandle, ContractSymbol, FeeArchive, FutureMeta, ProductSymbol, Timestamp, TradingDate,
};

const DEFAULT_ARCHIVE_PATH: &str = "public/latest.fmeta.zst";
const DEFAULT_QUERY_ITERS: usize = 1_000_000;
const DEFAULT_LOAD_ITERS: usize = 100;

struct Config {
    archive_path: PathBuf,
    query_iters: usize,
    load_iters: usize,
}

impl Config {
    fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        let mut args = env::args().skip(1);
        let archive_path = args
            .next()
            .map_or_else(|| PathBuf::from(DEFAULT_ARCHIVE_PATH), PathBuf::from);
        let query_iters = args
            .next()
            .map(|v| v.parse())
            .transpose()?
            .unwrap_or(DEFAULT_QUERY_ITERS);
        let load_iters = args
            .next()
            .map(|v| v.parse())
            .transpose()?
            .unwrap_or(DEFAULT_LOAD_ITERS);
        Ok(Self {
            archive_path,
            query_iters,
            load_iters,
        })
    }
}

struct BenchmarkData<'a> {
    meta: &'a FutureMeta,
    contract_symbols: &'a [ContractSymbol],
    contract_handles: &'a [ContractHandle],
    products: &'a [ProductSymbol],
    anchor_date: TradingDate,
    anchor_instant: Timestamp,
    cursor_handle: ContractHandle,
    config: &'a Config,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    let bytes = std::fs::read(&config.archive_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            format!(
                "archive not found at {}: obtain latest.fmeta.zst via load_default() \
                 (see the quick_query example; the verified copy is cached as \
                 <cache-dir>/<sha256>.fmeta.zst) or from the data-* Release \
                 indexed by https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json, \
                 then pass its path as the first argument",
                config.archive_path.display()
            )
            .into()
        } else {
            Box::<dyn std::error::Error>::from(err)
        }
    })?;
    let archive = FeeArchive::decode(&bytes)?;

    println!("archive_path={}", config.archive_path.display());
    println!("compressed_bytes={}", bytes.len());
    println!("contracts={}", archive.contracts.len());
    println!("specs={}", archive.specs.len());
    println!("fees={}", archive.fees.len());
    println!("history_start={}", archive.history_start);
    println!("last_fee_change_date={}", archive.last_fee_change_date);
    println!("history_start_instant={}", archive.history_start_instant);
    println!("query_iters={}", config.query_iters);
    println!("load_iters={}", config.load_iters);

    let decode_dur = measure_decode(&bytes, config.load_iters)?;
    print_measurement("FeeArchive::decode", config.load_iters, decode_dur);

    let index_dur = measure_index_build(&archive, config.load_iters)?;
    print_measurement("FutureMeta::from_archive", config.load_iters, index_dur);

    let e2e_dur = measure_encoded_load(&bytes, config.load_iters)?;
    print_measurement("FutureMeta::from_encoded_bytes", config.load_iters, e2e_dur);

    let anchor_date = archive.last_fee_change_date;
    let anchor_instant = Timestamp::from_unix_secs(anchor_instant_secs(&archive, anchor_date)?)?;
    let meta = FutureMeta::from_archive(archive)?;

    let clone_dur = measure_clone(&meta, config.query_iters);
    print_measurement("FutureMeta::clone", config.query_iters, clone_dur);

    let mut active_symbols = Vec::new();
    let mut active_handles = Vec::new();
    let mut seen_products = HashSet::new();
    let mut products = Vec::new();
    let mut cursor_handle: Option<ContractHandle> = None;

    for c in &meta.all_on(anchor_date)? {
        let Ok(h) = meta.resolve_on(c.symbol.as_str(), anchor_date) else {
            continue;
        };
        if meta.get_on(h, anchor_date).is_err() {
            continue;
        }
        if cursor_handle.is_none()
            && c.expiry_date.is_none()
            && meta
                .get_on(h, anchor_date)
                .and_then(|s| s.prepare())
                .map(|_| ())
                .is_ok()
        {
            cursor_handle = Some(h);
        }
        active_symbols.push(c.symbol.clone());
        active_handles.push(h);
        let prod = c.symbol.product();
        if seen_products.insert(prod.clone()) {
            products.push(prod);
        }
    }

    if active_handles.is_empty() {
        return Err("archive has no active fee contracts on last_fee_change_date".into());
    }
    let cursor_handle = match cursor_handle {
        Some(h) => h,
        None => active_handles
            .iter()
            .copied()
            .find(|&h| {
                meta.get_on(h, anchor_date)
                    .and_then(|s| s.prepare())
                    .map(|_| ())
                    .is_ok()
            })
            .ok_or("archive has no preparable active contract")?,
    };

    println!("active_contract_samples={}", active_handles.len());
    println!("active_product_samples={}", products.len());

    let data = BenchmarkData {
        meta: &meta,
        contract_symbols: &active_symbols,
        contract_handles: &active_handles,
        products: &products,
        anchor_date,
        anchor_instant,
        cursor_handle,
        config: &config,
    };
    run_prepared_and_cursor_benchmarks(&data)?;
    run_query_benchmarks(&data);
    Ok(())
}

fn anchor_instant_secs(
    archive: &FeeArchive,
    date: TradingDate,
) -> Result<i64, Box<dyn std::error::Error>> {
    let max_eff = archive
        .fees
        .iter()
        .filter(|f| f.trading_date == date)
        .map(|f| f.effective_from.unix_secs())
        .max()
        .ok_or("no fee record on last_fee_change_date")?;
    Ok(max_eff + 12 * 3600)
}

fn run_prepared_and_cursor_benchmarks(
    data: &BenchmarkData<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    let prepare_all_dur = measure_prepare_fees(
        data.meta,
        data.contract_handles,
        data.anchor_date,
        data.config.load_iters,
    )?;
    print_measurement(
        "ContractState::prepare(all_active)",
        data.config.load_iters,
        prepare_all_dur,
    );

    let single = [data.cursor_handle];
    let cur_create_dur = measure_cursors_create(
        data.meta,
        &single,
        data.anchor_instant,
        data.config.load_iters,
    )?;
    print_measurement(
        "FutureMeta::cursors(1)",
        data.config.load_iters,
        cur_create_dur,
    );

    let fast_dur = measure_cursor_fast_path(
        data.meta,
        data.cursor_handle,
        data.anchor_instant,
        data.config.query_iters,
    )?;
    print_measurement(
        "Cursors::advance_and_get(fast_path)",
        data.config.query_iters,
        fast_dur,
    );
    Ok(())
}

fn run_query_benchmarks(data: &BenchmarkData<'_>) {
    let fee_by_sym_dur = measure_loop(data.config.query_iters, |i| {
        let sym = &data.contract_symbols[i % data.contract_symbols.len()];
        let f = data
            .meta
            .get_on(sym, data.anchor_date)
            .expect("active symbol has fee");
        black_box(f.buy_margin_percent);
    });
    print_measurement(
        "FutureMeta::get_on(symbol)",
        data.config.query_iters,
        fee_by_sym_dur,
    );

    let fee_on_handle_dur = measure_loop(data.config.query_iters, |i| {
        let h = data.contract_handles[i % data.contract_handles.len()];
        let f = data
            .meta
            .get_on(h, data.anchor_date)
            .expect("active handle has fee");
        black_box(f.buy_margin_percent);
    });
    print_measurement(
        "FutureMeta::get_on(handle)",
        data.config.query_iters,
        fee_on_handle_dur,
    );

    let state_at_dur = measure_loop(data.config.query_iters, |i| {
        let h = data.contract_handles[i % data.contract_handles.len()];
        let s = data
            .meta
            .get_at(h, data.anchor_instant)
            .expect("active handle has state at instant");
        black_box(s.lot_size);
    });
    print_measurement(
        "FutureMeta::get_at(handle)",
        data.config.query_iters,
        state_at_dur,
    );

    let prod_dur = measure_loop(data.config.query_iters, |i| {
        let p = &data.products[i % data.products.len()];
        let count = data
            .meta
            .product_on(p, data.anchor_date)
            .map(IntoIterator::into_iter)
            .expect("known product")
            .count();
        black_box(count);
    });
    print_measurement("FutureMeta::product_on", data.config.query_iters, prod_dur);
}

fn measure_loop(iterations: usize, mut f: impl FnMut(usize)) -> Duration {
    let start = Instant::now();
    for i in 0..iterations {
        f(i);
    }
    start.elapsed()
}

fn measure_clone(meta: &FutureMeta, iterations: usize) -> Duration {
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(meta.clone());
    }
    start.elapsed()
}

fn measure_decode(bytes: &[u8], iterations: usize) -> Result<Duration, Box<dyn std::error::Error>> {
    let start = Instant::now();
    for _ in 0..iterations {
        let archive = FeeArchive::decode(bytes)?;
        black_box(archive.contracts.len());
    }
    Ok(start.elapsed())
}

fn measure_index_build(
    archive: &FeeArchive,
    iterations: usize,
) -> Result<Duration, Box<dyn std::error::Error>> {
    let mut elapsed = Duration::ZERO;
    for _ in 0..iterations {
        let cloned = archive.clone();
        let start = Instant::now();
        let meta = FutureMeta::from_archive(cloned)?;
        elapsed += start.elapsed();
        black_box(meta.diagnostics().contract_count);
    }
    Ok(elapsed)
}

fn measure_encoded_load(
    bytes: &[u8],
    iterations: usize,
) -> Result<Duration, Box<dyn std::error::Error>> {
    let start = Instant::now();
    for _ in 0..iterations {
        let meta = FutureMeta::from_encoded_bytes(bytes)?;
        black_box(meta.diagnostics().contract_count);
    }
    Ok(start.elapsed())
}

fn measure_prepare_fees(
    meta: &FutureMeta,
    handles: &[ContractHandle],
    date: TradingDate,
    iterations: usize,
) -> Result<Duration, Box<dyn std::error::Error>> {
    let start = Instant::now();
    for _ in 0..iterations {
        let prepared = handles
            .iter()
            .copied()
            .map(|h| meta.get_on(h, date).and_then(|s| s.prepare()))
            .collect::<Result<Vec<_>, _>>()?;
        black_box(prepared.len());
    }
    Ok(start.elapsed())
}

fn measure_cursors_create(
    meta: &FutureMeta,
    handles: &[ContractHandle],
    start_ts: Timestamp,
    iterations: usize,
) -> Result<Duration, Box<dyn std::error::Error>> {
    let start = Instant::now();
    for _ in 0..iterations {
        let cursors = meta.cursors(handles.iter().copied(), start_ts)?;
        black_box(cursors.len());
    }
    Ok(start.elapsed())
}

fn measure_cursor_fast_path(
    meta: &FutureMeta,
    handle: ContractHandle,
    start_ts: Timestamp,
    iterations: usize,
) -> Result<Duration, Box<dyn std::error::Error>> {
    let mut cursors = meta.cursors([handle], start_ts)?;
    let mut cur_ns = start_ts.unix_nanos();
    let start = Instant::now();
    for _ in 0..iterations {
        cur_ns += 1_000;
        let fee = cursors.advance_and_get(0, Timestamp::from_unix_nanos(cur_ns))?;
        black_box(fee.open_amount(70_000.0, 1.0));
    }
    Ok(start.elapsed())
}

fn print_measurement(name: &str, iterations: usize, elapsed: Duration) {
    let total_ns = elapsed.as_nanos();
    let avg_ns = if iterations == 0 {
        0
    } else {
        total_ns / iterations as u128
    };
    let ops_per_sec = if elapsed.is_zero() {
        0
    } else {
        iterations as u128 * 1_000_000_000 / elapsed.as_nanos()
    };
    println!(
        "{name}: total_ms={:.3} avg_ns={} ops_per_sec={}",
        elapsed.as_secs_f64() * 1_000.0,
        avg_ns,
        ops_per_sec
    );
}
