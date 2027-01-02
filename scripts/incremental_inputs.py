"""Small approved rules plus fresh official rows; no historical maintenance store."""

import copy
import csv
import hashlib
import json
import math
import re
from datetime import date, datetime, timedelta
from pathlib import Path
from urllib.parse import urlparse

import update_schedule
from update_schedule import CALENDAR

_SUSPENSION_EXCHANGE_DOMAINS = {
    "CFFEX": ("cffex.com.cn",),
    "CZCE": ("czce.com.cn",),
    "DCE": ("dce.com.cn",),
    "GFEX": ("gfex.com.cn",),
    "INE": ("ine.cn", "shfe.com.cn", "shfe.cn"),
    "SHFE": ("shfe.com.cn", "shfe.cn"),
}
_SHA256_RE = re.compile(r"^[a-f0-9]{64}$")
_PRODUCT_CODE_RE = re.compile(r"^[A-Za-z0-9]+(?:-F)?$")


def _exact_iso_date(value, field):
    if not isinstance(value, str) or not value:
        raise ValueError(f"Invalid trading suspension {field}: {value!r}")
    parsed = date.fromisoformat(value)
    if parsed.isoformat() != value:
        raise ValueError(f"Invalid trading suspension {field}: {value!r}")
    return value


def _validate_official_exchange_url(exchange, url):
    if not isinstance(url, str) or not url.strip():
        raise ValueError("Trading suspension requires source_url")
    cleaned = url.strip()
    parsed = urlparse(cleaned)
    domains = _SUSPENSION_EXCHANGE_DOMAINS[exchange]
    if (
        parsed.username
        or parsed.password
        or parsed.scheme not in ("http", "https")
        or not any(
            parsed.hostname == d or (parsed.hostname or "").endswith("." + d)
            for d in domains
        )
    ):
        raise ValueError(f"Unapproved official trading suspension URL for {exchange}: {url!r}")
    return cleaned


def validate_trading_suspensions(rules):
    """Validate approved official contract/product trading suspension rules."""
    raw = rules.get("trading_suspensions")
    if raw is None:
        return []
    if not isinstance(raw, list):
        raise ValueError("trading_suspensions must be a list")

    from collect_contract_specs import symbol_parts

    validated = []
    for entry in raw:
        if not isinstance(entry, dict):
            raise ValueError("trading_suspensions entry must be an object")
        exchange = entry.get("exchange")
        if exchange not in _SUSPENSION_EXCHANGE_DOMAINS:
            raise ValueError(f"Invalid trading suspension exchange: {exchange!r}")
        product = (entry.get("product") or "").strip()
        full_symbol = (entry.get("full_symbol") or "").strip()
        if not product and not full_symbol:
            raise ValueError("trading_suspensions entry requires product or full_symbol")
        if full_symbol:
            if "." not in full_symbol:
                raise ValueError(f"Invalid trading suspension full_symbol: {full_symbol!r}")
            sym_exchange, contract = full_symbol.split(".", 1)
            parts = symbol_parts(sym_exchange, contract)
            if sym_exchange != exchange or not parts:
                raise ValueError(f"Invalid trading suspension full_symbol: {full_symbol!r}")
            if product and product != parts[2]:
                raise ValueError(
                    f"Trading suspension product {product!r} disagrees with {full_symbol!r}"
                )
            product = parts[2]
        elif not _PRODUCT_CODE_RE.fullmatch(product):
            raise ValueError(f"Invalid trading suspension product: {product!r}")

        suspended_from = _exact_iso_date(entry.get("suspended_from"), "suspended_from")
        raw_resumed = entry.get("resumed_from")
        if raw_resumed in (None, ""):
            resumed_from = ""
        else:
            resumed_from = _exact_iso_date(raw_resumed, "resumed_from")
            if resumed_from <= suspended_from:
                raise ValueError(
                    f"Trading suspension resumed_from ({resumed_from}) must be after suspended_from ({suspended_from})"
                )

        notice_no = entry.get("notice_no")
        if not isinstance(notice_no, str) or not notice_no.strip():
            raise ValueError("Trading suspension requires non-empty notice_no")
        source_url = _validate_official_exchange_url(exchange, entry.get("source_url"))
        source_sha256 = entry.get("source_sha256")
        if not isinstance(source_sha256, str) or not _SHA256_RE.fullmatch(source_sha256):
            raise ValueError("Trading suspension requires 64-hex lowercase source_sha256")

        validated.append(
            {
                "exchange": exchange,
                "product": product,
                "full_symbol": full_symbol,
                "suspended_from": suspended_from,
                "resumed_from": resumed_from,
                "notice_no": notice_no.strip(),
                "source_url": source_url,
                "source_sha256": source_sha256,
            }
        )

    for idx, left in enumerate(validated):
        for right in validated[idx + 1 :]:
            if left["exchange"] != right["exchange"] or left["product"] != right["product"]:
                continue
            if (
                left["full_symbol"]
                and right["full_symbol"]
                and left["full_symbol"] != right["full_symbol"]
            ):
                continue
            left_ends_before = bool(left["resumed_from"]) and left["resumed_from"] <= right["suspended_from"]
            right_ends_before = bool(right["resumed_from"]) and right["resumed_from"] <= left["suspended_from"]
            if not left_ends_before and not right_ends_before:
                raise ValueError(
                    f"Overlapping trading suspension rules for {left['exchange']}.{left['product']}"
                )
    return validated


