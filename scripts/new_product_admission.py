"""Stage new-product rules privately; checkpoint publication remains all-or-nothing."""

import copy
import hashlib
import json
import math
import re
from datetime import date

from collect_contract_specs import symbol_parts
from new_product_discovery import discover, listing_date, same_exchange

FIELDS = {"exchange", "product", "launch_date", "launch_symbols", "delivery_months", "lot_size", "tick_size",
          "expiry_rule", "sources", "entrypoints", "latest_listing_source", "binding_sha256", "contract_publication"}


def binding(bundle):
    return hashlib.sha256(json.dumps(
        {k: v for k, v in bundle.items() if k != "binding_sha256"},
        sort_keys=True, ensure_ascii=False, separators=(",", ":")
    ).encode()).hexdigest()


def validate(key, bundle, through):
    if not isinstance(bundle, dict) or set(bundle) - FIELDS:
        raise ValueError("Unexpected new-product checkpoint fields")
    exchange, product = bundle["exchange"], bundle["product"]
    if key != f"{exchange}.{product}" or bundle.get("binding_sha256") != binding(bundle):
        raise ValueError("New-product checkpoint binding mismatch")
    if date.fromisoformat(bundle["launch_date"]) > date.fromisoformat(through):
        raise ValueError("New-product checkpoint is ahead of baseline")
    for field in ("lot_size", "tick_size"):
        value = bundle[field]
        if isinstance(value, bool) or not isinstance(value, (float, int)) or not math.isfinite(value) or value <= 0:
            raise ValueError("Invalid persisted new-product specification")
    expiry = bundle["expiry_rule"]
    kind = expiry.get("kind")
    ordinal_kinds = ("nth_trading_day", "nth_last_trading_day")
    if kind in ordinal_kinds:
        valid = (set(expiry) == {"kind", "ordinal"} and type(expiry["ordinal"]) is int
                 and 1 <= expiry["ordinal"] <= 20)
    elif kind in ("calendar_day", "nth_friday"):
        field = "day" if kind == "calendar_day" else "ordinal"
        valid = (set(expiry) == {"kind", field, "adjustment"} and type(expiry[field]) is int
                 and expiry[field] in (range(1, 32) if field == "day" else (2, 3))
                 and expiry["adjustment"] in ("none", "next_trading_day"))
    else:
        valid = False
    if not valid:
        raise ValueError("Invalid persisted new-product lifecycle")
    months = bundle.get("delivery_months")
    if (not isinstance(months, list) or not months or months != sorted(set(months))
            or any(type(month) is not int or not 1 <= month <= 12 for month in months)):
        raise ValueError("Invalid persisted delivery month scope")
    if not bundle["launch_symbols"] or len(bundle["launch_symbols"]) > 24:
        raise ValueError("Invalid persisted launch batch")
    for symbol in bundle["launch_symbols"]:
        ex, contract = symbol.split(".")
        parts = symbol_parts(ex, contract)
        if not parts or (parts[0], parts[2]) != (exchange, product) or int(contract[-2:]) not in months:
            raise ValueError("Persisted launch symbol mismatch")
    sources = list(bundle["sources"])
    if len(sources) != 2:
        raise ValueError("New-product checkpoint lacks original evidence bindings")
    publication = bundle.get("contract_publication")
    if publication is not None:
        if (not isinstance(publication, dict) or set(publication) != {"published_on", "source"}
                or date.fromisoformat(publication["published_on"]) > date.fromisoformat(bundle["launch_date"])):
            raise ValueError("Invalid original contract publication applicability")
        sources.append(publication["source"])
    if bundle.get("latest_listing_source"):
        sources.append(bundle["latest_listing_source"])
    for source in sources:
        if (set(source) != {"exchange", "url", "sha256"} or source["exchange"] != exchange
                or not same_exchange(exchange, source["url"])
                or not re.fullmatch(r"[a-f0-9]{64}", source["sha256"])):
            raise ValueError("Invalid persisted official source")
    if not 1 <= len(bundle["entrypoints"]) <= 4 or any(
        not same_exchange(exchange, url) for url in bundle["entrypoints"]
    ):
        raise ValueError("Invalid persisted official entrypoints")


