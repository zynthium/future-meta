"""Parse new-product rules from an official contract and launch notice.

This parser does not fetch, approve files, or publish. Callers must obtain the
original bytes with the production transport and retain their URL bindings.
Unsupported or ambiguous documents are errors, never product defaults.
"""

import hashlib
import math
import re
import unicodedata
from datetime import date
from urllib.parse import urlparse

from catalog_guard import decode
from collect_contract_specs import DOMAINS, TableText, symbol_parts
from official_documents import as_html, visible_text


class NotProductDocument(ValueError):
    pass


def compact(value):
    return "".join(unicodedata.normalize("NFKC", value).split())


def official_source(exchange, url, body):
    parsed = urlparse(url)
    if (
        parsed.scheme not in ("http", "https")
        or parsed.username or parsed.password
        or not any(
            parsed.hostname == host or (parsed.hostname or "").endswith("." + host)
            for host in DOMAINS[exchange]
        )
    ):
        raise ValueError("New-product evidence must belong to its exchange")
    if not body:
        raise ValueError("Empty new-product evidence")
    return {"exchange": exchange, "url": url, "sha256": hashlib.sha256(body).hexdigest()}


def contract_publication(body, name):
    """An explicit publication/effectivity declaration, never a page timestamp."""
    text = compact(visible_text(body))
    if name + "期货" not in text or not re.search(
        r"现予以发布(?:,|。[^。]*?)自发布之日起实施", text
    ):
        return None
    dates = {date(int(y), int(m), int(d)).isoformat()
             for y, m, d in re.findall(r"(\d{4})年(\d{1,2})月(\d{1,2})日", text)}
    if len(dates) != 1:
        raise ValueError("Missing/ambiguous official contract publication date")
    return dates.pop()


def contract_fields(body, product):
    parser = TableText()
    parser.feed(decode(as_html(body)))
    matches = []
    for table in parser.tables:
        fields = {}
        for row in table:
            for i in range(0, len(row) - 1, 2):
                key, value = compact(row[i]), compact(row[i + 1])
                if not key and not value:
                    continue  # Responsive copies can contain empty layout cells.
                fields.setdefault(key, set()).add(value)
        codes = fields.get("交易代码", fields.get("合约代码", set()))
        if product.lower() in {c.lower() for c in codes}:
            for left, right in (("交易代码", "合约代码"), ("交易品种", "合约标的物"), ("合约月份", "合约交割月份")):
                if left in fields and right in fields and fields[left] != fields[right]:
                    raise ValueError("Conflicting official contract field aliases")
            if any(len(values) != 1 for values in fields.values()):
                raise ValueError("Conflicting official contract table fields")
            matches.append({key: next(iter(values)) for key, values in fields.items()})
    if not matches:
        raise NotProductDocument("Missing official futures contract table")
    if any(item != matches[0] for item in matches):
        raise ValueError("Missing/ambiguous official futures contract table")
    return matches[0]


def specification_values(fields):
    quote = fields.get("报价单位", "")
    lot = fields.get("交易单位", "")
    tick = fields.get("最小变动价位", "")
    number = r"([0-9]+(?:\.[0-9]+)?)"
    if quote == "点":
        lot_match = re.fullmatch(number + "元/点", lot) or re.fullmatch("每点(?:人民币)?" + number + "元", lot)
        tick_match = re.fullmatch(number + "点", tick)
        if not lot_match or not tick_match:
            raise ValueError("Missing explicit official index multiplier/tick")
        values = float(lot_match[1]), float(tick_match[1])
    elif quote == "百元净价报价":
        lot_match = re.fullmatch("面值为?" + number + "万元(?:人民币)?的国债", lot)
        tick_match = re.fullmatch(number + "元", tick)
        if not lot_match or not tick_match:
            raise ValueError("Missing explicit official bond multiplier/tick")
        values = float(lot_match[1]) * 100, float(tick_match[1])
    else:
        quoted = re.fullmatch(r"元(?:\(人民币\))?/([0-9]*(?:\.[0-9]+)?)(吨|千克|克|张|立方米|桶)", quote)
        traded = re.fullmatch(number + r"(吨|千克|克|张|立方米|桶)(?:/手)?", lot)
        if not quoted or not traded:
            raise ValueError("Unsupported official quote unit or trading unit")
        tick_match = re.fullmatch(number + "元/" + re.escape(quoted[1] + quoted[2]), tick)
        if not tick_match:
            raise ValueError("Missing/ambiguous official tick unit")
        # Only exact metric conversions are supported; no market-specific
        # contract multiplier, density or FX assumption may fill missing data.
        weights = {"吨": 1000000, "千克": 1000, "克": 1}
        if quoted[2] in weights and traded[2] in weights:
            scale = weights[traded[2]] / weights[quoted[2]]
        elif quoted[2] == traded[2]:
            scale = 1
        else:
            raise ValueError("Incompatible official quote and trading units")
        denominator = float(quoted[1] or 1)
        if denominator <= 0:
            raise ValueError("Nonpositive official quote denominator")
        values = float(traded[1]) * scale / denominator, float(tick_match[1])
    if not all(math.isfinite(value) and value > 0 for value in values):
        raise ValueError("Nonpositive official contract specification")
    return values


def contract_months(text):
    text = compact(text)
    interval = re.fullmatch(r"(\d{1,2})(?:-|—|至|~|～)(\d{1,2})月", text)
    if interval:
        first, last = map(int, interval.groups())
        if not 1 <= first <= last <= 12:
            raise ValueError("Invalid official delivery month range")
        return list(range(first, last + 1))
    if not re.fullmatch(r"\d{1,2}(?:[、,，]\d{1,2})*月", text):
        raise ValueError("Missing/unsupported official delivery months")
    months = sorted({int(value) for value in re.findall(r"\d+", text)})
    if not months or not all(1 <= month <= 12 for month in months):
        raise ValueError("Invalid official delivery months")
    return months


