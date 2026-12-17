import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import socket
import sys
import tempfile
import time
from threading import Thread
import unittest
from unittest.mock import Mock, patch

import requests

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import collect_settle_params as collector
import collection_transport as transport
import official_access as access

URL = "https://www.shfe.com.cn/data/busiparamdata/future/Settlement20261103.dat"


def settlement(day="20261103"):
    return json.dumps(
        {
            "report_date": day,
            "update_date": f"{day} 16:10:00",
            "Settlement": [
                {
                    "INSTRUMENTID": "cu2701",
                    "PRODUCTID": "cu_f",
                    "TRADINGDAY": day,
                    "SPEC_LONGMARGINRATIO": "0.12",
                    "SPEC_SHORTMARGINRATIO": "0.12",
                    "LONGMARGINRATIO": "0.10",
                    "SHORTMARGINRATIO": "0.10",
                    "TRADEFEEUNIT": "5",
                    "TRADEFEERATION": "0",
                    "DISCOUNTRATE": "0",
                    "COMMODITYDELIVERYFEEUNIT": "0",
                }
            ],
        }
    ).encode()


class OfficialBrowserFallbackTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.store = collector.RawStore(Path(self.temp.name), None, False)
        self.playwright = Mock()
        self.browser = self.playwright.chromium.launch.return_value
        self.page = self.browser.new_page.return_value
        self.response = self.page.goto.return_value
        self.response.status = 200
        self.response.body.return_value = settlement()
        manager = Mock()
        manager.__enter__ = Mock(return_value=self.playwright)
        manager.__exit__ = Mock(return_value=False)
        self.manager = patch(
            "playwright.sync_api.sync_playwright", return_value=manager
        ).start()
        patch.object(collector, "get_chrome_path", return_value=None).start()
        patch.object(collector.time, "sleep").start()
        self.guard = patch.object(access, "guard_browser").start()
        self.remaining = patch.object(access, "remaining", return_value=None).start()
        self.http = patch.object(
            access,
            "request",
            side_effect=ConnectionResetError("Connection reset by peer"),
        ).start()
        self.addCleanup(patch.stopall)

    def fetch(self):
        return collector.fetch_shfe_ine("2026-11-03", "SHFE", self.store)

    def test_two_resets_then_one_chrome_navigation_preserves_bytes_and_cache(self):
        rows = self.fetch()
        self.assertEqual(rows[0]["symbol"], "cu2701")
        self.assertEqual(rows[0]["open_fee"], 5)
        self.assertEqual(rows[0]["close_today_fee"], 0)
        self.assertEqual(self.fetch(), rows)
        self.assertEqual(self.http.call_count, 2)
        self.page.goto.assert_called_once_with(URL, wait_until="domcontentloaded", timeout=15000)
        self.guard.assert_called_once_with(self.page, document_url=URL)
        self.browser.new_page.assert_called_once_with(
            java_script_enabled=False, service_workers="block"
        )
        self.browser.close.assert_called_once()
        wrapper = json.loads(
            (Path(self.temp.name) / "shfe/2026-11-03.json").read_text()
        )
        self.assertEqual(collector.RawStore.unpack(wrapper), settlement())

    def test_http_success_does_not_start_chrome(self):
        self.http.side_effect = None
        response = Mock(status_code=200, content=settlement())
        self.http.return_value = response
        self.assertEqual(self.fetch()[0]["open_fee"], 5)
        self.http.assert_called_once()
        self.manager.assert_not_called()
        response.close.assert_called_once()

    def test_ine_reuses_same_settlement_without_another_http_or_browser_attempt(self):
        doc = json.loads(settlement())
        fee = dict(doc["Settlement"][0], INSTRUMENTID="sc2701", PRODUCTID="sc_f")
        doc["Settlement"].append(fee)
        self.response.body.return_value = json.dumps(doc).encode()
        margin_url = "https://www.ine.cn/data/tradedata/future/dailydata/js20261103.dat"
        margin = {
            "report_date": "20261103",
            "o_cursor": [
                {
                    "INSTRUMENTID": "sc2701",
                    "SPECLONGMARGINRATIO": "0.15",
                    "SPECSHORTMARGINRATIO": "0.15",
                    "HEDGLONGMARGINRATIO": "0.10",
                    "HEDGSHORTMARGINRATIO": "0.10",
                }
            ],
        }
        self.store.save("INE", "2026-11-03", margin_url, json.dumps(margin).encode())
        self.fetch()
        rows = collector.fetch_shfe_ine("2026-11-03", "INE", self.store)
        collector.validate_records(rows, "INE", "2026-11-03", True)
        self.assertEqual(rows[0]["symbol"], "sc2701")
        self.assertEqual(rows[0]["open_fee"], 5)
        self.assertEqual(self.http.call_count, 2)
        self.page.goto.assert_called_once()

    def test_unapproved_url_is_rejected_before_any_transport(self):
        with self.assertRaises(ValueError):
            collector.fetch_with_browser_fallback("https://example.com/data.dat")
        self.http.assert_not_called()
        self.manager.assert_not_called()

    def test_legacy_ine_daily_fee_without_row_date_uses_validated_report_date(self):
        day = "2018-03-26"
        fee_doc = json.loads(settlement("20180326"))
        self.store.save(
            "SHFE",
            day,
            URL.replace("20261103", "20180326"),
            json.dumps(fee_doc).encode(),
        )
        daily_row = {
            "INSTRUMENTID": "sc1809",
            "TRADEFEEUNIT": "20",
            "SPECLONGMARGINRATIO": "0.07",
            "SPECSHORTMARGINRATIO": "0.07",
            "HEDGLONGMARGINRATIO": "0.07",
            "HEDGSHORTMARGINRATIO": "0.07",
        }
        url = "https://www.ine.cn/data/tradedata/future/dailydata/js20180326.dat"
        daily = {"report_date": "20180326", "o_cursor": [daily_row]}
        self.store.save("INE", day, url, json.dumps(daily).encode())
        rows = collector.fetch_shfe_ine(day, "INE", self.store)
        collector.validate_records(rows, "INE", day, True)
        self.assertEqual(rows[0]["open_fee"], 20)
        self.assertEqual(rows[0]["close_today_fee"], 0)
        self.http.assert_not_called()
        daily_row["TRADINGDAY"] = "20180323"
        self.store.save("INE", day, url, json.dumps(daily).encode())
        with self.assertRaisesRegex(ValueError, "date"):
            collector.fetch_shfe_ine(day, "INE", self.store)

    def test_browser_http_error_stops_after_third_attempt_without_caching(self):
        self.response.status = 503
        with self.assertRaisesRegex(RuntimeError, "503") as error:
            self.fetch()
        self.assertIn("ConnectionResetError", str(error.exception))
        self.assertEqual(self.http.call_count, 2)
        self.page.goto.assert_called_once()
        self.response.body.assert_not_called()
        self.browser.close.assert_called_once()
        self.assertFalse((Path(self.temp.name) / "shfe/2026-11-03.json").exists())

    def test_browser_old_date_or_challenge_page_cannot_supply_current_parameters(self):
        for body in (
            settlement("20261102"),
            b"<html>challenge</html>",
            b'{"report_date":"20261103","Settlement":[]}',
        ):
            with self.subTest(body=body):
                store = collector.RawStore(
                    Path(self.temp.name) / str(len(body)), None, False
                )
                self.response.body.return_value = body
                with self.assertRaises(ValueError):
                    rows = collector.fetch_shfe_ine("2026-11-03", "SHFE", store)
                    collector.validate_records(rows, "SHFE", "2026-11-03", True)

    def test_browser_row_date_mismatch_fails_even_if_report_date_is_current(self):
        doc = json.loads(settlement())
        doc["Settlement"][0]["TRADINGDAY"] = "20261102"
        self.response.body.return_value = json.dumps(doc).encode()
        with self.assertRaisesRegex(ValueError, "date"):
            self.fetch()

    def test_window_closure_during_http_is_not_retried_or_sent_to_chrome(self):
        self.http.side_effect = access.AccessWindowClosed("closed")
        with self.assertRaises(access.AccessWindowClosed):
            self.fetch()
        self.http.assert_called_once()
        self.manager.assert_not_called()

    def test_window_closure_after_two_http_attempts_prevents_browser_start(self):
        self.remaining.side_effect = access.AccessWindowClosed("closed")
        with self.assertRaises(access.AccessWindowClosed):
            self.fetch()
        self.assertEqual(self.http.call_count, 2)
        self.manager.assert_not_called()

    def test_window_closure_during_browser_setup_prevents_navigation_and_closes_browser(
        self,
    ):
        self.remaining.side_effect = [None, None, access.AccessWindowClosed("closed")]
        with self.assertRaises(access.AccessWindowClosed):
            self.fetch()
        self.page.goto.assert_not_called()
        self.browser.close.assert_called_once()

    def test_navigation_timeout_is_limited_by_remaining_window(self):
        self.remaining.return_value = 0.5
        self.fetch()
        self.page.goto.assert_called_once_with(URL, wait_until="domcontentloaded", timeout=500)

    def test_window_closure_during_driver_startup_prevents_chrome_launch(self):
        self.remaining.side_effect = [None, access.AccessWindowClosed("closed")]
        with self.assertRaises(access.AccessWindowClosed):
            self.fetch()
        self.playwright.chromium.launch.assert_not_called()
        self.page.goto.assert_not_called()


