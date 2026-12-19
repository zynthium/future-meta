"""Offline website -> cached originals -> rules -> daily rows -> next-run reuse."""

import copy
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile
from xml.etree import ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import collection_transport as transport
import collect_settle_params as collector
import incremental_inputs as inputs
import data_branch as branch
import new_product_admission as admission
import new_product_discovery as discovery
import official_access
from new_product_rules import parse_bundle
from official_documents import as_html
from test_new_product_rules import CONTRACT, LAUNCH

ROOT = Path(__file__).resolve().parents[1]
SITE = discovery.ROOTS["GFEX"].rstrip("/")
HOME, PRODUCT, NOTICE, DOC = (SITE + path for path in ("/", "/gfex/sspzaa/sspz.shtml", "/launch.html", "/contract.docx"))


def docx(html):
    from collect_contract_specs import TableText
    parser = TableText()
    parser.feed(html.decode())
    ns = "{http://schemas.openxmlformats.org/wordprocessingml/2006/main}"
    root = ET.Element(ns + "document")
    body = ET.SubElement(root, ns + "body")
    for table in parser.tables:
        tbl = ET.SubElement(body, ns + "tbl")
        for row in table:
            tr = ET.SubElement(tbl, ns + "tr")
            for cell in row:
                tc = ET.SubElement(tr, ns + "tc")
                p = ET.SubElement(tc, ns + "p")
                ET.SubElement(ET.SubElement(p, ns + "r"), ns + "t").text = cell
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as archive:
        archive.writestr("word/document.xml", ET.tostring(root))
    return out.getvalue()


def website():
    return {
        HOME: '<div><a href="/gfex/sspzaa/sspz.shtml">测试品种</a><a href="https://other.example/launch">新品种</a></div>'.encode(),
        PRODUCT: CONTRACT + '<a href="/launch.html">测试品种期货上市通知</a>'.encode(),
        NOTICE: LAUNCH.replace("、AA2707".encode(), b"") + '<a href="/contract.docx">测试品种期货合约</a>'.encode(),
        DOC: docx(CONTRACT),
    }


def record(symbol="aa2706", day="2026-11-26", exchange="GFEX"):
    return dict(exchange=exchange, symbol=symbol, date=day, variety=symbol.rstrip("0123456789"),
                fee_type="rate_per_10k", buy_margin_percent=10, sell_margin_percent=10,
                hedge_buy_margin_percent=10, hedge_sell_margin_percent=10,
                open_fee=1, close_yesterday_fee=1, close_today_fee=0, intraday_open_fee=1)


class NewProductPipelineTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.work = Path(self.temp.name)
        self.rules = json.loads((ROOT / "config/official-rules.json").read_text())
        self.state = {"checked_through": {ex: "2026-11-25" for ex in branch.EXCHANGES},
                      "source_versions": {}, "exceptions": {}}
        self.archive = {"contracts": [], "specs": []}
        self.store = collector.RawStore(self.work / "raw", None, False)
        self.site = website()

    def stage(self, records=None, lifecycles=None):
        return admission.stage(self.archive, self.state, self.rules,
                               records or [record()], lifecycles or {}, self.store)

    def persist(self, runtime, registry):
        rows = inputs.normalized_rows([record()], self.archive, runtime, {}, {})
        self.archive = {
            "contracts": [
                {
                    "id": idx,
                    "symbol": row["symbol"],
                    "listing_date": row["listing_date"],
                    "expiry_date": row["expiry_date"],
                }
                for idx, row in enumerate(rows, start=1)
            ],
            "specs": [
                {
                    "contract_id": idx,
                    "lot_size": row["lot_size"],
                    "tick_size": row["tick_size"],
                    "trading_date": row["listing_date"],
                    "trading_date_to": None,
                }
                for idx, row in enumerate(rows, start=1)
            ],
        }
        self.state["source_versions"]["new_products"] = registry
        self.state["checked_through"] = {ex: "2026-11-26" for ex in branch.EXCHANGES}

    def test_new_product_docx_discovery_normalization_and_next_round_without_requests(self):
        before = copy.deepcopy((self.archive, self.state, self.rules))
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]) as fetch:
            runtime, registry = self.stage()
        self.assertEqual(fetch.call_count, 4)
        self.assertEqual((self.archive, self.state, self.rules), before)
        bundle = registry["products"]["GFEX.aa"]
        self.assertEqual(bundle["sources"][0]["sha256"], hashlib.sha256(self.site[DOC]).hexdigest())
        exceptions = {}
        rows = inputs.normalized_rows([record()], self.archive, runtime, {}, exceptions)
        self.assertEqual((rows[0]["lot_size"], rows[0]["tick_size"]), (1.0, 20.0))
        self.assertEqual(rows[0]["listing_date"], "2026-11-26")
        self.assertIn("GFEX.aa2706@2026-11-26", exceptions["assumed_expiry"])
        self.persist(runtime, registry)
        self.state["checked_through"] = {ex: "2026-11-26" for ex in branch.EXCHANGES}
        self.store = collector.RawStore(self.work / "next-run", None, False)
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=AssertionError("extra request")):
            second, reused = self.stage([record(day="2026-11-27")])
        self.assertEqual(reused, registry)
        self.assertEqual(inputs.specification(second, "GFEX.aa2706", "2026-11-27")["lot_size"], 1.0)

    def test_new_contract_requires_explicit_listing_and_retains_original_product_rule(self):
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            runtime, registry = self.stage()
        self.persist(runtime, registry)
        self.state["checked_through"] = {ex: "2026-11-26" for ex in branch.EXCHANGES}
        self.store = collector.RawStore(self.work / "new-contract", None, False)
        self.site[PRODUCT] += '<table><tr><th>合约代码</th><th>上市日期</th></tr><tr><td>aa2708</td><td>20261127</td></tr></table>'.encode()
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]), patch.object(discovery, "fetch_gfex_contract_info", return_value=None):
            runtime, updated = self.stage([record("aa2708", "2026-11-27"), record(day="2026-11-27")])
        self.assertEqual(inputs.new_lifecycle(runtime, "GFEX.aa2708", "2026-11-27")[0], "2026-11-27")
        self.assertEqual(updated["products"]["GFEX.aa"]["latest_listing_source"]["url"], PRODUCT)
        self.assertNotIn("latest_listing_source", registry["products"]["GFEX.aa"])

    def test_new_contract_without_official_listing_fails_instead_of_guessing(self):
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            runtime, registry = self.stage()
        self.persist(runtime, registry)
        self.state["checked_through"] = {ex: "2026-11-26" for ex in branch.EXCHANGES}
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]), patch.object(discovery, "fetch_gfex_contract_info", return_value=None):
            with self.assertRaisesRegex(ValueError, "official listing date"):
                self.stage([record("aa2708", "2026-11-27"), record(day="2026-11-27")])

    def test_gfex_post_launch_contract_uses_official_contract_info_api_and_caches(self):
        import requests as req

        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            runtime, registry = self.stage()
        self.persist(runtime, registry)
        self.state["checked_through"] = {ex: "2026-12-14" for ex in branch.EXCHANGES}
        payload = json.dumps({
            "code": "0",
            "data": [{
                "tradeType": "0",
                "varietyOrder": "aa",
                "contractId": "aa2712",
                "unit": 1,
                "tick": 20.0,
                "startTradeDate": "20261215",
                "endTradeDate": "20271214",
            }],
        }).encode()
        resp = req.Response()
        resp.status_code = 200
        resp._content = payload
        resp.url = discovery.GFEX_CONTRACT_INFO_URL

        self.store = collector.RawStore(self.work / "gfex-roll", None, False)
        with (
            patch.object(official_access, "request", return_value=resp) as http,
            patch.object(collector, "fetch_with_browser_fallback", side_effect=AssertionError("no html crawl")),
        ):
            runtime, updated = self.stage([record("aa2712", "2026-12-15"), record(day="2026-12-15")])
        http.assert_called_once()
        self.assertEqual(inputs.new_lifecycle(runtime, "GFEX.aa2712", "2026-12-15"), ("2026-12-15", "2027-12-14", None))
        self.assertEqual(updated["products"]["GFEX.aa"]["latest_listing_source"]["url"], discovery.GFEX_CONTRACT_INFO_URL)
        self.assertEqual(updated["products"]["GFEX.aa"]["latest_listing_source"]["sha256"], hashlib.sha256(payload).hexdigest())
        admission.validate("GFEX.aa", updated["products"]["GFEX.aa"], "2026-12-15")

        # Resumed store reuses cached ContractInfo JSON without another HTTP request.
        resumed = collector.RawStore(self.work / "gfex-roll", None, False)
        with patch.object(official_access, "request", side_effect=AssertionError("cached")):
            listing, expires, _ = discovery.listing_date(registry["products"]["GFEX.aa"], "GFEX.aa2712", "2026-12-15", resumed)
        self.assertEqual((listing, expires), ("2026-12-15", "2027-12-14"))

        # Conflicting spec or missing contract from ContractInfo API still hard-fails.
        for bad_data, pattern in [
            ([{"tradeType": "0", "varietyOrder": "aa", "contractId": "aa2712", "unit": 1, "tick": 50.0, "startTradeDate": "20261215", "endTradeDate": "20271214"}], "specification changed"),
            ([], "Missing/ambiguous"),
            ([{"tradeType": "0", "varietyOrder": "aa", "contractId": "aa2712", "unit": 1, "tick": 20.0, "startTradeDate": "20261212", "endTradeDate": "20271214"}], "trading day"),
        ]:
            with self.subTest(pattern=pattern):
                bad_payload = json.dumps({"code": "0", "data": bad_data}).encode()
                bad_store = collector.RawStore(self.work / ("bad-" + hashlib.sha256(bad_payload).hexdigest()[:8]), None, False)
                with patch.object(discovery, "fetch_gfex_contract_info", return_value=(discovery.GFEX_CONTRACT_INFO_URL, bad_payload)):
                    with self.assertRaisesRegex(ValueError, pattern):
                        discovery.listing_date(registry["products"]["GFEX.aa"], "GFEX.aa2712", "2026-12-15", bad_store)

    def test_known_rule_conflicts_and_gaps_never_trigger_discovery(self):
        self.rules["specifications"].extend([
            dict(exchange="GFEX", product="aa", valid_from="2020-01-01", lot_size=1, tick_size=tick)
            for tick in (10, 20)
        ])
        with patch.object(admission, "discover", side_effect=AssertionError("discovery")):
            runtime, _ = self.stage()
            with self.assertRaisesRegex(ValueError, "conflicting"):
                inputs.normalized_rows([record()], self.archive, runtime, {}, {})

    def test_missing_or_changed_documents_fail_without_checkpoint_mutation(self):
        original = copy.deepcopy(self.state)
        for changed in [b"<html>captcha</html>", docx(CONTRACT.replace(b"20", b"50"))]:
            store = collector.RawStore(self.work / hashlib.sha256(changed).hexdigest(), None, False)
            site = dict(self.site, **{DOC: changed})
            with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: site[url]):
                with self.assertRaises(ValueError):
                    admission.stage(self.archive, self.state, self.rules, [record()], {}, store)
        self.assertEqual(self.state, original)

    def test_corrupt_registry_binding_and_raw_handoff_are_rejected(self):
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            runtime, registry = self.stage()
        self.persist(runtime, registry)
        self.state["checked_through"] = {ex: "2026-11-26" for ex in branch.EXCHANGES}
        registry["products"]["GFEX.aa"]["tick_size"] = 99
        with self.assertRaisesRegex(ValueError, "binding"):
            self.stage()
        wrapper = next((self.work / "raw" / "gfex").glob("*.json"))
        saved = json.loads(wrapper.read_text())
        saved["sha256"] = "0" * 64
        wrapper.write_text(json.dumps(saved))
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=AssertionError("re-fetch")):
            with self.assertRaisesRegex(ValueError, "SHA"):
                discovery.discover("GFEX", "aa", "2026-11-26", self.store)

    def test_expired_deadline_prevents_even_the_directory_request(self):
        with patch.dict(os.environ, {"FUTURE_META_ACCESS_DEADLINE": "2000-01-01T00:00:00+00:00"}):
            with patch.object(official_access.requests, "request", side_effect=AssertionError("network")):
                with self.assertRaises(official_access.AccessWindowClosed):
                    self.stage()

    def test_runner_handoff_reuses_navigation_and_remaining_attachment_budget(self):
        import requests
        import proxy_pool
        ledger = self.work / "transport.json"
        calls = []

        def response(body):
            value = requests.Response()
            value.status_code = 200
            value._content = body
            return value

        def http(method, url, **kwargs):
            calls.append((url, kwargs["client"]))
            if url == DOC:
                raise requests.ConnectionError("primary attachment transport failure")
            return response(self.site[url])

        with patch.object(official_access, "request", side_effect=http), \
                patch.object(proxy_pool.ProxyPool, "next_proxy",
                             side_effect=proxy_pool.ProxyUnavailable("offline test")):
            with transport.activate(ledger, "primary", "ubuntu-latest"):
                with self.assertRaises(transport.TransportUnavailable):
                    self.stage()
        self.assertEqual([client for url, client in calls if url == DOC], ["requests"])
        resumed = collector.RawStore(self.work / "raw", None, False)

        def backup_http(method, url, **kwargs):
            if url != DOC:
                raise AssertionError(f"repeat cached navigation HTTP: {url}")
            calls.append((url, kwargs["client"]))
            return response(self.site[DOC])

        with patch.object(official_access, "request", side_effect=backup_http), patch.object(transport.Context, "_chrome") as chrome:
            with transport.activate(ledger, "backup", "macos-15-intel"):
                runtime, registry = admission.stage(self.archive, self.state, self.rules, [record()], {}, resumed)
        chrome.assert_not_called()
        self.assertIn("GFEX.aa", registry["products"])
        ledger = json.loads(ledger.read_text())
        attempts = ledger["requests"][transport.request_key("GET", DOC)]["attempts"]
        self.assertEqual(len(attempts), 2)
        self.assertEqual(attempts[-1]["runner"], "macos-15-intel")
        self.assertEqual(attempts[-1]["client"], "curl_cffi")
        self.assertEqual(len(calls), 5)

    def test_navigation_budget_and_cross_exchange_links_are_enforced(self):
        site = website()
        site[PRODUCT] = '<div><a href="https://www.dce.com.cn/contract.docx">期货合约</a></div>'.encode()
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: site[url]) as fetch:
            with self.assertRaisesRegex(ValueError, "complete official launch"):
                self.stage()
        self.assertEqual(fetch.call_count, 2)
        self.store = collector.RawStore(self.work / "budget", None, False)
        with patch.object(discovery, "MAX_DOCUMENTS", 2), patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            with self.assertRaisesRegex(ValueError, "budget"):
                self.stage()

    def test_new_ine_product_is_not_lost_by_static_variety_filter(self):
        from test_official_browser_fallback import settlement
        fees = json.loads(settlement("20261126"))
        extra = dict(fees["Settlement"][0], INSTRUMENTID="zz2706", PRODUCTID="zz_f")
        fees["Settlement"].append(extra)
        margins = {"report_date": "20261126", "o_cursor": [dict(
            INSTRUMENTID="zz2706", PRODUCTID="zz_f", SPECLONGMARGINRATIO="0.1",
            SPECSHORTMARGINRATIO="0.1", HEDGLONGMARGINRATIO="0.1", HEDGSHORTMARGINRATIO="0.1"
        )]}
        with patch.object(self.store, "get", side_effect=lambda exchange, *args, **kwargs: json.dumps(margins if exchange == "INE" else fees).encode()):
            ine = collector.fetch_shfe_ine("2026-11-26", "INE", self.store)
            shfe = collector.fetch_shfe_ine("2026-11-26", "SHFE", self.store, ine_symbols={row["symbol"] for row in ine})
        self.assertEqual([row["symbol"] for row in ine], ["zz2706"])
        self.assertEqual([row["symbol"] for row in shfe], ["cu2701"])
        metadata = {"report_date": "20261126", "ContractBaseInfo": [dict(
            INSTRUMENTID="zz2706", TRADINGDAY="20261126", OPENDATE="20261126", EXPIREDATE="20270615"
        )]}
        self.assertEqual(inputs.cbi_lifecycles(metadata, "SHFE", "2026-11-26", ine_symbols={"zz2706"}),
                         {"INE.zz2706": ("2026-11-26", "2027-06-15")})

    def test_unknown_historical_product_cannot_be_implicitly_backfilled(self):
        self.state["checked_through"] = {ex: "2026-11-27" for ex in self.state["checked_through"]}
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            with self.assertRaisesRegex(ValueError, "historical review"):
                self.stage([record(day="2026-11-30")])

    def test_official_navigation_admission_works_for_each_exchange_without_name_whitelist(self):
        for exchange, home in discovery.ROOTS.items():
            with self.subTest(exchange=exchange):
                product = "AA" if exchange in ("CZCE", "CFFEX") else "aa"
                symbol = product + ("706" if exchange == "CZCE" else "2706")
                notice = LAUNCH
                if exchange == "CZCE":
                    notice = notice.replace(b"2706", b"706").replace(b"2707", b"707")
                site = {home: b'<div><a href="/products/aa/">AA</a></div>',
                        home + "products/aa/": CONTRACT + '<a href="/notice.html">AA上市通知</a>'.encode(),
                        home + "notice.html": notice + '<a href="/original.docx">期货合约</a>'.encode(),
                        home + "original.docx": docx(CONTRACT)}
                store = collector.RawStore(self.work / exchange, None, False)
                with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: site[url]):
                    runtime, registry = admission.stage(self.archive, self.state, self.rules,
                                                       [record(symbol, exchange=exchange),
                                                        record(product + ("707" if exchange == "CZCE" else "2707"), exchange=exchange)], {}, store)
                self.assertIn(f"{exchange}.{product}", registry["products"])
                self.assertEqual(inputs.specification(runtime, f"{exchange}.{symbol}", "2026-11-26")["tick_size"], 20)

    def test_new_contract_can_use_dated_official_cbi_instead_of_a_launch_batch_guess(self):
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            runtime, registry = self.stage()
        self.persist(runtime, registry)
        self.state["checked_through"] = {ex: "2026-11-26" for ex in self.state["checked_through"]}
        with patch.object(admission, "listing_date", side_effect=AssertionError("extra request")):
            runtime, _ = self.stage([record("aa2708", "2026-11-27"), record(day="2026-11-27")],
                                    {"2026-11-27": {"GFEX.aa2708": ("2026-11-27", "2027-08-13")}})
        self.assertEqual(inputs.new_lifecycle(runtime, "GFEX.aa2708", "2026-11-27"),
                         ("2026-11-27", "2027-08-13", None))

    def test_official_cbi_cannot_disagree_with_explicit_launch_batch_date(self):
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            with self.assertRaisesRegex(ValueError, "conflicts with launch-batch"):
                self.stage([record(day="2026-11-27")],
                           {"2026-11-27": {"GFEX.aa2706": ("2026-11-27", "2027-06-14")}})

    def test_omitted_active_launch_contract_blocks_the_entire_batch(self):
        self.site[NOTICE] = LAUNCH + '<a href="/contract.docx">期货合约</a>'.encode()
        original = copy.deepcopy(self.state)
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            with self.assertRaisesRegex(ValueError, "Incomplete official launch batch"):
                self.stage()
        self.assertEqual(self.state, original)

    def test_registry_without_corresponding_archive_cannot_be_reused(self):
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            runtime, registry = self.stage()
        self.persist(runtime, registry)
        self.archive["contracts"] = []
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=AssertionError("network")):
            with self.assertRaisesRegex(ValueError, "no archive baseline"):
                self.stage([record(day="2026-11-27")])

    def test_post_launch_contract_respects_month_scope_and_explicit_official_expiry(self):
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]):
            runtime, registry = self.stage()
        self.persist(runtime, registry)
        self.store = collector.RawStore(self.work / "listing-expiry", None, False)
        self.site[PRODUCT] += '<table><tr><th>合约代码</th><th>上市日期</th><th>最后交易日</th></tr><tr><td>aa2708</td><td>20261127</td><td>20270813</td></tr></table>'.encode()
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: self.site[url]), patch.object(discovery, "fetch_gfex_contract_info", return_value=None):
            admitted, _ = self.stage([record("aa2708", "2026-11-27"), record(day="2026-11-27")])
        self.assertEqual(inputs.new_lifecycle(admitted, "GFEX.aa2708", "2026-11-27"),
                         ("2026-11-27", "2027-08-13", None))
        bundle = registry["products"]["GFEX.aa"]
        bundle["delivery_months"] = [6]
        bundle["binding_sha256"] = admission.binding(bundle)
        with self.assertRaisesRegex(ValueError, "delivery month scope"):
            self.stage([record("aa2708", "2026-11-27"), record(day="2026-11-27")])

    def test_shfe_new_product_discovery_paginates_notices_skips_collateral_and_parses_shfe_wording(self):
        shfe_contract = """<html><body><table>
            <tr><td>交易品种</td><td>瓦楞原纸</td></tr>
            <tr><td>交易单位</td><td>60吨/手</td></tr>
            <tr><td>报价单位</td><td>元(人民币)/吨</td></tr>
            <tr><td>最小变动价位</td><td>1元/吨</td></tr>
            <tr><td>合约月份</td><td>1~12月</td></tr>
            <tr><td>最后交易日</td><td>合约月份的15日(遇国家法定节假日顺延,春节月份等最后交易日交易所可另行调整并通知)</td></tr>
            <tr><td>交易代码</td><td>CM</td></tr>
        </table></body></html>""".encode()
        shfe_site = {
            "https://www.shfe.com.cn/": (
                '<div><a href="/products/futures/energyandchemical/cm_f/">瓦楞原纸</a>'
                '<a href="/products/option/energyandchemical/cm_o/">瓦楞原纸</a>'
                '<a href="/publicnotice/notice/">公告通知</a></div>'
            ).encode(),
            "https://www.shfe.com.cn/products/futures/energyandchemical/cm_f/": (
                '<div><a href="/products/futures/energyandchemical/cm_f/attach/">交割商品</a>'
                '<a href="/products/futures/energyandchemical/cm_f/manual/">品种手册</a>'
                '<a href="/products/futures/energyandchemical/cm_f/standard_cm_f/">标准合约</a></div>'
            ).encode(),
            "https://www.shfe.com.cn/products/futures/energyandchemical/cm_f/standard_cm_f/": (
                '<div><a href="/products/futures/energyandchemical/cm_f/standard_cm_f/202612/t20261207_1.html">瓦楞原纸期货合约</a></div>'
            ).encode(),
            "https://www.shfe.com.cn/products/futures/energyandchemical/cm_f/standard_cm_f/202612/t20261207_1.html": shfe_contract,
            "https://www.shfe.com.cn/publicnotice/notice/": (
                '<script>var m_total = 5; var m_current = 0+1;</script>'
                '<div>2026-12-17</div>'
                '<a href="./202612/t20261217_1.html">关于瓦楞原纸期货合约上市挂牌基准价的通知</a>'
            ).encode(),
            "https://www.shfe.com.cn/publicnotice/notice/index_1.html": (
                '<script>var m_total = 5; var m_current = 1+1;</script>'
                '<div>2026-11-27</div>'
                '<a href="./202611/t20261127_1.html">上海期货交易所关于发布瓦楞原纸期货合约、期权合约和业务细则的公告</a>'
                '<a href="./202611/t20261127_2.html">关于瓦楞原纸期货上市交易有关事项的通知</a>'
            ).encode(),
            "https://www.shfe.com.cn/publicnotice/notice/202611/t20261127_1.html": (
                '<p>《上海期货交易所瓦楞原纸期货合约》现予以发布。上述合约与业务细则自发布之日起实施。'
                '2026年11月27日</p>'
                '<a href="./W020261127.docx">上海期货交易所瓦楞原纸期货合约</a>'
            ).encode(),
            "https://www.shfe.com.cn/publicnotice/notice/202611/W020261127.docx": docx(shfe_contract),
            "https://www.shfe.com.cn/publicnotice/notice/202611/t20261127_2.html": (
                '<p>瓦楞原纸期货自2026年12月18日(周五)起上市交易。'
                '三、挂牌合约CM2705、CM2706。</p>'
            ).encode(),
        }
        fetched = []

        def fake_fetch(url):
            fetched.append(url)
            if url not in shfe_site:
                raise AssertionError(f"Unexpected SHFE discovery fetch: {url}")
            return shfe_site[url]

        store = collector.RawStore(self.work / "shfe-cm", None, False)
        with patch.object(collector, "fetch_with_browser_fallback", side_effect=fake_fetch):
            bundle = discovery.discover("SHFE", "cm", "2026-12-18", store)
        self.assertEqual(bundle["launch_date"], "2026-12-18")
        self.assertEqual(bundle["launch_symbols"], ["SHFE.cm2705", "SHFE.cm2706"])
        self.assertEqual(bundle["delivery_months"], list(range(1, 13)))
        self.assertEqual((bundle["lot_size"], bundle["tick_size"]), (60.0, 1.0))
        self.assertEqual(bundle["expiry_rule"],
                         {"kind": "calendar_day", "day": 15, "adjustment": "next_trading_day"})
        self.assertEqual(bundle["contract_publication"]["published_on"], "2026-11-27")
        self.assertFalse(any("/option/" in url or "/attach/" in url or "/manual/" in url or "index_2.html" in url
                             for url in fetched))