def _specs_by_contract(archive):
    specs = {}
    for spec in archive.get("specs", ()):
        specs.setdefault(spec["contract_id"], []).append(spec)
    return specs


def _find_known_contract(by_symbol, symbol, *, listing=None, observed=None):
    from incremental_inputs import iso_date

    candidates = by_symbol.get(symbol) or []
    if not candidates:
        return None
    if listing is not None:
        matched = [c for c in candidates if c.get("listing_date") and iso_date(c["listing_date"]) == listing]
        return matched[0] if matched else None
    if observed is not None:
        matched = [
            c
            for c in candidates
            if c.get("listing_date")
            and c.get("expiry_date")
            and iso_date(c["listing_date"]) <= observed <= iso_date(c["expiry_date"])
        ]
        if matched:
            return matched[0]
    return candidates[-1]


def validate_registry(registry, archive, through, rules):
    """Check serialized small rules against the exact archive they accompany."""
    from incremental_inputs import iso_date

    if (not isinstance(registry, dict) or set(registry) != {"schema", "products"}
            or type(registry["schema"]) is not int or registry["schema"] != 1
            or not isinstance(registry["products"], dict)):
        raise ValueError("Invalid new-product checkpoint schema")
    products = {}
    specs_by_id = _specs_by_contract(archive)
    for row in archive["contracts"]:
        exchange, contract = row["symbol"].split(".")
        parts = symbol_parts(exchange, contract)
        if parts:
            products.setdefault(f"{parts[0]}.{parts[2]}", []).append(row)
    static = {f'{r["exchange"]}.{r["product"]}' for r in rules.get("specifications", [])}
    for key, bundle in registry["products"].items():
        validate(key, bundle, through)
        if key not in products:
            raise ValueError(f"Persisted new-product rules have no archive baseline: {key}")
        if key in static:
            continue  # Explicitly reviewed static revisions take precedence.
        for contract in products[key]:
            contract_specs = specs_by_id.get(contract["id"]) or []
            if (
                not contract_specs
                or any(
                    (s["lot_size"], s["tick_size"]) != (bundle["lot_size"], bundle["tick_size"])
                    for s in contract_specs
                )
                or int(contract["symbol"][-2:]) not in bundle["delivery_months"]
            ):
                raise ValueError("New-product registry conflicts with archive specification/scope")
            listing = iso_date(contract["listing_date"])
            if listing < bundle["launch_date"] or (contract["symbol"] in bundle["launch_symbols"] and listing != bundle["launch_date"]):
                raise ValueError("New-product registry conflicts with archive listing date")


def verify_publication(work, rules, versions, through, daemon, *, previous_versions=None, snapshots=()):
    """Validate transferred registry after Rust merge, before any Release upload."""
    registry = versions.get("new_products")
    previous = (previous_versions or {}).get("new_products", {"products": {}})["products"]
    static = {f'{r["exchange"]}.{r["product"]}' for r in rules.get("specifications", [])}
    required = set()
    for snapshot in snapshots:
        for row in snapshot["rows"]:
            exchange, contract = row["symbol"].split(".")
            parts = symbol_parts(exchange, contract)
            if parts:
                key = f"{parts[0]}.{parts[2]}"
                if key not in static:
                    required.add(key)
    if registry is None:
        if required or previous:
            raise ValueError("Transferred collection lost required new-product rules")
        return
    if not isinstance(registry, dict) or not isinstance(registry.get("products"), dict):
        raise ValueError("Invalid transferred new-product registry")
    if not required.union(previous).issubset(registry["products"]):
        raise ValueError("Transferred collection lost required new-product rules")
    for key, old in previous.items():
        core = lambda b: {k: v for k, v in b.items() if k not in ("binding_sha256", "latest_listing_source")}
        if core(old) != core(registry["products"][key]):
            raise ValueError("Transferred collection rewrote persisted new-product rules")
    output = work / "new-product-archive.json"
    daemon("inspect-archive", "--archive", work / "publication/latest.fmeta.zst", "--out", output)
    validate_registry(registry, json.loads(output.read_text()), through, rules)


