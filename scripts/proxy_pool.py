"""Bounded proxy-scraper egress selection and per-runner rotation pool.

Uses the hourly public list published by
https://github.com/maximilianfeix/proxy-scraper. Only plain HTTP proxies are
considered because the pinned collector dependencies include no SOCKS
transport. Selection touches no exchange URL: each candidate is checked from
this runner against a neutral canary before an exchange request may use the
selected proxy.
"""

import ipaddress
import json
import math
import re
import time

import requests


PROXY_LIST_URL = "https://proxy-scraper.de/proxies.json"
CANARY_URL = "http://checkip.amazonaws.com/"
SELECTION_BUDGET_SECONDS = 20.0
PER_PROXY_TIMEOUT_SECONDS = 3.0
MAX_CANDIDATES = 24
MAX_LIST_BYTES = 4_000_000
CANARY_MAX_BYTES = 64
_CHECK_NAMES = ("basic", "confirm", "content")
_PROXY_PATTERN = re.compile(r"(\d{1,3}(?:\.\d{1,3}){3}):(\d{1,5})")


class ProxyUnavailable(RuntimeError):
    """No verified public HTTP proxy could be selected in budget."""


def _public_address(value):
    try:
        address = ipaddress.ip_address(str(value).strip())
    except ValueError:
        return None
    return address if address.version == 4 and address.is_global else None


def proxy_url(value):
    """Return a validated http://public-ip:port proxy URL, or None."""
    if not isinstance(value, str):
        return None
    match = _PROXY_PATTERN.fullmatch(value.strip())
    if not match or _public_address(match.group(1)) is None:
        return None
    port = int(match.group(2))
    if not 1 <= port <= 65535:
        return None
    return f"http://{match.group(1)}:{port}"


