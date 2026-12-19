"""Bounded official navigation and per-round attachment caching for new products."""

import hashlib
import json
import math
import re
from collections import deque
from datetime import date
from urllib.parse import urljoin, urldefrag, urlparse

from catalog_guard import Links, decode
from collect_contract_specs import DOMAINS, TableText
from new_product_rules import (NotProductDocument, compact, contract_fields,
                               contract_months, contract_publication, lifecycle_rule, official_source, parse_bundle,
                               specification_values)
from official_documents import as_html, visible_text

ROOTS = {exchange: "https://www." + domains[0] + "/" for exchange, domains in DOMAINS.items()}
# GFEX publishes its reviewed contract originals and working navigation on this
# origin. Do not disable TLS verification or silently downgrade a failed URL.
ROOTS["GFEX"] = "http://www.gfex.com.cn/"
GFEX_CONTRACT_INFO_URL = "http://www.gfex.com.cn/u/interfacesWebTtQueryContractInfo/loadList"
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
            self.notice_dates = []
            self.date_parts = {}
            self.date_field = None

        def handle_starttag(self, tag, attributes):
            classes = dict(attributes).get("class", "").split()
            if tag == "div" and "item_time" in classes:
                self.date_parts = {}
            if tag == "span" and set(classes) & {"dd", "yyMM"}:
                self.date_field = next(name for name in ("dd", "yyMM") if name in classes)
                self.date_parts[self.date_field] = ""
            if tag == "base" and dict(attributes).get("href"):
                self.bases.append(urldefrag(urljoin(url, dict(attributes)["href"]))[0])
            super().handle_starttag(tag, attributes)

        def handle_data(self, data):
            if self.date_field:
                self.date_parts[self.date_field] += data
            super().handle_data(data)

        def handle_endtag(self, tag):
            if tag == "span" and self.date_field:
                self.date_field = None
                if set(self.date_parts) == {"dd", "yyMM"}:
                    year, month = self.date_parts["yyMM"].strip().split(".")
                    self.notice_dates.append(date(int(year), int(month), int(self.date_parts["dd"].strip())).isoformat())
            super().handle_endtag(tag)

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
    # The exchange's static pager has a reviewed, one-based filename format.
    # Read the literal invocation; never execute its JavaScript.
    if exchange == "GFEX" and re.fullmatch(r"/gfex/tzts/list_yw(?:_\d+)?\.shtml", urlparse(url).path):
        pager = re.search(r"createPageHTML\('page_div',\s*(\d+),\s*(\d+),\s*'list_yw',\s*'shtml',\s*\d+\)", decode(body))
        if pager:
            total, current = map(int, pager.groups())
            if not 1 <= current <= total <= 1000:
                raise ValueError("Invalid official notice pagination")
            dates = parser.notice_dates or re.findall(r"(?<!\d)20\d{2}-\d{2}-\d{2}(?!\d)", visible_text(body))
            dates = [date.fromisoformat(value).isoformat() for value in dates]
            if not dates:
                raise ValueError("Official notice page lacks date coverage")
            if current < total:
                result.append((urljoin(url, f"list_yw_{current + 1}.shtml"),
                               "__notice_page__:" + min(dates)))
    if exchange == "SHFE" and re.fullmatch(r"/publicnotice/notice/(?:index_\d+\.html)?", urlparse(url).path):
        decoded = decode(body)
        total_match = re.search(r"\bvar\s+m_total\s*=\s*(\d+)\s*;", decoded)
        current_match = re.search(r"\bvar\s+m_current\s*=\s*(\d+)\s*\+\s*1\s*;", decoded)
        if total_match and current_match:
            total = int(total_match.group(1))
            current = int(current_match.group(1)) + 1
            if not 1 <= current <= total <= 1000:
                raise ValueError("Invalid official notice pagination")
            dates = re.findall(r"(?<!\d)20\d{2}-\d{2}-\d{2}(?!\d)", visible_text(body))
            dates = [date.fromisoformat(value).isoformat() for value in dates]
            if not dates:
                raise ValueError("Official notice page lacks date coverage")
            if current < total:
                result.append((urljoin(url, f"index_{current}.html"),
                               "__notice_page__:" + min(dates)))
    return result


def product_path(path, product):
    """Match the product code without promoting every sibling in a numeric directory."""
    parts = [part for part in path.lower().split("/") if part]
    if not parts:
        return False
    code = re.escape(product.lower())
    directories = parts if path.endswith("/") else parts[:-1]
    directory_pattern = r"(?:sspz)?" + code + r"(?:[-_][a-z0-9._-]*)?"
    if any(re.fullmatch(directory_pattern, part) for part in directories):
        return True
    if path.endswith("/"):
        return False
    filename = parts[-1]
    return re.search(
        r"(?:^|sspz|(?<![a-z0-9]))" + code + r"(?![a-z0-9])", filename
    ) is not None


def option_only(label, path=""):
    if path:
        lower = path.lower()
        if "/option/" in lower or re.search(r"(?:^|/)[a-z0-9]+_o(?:/|$)", lower):
            return True
    topic = label.replace("期货交易所", "")
    return "期权合约" in topic and re.search(r"期货(?:合约|和|、|及)", topic) is None