def _suspension_matches_symbol(rule, symbol):
    from collect_contract_specs import symbol_parts

    if "." not in symbol:
        return False
    exchange, contract = symbol.split(".", 1)
    if exchange != rule["exchange"]:
        return False
    if rule["full_symbol"]:
        return rule["full_symbol"] == symbol
    parts = symbol_parts(exchange, contract)
    return bool(parts) and parts[2] == rule["product"]


def _active_suspension_for(suspensions, symbol, observed):
    for rule in suspensions:
        if not _suspension_matches_symbol(rule, symbol):
            continue
        if rule["suspended_from"] <= observed and (
            not rule["resumed_from"] or observed < rule["resumed_from"]
        ):
            return rule
    return None


def resolve_trading_suspensions(archive, rules, days, snapshots=(), expiry_revisions=()):
    """Resolve approved suspension rules onto concrete contract identities active in `days`."""
    suspensions = validate_trading_suspensions(rules)
    if not suspensions or not days:
        return []

    candidates = {}
    for contract in archive.get("contracts", ()):
        if not contract.get("listing_date") or not contract.get("expiry_date"):
            continue
        key = (contract["symbol"], iso_date(contract["listing_date"]))
        candidates[key] = iso_date(contract["expiry_date"])
    for rev in expiry_revisions or ():
        key = (rev["symbol"], iso_date(rev["listing_date"]))
        candidates[key] = iso_date(rev["expiry_date"])
    for snapshot in snapshots or ():
        for row in snapshot.get("rows", ()):
            if not row.get("listing_date") or not row.get("expiry_date"):
                continue
            key = (row["symbol"], iso_date(row["listing_date"]))
            candidates[key] = iso_date(row["expiry_date"])

    resolved = []
    seen = set()
    for (symbol, listing), expires in sorted(candidates.items()):
        for rule in suspensions:
            if not _suspension_matches_symbol(rule, symbol):
                continue
            active_in_batch = any(
                listing <= day <= expires
                and rule["suspended_from"] <= day
                and (not rule["resumed_from"] or day < rule["resumed_from"])
                for day in days
            )
            if not active_in_batch:
                continue
            dedup_key = (symbol, listing, rule["suspended_from"])
            if dedup_key in seen:
                continue
            seen.add(dedup_key)
            resolved.append(
                {
                    "symbol": symbol,
                    "listing_date": listing,
                    "suspended_from": rule["suspended_from"],
                    "resumed_from": rule["resumed_from"] or None,
                }
            )
    resolved.sort(key=lambda item: (item["symbol"], item["listing_date"], item["suspended_from"]))
    return resolved


def closed_weekdays_for_range(start_year, end_year, calendar_path=None):
    calendar = update_schedule.load_calendar(calendar_path)
    years = calendar["years"]
    closed = set()
    if str(start_year - 1) in years:
        closed.update(years[str(start_year - 1)]["closed_weekdays"])
    for year in range(start_year, end_year + 1):
        entry = years.get(str(year))
        if entry is None:
            raise ValueError(f"Official schedule calendar missing for {year}")
        closed.update(entry["closed_weekdays"])
    return sorted(closed)


def trading_dates(start, end, calendar_path=None):
    calendar = update_schedule.load_calendar(calendar_path)
    current, last = date.fromisoformat(start), date.fromisoformat(end)
    days = []
    while current <= last:
        year = calendar["years"].get(str(current.year))
        if year is None:
            raise ValueError(f"Official schedule calendar missing for {current.year}")
        if current.weekday() < 5 and current.isoformat() not in year["closed_weekdays"]:
            days.append(current.isoformat())
        current += timedelta(days=1)
    return days


def iso_date(value):
    if value is None:
        return None
    return (
        datetime.strptime(value, "%Y%m%d").date().isoformat()
        if len(value) == 8
        else date.fromisoformat(value).isoformat()
    )


