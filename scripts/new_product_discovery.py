"""Bounded official navigation and per-round attachment caching for new products."""

import hashlib
import re
from collections import deque
from datetime import date
from urllib.parse import urljoin, urldefrag, urlparse

from catalog_guard import Links, decode
from collect_contract_specs import DOMAINS, TableText
from new_product_rules import (NotProductDocument, compact, contract_fields,
                               contract_months, lifecycle_rule, official_source, parse_bundle,
                               specification_values)
from official_documents import as_html, visible_text
from official_access import restrict_domains

ROOTS = {exchange: "https://www." + domains[0] + "/" for exchange, domains in DOMAINS.items()}
# GFEX publishes its reviewed contract originals and working navigation on this
# origin. Do not disable TLS verification or silently downgrade a failed URL.
ROOTS["GFEX"] = "http://www.gfex.com.cn/"
MAX_DOCUMENTS = 32
MAX_DEPTH = 4


def other_product(label, names, product):
    text = compact(label)
    if (not names or any(name in text for name in names)
            or re.search(r"(?<![A-Za-z])" + re.escape(product) + r"(?![A-Za-z])", label, re.I)):
        return False
    identities = re.findall(r"([\u3400-\u9fffA-Za-z0-9]+)期货", text)
    return any(name not in ("新品种", "商品", "金融", "现行", "标准") for name in identities)


def same_exchange(exchange, url):
    host = urlparse(url).hostname or ""
    return urlparse(url).scheme in ("http", "https") and any(
        host == domain or host.endswith("." + domain) for domain in DOMAINS[exchange]
    ) and not (urlparse(url).username or urlparse(url).password)


def links(exchange, url, body):
    class CatalogLinks(Links):
        def __init__(self):
            super().__init__()
            self.bases = []

        def handle_starttag(self, tag, attributes):
            if tag == "base" and dict(attributes).get("href"):
                self.bases.append(urldefrag(urljoin(url, dict(attributes)["href"]))[0])
            super().handle_starttag(tag, attributes)

    parser = CatalogLinks()
    parser.feed(decode(as_html(body)))
    if len(set(parser.bases)) > 1 or any(not same_exchange(exchange, base) for base in parser.bases):
        raise ValueError("Unofficial/ambiguous official catalog base URL")
    base = parser.bases[0] if parser.bases else url
    result = []
    for href, label in parser.links:
        target = urldefrag(urljoin(base, href))[0]
        if same_exchange(exchange, target):
            result.append((target, label))
    return result


def walk(exchange, product, store, entrypoints, *, launch_only=False):
    """Use the same RawStore/transport ledger as daily files and runner handoff."""
    if (not isinstance(entrypoints, list) or not 1 <= len(entrypoints) <= 4
            or any(not isinstance(url, str) or not same_exchange(exchange, url) for url in entrypoints)):
        raise ValueError("Invalid official catalog entrypoints")
    queue = deque((url, 0, "") for url in entrypoints)
    scheduled = set(entrypoints)
    visited = set()
    names = set()
    direct_launch = False
    while queue:
        url, depth, label = queue.popleft()
        if url in visited:
            continue
        if other_product(label, names, product) or (launch_only and direct_launch and compact(label) in (
                "上市品种", "交易品种", "通知公告", "产品讲堂")):
            continue
        if not same_exchange(exchange, url):
            raise ValueError("Unofficial new-product catalog entrypoint")
        if len(visited) >= MAX_DOCUMENTS:
            raise ValueError("New-product official navigation budget exhausted")
        visited.add(url)
        key = "product-document-" + hashlib.sha256(url.encode()).hexdigest()
        with restrict_domains(DOMAINS[exchange]):
            body = store.get(exchange, None, url, key=key, browser_fallback=True)
        official_source(exchange, url, body)
        html = as_html(body)
        try:
            fields = contract_fields(html, product)
        except NotProductDocument:
            pass
        else:
            name = fields.get("交易品种", fields.get("合约标的物", ""))
            if name:
                names.add(name)
        resolved = store.resolved_urls.get(url, url)
        if not same_exchange(exchange, resolved):
            raise ValueError("Cached original resolved to another exchange")
        outgoing = links(exchange, resolved, html)
        if any(any(name in compact(label) for name in names)
               and re.search(r"上市.*(?:通知|事项)|(?:通知|公告).*上市", label)
               for _, label in outgoing):
            direct_launch = True
        yield url, body, html, outgoing
        candidates = []
        for target, label in outgoing:
            if other_product(label, names, product):
                continue
            if re.search(r"证券报|期货日报|新华财经|媒体聚焦", label):
                continue
            path = urlparse(target).path.lower()
            code = bool(re.search(
                r"(?:[/_]|sspz)" + re.escape(product.lower()) + r"(?:[/_.]|$)", path
            ) or re.search(r"(?<![A-Za-z])" + re.escape(product) + r"(?![A-Za-z])", label, re.I))
            relevant = re.search(r"上市|新品种|交易品种|产品|通知公告|期货合约", label)
            if "期权" in label and "期货" not in label:
                continue
            if (code or relevant) and target not in scheduled:
                candidates.append((not code, target, label))
        if depth >= MAX_DEPTH and candidates:
            raise ValueError("Incomplete official navigation at depth limit")
        for _, target, label in sorted(set(candidates)):
            if target not in scheduled:
                scheduled.add(target)
                queue.append((target, depth + 1, label))