def expiry_date(rules, bundle, contract, observed):
    from incremental_inputs import month_days

    ex = bundle["exchange"]
    _, digits = re.fullmatch(r"([A-Za-z]+)(\d+)", contract).groups()
    if ex == "CZCE":
        year = next(y for y in range(int(observed[:4]) - 1, int(observed[:4]) + 3)
                    if y % 10 == int(digits[0]))
    else:
        year = 2000 + int(digits[:2])
    days = month_days(rules, year, int(digits[-2:]))
    profile = bundle["expiry_rule"]
    if profile["kind"] in ("calendar_day", "nth_friday"):
        if profile["kind"] == "calendar_day":
            target = date(year, int(digits[-2:]), profile["day"]).isoformat()
        else:
            first = date(year, int(digits[-2:]), 1)
            day = 1 + (4 - first.weekday()) % 7 + 7 * (profile["ordinal"] - 1)
            target = first.replace(day=day).isoformat()
        if target in days:
            expires = target
        elif profile["adjustment"] == "next_trading_day":
            expires = next((day for day in days if day > target), None)
            if expires is None:
                raise ValueError("Official lifecycle adjustment leaves delivery month")
        else:
            raise ValueError("Official expiry is a closed date without adjustment rule")
    else:
        ordinal = profile["ordinal"]
        if len(days) < ordinal:
            raise ValueError("Official lifecycle ordinal exceeds trading month")
        expires = days[ordinal - 1 if profile["kind"] == "nth_trading_day" else -ordinal]
    return expires, rules["lifecycle_calendars"][str(year)].get("assumption")