def specification(rules, symbol, observed):
    from collect_contract_specs import applies_to_contract, instant, symbol_parts

    exchange, contract = symbol.split(".")
    _, _, product = symbol_parts(exchange, contract)
    matching = []
    for rule in rules.get("specifications", []):
        if rule["exchange"] != exchange or rule["product"] != product:
            continue
        if rule.get("full_symbol") and rule["full_symbol"] != symbol:
            continue
        scoped = dict(
            rule,
            delivery_month_from=rule.get("delivery_month_from") or None,
            delivery_month_to=rule.get("delivery_month_to") or None,
        )
        if not applies_to_contract(scoped, contract):
            continue
        start = rule.get("valid_from_trade_date") or rule["valid_from"]
        end = rule.get("valid_to_trade_date") or rule.get("valid_to")
        if instant(start) <= instant(observed) and (
            not end or instant(observed) < instant(end)
        ):
            matching.append(rule)
    if not matching or len({(r["lot_size"], r["tick_size"]) for r in matching}) != 1:
        raise ValueError(
            f"Missing/conflicting approved specification: {symbol} {observed}"
        )
    return max(matching, key=lambda r: r["valid_from"])


def cffex_daily(baseline, snapshots, days, *, catalog_verified):
    if not catalog_verified:
        raise ValueError("CFFEX carry requires a verified official catalog")
    current = copy.deepcopy(baseline)
    pending = sorted(snapshots, key=lambda pair: pair[0])
    output = []
    for day in days:
        while pending and pending[0][0] <= day:
            _, current = pending.pop(0)
        if not current:
            raise ValueError(f"CFFEX has no approved baseline for {day}")
        for row in current:
            output.append(dict(row, date=day))
    return output


def month_days(rules, year, month):
    calendar = rules["lifecycle_calendars"].get(str(year))
    if calendar is None:
        raise ValueError(f"Missing lifecycle calendar for {year}")
    first = date(year, month, 1)
    days = []
    while first.month == month:
        if first.weekday() < 5 and first.isoformat() not in calendar["closed_weekdays"]:
            days.append(first.isoformat())
        first += timedelta(days=1)
    if not days:
        raise ValueError("Empty lifecycle month")
    return days


def next_day(rules, value):
    current = date.fromisoformat(value) + timedelta(days=1)
    for _ in range(32):
        if current.isoformat() in month_days(rules, current.year, current.month):
            return current.isoformat()
        current += timedelta(days=1)
    raise ValueError("No next official trading day")


def expiry(rules, exchange, product, year, month):
    days = month_days(rules, year, month)
    if exchange == "DCE" and product in ("eb", "eg", "pg", "lg", "bz", "jd", "lh"):
        return days[-4]
    if exchange == "CFFEX":
        is_bond = product in ("T", "TF", "TS", "TL")
        fridays = [
            date(year, month, n)
            for n in range(1, 32)
            if n
            <= int(
                (date(year + (month == 12), month % 12 + 1, 1) - timedelta(days=1)).day
            )
            and date(year, month, n).weekday() == 4
        ]
        target = fridays[1 if is_bond else 2].isoformat()
        return next((d for d in days if d >= target), None) or next_day(rules, days[-1])
    return days[(5 if exchange == "CZCE" and product == "ZC" else 10) - 1]