def discover(exchange, product, observed, store, entrypoints=None):
    entrypoints = [ROOTS[exchange]] if entrypoints is None else entrypoints
    documents = list(walk(exchange, product, store, entrypoints, launch_only=True))
    specs = {}
    for url, body, html, outgoing in documents:
        try:
            fields = contract_fields(html, product)
        except NotProductDocument:
            continue
        specs[url] = (body, fields)
    found = []
    for notice_url, notice_body, html, outgoing in documents:
        # Only the notice itself or its directly linked original contract can
        # establish launch-era values. A sibling current product table cannot.
        targets = {notice_url, *(url for url, _ in outgoing)} & set(specs)
        for contract_url in sorted(targets):
            body, fields = specs[contract_url]
            name = fields.get("交易品种", fields.get("合约标的物", ""))
            text = compact(visible_text(html))
            if not name or name + "期货合约自" not in text:
                continue
            bundle = parse_bundle(exchange, product, contract_url, body,
                                  notice_url, notice_body, observed)
            bundle["entrypoints"] = list(dict.fromkeys(entrypoints))
            found.append(bundle)
    if not found:
        raise ValueError(f"No complete official launch evidence for {exchange}.{product}")
    semantic = lambda b: {k: v for k, v in b.items() if k not in ("sources", "entrypoints")}
    if any(semantic(bundle) != semantic(found[0]) for bundle in found):
        raise ValueError("Conflicting official new-product evidence")
    result = found[0]
    # A current contract page must agree; never backfill using a changed latest
    # document while silently discarding an intervening specification change.
    names = {fields.get("交易品种", fields.get("合约标的物", "")) for _, fields in specs.values()}
    for _, _, _, outgoing in documents:
        if any(name and name in label and re.search(r"修订|调整|变更", label)
               and re.search(r"合约|规格|最小变动价位|交易单位", label)
               for _, label in outgoing for name in names):
            raise ValueError("Unresolved official new-product specification revision")
    for body, fields in specs.values():
        if (specification_values(fields) != (result["lot_size"], result["tick_size"])
                or lifecycle_rule(fields.get("最后交易日", "")) != result["expiry_rule"]
                or contract_months(fields.get("合约月份", fields.get("合约交割月份", ""))) != result["delivery_months"]):
            raise ValueError("Official product specification changed since launch")
    return result


def listing_date(bundle, symbol, observed, store):
    """Require explicit official listing metadata for post-launch contracts."""
    exchange, contract = symbol.split(".")
    found = []
    for url, body, html, outgoing in walk(exchange, bundle["product"], store, bundle["entrypoints"]):
        try:
            fields = contract_fields(html, bundle["product"])
        except NotProductDocument:
            fields = None
        if fields is not None and (
            specification_values(fields) != (bundle["lot_size"], bundle["tick_size"])
            or lifecycle_rule(fields.get("最后交易日", "")) != bundle["expiry_rule"]
            or contract_months(fields.get("合约月份", fields.get("合约交割月份", ""))) != bundle["delivery_months"]
        ):
            raise ValueError("Official product specification changed before new contract listing")
        parser = TableText()
        parser.feed(decode(html))
        for table in parser.tables:
            if not table:
                continue
            header = [compact(cell) for cell in table[0]]
            code_key = next((key for key in ("合约代码", "合约") if key in header), None)
            if code_key is None or "上市日期" not in header:
                continue
            if len(header) != len(set(header)):
                raise ValueError("Ambiguous official listing table headers")
            for cells in table[1:]:
                if len(cells) != len(header):
                    raise ValueError("Incomplete official listing table row")
                row = dict(zip(header, map(compact, cells)))
                if row.get(code_key, "").lower() != contract.lower():
                    continue
                if "合约代码" in row and "合约" in row and row["合约代码"].lower() != row["合约"].lower():
                    raise ValueError("Conflicting official listing table contract codes")
                value = row.get("上市日期", "")
                if re.fullmatch(r"\d{8}", value):
                    value = f"{value[:4]}-{value[4:6]}-{value[6:]}"
                value = date.fromisoformat(value).isoformat()
                if not bundle["launch_date"] <= value <= observed:
                    raise ValueError("Official listing date contradicts observation")
                from incremental_inputs import trading_dates

                if not trading_dates(value, value):
                    raise ValueError("Official listing date is not an admitted trading day")
                expires = row.get("最后交易日")
                if expires is not None:
                    if re.fullmatch(r"\d{8}", expires):
                        expires = f"{expires[:4]}-{expires[4:6]}-{expires[6:]}"
                    expires = date.fromisoformat(expires).isoformat()
                    if date.fromisoformat(expires).weekday() >= 5:
                        raise ValueError("Official expiry is not a trading day")
                    if not value <= observed <= expires:
                        raise ValueError("Official listing table expiry contradicts observation")
                found.append((value, expires, official_source(exchange, url, body)))
    if (not found or len({value for value, _, _ in found}) != 1
            or len({expires for _, expires, _ in found if expires is not None}) > 1):
        raise ValueError(f"Missing/conflicting official listing date or expiry: {symbol}")
    return next((item for item in found if item[1] is not None), found[0])