def non_contract_attachment(path, label):
    """Skip large non-contract collateral directories (delivery brands, brochures, warehouses)."""
    parts = {part for part in path.lower().split("/") if part}
    if parts & {"attach", "manual", "manual_guid", "brochure", "warehouses", "quality"}:
        return True
    return bool(re.search(r"可交割商品|交割仓库|交割厂库|检验机构|做市商|宣传手册|挂牌基准价|上市交割有关事项", label))


def catalog_page(html):
    decoded = decode(html)
    return (re.search(r"\bcreatePageHTML\s*\(", decoded) is not None
            or re.search(r"\bvar\s+m_total\s*=\s*\d+\s*;", decoded) is not None)


def original_links(outgoing):
    """A global menu's short product name is not a historical contract link."""
    return {url for url, label in outgoing if (
        urlparse(url).path.lower().endswith((".doc", ".docx", ".pdf"))
        or re.search(r"期货合约|合约原件", label))
        and not option_only(label)}


def walk(exchange, product, store, entrypoints, *, launch_only=False):
    """Use the same RawStore/transport ledger as daily files and runner handoff."""
    if (not isinstance(entrypoints, list) or not 1 <= len(entrypoints) <= 4
            or any(not isinstance(url, str) or not same_exchange(exchange, url) for url in entrypoints)):
        raise ValueError("Invalid official catalog entrypoints")
    queue = deque((url, 0, "") for url in entrypoints)
    scheduled = set(entrypoints)
    visited = set()
    names = set()
    found_contract = False
    found_launch = False
    direct_launch = False
    deferred = deque()
    publication_date = None
    while queue or deferred:
        if not queue:
            if launch_only and direct_launch:
                break
            queue, deferred = deferred, deque()
        url, depth, label = queue.popleft()
        if url in visited:
            continue
        if other_product(label, names, product):
            continue
        if compact(label) == "产品讲堂" or (names and compact(label) in ("上市品种", "交易品种")):
            continue
        if label.startswith("__notice_page__:"):
            if launch_only and direct_launch:
                continue
            if publication_date and label.split(":", 1)[1] <= publication_date:
                continue
        if launch_only and compact(label) in ("上市品种", "交易品种", "通知公告", "公告通知", "产品讲堂"):
            if direct_launch:
                continue
            deferred.append((url, depth, ""))
            continue
        if not same_exchange(exchange, url):
            raise ValueError("Unofficial new-product catalog entrypoint")
        if len(visited) >= MAX_DOCUMENTS:
            raise ValueError("New-product official navigation budget exhausted")
        visited.add(url)
        key = "product-document-" + hashlib.sha256(url.encode()).hexdigest()
        from official_access import restrict_domains

        with restrict_domains(DOMAINS[exchange]):
            body = store.get(exchange, None, url, key=key, browser_fallback=True)
        official_source(exchange, url, body)
        html = as_html(body)
        fields = None
        try:
            fields = contract_fields(html, product)
        except NotProductDocument:
            pass
        else:
            found_contract = True
            name = fields.get("交易品种", fields.get("合约标的物", ""))
            if name:
                names.add(name)
        resolved = store.resolved_urls.get(url, url)
        if not same_exchange(exchange, resolved):
            raise ValueError("Cached original resolved to another exchange")
        outgoing = links(exchange, resolved, html)
        text = compact(visible_text(html))
        if any(re.search(re.escape(name) + r"期货(?:合约)?自", text) for name in names):
            found_launch = True
            if found_contract or fields or original_links(outgoing):
                direct_launch = True
        elif found_contract and found_launch:
            direct_launch = True
        if not catalog_page(html):
            for name in names:
                published = contract_publication(html, name)
                if published:
                    publication_date = min(publication_date or published, published)
        yield url, body, html, outgoing
        candidates = []
        for target, label in outgoing:
            if other_product(label, names, product):
                continue
            if re.search(r"证券报|期货日报|新华财经|媒体聚焦", label):
                continue
            path = urlparse(target).path.lower()
            if path.endswith((".jpg", ".jpeg", ".png", ".gif", ".svg", ".webp")):
                continue
            code = bool(product_path(path, product)
                        or re.search(r"(?<![A-Za-z])" + re.escape(product) + r"(?![A-Za-z])", label, re.I))
            relevant = re.search(r"上市|新品种|交易品种|产品|通知公告|公告通知|期货合约|发布.*期货.*合约", label) or label.startswith("__notice_page__:")
            if option_only(label, path) or non_contract_attachment(path, label):
                continue
            if (code or relevant) and target not in scheduled:
                candidates.append((2 if label.startswith("__notice_page__:") else int(not code), target, label))
        next_candidates = []
        for _, target, label in sorted(set(candidates)):
            # Sibling directory pager hops (e.g. list_yw_2.shtml -> list_yw_3.shtml)
            # keep the same catalog depth; traversal remains bounded by MAX_DOCUMENTS
            # and publication_date.
            next_depth = depth if label.startswith("__notice_page__:") else depth + 1
            if next_depth > MAX_DEPTH:
                raise ValueError("Incomplete official navigation at depth limit")
            next_candidates.append((target, next_depth, label))
        for target, next_depth, label in next_candidates:
            if target not in scheduled:
                scheduled.add(target)
                queue.append((target, next_depth, label))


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
        if catalog_page(html):
            continue  # Directory excerpts are not complete launch declarations.
        # An original must be inline/direct in the launch notice or bound by
        # a dated, effective initial publication. A global menu is insufficient.
        targets = [(url, None) for url in {notice_url, *original_links(outgoing)} & set(specs)]
        # A separate initial rule notice can bind the original contract, when
        # it explicitly states its date and effectivity before the launch.
        for publication_url, publication_body, publication_html, publication_links in documents:
            if catalog_page(publication_html):
                continue
            for contract_url in original_links(publication_links) & set(specs):
                name = specs[contract_url][1].get("交易品种", specs[contract_url][1].get("合约标的物", ""))
                published = contract_publication(publication_html, name)
                if published:
                    targets.append((contract_url, {"published_on": published,
                        "source": official_source(exchange, publication_url, publication_body)}))
        for contract_url, publication in sorted(targets, key=lambda item: item[0]):
            body, fields = specs[contract_url]
            name = fields.get("交易品种", fields.get("合约标的物", ""))
            text = compact(visible_text(html))
            if not name or not re.search(re.escape(name) + r"期货(?:合约)?自", text):
                continue
            bundle = parse_bundle(exchange, product, contract_url, body,
                                  notice_url, notice_body, observed)
            if publication:
                if publication["published_on"] > bundle["launch_date"]:
                    raise ValueError("Official contract publication is after launch")
                bundle["contract_publication"] = publication
            bundle["entrypoints"] = list(dict.fromkeys(entrypoints))
            found.append(bundle)
    if not found:
        raise ValueError(f"No complete official launch evidence for {exchange}.{product}")
    semantic = lambda b: {k: v for k, v in b.items() if k not in ("sources", "entrypoints", "contract_publication")}
    if any(semantic(bundle) != semantic(found[0]) for bundle in found):
        raise ValueError("Conflicting official new-product evidence")
    result = next((bundle for bundle in found if bundle.get("contract_publication")), found[0])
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