class OfficialDocumentGuardTests(unittest.TestCase):
    def setUp(self):
        self.page = Mock()
        self.session = self.page.context.new_cdp_session.return_value
        self.environment = patch.dict(os.environ, {}, clear=True)
        self.environment.start()
        self.addCleanup(self.environment.stop)

    def install(self):
        access.guard_browser(self.page, document_url=URL)
        return self.session.on.call_args.args[1]

    def event(self, url=URL, resource_type="Document", method="GET"):
        return {
            "requestId": "one",
            "resourceType": resource_type,
            "request": {"url": url, "method": method},
        }

    def test_only_one_target_document_is_sent_without_a_deadline(self):
        paused = self.install()
        paused(self.event())
        paused(self.event())
        commands = [call.args[0] for call in self.session.send.call_args_list]
        self.assertEqual(commands, ["Fetch.enable", "Fetch.continueRequest", "Fetch.failRequest"])

    def test_assets_redirects_and_other_methods_are_blocked(self):
        paused = self.install()
        for event in (
            self.event(URL + "/favicon.ico", "Other"),
            self.event(resource_type="Script"),
            self.event("https://www.shfe.com.cn/redirect.dat"),
            self.event("https://example.com/redirect.dat"),
            self.event(method="POST"),
        ):
            paused(event)
        commands = [call.args[0] for call in self.session.send.call_args_list]
        self.assertNotIn("Fetch.continueRequest", commands)
        self.assertEqual(commands.count("Fetch.failRequest"), 5)

    def test_cutoff_still_blocks_the_target_document(self):
        paused = self.install()
        with patch.object(access, "remaining", side_effect=access.AccessWindowClosed("closed")):
            paused(self.event())
        self.assertEqual(self.session.send.call_args.args[0], "Fetch.failRequest")

    def test_default_dce_guard_keeps_its_multi_resource_behavior(self):
        with patch.dict(os.environ, {"FUTURE_META_ACCESS_DEADLINE": "2026-11-03T20:00:00+08:00"}), patch.object(access, "remaining", return_value=30):
            access.guard_browser(self.page)
            paused = self.session.on.call_args.args[1]
            paused(self.event("http://www.dce.com.cn/challenge.js", "Script"))
        self.assertEqual(self.session.send.call_args.args[0], "Fetch.continueRequest")

    def test_page_close_cancels_pending_interception_without_hiding_active_errors(self):
        from playwright.sync_api import Error

        paused = self.install()
        for closed in (True, False):
            with self.subTest(closed=closed):
                self.page.is_closed.return_value = closed
                self.session.send.side_effect = Error("Target page has been closed")
                if closed:
                    paused(self.event(resource_type="Other"))
                else:
                    with self.assertRaises(Error):
                        paused(self.event(resource_type="Other"))

    def test_cancelled_interception_is_ignored_while_page_is_still_open(self):
        from playwright.sync_api import Error

        paused = self.install()
        self.page.is_closed.return_value = False
        for method in ("Fetch.continueRequest", "Fetch.failRequest"):
            with self.subTest(method=method):
                self.session.send.side_effect = Error(
                    f"CDPSession.send: Protocol error ({method}): Invalid InterceptionId."
                )
                paused(self.event(resource_type="Other"))