def new_lifecycle(rules, symbol, observed):
    admitted = rules.get("new_product_lifecycles", {}).get(symbol)
    if admitted is not None:
        return tuple(admitted)
    exchange, contract = symbol.split(".")
    if exchange == "DCE" and contract.endswith("F"):
        from collect_contract_specs import symbol_parts

        _, _, product = symbol_parts(exchange, contract)
        approved = rules.get("monthly_average_lifecycles", {}).get(product)
        if not approved:
            raise ValueError(f"Missing approved monthly-average lifecycle: {symbol}")
        digits = re.fullmatch(r"[a-z]+(\d{4})F", contract)[1]
        year, month = 2000 + int(digits[:2]), int(digits[2:])
        if f"{year:04d}-{month:02d}" < approved["first_delivery_month"]:
            raise ValueError(f"Monthly-average contract predates launch: {symbol}")
        expiry_month = year * 12 + month - 2
        listing_month = year * 12 + month - 1 - approved["listing_months_before"]
        expires = month_days(rules, expiry_month // 12, expiry_month % 12 + 1)[-1]
        listing = max(approved["launch_trade_date"], month_days(rules, listing_month // 12, listing_month % 12 + 1)[0])
        if not listing <= observed <= expires:
            raise ValueError(f"Official monthly-average lifecycle conflicts with observation: {symbol} {observed}")
        return listing, expires, rules["lifecycle_calendars"][expires[:4]].get("assumption")
    product, digits = re.fullmatch(r"([A-Za-z]+)(\d+)", contract).groups()
    year = (
        2000 + int(digits[:2])
        if exchange != "CZCE"
        else next(
            y
            for y in range(int(observed[:4]) - 1, int(observed[:4]) + 3)
            if y % 10 == int(digits[0])
        )
    )
    month = int(digits[-2:])
    expires = expiry(rules, exchange, product, year, month)
    prior_y, prior_m = year - 1, month
    if exchange == "CFFEX":
        offset = (
            9
            if product in ("T", "TF", "TS", "TL")
            else (8 if month in (3, 6, 9, 12) else 2)
        )
        shifted = year * 12 + month - 1 - offset
        prior_y, prior_m = shifted // 12, shifted % 12 + 1
    listing = next_day(rules, expiry(rules, exchange, product, prior_y, prior_m))
    launch_dates = [
        (s.get("valid_from_trade_date") or s["valid_from"])[:10]
        for s in rules.get("specifications", [])
        if s.get("exchange") == exchange
        and s.get("product") == product
        and not s.get("full_symbol")
    ]
    launch = min(launch_dates) if launch_dates else None
    if launch:
        if listing < launch or (launch <= observed < listing):
            listing = launch
    # Contradiction is an error; never clamp an inferred date to the observation.
    if not listing <= observed <= expires:
        raise ValueError(
            f"Official lifecycle rule conflicts with observation: {symbol} {observed}"
        )
    assumption = rules["lifecycle_calendars"][str(year)].get("assumption")
    return listing, expires, assumption


def fee(kind, value, *, optional=False):
    if value in (None, ""):
        if optional:
            return None
        raise ValueError("Missing official fee")
    number = float(value)
    if not math.isfinite(number) or number < 0:
        raise ValueError("Invalid official fee")
    if number == 0.0:
        return "Zero"
    variant = {
        "cny_per_lot": ("CnyPerLot", "amount"),
        "rate_per_10k": ("TurnoverRatePerTenThousand", "rate"),
    }[kind]
    return {variant[0]: {variant[1]: number}}


def margin(value):
    if value in (None, ""):
        raise ValueError("Missing official margin")
    value = float(value)
    if not math.isfinite(value) or not 0 <= value <= 100:
        raise ValueError("Invalid official margin")
    return value


def _specs_by_contract(archive):
    specs = {}
    for spec in archive.get("specs", ()):
        specs.setdefault(spec["contract_id"], []).append(spec)
    return specs


def spec_for_contract_on(specs_by_id, contract_id, observed):
    candidates = specs_by_id.get(contract_id) or []
    for spec in reversed(candidates):
        start = iso_date(spec["trading_date"][:10])
        end = spec.get("trading_date_to")
        if start <= observed and (not end or observed < iso_date(end[:10])):
            return spec
    prior = [s for s in candidates if iso_date(s["trading_date"][:10]) <= observed]
    return prior[-1] if prior else (candidates[-1] if candidates else None)


def _find_known_contract(by_symbol, symbol, *, listing=None, observed=None, assumed_expiry=None):
    candidates = by_symbol.get(symbol) or []
    if not candidates:
        return None
    if listing is not None:
        matched = [c for c in candidates if c.get("listing_date") and iso_date(c["listing_date"]) == listing]
        if len(matched) > 1:
            raise ValueError(f"Duplicate archived generation for {symbol}@{listing}")
        return matched[0] if matched else None
    exact = []
    assumed = []
    assumed_map = assumed_expiry or {}
    for c in candidates:
        if not c.get("listing_date") or not c.get("expiry_date"):
            continue
        c_list = iso_date(c["listing_date"])
        c_exp = iso_date(c["expiry_date"])
        if c_list <= observed <= c_exp:
            exact.append(c)
        elif (
            c_list <= observed
            and f"{symbol}@{c_list}" in assumed_map
            and observed <= (date.fromisoformat(c_exp) + timedelta(days=31)).isoformat()
        ):
            assumed.append(c)
    if len(exact) == 1:
        return exact[0]
    if len(exact) > 1:
        raise ValueError(f"Ambiguous active contract generation: {symbol} {observed}")
    if len(assumed) == 1:
        return assumed[0]
    if len(assumed) > 1:
        raise ValueError(f"Ambiguous assumed-expiry generation: {symbol} {observed}")
    return None


def _resolve_delivery_year_month(exchange, product_contract, listing_date, observed_hint=None):
    product, digits = re.fullmatch(r"([A-Za-z]+)(\d+)", product_contract).groups()
    if exchange == "CZCE":
        if listing_date:
            base_year = int(listing_date[:4])
            year = min(y for y in range(base_year, base_year + 3) if y % 10 == int(digits[0]))
        else:
            ref = int(observed_hint[:4])
            year = next(y for y in range(ref - 1, ref + 3) if y % 10 == int(digits[0]))
    else:
        year = 2000 + int(digits[:2])
    return product, year, int(digits[-2:])


def recompute_lifecycle_expiry(rules, symbol, listing_date, observed_hint=None, *, new_products=None):
    admitted = rules.get("new_product_lifecycles", {}).get(symbol)
    if admitted is not None:
        return admitted[1], admitted[2]
    exchange, contract = symbol.split(".")
    if exchange == "DCE" and contract.endswith("F"):
        digits = re.fullmatch(r"[a-z]+(\d{4})F", contract)[1]
        year, month = 2000 + int(digits[:2]), int(digits[2:])
        expiry_month = year * 12 + month - 2
        expires = month_days(rules, expiry_month // 12, expiry_month % 12 + 1)[-1]
        return expires, rules["lifecycle_calendars"][expires[:4]].get("assumption")
    from collect_contract_specs import symbol_parts

    parts = symbol_parts(exchange, contract)
    if parts and new_products:
        bundle = (new_products.get("products") or {}).get(f"{parts[0]}.{parts[2]}")
        if bundle is not None:
            from new_product_admission import expiry_date as new_product_expiry_date

            return new_product_expiry_date(rules, bundle, contract, observed_hint or listing_date)
    product, year, month = _resolve_delivery_year_month(exchange, contract, listing_date, observed_hint)
    expires = expiry(rules, exchange, product, year, month)
    assumption = rules["lifecycle_calendars"][str(year)].get("assumption")
    return expires, assumption


def _store_calendar_assumption(exceptions, exc_key, assumption):
    key = (
        "calendar-"
        + hashlib.sha256(json.dumps(assumption, sort_keys=True).encode()).hexdigest()[:12]
    )
    exceptions.setdefault("assumptions", {})[key] = assumption
    exceptions.setdefault("assumed_expiry", {})[exc_key] = key


def _prune_unused_assumptions(exceptions):
    referenced = set((exceptions.get("assumed_expiry") or {}).values())
    assumptions = exceptions.get("assumptions")
    if isinstance(assumptions, dict):
        for k in list(assumptions):
            if k not in referenced:
                del assumptions[k]


def _append_expiry_revision(expiry_revisions, seen_revisions, symbol, listing, expires):
    if expiry_revisions is None:
        return
    identity = (symbol, listing)
    if identity in seen_revisions:
        if seen_revisions[identity] != expires:
            raise ValueError(f"Conflicting expiry revisions for {symbol}@{listing}")
        return
    seen_revisions[identity] = expires
    expiry_revisions.append(
        {"symbol": symbol, "listing_date": listing, "expiry_date": expires}
    )


def normalized_rows(records, archive, rules, lifecycles, exceptions, *, expiry_revisions=None, new_products=None, seen_revisions=None):
    by_symbol = {}
    for row in archive["contracts"]:
        by_symbol.setdefault(row["symbol"], []).append(row)
    specs_by_id = _specs_by_contract(archive)
    assumed_expiry = exceptions.get("assumed_expiry", {})
    suspensions = validate_trading_suspensions(rules)
    if seen_revisions is None:
        seen_revisions = {}
    output = []
    for record in records:
        symbol = f"{record['exchange']}.{record['symbol']}"
        observed = record["date"]
        active_suspension = _active_suspension_for(suspensions, symbol, observed)
        if active_suspension is not None:
            raise ValueError(
                f"Observed contract during approved trading suspension: {symbol} {observed} "
                f"({active_suspension['notice_no']}; suspended_from={active_suspension['suspended_from']}, "
                f"resumed_from={active_suspension['resumed_from'] or 'TBD'})"
            )
        spec = specification(rules, symbol, observed)
        if symbol in lifecycles:
            listing, expires = lifecycles[symbol]
            previous = _find_known_contract(by_symbol, symbol, listing=listing)
            exc_key = f"{symbol}@{listing}"
            exceptions.get("assumed_expiry", {}).pop(exc_key, None)
            if previous and iso_date(previous["expiry_date"]) != expires:
                _append_expiry_revision(expiry_revisions, seen_revisions, symbol, listing, expires)
        elif record["exchange"] in ("SHFE", "INE"):
            raise ValueError(f"Missing dated official CBI: {symbol}")
        else:
            previous = _find_known_contract(
                by_symbol, symbol, observed=observed, assumed_expiry=assumed_expiry
            )
            if previous:
                listing = iso_date(previous["listing_date"])
                prev_expires = iso_date(previous["expiry_date"])
                exc_key = f"{symbol}@{listing}"
                if exc_key in exceptions.get("assumed_expiry", {}):
                    expires, assumption = recompute_lifecycle_expiry(
                        rules, symbol, listing, observed, new_products=new_products
                    )
                    if assumption:
                        _store_calendar_assumption(exceptions, exc_key, assumption)
                    else:
                        exceptions["assumed_expiry"].pop(exc_key, None)
                    if expires != prev_expires:
                        _append_expiry_revision(
                            expiry_revisions, seen_revisions, symbol, listing, expires
                        )
                else:
                    expires = prev_expires
            else:
                listing, expires, assumption = new_lifecycle(rules, symbol, observed)
                if assumption:
                    _store_calendar_assumption(exceptions, f"{symbol}@{listing}", assumption)
        if not listing or not expires:
            raise ValueError(f"Incomplete lifecycle: {symbol}")
        if observed > expires and record["exchange"] == "CFFEX":
            continue  # Explicit expiry filters an unchanged product-wide snapshot.
        if not listing <= observed <= expires:
            raise ValueError(f"Observation contradicts lifecycle: {symbol} {observed}")
        if spec.get("valid_from_phase") == "settlement" and previous:
            prev_spec = spec_for_contract_on(specs_by_id, previous["id"], observed)
            if prev_spec is None or (prev_spec["lot_size"], prev_spec["tick_size"]) != (
                spec["lot_size"],
                spec["tick_size"],
            ):
                raise ValueError(f"Unresolved settlement specification boundary: {symbol}")
        rule_trade_date = spec.get("valid_from_trade_date") or spec["valid_from"][:10]
        if (
            spec.get("valid_from_phase") == "instant"
            and "T" in spec["valid_from"]
            and not (previous is None and listing > rule_trade_date)
        ):
            spec_effective_at = spec["valid_from"]
            spec_trade_date = spec.get("valid_from_trade_date") or None
        else:
            spec_effective_at = None
            spec_trade_date = (
                max(rule_trade_date, listing)
                if previous is None
                else (spec.get("valid_from_trade_date") or None)
            )
        output.append(
            {
                "symbol": symbol,
                "listing_date": listing,
                "expiry_date": expires,
                "lot_size": spec["lot_size"],
                "tick_size": spec["tick_size"],
                "spec_effective_at": spec_effective_at,
                "spec_trade_date": spec_trade_date,
                "buy_margin_percent": margin(record["buy_margin_percent"]),
                "sell_margin_percent": margin(record["sell_margin_percent"]),
                "open_fee": fee(record["fee_type"], record["open_fee"]),
                "close_yesterday_fee": fee(record["fee_type"], record["close_yesterday_fee"]),
                "close_today_fee": fee(record["fee_type"], record["close_today_fee"]),
                "intraday_open_fee": fee(
                    record["fee_type"], record.get("intraday_open_fee"), optional=True
                ),
                "trading_status": "Unknown",
                "is_main_contract": False,
                "source_updated_at": None,
            }
        )
    _prune_unused_assumptions(exceptions)
    return output


def reconcile_pending_expiry_revisions(archive, rules, exceptions, expiry_revisions, seen_revisions, *, new_products=None):
    assumed = exceptions.get("assumed_expiry") or {}
    pending = set(exceptions.get("without_observations") or ())
    if not pending:
        return
    for contract in archive["contracts"]:
        if not contract.get("listing_date") or not contract.get("expiry_date"):
            continue
        listing = iso_date(contract["listing_date"])
        prev_expires = iso_date(contract["expiry_date"])
        exc_key = f"{contract['symbol']}@{listing}"
        if exc_key not in pending or exc_key not in assumed:
            continue
        expires, assumption = recompute_lifecycle_expiry(
            rules, contract["symbol"], listing, new_products=new_products
        )
        if assumption:
            _store_calendar_assumption(exceptions, exc_key, assumption)
        else:
            assumed.pop(exc_key, None)
        if expires != prev_expires:
            _append_expiry_revision(
                expiry_revisions, seen_revisions, contract["symbol"], listing, expires
            )
    _prune_unused_assumptions(exceptions)


def _decode_fee_spec(raw):
    if raw == "Zero":
        return 0.0, None
    if isinstance(raw, dict):
        if "CnyPerLot" in raw:
            return float(raw["CnyPerLot"]["amount"]), "cny_per_lot"
        if "TurnoverRatePerTenThousand" in raw:
            return float(raw["TurnoverRatePerTenThousand"]["rate"]), "rate_per_10k"
    raise ValueError(f"Unsupported Schema 5 FeeSpec: {raw!r}")


def cffex_baseline(archive, previous):
    latest = {}
    for row in archive["fees"]:
        start = iso_date(row["trading_date"][:10])
        end = row.get("trading_date_to")
        if start <= previous and (not end or previous < iso_date(end[:10])):
            latest[row["contract_id"]] = row
    rows = []
    for contract in archive["contracts"]:
        if not contract["symbol"].startswith("CFFEX.") or not (
            contract.get("listing_date")
            and contract.get("expiry_date")
            and iso_date(contract["listing_date"])
            <= previous
            <= iso_date(contract["expiry_date"])
        ):
            continue
        record = latest.get(contract["id"])
        if record is None:
            raise ValueError(
                f"CFFEX baseline has no parameter state: {contract['symbol']}"
            )
        decoded = {}
        nonzero_kinds = set()
        for source in (
            "open_fee",
            "close_yesterday_fee",
            "close_today_fee",
            "intraday_open_fee",
        ):
            raw = record.get(source)
            if raw is None:
                decoded[source] = None
                continue
            val, unit = _decode_fee_spec(raw)
            decoded[source] = val
            if val != 0.0 and unit is not None:
                nonzero_kinds.add(unit)
        if len(nonzero_kinds) > 1:
            raise ValueError("CFFEX snapshot has mixed nonzero fee units")
        kind = next(iter(nonzero_kinds)) if nonzero_kinds else "cny_per_lot"
        row = {
            "date": previous,
            "exchange": "CFFEX",
            "symbol": contract["symbol"].split(".")[1],
            "fee_type": kind,
            "buy_margin_percent": record["buy_margin_percent"],
            "sell_margin_percent": record["sell_margin_percent"],
            "open_fee": decoded["open_fee"],
            "close_yesterday_fee": decoded["close_yesterday_fee"],
            "close_today_fee": decoded["close_today_fee"],
            "intraday_open_fee": decoded["intraday_open_fee"],
        }
        rows.append(row)
    return rows


def collect_interval(archive, state, rules, days, work):
    """Collect every missing daily snapshot, sharing one cache/browser session."""
    import collect_settle_params as collector

    validate_trading_suspensions(rules)
    work = Path(work)
    work.mkdir(parents=True, exist_ok=True)
    store = collector.RawStore(work / "raw", None, False)
    previous = next(iter(state["checked_through"].values()))
    source_versions = copy.deepcopy(state["source_versions"])
    # Daily parameter checks cannot verify fields absent from those responses.
    # Full rule/document discovery is an explicit, separate maintenance command.
    source_versions.pop("rules", None)
    source_versions.pop("catalogs", None)
    source_versions["specifications"] = {
        "mode": "approved_rules",
        "approved_through": rules["approved_through"],
        "rules_sha256": hashlib.sha256(
            json.dumps(rules, sort_keys=True).encode()
        ).hexdigest(),
        "live_check_performed": False,
    }
    records = []
    lifecycle_by_day = {}
    for day in days:
        lifecycle_by_day[day] = {}
        ine_rows = collector.validate_records(
            collector.fetch_shfe_ine(day, "INE", store), "INE", day, True
        )
        records.extend(ine_rows)
        ine_symbols = {row["symbol"] for row in ine_rows}
        for exchange in ("SHFE", "CZCE", "GFEX"):
            fetch = {
                "SHFE": lambda: collector.fetch_shfe_ine(day, "SHFE", store, ine_symbols=ine_symbols),
                "CZCE": lambda: collector.fetch_czce(day, store),
                "GFEX": lambda: collector.fetch_gfex_day(day, store),
            }[exchange]
            records.extend(collector.validate_records(fetch(), exchange, day, True))
        required_cbi = {
            f"{row['exchange']}.{row['symbol']}" for row in records
            if row['date'] == day and row['exchange'] in ('SHFE', 'INE')
        }
        cbi_sources = []
        for exchange, host in [("SHFE", "www.shfe.com.cn"), ("INE", "www.ine.cn")]:
            url = f"https://{host}/data/busiparamdata/future/ContractBaseInfo{day.replace('-', '')}.dat"
            raw_body = cached_cbi(store, exchange, day, url)
            body = json.loads(raw_body)
            cbi_sources.append({'url': url, 'sha256': hashlib.sha256(raw_body).hexdigest()})
            for symbol, values in cbi_lifecycles(body, exchange, day, ine_symbols=ine_symbols).items():
                old = lifecycle_by_day[day].get(symbol)
                if old is not None and old != values:
                    raise ValueError(f"Conflicting official CBI sources: {symbol}")
                lifecycle_by_day[day][symbol] = values
            if required_cbi and all(
                all(lifecycle_by_day[day].get(symbol, ())) and symbol in lifecycle_by_day[day]
                for symbol in required_cbi
            ):
                break
        source_versions['contract_base_info'] = {'report_date': day, 'sources': cbi_sources}
    dce_csv = work / "dce.csv"
    collector.prepare_csv(dce_csv)
    collector.collect_dce(days, str(dce_csv), store, True)
    with dce_csv.open() as handle:
        records.extend(dict(row) for row in csv.DictReader(handle))
    catalog = collector.get_cffex_catalog(store, min_date=previous)
    if not catalog:
        raise ValueError("Empty official CFFEX catalog")
    verify_cffex_anchor(store, source_versions["cffex_snapshot"], catalog, previous)
    fresh = []
    for observed, url in catalog:
        if previous < observed <= days[-1]:
            rows = collector.validate_records(
                collector.fetch_cffex_file(observed, url, store),
                "CFFEX",
                observed,
                True,
            )
            fresh.append((observed, rows))
            cached = json.loads((store.root / "cffex" / f"{observed}.json").read_text())
            source_versions["cffex_snapshot"] = {
                "date": observed,
                "url": url,
                "sha256": cached["sha256"],
            }
    baseline = cffex_baseline(archive, previous)
    records.extend(cffex_daily(baseline, fresh, days, catalog_verified=True))
    from new_product_admission import stage as stage_new_products

    rules, new_products = stage_new_products(
        archive, state, rules, records, lifecycle_by_day, store
    )
    if new_products["products"]:
        source_versions["new_products"] = new_products
    exceptions = copy.deepcopy(state["exceptions"])
    snapshots = []
    expiry_revisions = []
    seen_revisions = {}
    for day in days:
        for exchange in ("CFFEX", "CZCE", "DCE", "GFEX", "INE", "SHFE"):
            selected = [
                r for r in records if r["date"] == day and r["exchange"] == exchange
            ]
            normalized = normalized_rows(
                selected,
                archive,
                rules,
                lifecycle_by_day[day],
                exceptions,
                expiry_revisions=expiry_revisions,
                new_products=new_products,
                seen_revisions=seen_revisions,
            )
            snapshots.append(
                {"exchange": exchange, "trade_date": day, "rows": normalized}
            )
    observed_identities = {
        f"{r['symbol']}@{r['listing_date']}" for s in snapshots for r in s["rows"]
    }
    exceptions["without_observations"] = sorted(
        {
            s
            for s in exceptions.get("without_observations", [])
            if s not in observed_identities
        }
    )
    reconcile_pending_expiry_revisions(
        archive,
        rules,
        exceptions,
        expiry_revisions,
        seen_revisions,
        new_products=new_products,
    )
    return snapshots, source_versions, exceptions, expiry_revisions


def cached_cbi(store, exchange, day, url):
    """Keep this round's dated metadata when another runner resumes collection."""
    from collect_contract_specs import fetch_cbi_body

    key = f"cbi-{day}"
    body = store.cached(exchange, day, url, key=key)
    if body is None:
        body = fetch_cbi_body(url)
        store.save(exchange, day, url, body, key=key)
    return body


def verify_cffex_anchor(store, anchor, catalog, through):
    eligible = [(day, url) for day, url in catalog if day <= through]
    if not eligible or max(eligible) != (anchor["date"], anchor["url"]):
        raise ValueError(
            "Official historical CFFEX catalog revised; local review required"
        )
    body = store.get("CFFEX", anchor["date"], anchor["url"])
    if hashlib.sha256(body).hexdigest() != anchor["sha256"]:
        raise ValueError(
            "Official historical CFFEX baseline revised; local review required"
        )


def cbi_lifecycles(body, exchange, day, *, ine_symbols=None):
    """Validate the dated metadata response before merging any lifecycle fields."""
    from collect_contract_specs import symbol_parts

    if body.get("report_date") and iso_date(body["report_date"]) != day:
        raise ValueError("CBI report date mismatch")
    items = body.get("ContractBaseInfo")
    if not isinstance(items, list) or not items:
        raise ValueError("Empty official CBI")
    output = {}
    for item in items:
        if iso_date(item.get("TRADINGDAY")) != day:
            raise ValueError("CBI record date mismatch")
        contract = item.get("INSTRUMENTID", "")
        owner = "INE" if ine_symbols is not None and contract in ine_symbols else exchange
        parts = symbol_parts(owner, contract)
        if parts:
            symbol = f"{parts[0]}.{parts[1]}"
            values = (iso_date(item.get("OPENDATE")), iso_date(item.get("EXPIREDATE")))
            if symbol in output and output[symbol] != values:
                raise ValueError(f"Conflicting official CBI rows: {symbol}")
            output[symbol] = values
    return output