def lifecycle_rule(text):
    text = compact(text)
    number = r"(\d+|十|十五|三|二)"
    digits = {"十": 10, "十五": 15, "三": 3, "二": 2}
    match = re.fullmatch(r"合约月份的?第" + number + r"个交易日", text)
    if match:
        value = digits.get(match[1]) or int(match[1])
        if not 1 <= value <= 20:
            raise ValueError("Unsupported last-trading-day ordinal")
        return {"kind": "nth_trading_day", "ordinal": value}
    match = re.fullmatch(r"合约月份的?倒数第" + number + r"个交易日", text)
    if match:
        value = digits.get(match[1]) or int(match[1])
        if not 1 <= value <= 20:
            raise ValueError("Unsupported last-trading-day ordinal")
        return {"kind": "nth_last_trading_day", "ordinal": value}
    adjustment = "none"
    for suffix in (
        "(遇国家法定节假日顺延,春节月份等最后交易日交易所可另行调整并通知)",
        "(遇国家法定节假日顺延)",
    ):
        if text.endswith(suffix):
            text = text[:-len(suffix)]
            adjustment = "next_trading_day"
            break
    match = re.fullmatch(r"合约月份的?(\d{1,2})日", text)
    if match and 1 <= int(match[1]) <= 31:
        return {"kind": "calendar_day", "day": int(match[1]), "adjustment": adjustment}
    match = re.fullmatch(r"合约到期月份的?第(二|三|2|3)个星期五", text)
    if match:
        return {"kind": "nth_friday", "ordinal": {"二": 2, "三": 3}.get(match[1]) or int(match[1]),
                "adjustment": adjustment}
    raise ValueError("Unsupported official lifecycle rule")


def parse_bundle(exchange, product, contract_url, contract_body,
                 launch_url, launch_body, observed):
    """Return one evidence-bound candidate, or fail without any mutation.

    Only the launch batch gets an explicit listing date. A later contract needs
    its own official lifecycle evidence; this function does not infer its date.
    Current specification pages cannot prove an intervening historical change.
    """
    observed = date.fromisoformat(observed).isoformat()
    contract_source = official_source(exchange, contract_url, contract_body)
    launch_source = official_source(exchange, launch_url, launch_body)
    fields = contract_fields(contract_body, product)
    lot, tick = specification_values(fields)
    lifecycle = lifecycle_rule(fields.get("最后交易日", ""))
    text = compact(visible_text(launch_body))
    name = fields.get("交易品种", fields.get("合约标的物", ""))
    if not name:
        raise ValueError("Official contract lacks product identity")
    declarations = re.findall(
        re.escape(name) + r"期货(?:合约)?自(\d{4})年(\d{1,2})月(\d{1,2})日"
        r"(?:\((?:星期|周)([一二三四五六日天])\))?起上市交易", text,
    )
    launches = set()
    for year, month, day, weekday in declarations:
        launch_day = date(int(year), int(month), int(day))
        if weekday and "一二三四五六日"[launch_day.weekday()] != weekday.replace("天", "日"):
            raise ValueError("Official launch weekday/date mismatch")
        launches.add(launch_day.isoformat())
    if len(launches) != 1:
        raise ValueError("Missing/ambiguous official futures launch date")
    launch = launches.pop()
    if launch > observed:
        raise ValueError("Product launch is after observation")
    batches = re.findall(r"(?:首批上市交易的?合约为|挂牌合约(?:为)?)([^。;]+)", text)
    parsed_batches = []
    for batch in batches:
        tokens = re.split(r"[、,，和及]", batch)
        if not tokens or any(
            not re.fullmatch(re.escape(product) + r"\d{3,4}", token, flags=re.IGNORECASE)
            for token in tokens
        ):
            raise ValueError("Missing/ambiguous official futures launch batch contracts")
        parsed_batches.append(sorted({token.lower() for token in tokens}))
    if not parsed_batches or any(batch != parsed_batches[0] for batch in parsed_batches):
        raise ValueError("Missing/conflicting official futures launch batch")
    contracts = parsed_batches[0]
    months = contract_months(fields.get("合约月份", fields.get("合约交割月份", "")))
    contract_text = compact(visible_text(contract_body))
    if re.search(re.escape(product) + r"\d{3,4}(?:及以后|以后|之后|起)", contract_text, re.I):
        raise ValueError("Unresolved contract-specific official specification scope")
    for effective in re.findall(r"自(\d{4})年(\d{1,2})月(\d{1,2})日起(?:施行|执行|实施|生效)", contract_text):
        if date(*(int(part) for part in effective)).isoformat() > launch:
            raise ValueError("Official contract specification takes effect after launch")
    symbols = []
    for contract in contracts:
        contract = contract.upper() if exchange in ("CZCE", "CFFEX") else contract.lower()
        parts = symbol_parts(exchange, contract)
        if not parts or parts[0] != exchange or parts[2].lower() != product.lower():
            raise ValueError("Official launch contract identity mismatch")
        if int(contract[-2:]) not in months:
            raise ValueError("Launch contract contradicts official delivery month scope")
        symbols.append(f"{exchange}.{contract}")
    return {
        "exchange": exchange, "product": product, "launch_date": launch,
        "launch_symbols": symbols, "delivery_months": months, "lot_size": lot, "tick_size": tick,
        "expiry_rule": lifecycle,
        "sources": [contract_source, launch_source],
    }