class StaticDocumentChromeIntegrationTests(unittest.TestCase):
    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_error_document_cannot_open_targets_or_load_resources(self):
        body = b'''<!doctype html><script>
            window.open('/popup');
            navigator.serviceWorker.register('/service-worker.js');
            fetch('/extra');
            </script><img src="/image.png"><link rel="icon" href="/favicon.ico">'''
        received = []

        class Fixture(BaseHTTPRequestHandler):
            def do_GET(self):
                received.append(self.path)
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            url = f"http://127.0.0.1:{server.server_port}/document"

            def check_fixture(value):
                if value != url:
                    raise AssertionError("Integration test attempted a non-fixture URL")

            with (
                patch.object(collector.RawStore, "check_url", side_effect=check_fixture),
                patch.object(collector, "fetch_with_retry", side_effect=RuntimeError("simulated local HTTP failure")),
                patch.dict(os.environ, {}, clear=True),
            ):
                actual = collector.fetch_with_browser_fallback(url)
            self.assertEqual(actual, body)
            self.assertEqual(received, ["/document"])
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=5)


class ChromePostTests(unittest.TestCase):
    def test_post_guard_fulfills_blank_document_and_only_sends_one_target_post(self):
        page = Mock()
        session = page.context.new_cdp_session.return_value
        with patch.dict(os.environ, {}, clear=True):
            access.guard_browser(page, request_url=URL, request_method="POST", request_body="trade_date=20261103")
        paused = session.on.call_args.args[1]
        origin = "https://www.shfe.com.cn/.future-meta-transport-blank"
        def event(url, method, resource, body=None):
            request = {"url": url, "method": method}
            if body is not None:
                request["postData"] = body
            return {"requestId": "one", "request": request, "resourceType": resource}
        paused(event(origin, "GET", "Document"))
        self.assertEqual(session.send.call_args.args[0], "Fetch.fulfillRequest")
        paused(event(URL, "POST", "Fetch", "trade_date=20261103"))
        self.assertEqual(session.send.call_args.args[0], "Fetch.continueRequest")
        for value in (event(URL, "POST", "Fetch", "trade_date=20261103"),
                      event(origin, "GET", "Document"), event(URL, "GET", "Document")):
            paused(value)
            self.assertEqual(session.send.call_args.args[0], "Fetch.failRequest")

    def test_fetch_get_guard_blocks_remote_document_assets_repeats_and_expired_requests(self):
        page = Mock()
        session = page.context.new_cdp_session.return_value
        with patch.dict(os.environ, {}, clear=True):
            access.guard_browser(page, request_url=URL)
        paused = session.on.call_args.args[1]
        def event(url=URL, resource="Fetch", method="GET"):
            return {"requestId": "one", "request": {"url": url, "method": method}, "resourceType": resource}
        paused(event("https://www.shfe.com.cn/.future-meta-transport-blank", "Document"))
        self.assertEqual(session.send.call_args.args[0], "Fetch.fulfillRequest")
        for value in (event(resource="Document"), event(URL + "/favicon.ico", "Other"),
                      event("https://example.com/escape"), event(method="POST")):
            paused(value)
            self.assertEqual(session.send.call_args.args[0], "Fetch.failRequest")
        with patch.object(access, "remaining", side_effect=access.AccessWindowClosed("closed")):
            paused(event())
        self.assertEqual(session.send.call_args.args[0], "Fetch.failRequest")
        paused(event())
        self.assertEqual(session.send.call_args.args[0], "Fetch.continueRequest")
        paused(event())
        self.assertEqual(session.send.call_args.args[0], "Fetch.failRequest")

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_get_reads_csv_attachment_without_download_navigation_or_extra_requests(self):
        payloads = {
            "/parameters.csv": ("text/csv", b"symbol,fee\r\nIF2611,0.000023\r\n\x00\xff"),
            "/challenge.html": ("text/html", b"""<!doctype html><script>
                window.open('/popup'); navigator.serviceWorker.register('/worker.js');
                fetch('/extra'); </script><img src='/image.png'><link rel='icon' href='/favicon.ico'>"""),
        }
        received = []
        class Fixture(BaseHTTPRequestHandler):
            def do_GET(self):
                received.append(self.path)
                if self.path not in payloads:
                    self.send_error(500)
                    return
                content_type, body = payloads[self.path]
                self.send_response(200)
                self.send_header("Content-Type", content_type)
                if self.path.endswith(".csv"):
                    self.send_header("Content-Disposition", 'attachment; filename="parameters.csv"')
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            def log_message(self, *args):
                pass
        server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            origin = f"http://127.0.0.1:{server.server_port}"
            def check_fixture(value):
                if not value.startswith(origin + "/"):
                    raise AssertionError("Attempted non-fixture URL")
            with patch.object(access, "validate_url", side_effect=check_fixture), patch.dict(os.environ, {}, clear=True):
                for path, (_, body) in payloads.items():
                    with self.subTest(path=path):
                        actual = collector.fetch_chrome(origin + path)
                        self.assertEqual(actual, body)
            self.assertEqual(received, list(payloads))
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=5)

    def test_fetch_chrome_sets_no_referrer_policy(self):
        playwright = Mock()
        browser = playwright.chromium.launch.return_value
        page = browser.new_page.return_value
        page.evaluate.return_value = {"status": 200, "body": list(b'{"code":"0"}')}
        manager = Mock()
        manager.__enter__ = Mock(return_value=playwright)
        manager.__exit__ = Mock(return_value=False)
        with (
            patch("playwright.sync_api.sync_playwright", return_value=manager),
            patch.object(collector, "get_chrome_path", return_value=None),
            patch.object(access, "guard_browser"),
            patch.object(access, "remaining", return_value=None),
        ):
            actual = collector.fetch_chrome(URL, method="POST", data={"trade_date": "20261103", "variety": ""})
        self.assertEqual(actual, b'{"code":"0"}')
        script = page.evaluate.call_args.args[0]
        self.assertIn("referrerPolicy: 'no-referrer'", script)

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_post_uses_browser_network_without_getting_home_or_altering_bytes(self):
        self.assertTrue(hasattr(collector, "fetch_chrome"), "Chrome POST transport is missing")
        body = b"\x00\xffraw response\r\n"
        received = []
        referers = []
        class Fixture(BaseHTTPRequestHandler):
            def do_GET(self):
                received.append(("GET", self.path, b""))
                self.send_error(500)
            def do_POST(self):
                request_body = self.rfile.read(int(self.headers["Content-Length"]))
                received.append(("POST", self.path, request_body))
                referers.append(self.headers.get("Referer"))
                self.send_response(200)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            def log_message(self, *args):
                pass
        server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            url = f"http://127.0.0.1:{server.server_port}/parameters"
            origin = f"http://127.0.0.1:{server.server_port}"
            def check_fixture(value):
                if not value.startswith(origin + "/"):
                    raise AssertionError("Attempted non-fixture URL")
            with patch.object(access, "validate_url", side_effect=check_fixture), patch.dict(os.environ, {}, clear=True):
                actual = collector.fetch_chrome(url, method="POST", data={"trade_date": "20261103", "variety": ""})
            self.assertEqual(actual, body)
            self.assertEqual(received, [("POST", "/parameters", b"trade_date=20261103&variety=")])
            self.assertEqual(referers, [None])
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=5)


