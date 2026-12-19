import json
import sys
from pathlib import Path
import unittest
from unittest.mock import Mock, patch

import requests

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import official_access as access
import proxy_pool


class FakeResponse:
    def __init__(self, status_code=200, chunks=()):
        self.status_code = status_code
        self._chunks = list(chunks)
        self.closed = False

    def iter_content(self, size):
        for chunk in self._chunks:
            yield chunk

    def close(self):
        self.closed = True


class FakeSession:
    def __init__(self, response=None, error=None):
        self.response = response
        self.error = error
        self.calls = []
        self.closed = False
        self.trust_env = None

    def get(self, url, **kwargs):
        self.calls.append((url, kwargs))
        if self.error is not None:
            raise self.error
        return self.response

    def close(self):
        self.closed = True


def entry(proxy, exit_ip, *, ptype="http", latency=100, hosting=False,
          blocklisted=False, checks=None, name=None, uptime_7d=0, uptime_24h=0):
    return {
        "ptype": ptype,
        "proxy": proxy,
        "exit_ip": exit_ip,
        "latency": latency,
        "hosting": hosting,
        "blocklisted": blocklisted,
        "uptime_7d": uptime_7d,
        "uptime_24h": uptime_24h,
        "checks": checks if checks is not None else {
            "basic": {"state": "passed"},
            "confirm": {"state": "passed"},
            "content": {"state": "passed"},
            "https": {"state": "failed"},
        },
        "name": name,
    }