def _latency(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return math.inf
    return float(value) if math.isfinite(value) and value >= 0 else math.inf


def _percentage(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return 0.0
    return float(value) if math.isfinite(value) and value > 0 else 0.0


def parse_candidates(payload):
    """Parse proxy-scraper's JSON into capped, deterministically ranked proxies."""
    data = json.loads(payload)
    if not isinstance(data, list):
        raise ValueError("Proxy list is not a list")
    best_by_exit = {}
    for entry in data:
        if not isinstance(entry, dict) or entry.get("ptype") != "http":
            continue
        if entry.get("blocklisted"):
            continue
        checks = entry.get("checks")
        if not isinstance(checks, dict):
            continue
        if any(not isinstance(checks.get(name), dict)
               or checks[name].get("state") != "passed" for name in _CHECK_NAMES):
            continue
        url = proxy_url(entry.get("proxy"))
        exit_ip = entry.get("exit_ip")
        if url is None or _public_address(exit_ip) is None:
            continue
        https_check = checks.get("https")
        candidate = {
            "url": url,
            "exit_ip": exit_ip,
            "hosting": bool(entry.get("hosting")),
            "https": isinstance(https_check, dict) and https_check.get("state") == "passed",
            "uptime_7d": _percentage(entry.get("uptime_7d")),
            "uptime_24h": _percentage(entry.get("uptime_24h")),
            "latency": _latency(entry.get("latency")),
        }
        previous = best_by_exit.get(exit_ip)
        if previous is None or _rank(candidate) < _rank(previous):
            best_by_exit[exit_ip] = candidate
    candidates = sorted(best_by_exit.values(), key=_rank)
    return candidates[:MAX_CANDIDATES]


def _rank(candidate):
    # Track record outweighs a single latency sample: proxies passing the
    # canary can still be filtered at GFEX unless they stay up reliably.
    return (candidate["hosting"], -candidate["uptime_7d"],
            -candidate["uptime_24h"], candidate["latency"], candidate["url"])


def _new_session():
    session = requests.Session()
    session.trust_env = False
    return session


def _bounded_get(session, url, *, timeout, max_bytes, proxies=None):
    options = {"timeout": timeout, "stream": True, "allow_redirects": False}
    if proxies is not None:
        options["proxies"] = proxies
    response = session.get(url, **options)
    try:
        status = response.status_code
        if status != 200:
            return status, b""
        chunks, total = [], 0
        for chunk in response.iter_content(4096):
            if not chunk:
                continue
            total += len(chunk)
            if total > max_bytes:
                raise ValueError("Bounded response exceeded")
            chunks.append(chunk)
        return status, b"".join(chunks)
    finally:
        response.close()


def load_candidates(*, timeout):
    session = _new_session()
    try:
        status, body = _bounded_get(session, PROXY_LIST_URL, timeout=timeout,
                                    max_bytes=MAX_LIST_BYTES)
    except Exception as error:
        raise ProxyUnavailable("Proxy list unavailable") from error
    finally:
        session.close()
    if status != 200:
        raise ProxyUnavailable("Proxy list unavailable")
    try:
        return parse_candidates(body)
    except (ValueError, TypeError) as error:
        raise ProxyUnavailable("Proxy list invalid") from error


def verify_proxy(candidate, *, timeout):
    """Confirm from this runner that the proxy is live and keeps its exit IP."""
    session = _new_session()
    proxies = {"http": candidate["url"], "https": candidate["url"]}
    try:
        status, body = _bounded_get(session, CANARY_URL, timeout=timeout,
                                    max_bytes=CANARY_MAX_BYTES, proxies=proxies)
    except Exception:
        return False
    finally:
        session.close()
    if status != 200:
        return False
    try:
        observed = body.decode("ascii").strip()
    except UnicodeDecodeError:
        return False
    return _public_address(observed) is not None and observed == candidate["exit_ip"]


def _validate_budget(budget_seconds):
    if isinstance(budget_seconds, bool) or not isinstance(budget_seconds, (int, float)):
        raise ProxyUnavailable("Proxy selection budget exhausted")
    if not math.isfinite(budget_seconds) or budget_seconds <= 0:
        raise ProxyUnavailable("Proxy selection budget exhausted")
    return float(budget_seconds)


class ProxyPool:
    """Per-runner bounded cache of verified public HTTP proxies."""

    def __init__(self):
        self._candidates = None
        self._load_failed = False
        self._verified = []
        self._verified_urls = set()
        self._rejected = set()
        self._host_failed = {}

    def mark_failed(self, host, proxy):
        if host and proxy:
            self._host_failed.setdefault(host, set()).add(proxy)

    def next_proxy(self, *, host=None, budget_seconds, exclude=(), require_https=False):
        budget = _validate_budget(budget_seconds)
        blocked = set(exclude)
        if host:
            blocked |= self._host_failed.get(host, set())
        for candidate in self._verified:
            if candidate["url"] in blocked:
                continue
            if require_https and not candidate.get("https", True):
                continue
            return candidate["url"]
        if self._load_failed:
            raise ProxyUnavailable("Proxy list unavailable")
        deadline = time.monotonic() + budget
        if self._candidates is None:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise ProxyUnavailable("Proxy selection budget exhausted")
            try:
                self._candidates = load_candidates(timeout=max(0.2, min(10.0, remaining)))
            except ProxyUnavailable:
                self._load_failed = True
                raise
        for candidate in self._candidates:
            url = candidate["url"]
            if url in self._verified_urls or url in self._rejected or url in blocked:
                continue
            if require_https and not candidate.get("https", True):
                continue
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise ProxyUnavailable("Proxy selection budget exhausted")
            if verify_proxy(candidate, timeout=max(0.2, min(PER_PROXY_TIMEOUT_SECONDS, remaining))):
                self._verified.append(candidate)
                self._verified_urls.add(url)
                return url
            self._rejected.add(url)
        raise ProxyUnavailable("No reachable proxy from this runner")


def select_proxy(*, budget_seconds, exclude=(), require_https=False):
    """Choose one live proxy within a bounded budget, or raise ProxyUnavailable."""
    pool = ProxyPool()
    return pool.next_proxy(budget_seconds=budget_seconds, exclude=exclude, require_https=require_https)