def fetch_gfex_contract_info(product, observed, store):
    """Fetch official GFEX ContractInfo JSON via the shared RawStore/transport."""
    from collect_settle_params import require_json_object
    from official_access import restrict_domains

    with restrict_domains(DOMAINS["GFEX"]):
        body = store.get(
            "GFEX",
            None,
            GFEX_CONTRACT_INFO_URL,
            key=f"contract-info-{product.lower()}-{observed}",
            form={"variety": product.lower(), "trade_type": "0"},
            body_validator=require_json_object,
        )
    return GFEX_CONTRACT_INFO_URL, body


def _parse_iso_yyyymmdd(raw):
    value = str(raw or "").strip()
    if re.fullmatch(r"\d{8}", value):
        value = f"{value[:4]}-{value[4:6]}-{value[6:]}"
    return date.fromisoformat(value).isoformat()


def _gfex_contract_info_listing(bundle, contract, observed, store):
    fetched = fetch_gfex_contract_info(bundle["product"], observed, store)
    if fetched is None:
        return None
    url, body = fetched
    doc = json.loads(body)
    if not isinstance(doc, dict) or str(doc.get("code", "")) != "0" or not isinstance(doc.get("data"), list):
        raise ValueError("Invalid official GFEX contract info response")
    product = bundle["product"].lower()
    matches = [
        row
        for row in doc["data"]
        if isinstance(row, dict)
        and str(row.get("tradeType", "")) == "0"
        and str(row.get("varietyOrder", "")).lower() == product
        and str(row.get("contractId", "")).lower() == contract.lower()
    ]
    if len(matches) != 1:
        raise ValueError(f"Missing/ambiguous official GFEX contract info: GFEX.{contract}")
    row = matches[0]
    unit = float(row["unit"])
    tick = float(row["tick"])
    if not (math.isfinite(unit) and math.isfinite(tick)) or (unit, tick) != (bundle["lot_size"], bundle["tick_size"]):
        raise ValueError("Official product specification changed before new contract listing")
    listing = _parse_iso_yyyymmdd(row.get("startTradeDate"))
    expires = _parse_iso_yyyymmdd(row.get("endTradeDate"))
    if not bundle["launch_date"] <= listing <= observed <= expires:
        raise ValueError("Official listing date contradicts observation")
    from incremental_inputs import trading_dates

    if not trading_dates(listing, listing):
        raise ValueError("Official listing date is not an admitted trading day")
    if date.fromisoformat(expires).weekday() >= 5:
        raise ValueError("Official expiry is not a trading day")
    return listing, expires, official_source("GFEX", url, body)


def listing_date(bundle, symbol, observed, store):
    """Require explicit official listing metadata for post-launch contracts."""
    exchange, contract = symbol.split(".")
    if exchange == "GFEX":
        gfex_result = _gfex_contract_info_listing(bundle, contract, observed, store)
        if gfex_result is not None:
            return gfex_result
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