class ProxyPoolTests(unittest.TestCase):
    def test_proxy_url_requires_public_ipv4_http_address(self):
        self.assertEqual(proxy_pool.proxy_url("93.184.216.34:8080"),
                         "http://93.184.216.34:8080")
        for value in (None, "", "socks5://93.184.216.34:1080", "http://93.184.216.34:8080",
                      "93.184.216.34", "93.184.216.34:0", "93.184.216.34:70000",
                      "10.0.0.1:8080", "127.0.0.1:8080", "user:pass@93.184.216.34:8080",
                      "proxy.example:8080"):
            with self.subTest(value=value):
                self.assertIsNone(proxy_pool.proxy_url(value))

    def test_parse_candidates_filters_requires_passed_checks_and_prefers_non_hosting(self):
        good_checks = {"basic": {"state": "passed"}, "confirm": {"state": "passed"},
                       "content": {"state": "passed"}}
        failed = dict(good_checks, content={"state": "failed"})
        payload = json.dumps([
            entry("93.184.216.30:8080", "93.184.216.30", hosting=True, latency=10, name="hosting"),
            entry("93.184.216.34:8080", "93.184.216.34", hosting=False, latency=300, name="residential"),
            entry("93.184.216.34:9090", "93.184.216.34", hosting=False, latency=50, name="same-exit-cheaper"),
            entry("93.184.216.40:1080", "93.184.216.40", ptype="socks5", name="socks"),
            entry("93.184.216.41:8080", "93.184.216.41", checks=failed, name="content-failed"),
            entry("93.184.216.42:8080", "93.184.216.42", blocklisted=True, name="blocklisted"),
            entry("10.0.0.1:8080", "93.184.216.43", name="private-proxy"),
            entry("93.184.216.44:8080", "10.0.0.2", name="private-exit"),
        ]).encode()
        candidates = proxy_pool.parse_candidates(payload)
        self.assertEqual([c["url"] for c in candidates],
                         ["http://93.184.216.34:9090", "http://93.184.216.30:8080"])
        self.assertEqual(candidates[0]["exit_ip"], "93.184.216.34")
        self.assertFalse(candidates[0]["hosting"])

    def test_parse_candidates_prefers_sustained_uptime_over_single_latency(self):
        payload = json.dumps([
            entry("93.184.216.34:8080", "93.184.216.34", latency=50, uptime_7d=12, uptime_24h=80),
            entry("93.184.216.35:8080", "93.184.216.35", latency=400, uptime_7d=96, uptime_24h=100),
            entry("93.184.216.36:8080", "93.184.216.36", latency=300, uptime_7d=96, uptime_24h=90),
            entry("93.184.216.37:8080", "93.184.216.37", latency=100, uptime_7d=96, uptime_24h=95,
                  blocklisted=False),
        ]).encode()
        candidates = proxy_pool.parse_candidates(payload)
        self.assertEqual([c["exit_ip"] for c in candidates],
                         ["93.184.216.35", "93.184.216.37", "93.184.216.36", "93.184.216.34"])
        self.assertEqual(candidates[0]["uptime_7d"], 96.0)
        self.assertEqual(candidates[0]["uptime_24h"], 100.0)

    def test_select_proxy_verifies_candidates_in_order_within_budget(self):
        candidates = [
            {"url": "http://93.184.216.30:8080", "exit_ip": "93.184.216.30"},
            {"url": "http://93.184.216.34:8080", "exit_ip": "93.184.216.34"},
        ]
        with patch.object(proxy_pool, "load_candidates", return_value=candidates) as load, \
                patch.object(proxy_pool, "verify_proxy", side_effect=[False, True]) as verify:
            selected = proxy_pool.select_proxy(budget_seconds=10)
        self.assertEqual(selected, "http://93.184.216.34:8080")
        load.assert_called_once()
        self.assertEqual(verify.call_count, 2)
        self.assertEqual([call.args[0]["url"] for call in verify.call_args_list],
                         ["http://93.184.216.30:8080", "http://93.184.216.34:8080"])

    def test_select_proxy_reports_unavailable_when_none_verify_or_budget_is_spent(self):
        candidates = [{"url": "http://93.184.216.34:8080", "exit_ip": "93.184.216.34"}]
        with patch.object(proxy_pool, "load_candidates", return_value=candidates), \
                patch.object(proxy_pool, "verify_proxy", return_value=False):
            with self.assertRaises(proxy_pool.ProxyUnavailable):
                proxy_pool.select_proxy(budget_seconds=10)
        with patch.object(proxy_pool, "load_candidates") as load:
            for budget in (0, -1, float("nan"), float("inf"), True):
                with self.subTest(budget=budget), self.assertRaises(proxy_pool.ProxyUnavailable):
                    proxy_pool.select_proxy(budget_seconds=budget)
            load.assert_not_called()

    def test_proxy_pool_caches_list_reuses_verified_and_rotates_on_host_failure(self):
        candidates = [
            {"url": "http://93.184.216.30:8080", "exit_ip": "93.184.216.30", "https": False},
            {"url": "http://93.184.216.31:8080", "exit_ip": "93.184.216.31", "https": True},
            {"url": "http://93.184.216.32:8080", "exit_ip": "93.184.216.32", "https": True},
        ]
        pool = proxy_pool.ProxyPool()
        with patch.object(proxy_pool, "load_candidates", return_value=candidates) as load, \
                patch.object(proxy_pool, "verify_proxy", return_value=True) as verify:
            # HTTPS request skips http-only candidate without rejecting it for HTTP hosts.
            first_https = pool.next_proxy(host="shfe.com.cn", budget_seconds=10, require_https=True)
            self.assertEqual(first_https, "http://93.184.216.31:8080")
            # Reused without another canary check for the same or another HTTPS host.
            self.assertEqual(pool.next_proxy(host="ine.cn", budget_seconds=10, require_https=True),
                             "http://93.184.216.31:8080")
            self.assertEqual(verify.call_count, 1)
            # Marking failed on shfe rotates to the next HTTPS proxy, while ine can still reuse the first.
            pool.mark_failed("shfe.com.cn", first_https)
            second_https = pool.next_proxy(host="shfe.com.cn", budget_seconds=10, require_https=True)
            self.assertEqual(second_https, "http://93.184.216.32:8080")
            self.assertEqual(pool.next_proxy(host="ine.cn", budget_seconds=10, require_https=True),
                             "http://93.184.216.31:8080")
            # HTTP-only host (GFEX) can still use the earlier non-HTTPS candidate when excluding verified ones.
            http_only = pool.next_proxy(host="gfex.com.cn", budget_seconds=10,
                                        exclude={first_https, second_https}, require_https=False)
            self.assertEqual(http_only, "http://93.184.216.30:8080")
        load.assert_called_once()
        self.assertEqual(verify.call_count, 3)

    def test_proxy_pool_remembers_list_load_failure(self):
        pool = proxy_pool.ProxyPool()
        with patch.object(proxy_pool, "load_candidates",
                          side_effect=proxy_pool.ProxyUnavailable("down")) as load:
            for _ in range(2):
                with self.assertRaises(proxy_pool.ProxyUnavailable):
                    pool.next_proxy(host="shfe.com.cn", budget_seconds=10, require_https=True)
        load.assert_called_once()

    def test_load_candidates_reads_bounded_list_without_environment_proxies(self):
        body = json.dumps([entry("93.184.216.34:8080", "93.184.216.34")]).encode()
        response = FakeResponse(200, [body[:10], body[10:]])
        session = FakeSession(response)
        with patch.object(proxy_pool, "_new_session", return_value=session):
            candidates = proxy_pool.load_candidates(timeout=3)
        self.assertEqual([c["url"] for c in candidates], ["http://93.184.216.34:8080"])
        self.assertTrue(session.closed)
        self.assertEqual(session.calls[0][0], proxy_pool.PROXY_LIST_URL)
        self.assertEqual(session.calls[0][1]["timeout"], 3)
        self.assertTrue(session.calls[0][1]["stream"])
        self.assertFalse(session.calls[0][1]["allow_redirects"])
        self.assertNotIn("proxies", session.calls[0][1])

        for status, chunks in ((503, []), (200, [b"x" * (proxy_pool.MAX_LIST_BYTES + 1)]), (200, [b"not-json"])):
            with self.subTest(status=status), \
                    patch.object(proxy_pool, "_new_session",
                                 return_value=FakeSession(FakeResponse(status, chunks))):
                with self.assertRaises(proxy_pool.ProxyUnavailable):
                    proxy_pool.load_candidates(timeout=3)

    def test_verify_proxy_requires_matching_public_exit_ip_and_clean_response(self):
        candidate = {"url": "http://93.184.216.34:8080", "exit_ip": "93.184.216.34"}
        for status, chunks, expected in (
            (200, [b"93.184.216.34\n"], True),
            (200, [b"93.184.216.35\n"], False),
            (200, [b"10.0.0.1\n"], False),
            (200, [b"<html>blocked</html>"], False),
            (502, [b"93.184.216.34\n"], False),
            (200, [b"93.184.216.34" + b"x" * proxy_pool.CANARY_MAX_BYTES], False),
        ):
            session = FakeSession(FakeResponse(status, chunks))
            with self.subTest(status=status, chunks=chunks[:1]), \
                    patch.object(proxy_pool, "_new_session", return_value=session):
                self.assertIs(proxy_pool.verify_proxy(candidate, timeout=2), expected)
            self.assertTrue(session.closed)
            self.assertEqual(session.calls[0][0], proxy_pool.CANARY_URL)
            self.assertEqual(session.calls[0][1]["proxies"],
                             {"http": candidate["url"], "https": candidate["url"]})

        session = FakeSession(error=requests.ConnectionError("proxy unavailable"))
        with patch.object(proxy_pool, "_new_session", return_value=session):
            self.assertFalse(proxy_pool.verify_proxy(candidate, timeout=2))
        self.assertTrue(session.closed)