def stage(archive, state, rules, records, lifecycles, store):
    """Return runtime rules and a small registry, mutating no caller-owned data."""
    from incremental_inputs import iso_date

    runtime = copy.deepcopy(rules)
    saved = copy.deepcopy(state["source_versions"].get("new_products", {"schema": 1, "products": {}}))
    previous = next(iter(state["checked_through"].values()))
    validate_registry(saved, archive, previous, rules)
    static = {(r["exchange"], r["product"]) for r in rules.get("specifications", [])}
    by_symbol = {}
    for row in archive["contracts"]:
        by_symbol.setdefault(row["symbol"], []).append(row)
    specs_by_id = _specs_by_contract(archive)
    baseline_products = set()
    for symbol in by_symbol:
        ex, contract = symbol.split(".")
        parts = symbol_parts(ex, contract)
        if parts:
            baseline_products.add((parts[0], parts[2]))
    selected = {}
    for row in records:
        parts = symbol_parts(row["exchange"], row["symbol"])
        if parts is None:
            raise ValueError("New-product admission received a non-futures record")
        exchange, contract, product = parts
        if (exchange, product) in static:
            continue  # Existing rule gaps/conflicts must still fail normal validation.
        key = f"{exchange}.{product}"
        symbol = f"{exchange}.{contract}"
        selected.setdefault((key, symbol), []).append(row["date"])
    runtime["new_product_lifecycles"] = {}
    for (key, symbol), observed_days in sorted(selected.items()):
        observed = min(observed_days)
        exchange, contract = symbol.split(".")
        product = key.split(".")[1]
        if key not in saved["products"]:
            if (exchange, product) in baseline_products:
                raise ValueError(f"Missing approved rules for baseline product: {key}")
            roots = rules.get("new_product_catalogs", {}).get(exchange)
            bundle = discover(exchange, product, observed, store, roots)
            if bundle["launch_date"] <= previous:
                raise ValueError("Unknown product launch predates verified baseline; historical review required")
            from incremental_inputs import trading_dates

            if not trading_dates(bundle["launch_date"], bundle["launch_date"]):
                raise ValueError("Official new-product launch is not an admitted trading day")
            bundle["binding_sha256"] = binding(bundle)
            validate(key, bundle, observed)
            saved["products"][key] = bundle
        bundle = saved["products"][key]
        if int(contract[-2:]) not in bundle["delivery_months"]:
            raise ValueError("New contract contradicts official delivery month scope")
        if observed < bundle["launch_date"]:
            raise ValueError("New-product observation predates official launch")
        cbi = lifecycles.get(observed, {}).get(symbol)
        if cbi:
            listing, expires = cbi
            if not listing or not expires:
                raise ValueError(f"Incomplete official CBI lifecycle: {symbol}")
            old = _find_known_contract(by_symbol, symbol, listing=listing)
            assumption = None
        else:
            old = _find_known_contract(by_symbol, symbol, observed=observed)
            if old:
                listing, expires = iso_date(old["listing_date"]), iso_date(old["expiry_date"])
                assumption = None  # Previously persisted labels remain in state exceptions.
            else:
                if symbol in bundle["launch_symbols"]:
                    listing = bundle["launch_date"]
                else:
                    listing, official_expiry, source = listing_date(bundle, symbol, observed, store)
                    bundle["latest_listing_source"] = source
                    bundle["binding_sha256"] = binding(bundle)
                    if official_expiry is not None:
                        expires, assumption = official_expiry, None
                    else:
                        expires, assumption = expiry_date(rules, bundle, contract, observed)
                if symbol in bundle["launch_symbols"]:
                    expires, assumption = expiry_date(rules, bundle, contract, observed)
        if old:
            old_specs = specs_by_id.get(old["id"]) or []
            if any((s["lot_size"], s["tick_size"]) != (bundle["lot_size"], bundle["tick_size"]) for s in old_specs):
                raise ValueError("New-product checkpoint conflicts with archive specification")
        from incremental_inputs import trading_dates

        if not trading_dates(listing, listing) or date.fromisoformat(expires).weekday() >= 5:
            raise ValueError("Official new-product lifecycle is not on trading days")
        if symbol in bundle["launch_symbols"] and listing != bundle["launch_date"]:
            raise ValueError("Official lifecycle conflicts with launch-batch listing date")
        if not bundle["launch_date"] <= listing <= observed <= expires:
            raise ValueError(f"Official new-product lifecycle contradicts observation: {symbol}")
        runtime["new_product_lifecycles"][symbol] = (listing, expires, assumption)
        runtime.setdefault("specifications", []).append({
            "exchange": exchange, "product": product, "full_symbol": symbol,
            "valid_from": listing, "valid_from_trade_date": listing,
            "valid_from_phase": "date", "valid_to": "", "valid_to_phase": "date",
            "lot_size": bundle["lot_size"], "tick_size": bundle["tick_size"],
            "source_url": bundle["sources"][0]["url"],
            "source_sha256": bundle["sources"][0]["sha256"],
        })
    # Newly listed contracts are not in the baseline archive yet, so the Rust
    # active-contract coverage check alone cannot detect an omitted launch row.
    present = {(row["date"], f'{row["exchange"]}.{row["symbol"]}') for row in records}
    days = sorted({row["date"] for row in records})
    for key, bundle in saved["products"].items():
        if (bundle["exchange"], bundle["product"]) in static:
            continue
        for day in days:
            if day < bundle["launch_date"]:
                continue
            for symbol in bundle["launch_symbols"]:
                if (day, symbol) in present:
                    continue
                explicit = lifecycles.get(day, {}).get(symbol)
                old = _find_known_contract(by_symbol, symbol, observed=day)
                if explicit:
                    listing, expires = explicit
                elif old:
                    listing, expires = iso_date(old["listing_date"]), iso_date(old["expiry_date"])
                else:
                    listing = bundle["launch_date"]
                    expires, _ = expiry_date(rules, bundle, symbol.split(".")[1], day)
                if not listing or not expires or listing <= day <= expires:
                    raise ValueError(f"Incomplete official launch batch: {key} {day} missing {symbol}")
    return runtime, saved