CHALLENGE_HTML = b"""<!doctype html><html><body><script>
document.cookie = "EO-Bot-Js-Token=fixture-token; path=/";
setTimeout(function () { location.href = "/api"; }, 50);
</script>challenge</body></html>"""
WARMUP_STUCK_CHALLENGE_HTML = b"""<!doctype html><html><body><script>
document.cookie = "EO-Bot-Js-Token=fixture-token; path=/";
</script>challenge</body></html>"""
WARMUP_RELOAD_CHALLENGE_HTML = b"""<!doctype html><html><body><script>
document.cookie = "EO-Bot-Js-Token=fixture-token; path=/";
setTimeout(function () { location.href = "/ready"; }, 300);
</script>challenge</body></html>"""
GFEX_JSON = b'{"code":"0","msg":"fixture","data":[{"contractId":"li2712"}]}'


class GfexBrowserSessionTests(unittest.TestCase):
    """The GFEX WAF session must keep cookies and bound the form fallback."""

    def setUp(self):
        self.context_posts = []
        self.context_headers = []
        self.form_posts = []
        self.gets = []
        self.challenges = 1
        self.always_challenge = False
        self.context_mode = "html"
        self.form_mode = "json"
        self.warmup_mode = "plain"
        self.warmup_gets = 0
        context_posts, context_headers, form_posts, gets, state = (
            self.context_posts, self.context_headers, self.form_posts, self.gets, self)

        class Fixture(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def send_body(self, status, content_type, body):
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("EO-LOG-UUID", "fixture-eo-id")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                gets.append(self.path)
                if self.path == "/":
                    if state.warmup_mode == "stuck_challenge":
                        self.send_body(200, "text/html", WARMUP_STUCK_CHALLENGE_HTML)
                    elif state.warmup_mode == "reloading_challenge":
                        state.warmup_gets += 1
                        if state.warmup_gets == 1:
                            self.send_body(200, "text/html", WARMUP_RELOAD_CHALLENGE_HTML)
                        else:
                            self.send_body(200, "text/html", b"<!doctype html><title>gfex</title>")
                    else:
                        self.send_body(200, "text/html", b"<!doctype html><title>gfex</title>")
                elif self.path == "/ready":
                    self.send_body(200, "text/html", b"<!doctype html><title>gfex ready</title>")
                else:
                    # A challenge auto-reload of the API is not a data response.
                    self.send_body(404, "text/html", b"not found")

            def do_POST(self):
                payload = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                cookie = self.headers.get("Cookie") or ""
                if self.headers.get("X-Requested-With") == "XMLHttpRequest":
                    context_posts.append((self.path, payload, cookie))
                    context_headers.append({key.lower(): value for key, value in self.headers.items()})
                    if state.context_mode == "json":
                        self.send_body(200, "application/json", GFEX_JSON)
                    elif state.context_mode == "challenge":
                        self.send_body(200, "text/html", CHALLENGE_HTML)
                    elif state.context_mode == "522":
                        self.send_body(522, "text/html", b"origin down")
                    else:
                        self.send_body(200, "text/html", b"<html><body>maintenance</body></html>")
                    return
                form_posts.append((self.path, payload, cookie))
                if state.form_mode == "522":
                    self.send_body(522, "text/html", b"origin down")
                    return
                challenged = ("EO-Bot-Js-Token=fixture-token" not in cookie
                              and len(form_posts) <= state.challenges)
                if state.always_challenge or challenged:
                    self.send_body(200, "text/html", CHALLENGE_HTML)
                else:
                    self.send_body(200, "application/json", GFEX_JSON)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        self.thread = Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self.stop)
        self.origin = f"http://127.0.0.1:{self.server.server_port}"
        patch.object(access, "remaining", return_value=None).start()
        patch.object(access, "validate_url").start()
        patch.object(collector, "_is_gfex_url", return_value=True).start()
        self.addCleanup(patch.stopall)

    def stop(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)

    def fetch(self, warmups=None, timeout=15, **kwargs):
        with patch.object(collector, "GFEX_WARMUP_URLS", warmups or (self.origin + "/",)):
            return collector.fetch_gfex_chrome(
                self.origin + "/api",
                method="POST",
                timeout=timeout,
                data={"trade_date": "20261215", "variety": ""},
                **kwargs,
            )

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_form_submission_survives_body_disappearing_after_readiness(self):
        from playwright.sync_api import Page

        evaluate = Page.evaluate
        removed = []

        def without_body(page, expression, arg=None):
            if expression.startswith("(args) =>"):
                evaluate(page, "() => document.body.remove()")
                removed.append(True)
            return evaluate(page, expression, arg)

        with patch.object(Page, "evaluate", without_body):
            self.assertEqual(self.fetch(), GFEX_JSON)
        self.assertTrue(removed)
        self.assertEqual(len(self.form_posts), 2)

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_form_evaluate_error_cancels_navigation_wait_immediately(self):
        from playwright.sync_api import Error, Page

        evaluate = Page.evaluate
        failed_at = []

        def fail_submission(page, expression, arg=None):
            if expression.startswith("(args) =>"):
                failed_at.append(time.monotonic())
                raise Error("fixture document disappeared")
            return evaluate(page, expression, arg)

        with patch.object(Page, "evaluate", fail_submission):
            with self.assertRaisesRegex(requests.ConnectionError, "form submission failed"):
                self.fetch(timeout=5)
        self.assertEqual(len(failed_at), 1)
        self.assertLess(time.monotonic() - failed_at[0], 2)
        self.assertEqual(self.form_posts, [])

    def test_default_warmup_prefers_http_and_keeps_https_as_fallback(self):
        self.assertEqual(
            collector.GFEX_WARMUP_URLS,
            ("http://www.gfex.com.cn/", "https://www.gfex.com.cn/"),
        )

    def test_gfex_request_profile_uses_the_public_business_page_context(self):
        self.assertEqual(
            collector.GFEX_REFERER_URL,
            "http://www.gfex.com.cn/gfex/rjycs/ywcs.shtml",
        )

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_request_context_522_falls_back_to_form_and_logs_bounded_path_facts(self):
        self.context_mode = "522"
        diagnostics = {}
        with self.assertLogs("settle_collector", level="INFO") as logs:
            self.assertEqual(self.fetch(diagnostics=diagnostics), GFEX_JSON)
        self.assertEqual(len(self.context_posts), 1)
        self.assertEqual(len(self.form_posts), 2)
        request_headers = self.context_headers[0]
        self.assertEqual(request_headers["origin"], self.origin)
        self.assertEqual(request_headers["referer"], collector.GFEX_REFERER_URL)
        self.assertEqual(request_headers["accept-language"], "zh-CN,zh;q=0.9,en;q=0.8")
        self.assertIn('"path": "request_context"', "\n".join(logs.output))
        self.assertIn('"status": 522', "\n".join(logs.output))
        self.assertIn('"path": "top_level_form"', "\n".join(logs.output))
        self.assertNotIn("origin down", "\n".join(logs.output))
        self.assertEqual(diagnostics["fallback_trigger"], "real_http_5xx")
        self.assertEqual(diagnostics["request_context_status"], 522)
        self.assertEqual(diagnostics["top_level_form_status"], 200)
        self.assertEqual(diagnostics["request_context_eo_log_uuid"], "fixture-eo-id")
        self.assertEqual(diagnostics["top_level_form_eo_log_uuid"], "fixture-eo-id")

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_read_only_diagnostic_forces_real_form_request_without_claiming_real_522(self):
        self.context_mode = "json"
        diagnostics = {}
        with self.assertLogs("settle_collector", level="INFO") as logs:
            self.assertEqual(
                self.fetch(force_form_fallback=True, diagnostics=diagnostics),
                GFEX_JSON,
            )
        self.assertEqual(diagnostics["fallback_trigger"], "diagnostic_forced")
        self.assertEqual(diagnostics["request_context_status"], 200)
        self.assertEqual(diagnostics["top_level_form_status"], 200)
        self.assertEqual(len(self.context_posts), 1)
        self.assertEqual(len(self.form_posts), 2)
        combined = "\n".join(logs.output)
        self.assertIn("forcing top-level form", combined)
        self.assertNotIn("origin down", combined)

    def test_forced_fallback_requires_diagnostic_marker(self):
        with self.assertRaisesRegex(ValueError, "read-only diagnostic"):
            self.fetch(force_form_fallback=True)

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_diagnostic_can_submit_from_loaded_warmup_challenge_document(self):
        self.warmup_mode = "stuck_challenge"
        diagnostics = {}
        with self.assertLogs("settle_collector", level="WARNING") as logs:
            self.assertEqual(
                self.fetch(force_form_fallback=True, diagnostics=diagnostics, timeout=2),
                GFEX_JSON,
            )
        self.assertEqual(diagnostics["warmup"], "challenge_page_used_for_diagnostic")
        self.assertEqual(diagnostics["top_level_form_status"], 200)
        self.assertEqual(len(self.context_posts), 1)
        self.assertEqual(len(self.form_posts), 1)
        self.assertIn("submitting from the loaded challenge document", "\n".join(logs.output))

    def test_online_diagnostic_preserves_non_200_form_status_without_checkpoint_side_effects(self):
        with patch.object(
            collector,
            "fetch_gfex_chrome",
            side_effect=requests.HTTPError("Official Chrome HTTP 520: GFEX top-level response"),
        ):
            result = collector.run_gfex_online_diagnostic("2026-12-18")
        self.assertEqual(result["result"], "request_failed")
        self.assertEqual(result["error_type"], "HTTPError")
        self.assertEqual(result["top_level_form_status"], 520)

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_form_522_is_reported_as_http_without_replaying_the_form(self):
        self.context_mode = "html"
        self.form_mode = "522"
        with self.assertRaises(requests.HTTPError) as error:
            self.fetch()
        self.assertRegex(str(error.exception), r"^Official Chrome HTTP 522:")
        self.assertEqual(len(self.context_posts), 1)
        self.assertEqual(len(self.form_posts), 1)
        self.assertEqual(
            transport.failure_details(error.exception),
            {"error_type": "HTTPError", "http_status": 522, "reason": "http"},
        )

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_form_response_diagnostics_include_edgeone_uuid_without_body(self):
        self.context_mode = "html"
        with self.assertLogs("settle_collector", level="INFO") as logs:
            self.assertEqual(self.fetch(), GFEX_JSON)
        combined = "\n".join(logs.output)
        self.assertIn('"path": "request_context"', combined)
        self.assertIn('"path": "top_level_form"', combined)
        self.assertIn('"eo_log_uuid": "fixture-eo-id"', combined)
        self.assertNotIn("fixture-token", combined)
        self.assertNotIn(GFEX_JSON.decode(), combined)

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_request_context_returns_json_without_navigating_the_target(self):
        self.context_mode = "json"
        self.assertEqual(self.fetch(), GFEX_JSON)
        self.assertEqual(len(self.context_posts), 1)
        self.assertEqual(self.context_posts[0][1], b"trade_date=20261215&variety=")
        self.assertEqual(self.form_posts, [])

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_request_context_html_still_solves_challenge_and_replays_the_same_form_post(self):
        self.assertEqual(self.fetch(), GFEX_JSON)
        self.assertEqual(len(self.context_posts), 1)
        self.assertEqual(len(self.form_posts), 2)
        first, second = self.form_posts
        self.assertEqual(first[0], "/api")
        self.assertEqual(first[1], b"trade_date=20261215&variety=")
        self.assertNotIn("EO-Bot-Js-Token", first[2])
        self.assertEqual(second[0], "/api")
        self.assertEqual(second[1], b"trade_date=20261215&variety=")
        self.assertIn("EO-Bot-Js-Token=fixture-token", second[2])

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_request_context_challenge_falls_back_to_the_form_flow(self):
        self.context_mode = "challenge"
        self.assertEqual(self.fetch(), GFEX_JSON)
        self.assertEqual(len(self.context_posts), 1)
        self.assertEqual(len(self.form_posts), 2)
        self.assertIn("EO-Bot-Js-Token=fixture-token", self.form_posts[1][2])

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_https_warmup_failure_falls_back_to_http_origin(self):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            closed = probe.getsockname()[1]
        warmups = (f"https://127.0.0.1:{closed}/", self.origin + "/")
        self.assertEqual(self.fetch(warmups), GFEX_JSON)
        self.assertEqual(len(self.form_posts), 2)
        self.assertIn("EO-Bot-Js-Token=fixture-token", self.form_posts[1][2])

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_challenge_warmup_must_finish_reloading_before_it_counts_as_ready(self):
        self.warmup_mode = "reloading_challenge"
        self.context_mode = "json"
        self.assertEqual(self.fetch(), GFEX_JSON)
        self.assertIn("/ready", self.gets)
        self.assertEqual(len(self.context_posts), 1)

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_challenge_warmup_that_never_leaves_the_challenge_is_rejected(self):
        self.warmup_mode = "stuck_challenge"
        self.context_mode = "json"
        with self.assertRaisesRegex(requests.ConnectionError, "warm-up failed"):
            self.fetch(timeout=1)
        self.assertEqual(self.context_posts, [])
        self.assertEqual(self.form_posts, [])

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_non_json_non_challenge_response_is_not_a_success(self):
        posted = []

        class Maintenance(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def send_body(self, body):
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                self.send_body(b"<!doctype html><title>gfex</title>")

            def do_POST(self):
                self.rfile.read(int(self.headers.get("Content-Length", "0")))
                posted.append(self.path)
                self.send_body(b"<html><body>maintenance</body></html>")

        self.stop()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Maintenance)
        self.thread = Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.origin = f"http://127.0.0.1:{self.server.server_port}"
        with self.assertRaisesRegex(Exception, "not JSON"):
            self.fetch()
        self.assertEqual(posted, ["/api", "/api"])

    @unittest.skipUnless(collector.get_chrome_path(), "Local Chrome is not installed")
    def test_a_second_challenge_fails_instead_of_returning_challenge_html(self):
        self.always_challenge = True
        with self.assertRaisesRegex(Exception, "challenge replay is not JSON"):
            self.fetch()
        self.assertEqual(len(self.form_posts), 2)

    def test_challenge_markers_are_rejected_as_official_html(self):
        with self.assertRaisesRegex(ValueError, "WAF challenge"):
            collector.require_official_gfex_html(CHALLENGE_HTML)
        collector.require_official_gfex_html(b"<!doctype html><title>official</title>")


if __name__ == "__main__":
    unittest.main()