class OfficialAccessProxyTests(unittest.TestCase):
    OFFICIAL = "http://www.gfex.com.cn/u/interfacesWebTiFutAndOptSettle/loadList"

    def test_request_uses_validated_proxy_for_all_redirect_hops(self):
        response = Mock(status_code=200)
        with patch.object(access, "remaining", return_value=None), \
                patch.object(access.requests, "request", return_value=response) as send:
            actual = access.request("POST", self.OFFICIAL, proxy="http://93.184.216.34:8080",
                                    data={"trade_date": "20261215"}, timeout=30)
        self.assertIs(actual, response)
        self.assertEqual(send.call_args.kwargs["proxies"],
                         {"http": "http://93.184.216.34:8080", "https": "http://93.184.216.34:8080"})
        self.assertEqual(send.call_args.kwargs["data"], {"trade_date": "20261215"})

    def test_request_rejects_bad_proxy_or_caller_supplied_proxies(self):
        with patch.object(access, "remaining", return_value=None), \
                patch.object(access.requests, "request") as send:
            for proxy in ("socks5://93.184.216.34:1080", "http://127.0.0.1:8080",
                          "http://10.0.0.1:3128", "http://user:pass@93.184.216.34:8080",
                          "http://proxy.example:8080", "http://93.184.216.34:8080/path"):
                with self.subTest(proxy=proxy), self.assertRaises(ValueError):
                    access.request("GET", self.OFFICIAL, proxy=proxy)
            with self.assertRaises(ValueError):
                access.request("GET", self.OFFICIAL,
                               proxies={"http": "http://93.184.216.34:8080"})
        send.assert_not_called()


if __name__ == "__main__":
    unittest.main()
