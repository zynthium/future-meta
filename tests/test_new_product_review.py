"""Counterexamples found during the complete new-product pipeline review."""

import io
import sys
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import collect_settle_params as collector
import new_product_discovery as discovery
from new_product_rules import parse_bundle
from official_documents import as_html
from test_new_product_pipeline import HOME, PRODUCT, NOTICE, DOC, website, docx
from test_new_product_rules import CONTRACT, LAUNCH
import tempfile


class NewProductReviewTests(unittest.TestCase):
    def setUp(self):
        # Every unmocked exchange transport is a test failure, never a network
        # attempt, including the native curl client and Chrome fallback.
        for target in ("official_access.requests.request", "curl_cffi.requests.request",
                       "collection_transport.Context._chrome"):
            guard = patch(target, side_effect=AssertionError("unmocked official transport"))
            guard.start()
            self.addCleanup(guard.stop)

    def bundle(self, contract=CONTRACT, notice=LAUNCH):
        return parse_bundle("GFEX", "aa", DOC, contract, NOTICE, notice, "2026-11-26")

    def test_conflicting_second_launch_batch_is_not_ignored(self):
        notice = LAUNCH + '<p>首批上市交易合约为AA2706、AA2708。</p>'.encode()
        with self.assertRaisesRegex(ValueError, "launch batch"):
            self.bundle(notice=notice)

    def test_global_navigation_cannot_fetch_another_products_blocked_attachment(self):
        site = website()
        other = HOME + 'other-contract.pdf'
        site[HOME] += f'<a href="{other}">其他品种期货合约及规则设计说明</a>'.encode()
        calls = []

        def fetch(url):
            calls.append(url)
            if url == other:
                return b'<script>anti_bot_challenge()</script>'
            return site[url]

        with tempfile.TemporaryDirectory() as directory:
            with patch.object(collector, 'fetch_with_browser_fallback', side_effect=fetch):
                result = discovery.discover('GFEX', 'aa', '2026-11-26', collector.RawStore(Path(directory), None, False))
        self.assertEqual(result['launch_date'], '2026-11-26')
        self.assertNotIn(other, calls)

    def test_campaign_directory_does_not_fetch_unrelated_empty_anchor(self):
        site = website()
        directory = HOME + "index/othercontents/2026_AA/"
        product_manual = directory + "manual-AA_f.html"
        unrelated_dead_link = directory + "manual-BB.pdf"
        site[HOME] += f'<a href="{directory}">AA</a>'.encode()
        site[directory] = (
            f'<div><a href="{product_manual}"></a>'
            f'<a href="{unrelated_dead_link}"></a></div>'
        ).encode()
        site[product_manual] = b"<div></div>"
        calls = []

        def fetch(url):
            calls.append(url)
            return site[url]

        with tempfile.TemporaryDirectory() as directory_path:
            with patch.object(collector, "fetch_with_browser_fallback", side_effect=fetch):
                result = discovery.discover(
                    "GFEX", "aa", "2026-11-26",
                    collector.RawStore(Path(directory_path), None, False),
                )
        self.assertEqual(result["launch_date"], "2026-11-26")
        self.assertIn(product_manual, calls)
        self.assertNotIn(unrelated_dead_link, calls)

    def test_direct_product_notice_does_not_expand_a_global_catalog_again(self):
        site = website()
        catalog = HOME + 'global-notices.html'
        site[HOME] += f'<a href="{catalog}">通知公告</a>'.encode()
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(collector, 'fetch_with_browser_fallback', side_effect=lambda url: site[url]) as fetch:
                discovery.discover('GFEX', 'aa', '2026-11-26', collector.RawStore(Path(directory), None, False))
        self.assertNotIn(catalog, [call.args[0] for call in fetch.call_args_list])

    def test_global_notice_catalog_remains_available_when_product_has_no_launch_link(self):
        site = website()
        site[PRODUCT] = CONTRACT
        catalog = HOME + 'global-notices.html'
        site[HOME] += f'<a href="{catalog}">通知公告</a>'.encode()
        site[catalog] = f'<div><a href="{NOTICE}">测试品种期货上市通知</a></div>'.encode()
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(collector, 'fetch_with_browser_fallback', side_effect=lambda url: site[url]) as fetch:
                result = discovery.discover('GFEX', 'aa', '2026-11-26', collector.RawStore(Path(directory), None, False))
        self.assertEqual(result['launch_date'], '2026-11-26')
        self.assertIn(catalog, [call.args[0] for call in fetch.call_args_list])

    def test_explicit_product_code_link_survives_chinese_identity_scoping(self):
        site = website()
        site[PRODUCT] = CONTRACT + f'<a href="{NOTICE}">AA期货上市通知</a>'.encode()
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(collector, 'fetch_with_browser_fallback', side_effect=lambda url: site[url]):
                result = discovery.discover('GFEX', 'aa', '2026-11-26', collector.RawStore(Path(directory), None, False))
        self.assertEqual(result['launch_date'], '2026-11-26')

    def test_media_reprint_is_not_an_official_launch_source(self):
        site = website()
        media = HOME + 'media.html'
        site[HOME] += f'<a href="{media}">期货日报｜测试品种期货上市首日</a>'.encode()
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(collector, 'fetch_with_browser_fallback', side_effect=lambda url: site[url]) as fetch:
                result = discovery.discover('GFEX', 'aa', '2026-11-26', collector.RawStore(Path(directory), None, False))
        self.assertEqual(result['sources'][1]['url'], NOTICE)
        self.assertNotIn(media, [call.args[0] for call in fetch.call_args_list])

    def test_later_contract_listing_still_searches_global_notices_after_launch_discovery(self):
        site = website()
        catalog = HOME + 'global-notices.html'
        site[HOME] += f'<a href="{catalog}">通知公告</a>'.encode()
        site[catalog] = '<table><tr><th>合约代码</th><th>上市日期</th></tr><tr><td>aa2708</td><td>20261127</td></tr></table>'.encode()
        bundle = self.bundle()
        bundle['entrypoints'] = [HOME]
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(collector, 'fetch_with_browser_fallback', side_effect=lambda url: site[url]), patch.object(discovery, 'fetch_gfex_contract_info', return_value=None):
                listing, _, source = discovery.listing_date(bundle, 'GFEX.aa2708', '2026-11-27',
                                                            collector.RawStore(Path(directory), None, False))
        self.assertEqual(listing, '2026-11-27')
        self.assertEqual(source['url'], catalog)

    def test_contract_delivery_month_scope_must_cover_the_launch_batch(self):
        body = CONTRACT.replace("1-12月".encode(), "6、12月".encode())
        with self.assertRaisesRegex(ValueError, "delivery month"):
            self.bundle(contract=body)

    def test_unresolved_contract_specific_scope_or_later_effective_date_fails(self):
        for note in ["本合约仅适用于AA2709及以后的合约。", "自2026年11月27日起施行。"]:
            with self.subTest(note=note), self.assertRaises(ValueError):
                self.bundle(contract=CONTRACT + f"<p>{note}</p>".encode())

    def test_docx_tracked_changes_cannot_silently_choose_inserted_values(self):
        original = docx(CONTRACT)
        xml = zipfile.ZipFile(io.BytesIO(original)).read("word/document.xml")
        # The fixtures use an automatically generated namespace prefix.
        prefix = xml.split(b":document", 1)[0].rsplit(b"<", 1)[1]
        xml = xml.replace(b"</" + prefix + b":body>", b"<" + prefix + b":ins/></" + prefix + b":body>")
        output = io.BytesIO()
        with zipfile.ZipFile(output, "w") as archive:
            archive.writestr("word/document.xml", xml)
        with self.assertRaisesRegex(ValueError, "tracked"):
            as_html(output.getvalue())

    def test_depth_limit_does_not_hide_a_conflicting_original(self):
        site = website()
        site[NOTICE] += '<a href="/level3.html">期货合约</a>'.encode()
        site[HOME + "level3.html"] = '<div><a href="/level4.html">期货合约</a></div>'.encode()
        site[HOME + "level4.html"] = '<div><a href="/level5.html">期货合约</a></div>'.encode()
        site[HOME + "level5.html"] = CONTRACT.replace(b"20", b"50")
        with tempfile.TemporaryDirectory() as directory:
            store = collector.RawStore(Path(directory), None, False)
            with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: site[url]):
                with self.assertRaisesRegex(ValueError, "depth"):
                    discovery.discover("GFEX", "aa", "2026-11-26", store)

    def test_inline_markup_in_launch_declaration_is_not_a_false_missing_source(self):
        site = website()
        site[NOTICE] = site[NOTICE].replace("测试品种".encode(), "<strong>测试</strong>品种".encode())
        with tempfile.TemporaryDirectory() as directory:
            store = collector.RawStore(Path(directory), None, False)
            with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: site[url]):
                result = discovery.discover("GFEX", "aa", "2026-11-26", store)
        self.assertEqual(result["launch_date"], "2026-11-26")

    def test_duplicate_listing_date_headers_cannot_choose_the_last_value(self):
        site = website()
        site[PRODUCT] += '<table><tr><th>合约代码</th><th>上市日期</th><th>上市日期</th></tr><tr><td>aa2708</td><td>20261126</td><td>20261127</td></tr></table>'.encode()
        bundle = self.bundle()
        bundle["entrypoints"] = [HOME]
        with tempfile.TemporaryDirectory() as directory:
            store = collector.RawStore(Path(directory), None, False)
            with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: site[url]), patch.object(discovery, "fetch_gfex_contract_info", return_value=None):
                with self.assertRaisesRegex(ValueError, "listing table"):
                    discovery.listing_date(bundle, "GFEX.aa2708", "2026-11-27", store)

    def test_pdf_layout_does_not_combine_independent_tables_into_one_specification(self):
        from official_documents import _layout_html
        text = "交易品种    测试品种\n交易代码    AA\n\n其他表格\n交易单位    1吨/手\n报价单位    元/吨\n最小变动价位    20元/吨\n合约月份    1-12月\n最后交易日    合约月份的第10个交易日"
        with self.assertRaises(ValueError):
            self.bundle(contract=_layout_html(text))

    def test_conflicting_contract_identity_aliases_fail(self):
        conflicting = CONTRACT.replace(b"</table>", '<tr><td>合约代码</td><td>BB</td></tr></table>'.encode())
        with self.assertRaisesRegex(ValueError, "aliases"):
            self.bundle(contract=conflicting)

    def test_catalog_base_href_resolves_relative_originals_and_rejects_foreign_base(self):
        html = '<html><head><base href="/originals/"></head><body><a href="contract.docx">期货合约</a></body></html>'.encode()
        self.assertEqual(discovery.links("GFEX", NOTICE, html), [(HOME + "originals/contract.docx", "期货合约")])
        with self.assertRaisesRegex(ValueError, "base URL"):
            discovery.links("GFEX", NOTICE, html.replace(b"/originals/", b"https://foreign.example/"))

    def test_redirect_cannot_relabel_another_exchanges_original_as_gfex(self):
        import requests
        import official_access
        import collection_transport as transport
        site = website()
        other = "https://www.shfe.com.cn/other-contract.docx"
        requested = []

        def http(method, url, **kwargs):
            requested.append(url)
            response = requests.Response()
            response._content_consumed = True
            if url == DOC:
                response.status_code = 302
                response.headers["Location"] = other
                response._content = b""
            else:
                response.status_code = 200
                response._content = site[DOC] if url == other else site[url]
            return response

        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            store = collector.RawStore(work / "raw", None, False)
            with patch.object(official_access.requests, "request", side_effect=http), patch("curl_cffi.requests.request", side_effect=http), transport.activate(work / "transport.json", "primary", "ubuntu-latest"):
                with self.assertRaises(ValueError):
                    discovery.discover("GFEX", "aa", "2026-11-26", store)
        self.assertNotIn(other, requested)
        official_access.validate_url(other)  # Scoped restriction must be reset.

    def test_listing_table_does_not_accept_a_weekend_listing_as_a_valid_date(self):
        site = website()
        site[PRODUCT] += '<table><tr><th>合约代码</th><th>上市日期</th></tr><tr><td>aa2708</td><td>20261128</td></tr></table>'.encode()
        bundle = self.bundle()
        bundle["entrypoints"] = [HOME]
        with tempfile.TemporaryDirectory() as directory:
            store = collector.RawStore(Path(directory), None, False)
            with patch.object(collector, "fetch_with_browser_fallback", side_effect=lambda url: site[url]), patch.object(discovery, "fetch_gfex_contract_info", return_value=None):
                with self.assertRaisesRegex(ValueError, "trading day"):
                    discovery.listing_date(bundle, "GFEX.aa2708", "2026-11-30", store)

    def test_redirected_directory_uses_final_path_and_preserves_it_in_handoff(self):
        import requests
        import official_access
        import collection_transport as transport
        urls = {HOME + "nested/index.html": b'<div><a href="product.html">AA</a></div>',
                HOME + "nested/product.html": CONTRACT + '<a href="launch.html">AA上市通知</a>'.encode(),
                HOME + "nested/launch.html": LAUNCH + '<a href="contract.docx">期货合约</a>'.encode(),
                HOME + "nested/contract.docx": docx(CONTRACT)}

        def http(method, url, **kwargs):
            response = requests.Response()
            response._content_consumed = True
            response.url = url
            if url == HOME:
                response.status_code = 302
                response.headers["Location"] = "/nested/index.html"
                response._content = b""
            else:
                response.status_code = 200
                response._content = urls[url]
            return response

        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            store = collector.RawStore(work / "raw", None, False)
            with patch.object(official_access.requests, "request", side_effect=http), patch("curl_cffi.requests.request", side_effect=http), transport.activate(work / "transport.json", "primary", "ubuntu-latest"):
                first = discovery.discover("GFEX", "aa", "2026-11-26", store)
            resumed = collector.RawStore(work / "raw", None, False)
            with patch.object(official_access.requests, "request", side_effect=AssertionError("cached directory must not be fetched again")), transport.activate(work / "transport.json", "backup", "macos-15-intel"):
                second = discovery.discover("GFEX", "aa", "2026-11-26", resumed)
            self.assertEqual(first, second)
            self.assertEqual(resumed.resolved_urls[HOME], HOME + "nested/index.html")

    def test_lost_successful_original_cannot_be_requested_again(self):
        import hashlib
        import requests
        import official_access
        import collection_transport as transport
        site = website()
        requested = []

        def http(method, url, **kwargs):
            requested.append(url)
            response = requests.Response()
            response.status_code = 200
            response._content = site[url]
            response._content_consumed = True
            return response

        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            store = collector.RawStore(work / "raw", None, False)
            with patch.object(official_access.requests, "request", side_effect=http), patch("curl_cffi.requests.request", side_effect=http), transport.activate(work / "transport.json", "primary", "ubuntu-latest"):
                discovery.discover("GFEX", "aa", "2026-11-26", store)
                count = len(requested)
                (work / "raw/gfex" / ("product-document-" + hashlib.sha256(HOME.encode()).hexdigest() + ".json")).unlink()
                with self.assertRaisesRegex(ValueError, "already succeeded"):
                    discovery.discover("GFEX", "aa", "2026-11-26", store)
                self.assertEqual(len(requested), count)
