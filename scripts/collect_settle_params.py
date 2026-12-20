#!/usr/bin/env python3
"""
collect_settle_params.py - Unified Chinese Futures Settlement Parameters Collector.

Collects official daily/snapshot settlement parameters (margins, fees, and settle prices)
across all 6 Chinese futures exchanges:
- SHFE (Shanghai Futures Exchange)
- INE (Shanghai International Energy Exchange)
- CZCE (Zhengzhou Commodity Exchange)
- DCE (Dalian Commodity Exchange - with automated Ruishu 6 bypass)
- CFFEX (China Financial Futures Exchange)
- GFEX (Guangzhou Futures Exchange)

Output format (15 columns):
  date, exchange, symbol, variety,
  buy_margin_percent, sell_margin_percent, hedge_buy_margin_percent, hedge_sell_margin_percent,
  settle_price,
  fee_type, open_fee, close_yesterday_fee, close_today_fee, delivery_fee, intraday_open_fee
"""

import argparse
import base64
import csv
import hashlib
import json
import logging
import math
import os
import re
import sys
import tempfile
import time
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from contextlib import nullcontext
from datetime import date, timedelta
from functools import lru_cache
from html.parser import HTMLParser
from pathlib import Path
from typing import List, Optional, Set, Tuple
from xml.etree import ElementTree

import requests

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s [%(levelname)s] %(message)s",
    handlers=[logging.StreamHandler(sys.stdout)],
)
logger = logging.getLogger("settle_collector")

CSV_COLUMNS = [
    "date",
    "exchange",
    "symbol",
    "variety",
    "buy_margin_percent",
    "sell_margin_percent",
    "hedge_buy_margin_percent",
    "hedge_sell_margin_percent",
    "settle_price",
    "fee_type",
    "open_fee",
    "close_yesterday_fee",
    "close_today_fee",
    "delivery_fee",
    "intraday_open_fee",
]

INE_PRODUCTS = frozenset({"sc", "nr", "lu", "bc", "ec"})
REPO_ROOT = Path(__file__).resolve().parents[1]
OFFICIAL_RULES_PATH = REPO_ROOT / "config/official-rules.json"
CZCE_LEGACY_CLOSE_TODAY_PATH = REPO_ROOT / "config/czce-historical-close-today-2016-2017.json"
CZCE_NUMERIC_CLOSE_TODAY_START = "2017-06-23"


@lru_cache(maxsize=4)
def _approved_historical_closed_weekdays(year: int) -> frozenset:
    rules = json.loads(OFFICIAL_RULES_PATH.read_text(encoding="utf-8"))
    entry = (rules.get("lifecycle_calendars") or {}).get(str(year))
    if not entry or entry.get("assumption") is not None:
        raise ValueError(f"No verified official historical calendar for year {year}")
    return frozenset(date.fromisoformat(d) for d in entry["closed_weekdays"])


@lru_cache(maxsize=2)
def _czce_legacy_close_today_rules() -> tuple:
    payload = json.loads(CZCE_LEGACY_CLOSE_TODAY_PATH.read_text(encoding="utf-8"))
    return tuple(payload.get("surcharge_rules") or ())


def _resolve_czce_legacy_close_today_fee(
    date_str: str,
    variety: str,
    open_fee: Optional[float],
    fee_type: str,
    half_flag: str,
) -> float:
    flag = half_flag.strip().upper()
    if flag not in {"Y", "N"}:
        raise ValueError(f"Invalid CZCE legacy close-today flag {half_flag!r} on {date_str} {variety}")
    matches = [
        rule for rule in _czce_legacy_close_today_rules()
        if rule["product"] == variety
        and rule["effective_from"] <= date_str < rule["effective_to_exclusive"]
    ]
    if len(matches) > 1:
        raise ValueError(f"Overlapping CZCE legacy close-today rules for {variety} on {date_str}")
    if flag == "Y":
        if matches:
            raise ValueError(f"CZCE legacy flag Y conflicts with surcharge rule for {variety} on {date_str}")
        return 0.0
    if matches:
        rule = matches[0]
        if rule["fee_type"] != fee_type:
            raise ValueError(
                f"CZCE legacy close-today fee_type mismatch for {variety} on {date_str}: "
                f"table={fee_type!r}, rule={rule['fee_type']!r}"
            )
        return float(rule["close_today_fee"])
    if open_fee is None:
        raise ValueError(f"Missing CZCE open_fee for {variety} on {date_str}")
    return open_fee

USER_AGENT = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36"

# GFEX's HTTPS endpoint currently presents a certificate for another domain
# (and its HTTPS data API answers the EdgeOne challenge and then 522 from the
# origin). Warm up and submit over the working HTTP origin first, keeping
# HTTPS only as a fallback until GFEX fixes its TLS deployment.
GFEX_WARMUP_URLS = ("http://www.gfex.com.cn/", "https://www.gfex.com.cn/")
GFEX_REFERER_URL = "http://www.gfex.com.cn/gfex/rjycs/ywcs.shtml"
GFEX_SETTLEMENT_URL = "http://www.gfex.com.cn/u/interfacesWebTiFutAndOptSettle/loadList"
GFEX_CHALLENGE_MARKERS = ("TEOJsChallengeSdk", "solveChallenge", "EO-Bot-Js-Token")


def _is_gfex_url(url: str) -> bool:
    host = (urllib.parse.urlsplit(url).hostname or "").lower()
    return host == "gfex.com.cn" or host.endswith(".gfex.com.cn")


def _is_gfex_challenge(body) -> bool:
    text = (body[:16384].decode("utf-8", "ignore") if isinstance(body, bytes)
            else str(body)[:16384])
    return any(marker in text for marker in GFEX_CHALLENGE_MARKERS)


def require_official_gfex_html(body: bytes) -> None:
    """Reject an EdgeOne challenge page before it can be cached as official HTML."""
    if _is_gfex_challenge(body):
        raise ValueError("Official GFEX WAF challenge page")


def get_chrome_path() -> Optional[str]:
    if os.environ.get("CHROME_PATH") and os.path.exists(os.environ["CHROME_PATH"]):
        return os.environ["CHROME_PATH"]
    candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
    ]
    for c in candidates:
        if os.path.exists(c):
            return c
    return None


def clean_num(val: any) -> Optional[float]:
    if val is None:
        return None
    s = str(val).strip().replace(",", "").replace("%", "")
    if not s or s in ("—", "-", "--"):
        return None
    try:
        number = float(s)
    except ValueError:
        return None
    if not math.isfinite(number):
        raise ValueError(f"Non-finite official number: {val!r}")
    return number


def require_json_object(body: bytes) -> None:
    """Transport-level shape check: a 200 HTML/empty page is not a JSON success."""
    if not isinstance(json.loads(body), dict):
        raise ValueError("Official response is not a JSON object")


def fetch_with_retry(
    url: str,
    method: str = "GET",
    headers: Optional[dict] = None,
    timeout: int = 15,
    max_retries: int = 3,
    backoff: float = 1.0,
    data: Optional[dict] = None,
    body_validator: Optional[object] = None,
) -> requests.Response:
    from official_access import request, AccessWindowClosed
    from collection_transport import current, OfficialContentError
    hdr = {"User-Agent": USER_AGENT}
    if headers:
        hdr.update(headers)

    context = current()
    if context is not None:
        return context.fetch(method, url, body_validator=body_validator, headers=hdr, timeout=timeout, data=data)

    last_error = "no HTTP attempt"
    for attempt in range(1, max_retries + 1):
        try:
            r = request(method, url, headers=hdr, timeout=timeout, data=data)
            if r.status_code == 200:
                if body_validator is not None:
                    try:
                        body_validator(r.content)
                    except OfficialContentError:
                        r.close()
                        raise
                    except Exception as error:
                        r.close()
                        raise requests.ConnectionError(
                            f"Official response body validation failed: {type(error).__name__}") from error
                return r
            else:
                last_error = f"HTTP {r.status_code}"
                logger.warning(f"HTTP {r.status_code} on {url} (attempt {attempt}/{max_retries})")
                r.close()
        except (AccessWindowClosed, OfficialContentError):
            raise
        except Exception as e:
            last_error = f"{type(e).__name__}: {e}"
            logger.warning(f"Request error on {url}: {e} (attempt {attempt}/{max_retries})")

        if attempt < max_retries:
            time.sleep(backoff * (2 if attempt == 1 else 8))
    raise RuntimeError(f"Official request failed after {max_retries} attempts: {url}; last error: {last_error}")


def fetch_with_browser_fallback(url: str, timeout: int = 15, body_validator: Optional[object] = None) -> bytes:
    """Read one official GET with two HTTP attempts and one Chrome fallback."""
    from official_access import AccessWindowClosed, guard_browser, remaining, note_response_url, response_url

    from collection_transport import current
    RawStore.check_url(url)
    validator = {} if body_validator is None else {"body_validator": body_validator}
    if current() is not None:
        response = fetch_with_retry(url, timeout=timeout, **validator)
        try:
            note_response_url(url, response.url or response_url(url) or url)
            return response.content
        finally:
            response.close()
    try:
        response = fetch_with_retry(url, timeout=timeout, max_retries=2, **validator)
        try:
            body = response.content
            note_response_url(url, response.url or response_url(url) or url)
            logger.info("Official GET succeeded: transport=HTTP status=200 bytes=%s url=%s", len(body), url)
            return body
        finally:
            response.close()
    except AccessWindowClosed:
        raise
    except RuntimeError as error:
        http_failure = str(error)
        logger.warning("Official HTTP retries exhausted; reading the same URL with Chrome: %s", url)

    # No browser startup after the window closes, including time spent retrying.
    remaining()
    from playwright.sync_api import sync_playwright

    try:
        with sync_playwright() as playwright:
            chrome = get_chrome_path()
            options = {"headless": True}
            if chrome:
                options["executable_path"] = chrome
            else:
                options["channel"] = "chrome"
            remaining()
            browser = playwright.chromium.launch(**options)
            try:
                page = browser.new_page(
                    java_script_enabled=False, service_workers="block"
                )
                # These endpoints return bytes, not an interactive website.
                # Reject redirects and page assets rather than spending the
                # third transport attempt on unrelated official requests.
                guard_browser(page, document_url=url)
                seconds = remaining()
                timeout_ms = timeout * 1000
                if seconds is not None:
                    timeout_ms = max(1, min(timeout_ms, int(seconds * 1000)))
                response = page.goto(url, wait_until="domcontentloaded", timeout=timeout_ms)
                status = None if response is None else response.status
                if status != 200:
                    raise RuntimeError(f"Official browser request failed: {url} (HTTP {status})")
                body = response.body()
                if body_validator is not None:
                    body_validator(body)
                note_response_url(url, url)  # Guarded Chrome navigation cannot redirect.
                logger.info("Official GET succeeded: transport=Chrome status=200 bytes=%s url=%s", len(body), url)
                return body
            finally:
                browser.close()
    except AccessWindowClosed:
        raise
    except Exception as error:
        raise RuntimeError(
            f"Official GET failed after 2 HTTP attempts and 1 Chrome attempt: {url}; "
            f"HTTP: {http_failure}; Chrome: {error}"
        ) from error


def _browser_transport_error(error):
    from playwright.sync_api import TimeoutError as BrowserTimeout
    return isinstance(error, BrowserTimeout) or any(message in str(error).lower() for message in (
        "net::", "failed to fetch", "networkerror", "fetch failed", "connection closed",
        "target page, context or browser has been closed", "target closed", "browser has been closed",
        "execution context was destroyed", "official dce http", "timeouterror:", "aborterror:",
    ))


def fetch_chrome(url, *, method="GET", headers=None, timeout=15, data=None, json=None):
    """Read one Chrome GET/POST as bytes from a locally fulfilled origin."""
    from official_access import AccessWindowClosed, guard_browser, remaining, validate_url
    from json import dumps
    from playwright.sync_api import Error as BrowserError, sync_playwright
    validate_url(url)
    method = method.upper()
    if method not in ("GET", "POST") or (method == "GET" and (data is not None or json is not None)):
        raise ValueError("Unsupported official Chrome request")
    if data is not None and json is not None:
        raise ValueError("Choose one POST body encoding")

    def budget():
        seconds = remaining()
        return timeout * 1000 if seconds is None else max(1, min(timeout * 1000, int(seconds * 1000)))

    remaining()
    try:
        with sync_playwright() as playwright:
            chrome = get_chrome_path()
            options = {"headless": True}
            options["executable_path" if chrome else "channel"] = chrome or "chrome"
            remaining()
            browser = playwright.chromium.launch(**options)
            try:
                # Remote bodies are fetched, never navigated to or executed. This
                # also handles CSV attachments without triggering Chrome downloads.
                page = browser.new_page(java_script_enabled=True, service_workers="block")
                body = None
                request_headers = {key: value for key, value in (headers or {}).items()
                                   if key.lower() != "user-agent"}
                if method == "POST":
                    content_type = "application/json" if json is not None else "application/x-www-form-urlencoded"
                    body = (dumps(json, separators=(",", ":"), ensure_ascii=False)
                            if json is not None else urllib.parse.urlencode(data or {}))
                    request_headers.setdefault("Content-Type", content_type)
                guard_browser(page, request_url=url, request_method=method, request_body=body)
                parsed = urllib.parse.urlsplit(url)
                origin_document = f"{parsed.scheme}://{parsed.netloc}/.future-meta-transport-blank"
                # CDP fulfills this navigation locally: no homepage GET or APIRequestContext.
                page.goto(origin_document, wait_until="domcontentloaded", timeout=budget())
                result = page.evaluate("""async (args) => {
                    const response = await fetch(args.url, {
                        method: args.method, headers: args.headers,
                        body: args.method === 'POST' ? args.body : undefined,
                        credentials: 'omit', redirect: 'error', cache: 'no-store',
                        referrerPolicy: 'no-referrer',
                        signal: AbortSignal.timeout(args.timeout)
                    });
                    return {status: response.status,
                        body: Array.from(new Uint8Array(await response.arrayBuffer()))};
                }""", {"url": url, "method": method, "headers": request_headers, "body": body, "timeout": budget()})
                if result["status"] != 200:
                    raise requests.HTTPError(f"Official Chrome HTTP {result['status']}")
                return bytes(result["body"])
            finally:
                browser.close()
    except AccessWindowClosed:
        raise
    except BrowserError as error:
        remaining()  # A guarded abort caused by expiry remains a hard deadline failure.
        if _browser_transport_error(error):
            raise requests.ConnectionError(str(error)) from error
        raise


def fetch_gfex_chrome(url, *, method="GET", headers=None, timeout=15, data=None, json=None,
                      force_form_fallback=False, diagnostics=None):
    """Read one GFEX request through a real browser session.

    GFEX's EdgeOne WAF answers some datacenter clients with a 200 HTML
    JavaScript challenge. A plain ``fetch()`` cannot execute that challenge,
    so this path loads the official site (HTTP first, HTTPS fallback) in a real
    browser and keeps its cookies. The data request itself goes through the
    browser context's Playwright request client, which shares those cookies but
    does not trigger the challenge that a top-level document navigation does.
    If the request context returns a challenge, HTML, or 5xx, the target is
    also tried as a top-level form in the same logical attempt. A challenge
    form is replayed once after its token. Request-path diagnostics contain
    only status, timing, response type, server and EdgeOne log UUID; bodies
    and cookies are never logged. The target data API remains HTTP because
    GFEX's HTTPS endpoint is currently broken; see ``GFEX_WARMUP_URLS``.
    """
    from official_access import AccessWindowClosed, remaining, validate_url
    from playwright.sync_api import Error as BrowserError, sync_playwright
    import json as jsonlib
    import time

    validate_url(url)
    if not _is_gfex_url(url):
        raise ValueError("GFEX browser session requires a GFEX URL")
    method = method.upper()
    if method not in ("GET", "POST"):
        raise ValueError("Unsupported official Chrome request")
    if json is not None:
        raise ValueError("GFEX browser challenge supports form data only")
    if force_form_fallback and not isinstance(diagnostics, dict):
        raise ValueError("Forced GFEX fallback is reserved for the read-only diagnostic entrypoint")
    if method == "GET" and data is not None:
        raise ValueError("GFEX browser GET cannot carry a form body")
    if data is not None and not isinstance(data, dict):
        raise ValueError("GFEX browser form data must be a mapping")

    parsed = urllib.parse.urlsplit(url)
    target_origin = f"{parsed.scheme}://{parsed.netloc}/"
    form_status = None

    def log_response_path(path, started, status, response_headers, content_type=None):
        headers_lower = {str(key).lower(): str(value) for key, value in response_headers.items()}
        logger.info("GFEX response path: %s", jsonlib.dumps({
            "path": path,
            "method": method,
            "url_path": parsed.path,
            "status": status,
            "duration_seconds": round(time.monotonic() - started, 3),
            "content_type": (content_type or headers_lower.get("content-type", ""))[:100],
            "server": headers_lower.get("server", "")[:100],
            "eo_log_uuid": headers_lower.get("eo-log-uuid", "")[:100],
        }, sort_keys=True, ensure_ascii=False))

    def budget():
        seconds = remaining()
        return timeout * 1000 if seconds is None else max(1, min(timeout * 1000, int(seconds * 1000)))

    def challenge_cookie(context):
        insecure = urllib.parse.urlsplit(url).scheme == "http"
        return any(cookie.get("name", "").startswith("EO-Bot-")
                   and not (insecure and cookie.get("secure"))
                   for cookie in context.cookies())

    def page_state(page):
        try:
            state = page.evaluate("""() => {
                const document = window.document;
                const html = document.documentElement ? document.documentElement.outerHTML : '';
                const challenge = html.includes('TEOJsChallengeSdk')
                    || html.includes('solveChallenge')
                    || html.includes('EO-Bot-Js-Token');
                return {
                    url: location.href,
                    type: document.contentType || '',
                    ready: document.readyState || '',
                    hasBody: !!document.body,
                    text: document.body ? document.body.textContent : '',
                    challenge: challenge,
                    html: challenge ? '' : html
                };
            }""")
        except Exception:
            # Navigation destroys the execution context; the caller retries.
            return None
        if state["url"].startswith(("chrome-error://", "about:")):
            # A previous failed hop committed its error/blank page; not a response.
            return None
        return state

    def page_ready(state):
        return bool(
            state
            and state.get("hasBody")
            and state.get("ready") in ("interactive", "complete")
            and (state.get("type") or state.get("text"))
        )

    def wait_for_page(page, context, *, solve=True):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            remaining()
            state = page_state(page)
            if state:
                if state.get("challenge"):
                    if not solve:
                        # The target response was the challenge page itself.
                        # The caller waits for its token and replays the request.
                        return state
                    if not challenge_cookie(context):
                        page.wait_for_timeout(250)
                        continue
                    # The token is set; keep waiting for the SDK to navigate
                    # away from the challenge document instead of treating a
                    # half-loaded reload (document.body may be null) as ready.
                elif page_ready(state):
                    return state
            page.wait_for_timeout(250)
        return None

    def request_context_target(context):
        """Send the data request with the browser context's cookies.

        The Playwright request client shares the browser cookie jar but is not
        a document navigation, so EdgeOne does not answer it with a challenge
        page. Gateway 5xx responses are reported as HTTP transport failures;
        other non-200 or non-JSON responses fall back to the form flow.
        """
        request_headers = {key: value for key, value in (headers or {}).items()
                           if key.lower() not in ("accept-encoding", "content-type", "content-length")}
        request_headers.setdefault("User-Agent", USER_AGENT)
        request_headers.setdefault("Accept", "application/json, text/javascript, */*; q=0.01")
        request_headers.setdefault("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        request_headers.setdefault("Origin", target_origin.rstrip("/"))
        request_headers.setdefault("X-Requested-With", "XMLHttpRequest")
        request_headers.setdefault("Referer", GFEX_REFERER_URL)
        options = dict(headers=request_headers, timeout=budget(),
                       max_redirects=0, fail_on_status_code=False)
        started = time.monotonic()
        try:
            response = (context.request.post(url, form=data or {}, **options)
                        if method == "POST" else context.request.get(url, **options))
        except Exception as error:
            logger.warning("GFEX request context failed: %s", type(error).__name__)
            log_response_path("request_context", started, None, {})
            return None
        try:
            response_headers = response.headers
            log_response_path("request_context", started, response.status, response_headers)
            if diagnostics is not None:
                diagnostics.update(request_context_status=response.status,
                                   request_context_eo_log_uuid=str(response_headers.get("eo-log-uuid", ""))[:100])
            if response.status >= 500:
                logger.warning("GFEX request context returned HTTP %s; trying top-level form", response.status)
                if diagnostics is not None:
                    diagnostics.update(request_context_status=response.status,
                                       fallback_trigger="real_http_5xx")
                return None
            if response.status != 200:
                logger.info("GFEX request context HTTP %s", response.status)
                return None
            try:
                body = response.body()
            except Exception as error:
                logger.warning("GFEX request context body failed: %s", type(error).__name__)
                return None
            if not body.lstrip().startswith((b"{", b"[")):
                logger.info("GFEX request context returned non-JSON content; trying top-level form")
                if diagnostics is not None:
                    diagnostics.update(request_context_status=response.status,
                                       fallback_trigger="non_json_response")
                return None
            if diagnostics is not None:
                diagnostics.update(request_context_status=response.status,
                                   fallback_trigger="diagnostic_forced" if force_form_fallback else "not_used")
            if force_form_fallback:
                logger.warning(
                    "GFEX read-only diagnostic: forcing top-level form after request-context HTTP %s",
                    response.status,
                )
                return None
            return body
        finally:
            try:
                response.dispose()
            except Exception:
                pass

    def navigate(page, target):
        # A challenge page may still be auto-reloading when the session returns
        # to the official page; that cancels the first navigation.
        for attempt in range(2):
            try:
                return page.goto(target, wait_until="domcontentloaded", timeout=budget())
            except BrowserError as error:
                interrupted = ("ERR_ABORTED" in str(error)
                               or "interrupted by another navigation" in str(error))
                if not interrupted or attempt:
                    raise
                page.wait_for_timeout(250)

    def submit_form(page, action, fields):
        page.evaluate("""(args) => {
            const doc = document;
            const old = doc.getElementById('future-meta-gfex-form');
            if (old) old.remove();
            const container = doc.body || doc.documentElement;
            if (!container) throw new Error('GFEX page has no writable document');
            const form = doc.createElement('form');
            form.id = 'future-meta-gfex-form';
            form.method = 'POST';
            form.action = args.action;
            form.enctype = 'application/x-www-form-urlencoded';
            for (const [name, value] of Object.entries(args.fields)) {
                const input = doc.createElement('input');
                input.type = 'hidden';
                input.name = name;
                input.value = value;
                form.appendChild(input);
            }
            container.appendChild(form);
            form.submit();
        }""", {"action": action, "fields": {key: str(value) for key, value in fields.items()}})

    def perform_target(page, context):
        nonlocal form_status
        form_status = None
        if method == "GET":
            try:
                response = page.goto(url, wait_until="domcontentloaded", timeout=budget())
            except BrowserError as error:
                logger.warning("GFEX browser GET navigation error: %s", error)
                state = page_state(page)
                if state and state.get("challenge"):
                    return state
                raise requests.ConnectionError(
                    f"GFEX browser GET navigation failed: {error}") from error
            if response is not None:
                log_response_path("top_level_document", time.monotonic(), response.status, response.headers)
            if response is not None and response.status != 200:
                raise requests.HTTPError(
                    f"Official Chrome HTTP {response.status}: GFEX GET response")
        else:
            if force_form_fallback:
                state = page_state(page)
                if not page_ready(state):
                    raise requests.ConnectionError("GFEX diagnostic page was not ready for form submission")
            elif wait_for_page(page, context) is None:
                raise requests.ConnectionError("GFEX browser page was not ready for form submission")
            form_started = time.monotonic()
            form_log_recorded = False

            def record_form_response(response):
                nonlocal form_status, form_log_recorded
                try:
                    if response.request.method == method and response.url == url:
                        form_status = response.status
                        if diagnostics is not None:
                            diagnostics.update(
                                top_level_form_status=response.status,
                                top_level_form_eo_log_uuid=str(response.headers.get("eo-log-uuid", ""))[:100],
                            )
                        log_response_path("top_level_form", form_started, response.status, response.headers,
                                          response.header_value("content-type") or "")
                        form_log_recorded = True
                except Exception:
                    pass

            page.on("response", record_form_response)
            try:
                with page.expect_navigation(wait_until="domcontentloaded", timeout=budget()) as navigation:
                    try:
                        submit_form(page, url, data or {})
                    except BrowserError as error:
                        raise requests.ConnectionError(
                            f"GFEX browser form submission failed: {error}") from error
                navigation_response = navigation.value
                if navigation_response is not None:
                    form_status = navigation_response.status
                    if diagnostics is not None:
                        diagnostics.update(
                            top_level_form_status=navigation_response.status,
                            top_level_form_eo_log_uuid=str(
                                navigation_response.headers.get("eo-log-uuid", "")
                            )[:100],
                        )
                    if not form_log_recorded:
                        log_response_path("top_level_form", form_started, navigation_response.status,
                                          navigation_response.headers,
                                          navigation_response.header_value("content-type") or "")
            except BrowserError as error:
                logger.warning("GFEX browser POST navigation error: %s", error)
                if form_status is not None and form_status != 200:
                    raise requests.HTTPError(
                        f"Official Chrome HTTP {form_status}: GFEX form response") from error
                state = page_state(page)
                if state and state.get("challenge"):
                    return state
                raise requests.ConnectionError(
                    f"GFEX browser POST navigation failed: {error}") from error
            finally:
                try:
                    page.remove_listener("response", record_form_response)
                except Exception:
                    pass
            if form_status is not None and form_status != 200:
                raise requests.HTTPError(
                    f"Official Chrome HTTP {form_status}: GFEX form response")
        state = wait_for_page(page, context, solve=False)
        if state is None:
            if form_status is not None and form_status != 200:
                raise requests.HTTPError(
                    f"Official Chrome HTTP {form_status}: GFEX form response")
            raise requests.ConnectionError("GFEX browser response timed out")
        return state

    def response_bytes(state):
        if state.get("challenge"):
            # An HTML challenge is never data, including a GET document.
            return None
        text = state.get("text", "")
        content_type = state.get("type", "").lower()
        if "json" in content_type or text.lstrip().startswith(("{", "[")):
            return text.encode("utf-8")
        if method == "GET" and "html" in content_type:
            return state.get("html", "").encode("utf-8")
        return None

    remaining()
    try:
        with sync_playwright() as playwright:
            chrome = get_chrome_path()
            options = {
                "headless": True,
                "args": ["--disable-blink-features=AutomationControlled"],
            }
            options["executable_path" if chrome else "channel"] = chrome or "chrome"
            remaining()
            browser = playwright.chromium.launch(**options)
            try:
                context = browser.new_context(
                    locale="zh-CN",
                    timezone_id="Asia/Shanghai",
                    viewport={"width": 1366, "height": 768},
                    service_workers="block",
                )
                context.add_init_script(
                    "Object.defineProperty(navigator, 'webdriver', {get: () => undefined});"
                )
                page = context.new_page()

                def record_target_response(response):
                    nonlocal form_status
                    try:
                        if response.request.method == method and response.url == url:
                            form_status = response.status
                    except Exception:
                        pass

                page.on("response", record_target_response)

                def official_request(value):
                    host = (urllib.parse.urlsplit(value).hostname or "").lower()
                    if host == "captcha.eo.gtimg.com" or host.endswith(".gtimg.com"):
                        return True
                    try:
                        validate_url(value)
                    except ValueError:
                        return False
                    return True

                def allow_request(route, request):
                    # Allow the official page, its own assets, and the EdgeOne
                    # challenge SDK. Abort analytics and any other third party so
                    # the real page cannot spend the access window elsewhere.
                    if official_request(request.url):
                        route.continue_()
                    else:
                        route.abort()

                page.route("**/*", allow_request)

                warmed = False
                warmup_error = None
                for warmup in GFEX_WARMUP_URLS:
                    try:
                        validate_url(warmup)
                        response = navigate(page, warmup)
                        status = None if response is None else response.status
                        if status is not None and status >= 500:
                            raise requests.HTTPError(f"Official Chrome HTTP {status}: GFEX warm-up")
                        logger.info("GFEX browser warm-up: %s (HTTP %s)", warmup, status)
                        state = page_state(page)
                        if force_form_fallback and page_ready(state):
                            warmed = True
                            if state.get("challenge"):
                                diagnostics["warmup"] = "challenge_page_used_for_diagnostic"
                                logger.warning(
                                    "GFEX read-only diagnostic: submitting from the loaded challenge document"
                                )
                            else:
                                diagnostics["warmup"] = "page_ready"
                            break
                        if wait_for_page(page, context) is not None:
                            warmed = True
                            break
                        raise requests.ConnectionError("GFEX browser warm-up did not settle")
                    except AccessWindowClosed:
                        raise
                    except Exception as error:
                        warmup_error = error
                        logger.warning("GFEX browser warm-up failed: %s (%s)", warmup, error)
                        page.wait_for_timeout(250)
                if not warmed:
                    raise requests.ConnectionError(f"GFEX browser warm-up failed: {warmup_error}")

                body = request_context_target(context)
                if body is not None:
                    return body

                if method == "POST" and urllib.parse.urlsplit(page.url).scheme != parsed.scheme:
                    # A form from an HTTPS page to an HTTP API is mixed-content
                    # blocked, so switch the top-level document to the target scheme.
                    try:
                        response = navigate(page, target_origin)
                        status = None if response is None else response.status
                        if status is not None and status >= 500:
                            raise requests.HTTPError(f"Official Chrome HTTP {status}: GFEX origin switch")
                        if wait_for_page(page, context) is None:
                            raise requests.ConnectionError("GFEX browser origin switch did not settle")
                    except AccessWindowClosed:
                        raise
                    except requests.RequestException:
                        raise
                    except Exception as error:
                        raise requests.ConnectionError(f"GFEX browser origin switch failed: {error}") from error

                state = perform_target(page, context)
                if state is None:
                    raise requests.ConnectionError("GFEX browser response timed out")
                body = response_bytes(state)
                if body is not None:
                    return body

                if not state.get("challenge") and not challenge_cookie(context):
                    raise requests.ConnectionError(
                        f"GFEX browser response is not JSON: {state.get('text', '')[:120]!r}"
                    )

                # The target reached the EdgeOne JS challenge (or its auto reload
                # replaced the response). Wait for the token, return to the real
                # page, and replay the same request exactly once.
                deadline = time.monotonic() + timeout
                while not challenge_cookie(context) and time.monotonic() < deadline:
                    remaining()
                    page.wait_for_timeout(250)
                if not challenge_cookie(context):
                    raise requests.ConnectionError("GFEX WAF challenge did not set a token")
                try:
                    navigate(page, target_origin)
                except AccessWindowClosed:
                    raise
                except Exception as error:
                    raise requests.ConnectionError(f"GFEX browser challenge replay failed: {error}") from error
                if wait_for_page(page, context) is None:
                    raise requests.ConnectionError("GFEX browser challenge replay page did not settle")
                state = perform_target(page, context)
                if state is None:
                    raise requests.ConnectionError("GFEX browser challenge replay timed out")
                body = response_bytes(state)
                if body is not None:
                    return body
                raise requests.ConnectionError(
                    f"GFEX browser challenge replay is not JSON: {state.get('text', '')[:120]!r}"
                )
            finally:
                browser.close()
    except AccessWindowClosed:
        raise
    except requests.HTTPError as error:
        status = getattr(getattr(error, "response", None), "status", None)
        match = re.search(r"Official Chrome HTTP (\d{3})\b", str(error))
        if status is None and match:
            status = int(match.group(1))
        raise requests.HTTPError(
            f"Official Chrome HTTP {status}: GFEX top-level response"
        ) from error
    except BrowserError as error:
        remaining()
        if _browser_transport_error(error):
            raise requests.ConnectionError(str(error)) from error
        raise


# ----------------------------------------------------------------------
# Trading Calendar & Helpers
# ----------------------------------------------------------------------
def get_existing_dates_in_csv(filepath: str) -> Set[str]:
    dates = set()
    if os.path.exists(filepath) and os.path.getsize(filepath) > 0:
        try:
            with open(filepath, "r", encoding="utf-8") as f:
                reader = csv.DictReader(f)
                for r in reader:
                    if r.get("date"):
                        dates.add(r["date"])
        except Exception as e:
            logger.warning(f"Error reading existing dates from {filepath}: {e}")
    return dates


def append_records_to_csv(filepath: str, records: List[dict]):
    if not records:
        return
    file_exists = os.path.exists(filepath) and os.path.getsize(filepath) > 0
    with open(filepath, "a", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=CSV_COLUMNS)
        if not file_exists:
            writer.writeheader()
        writer.writerows(records)


def deduplicate_and_sort_csv(filepath: str):
    if not os.path.exists(filepath):
        return
    records = []
    with open(filepath, "r", encoding="utf-8") as f:
        reader = csv.DictReader(f)
        for r in reader:
            records.append(r)

    dedup = {}
    for r in records:
        key = (r["date"], r["symbol"])
        dedup[key] = r

    sorted_records = sorted(dedup.values(), key=lambda x: (x["date"], x["symbol"]))
    with open(filepath, "w", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=CSV_COLUMNS)
        writer.writeheader()
        writer.writerows(sorted_records)


class RawStore:
    """Read official response bytes, never business values from derived CSVs."""

    HOSTS = {"www.shfe.com.cn", "www.ine.cn", "www.czce.com.cn",
             "www.dce.com.cn", "www.gfex.com.cn", "www.cffex.com.cn"}

    def __init__(self, root: Path, evidence_dir: Optional[Path], offline: bool):
        self.root = root
        self.offline = offline
        self.index = {}
        self.provenance_dir = None
        self.sources = {}
        self.resolved_urls = {}
        if evidence_dir and evidence_dir.exists():
            patterns = ("ine-dailydata-*.tsv", "czce-daily-params-*.tsv",
                        "cffex-calendar-*.tsv")
            for pattern in patterns:
                for manifest in sorted(evidence_dir.glob(pattern)):
                    with manifest.open(encoding="utf-8", newline="") as handle:
                        for row in csv.DictReader(handle, delimiter="\t"):
                            sha = row.get("sha256", "")
                            url = row.get("canonical_url") or row.get("url", "")
                            if row.get("status", "ok") != "ok" or not sha or not url:
                                continue
                            self.check_url(url)
                            if not re.fullmatch(r"[a-f0-9]{64}", sha):
                                raise ValueError(f"Invalid official evidence SHA: {manifest}")
                            suffix = Path(urllib.parse.urlparse(url).path).suffix
                            source = evidence_dir / f"{sha}{suffix}"
                            if not source.exists():
                                raise FileNotFoundError(f"Missing indexed official raw: {source}")
                            # Prefer the latest retained source update, not manifest order.
                            rank = (row.get("report_date", ""), row.get("update_date", ""))
                            previous = self.index.get(url)
                            if previous is None or rank > previous[2]:
                                self.index[url] = (source, sha, rank)

    @classmethod
    def check_url(cls, url: str):
        parsed = urllib.parse.urlparse(url)
        if parsed.scheme not in ("http", "https") or parsed.hostname not in cls.HOSTS:
            raise ValueError(f"Not an official exchange URL: {url}")

    @staticmethod
    def unpack(wrapper: dict, margin: bool = False) -> bytes:
        prefix = "margin_" if margin and ("margin_body" in wrapper or "margin_body_base64" in wrapper) else ""
        if prefix + "body_base64" in wrapper:
            body = base64.b64decode(wrapper[prefix + "body_base64"], validate=True)
        elif prefix + "body" in wrapper:
            body = wrapper[prefix + "body"].encode("utf-8")
        else:
            raise ValueError("Official raw wrapper has no response bytes")
        sha = wrapper.get(prefix + "sha256")
        if not sha or hashlib.sha256(body).hexdigest() != sha:
            raise ValueError("Official raw SHA-256 mismatch")
        return body

    def retain_source(self, exchange, day, url, body, margin=False):
        if self.provenance_dir is None:
            return
        digest = hashlib.sha256(body).hexdigest()
        folder = self.provenance_dir / "raw"
        folder.mkdir(parents=True, exist_ok=True)
        path = folder / digest
        if not path.exists():
            with tempfile.NamedTemporaryFile(dir=folder, delete=False) as handle:
                temporary = Path(handle.name)
                handle.write(body)
            os.replace(temporary, path)
        self.sources[(exchange, day or "", url, margin, digest)] = {
            "exchange": exchange, "date": day, "canonical_url": url,
            "sha256": digest, "raw_path": str(path.resolve()), "margin": margin,
        }

    def cached(self, exchange: str, day: Optional[str], url: str,
               key: Optional[str] = None, margin: bool = False) -> Optional[bytes]:
        self.check_url(url)
        path = self.root / exchange.lower() / f"{key or day}.json"
        margin_path = self.root / exchange.lower() / f"margin-{day}.json"
        if margin and margin_path.exists():
            path = margin_path
        if path.exists():
            wrapper = json.loads(path.read_text(encoding="utf-8"))
            if wrapper.get("exchange") != exchange or (day and wrapper.get("date") != day):
                raise ValueError(f"Official raw exchange/date mismatch: {path}")
            stored_url = (wrapper.get("margin_canonical_url") or wrapper.get("canonical_url")) if margin else wrapper.get("canonical_url")
            if stored_url and stored_url != url:
                raise ValueError(f"Official raw URL mismatch: {path}: {stored_url}")
            body = self.unpack(wrapper, margin)
            self.resolved_urls[url] = wrapper.get("response_url", url)
            # Legacy INE wrappers contain either its daily JSON or both sources.
            if margin and "o_cursor" not in json.loads(body):
                raise ValueError(f"INE margin raw does not contain its daily response: {path}")
            self.retain_source(exchange, day, url, body, margin)
            return body
        indexed = self.index.get(url)
        if indexed:
            body = indexed[0].read_bytes()
            if hashlib.sha256(body).hexdigest() != indexed[1]:
                raise ValueError(f"Official evidence SHA-256 mismatch: {indexed[0]}")
            self.retain_source(exchange, day, url, body, margin)
            return body
        return None

    def save(self, exchange: str, day: Optional[str], url: str, body: bytes,
             key: Optional[str] = None, request: Optional[dict] = None):
        self.check_url(url)
        self.retain_source(exchange, day, url, body)
        folder = self.root / exchange.lower()
        folder.mkdir(parents=True, exist_ok=True)
        path = folder / f"{key or day}.json"
        wrapper = {
            "exchange": exchange, "date": day or date.today().isoformat(),
            "canonical_url": url, "body_base64": base64.b64encode(body).decode("ascii"),
            "sha256": hashlib.sha256(body).hexdigest(),
            "request": request or {"method": "GET"},
        }
        from official_access import response_url

        resolved = response_url(url)
        self.resolved_urls[url] = resolved or url
        if resolved is not None:
            wrapper["response_url"] = resolved
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=folder,
                                         prefix=path.name + ".", delete=False) as handle:
            temporary = Path(handle.name)
            json.dump(wrapper, handle, ensure_ascii=False)
        try:
            os.replace(temporary, path)
        finally:
            temporary.unlink(missing_ok=True)

    def get(self, exchange: str, day: Optional[str], url: str,
            key: Optional[str] = None, margin: bool = False,
            refresh: bool = False, form: Optional[dict] = None,
            browser_fallback: bool = False, body_validator: Optional[object] = None) -> bytes:
        from collection_transport import current
        context = current()
        if not refresh or self.offline or context is not None:
            body = self.cached(exchange, day, url, key, margin)
            if body is not None:
                return body
        if self.offline:
            raise FileNotFoundError(f"Offline official raw missing: {exchange} {day or key}: {url}")
        self.check_url(url)
        validator = {} if body_validator is None else {"body_validator": body_validator}
        if form is None and browser_fallback:
            body = fetch_with_browser_fallback(url, **validator)
        else:
            if form is None:
                response = fetch_with_retry(url, **validator)
            else:
                # Requests data, including trade_date, is retained with the exact response.
                response = fetch_with_retry(url, method="POST", data=form, timeout=30, **validator)
            body = response.content
        save_key = key
        # Do not overwrite the legacy combined INE wrapper while adding its daily raw.
        if margin and (self.root / exchange.lower() / f"{day}.json").exists():
            save_key = f"margin-{day}"
        self.save(exchange, day, url, body, save_key,
                  {"method": "POST", "form": form} if form is not None else None)
        return body


def trading_days(start: str, end: str, store: RawStore) -> List[str]:
    """Weekdays minus explicit exchange holidays, with every month evidenced."""
    first, last = date.fromisoformat(start), date.fromisoformat(end)
    if first > last:
        raise ValueError("--start-date must not be after --end-date")
    month = first.replace(day=1)
    holidays = set()
    while month <= last:
        if month < date(2017, 1, 1):
            # CFFEX index_6782.xml begins in 2017-01; pre-2017 months use the
            # triple-verified official exchange holiday calendars (SHFE/DCE/CZCE).
            holidays.update(_approved_historical_closed_weekdays(month.year))
            month = (month.replace(day=28) + timedelta(days=4)).replace(day=1)
            continue
        period = month.strftime("%Y-%m")
        url = f"http://www.cffex.com.cn/sj/jyrl/{month:%Y%m}/index_6782.xml"
        body = store.get("CALENDAR", None, url, key=period)
        root = ElementTree.fromstring(body)
        if root.tag != "docs":
            raise ValueError(f"Invalid official trading calendar: {period}")
        events = [(doc.findtext("pubdate", "").strip(), doc.findtext("title", "").strip())
                  for doc in root.findall("doc")]
        if not any(day.startswith(period + "-") for day, _ in events):
            raise ValueError(f"Official calendar does not cover requested month: {period}")
        # These monthly documents contain adjacent-month events too. Keep their
        # explicit holidays; distinct event dates are not a trading-day calendar.
        for day, title in events:
            parsed = date.fromisoformat(day)
            if title in ("假日休市", "休市"):
                holidays.add(parsed)
        month = (month.replace(day=28) + timedelta(days=4)).replace(day=1)
    result = []
    day = first
    while day <= last:
        if day.weekday() < 5 and day not in holidays:
            result.append(day.isoformat())
        day += timedelta(days=1)
    return result


def validate_records(records: List[dict], exchange: str, day: str,
                     futures_only: bool = False) -> List[dict]:
    if not records:
        raise ValueError(f"Empty official parameters: {exchange} {day}")
    result, symbols = [], set()
    for record in records:
        symbol = record["symbol"]
        if futures_only and exchange == "CFFEX" and record["variety"] in {"IO", "MO", "HO"}:
            continue
        if exchange == "DCE" and symbol.endswith("F") and not re.fullmatch(r"(?:l|pp|v)\d{2}(?:0[1-9]|1[0-2])F", symbol):
            raise ValueError(f"Unsupported monthly-average contract: {symbol}")
        if symbol in symbols:
            raise ValueError(f"Duplicate official contract: {exchange} {day} {symbol}")
        symbols.add(symbol)
        required = ["buy_margin_percent", "sell_margin_percent", "hedge_buy_margin_percent",
                    "hedge_sell_margin_percent", "open_fee", "close_yesterday_fee", "close_today_fee"]
        if exchange in {"DCE", "GFEX"}:
            required.append("intraday_open_fee")
        for field in required:
            value = record.get(field)
            if value is None or not math.isfinite(float(value)) or float(value) < 0:
                raise ValueError(f"Invalid official field: {exchange} {day} {symbol} {field}={value}")
        if record["fee_type"] not in {"cny_per_lot", "rate_per_10k"}:
            raise ValueError(f"Invalid official fee mode: {exchange} {day} {symbol}")
        if record["date"] != day or record["exchange"] != exchange:
            raise ValueError(f"Parsed date/exchange mismatch: {exchange} {day} {symbol}")
        result.append(record)
    if not result:
        raise ValueError(f"No requested futures parameters: {exchange} {day}")
    return sorted(result, key=lambda record: record["symbol"])


# ----------------------------------------------------------------------
# 1. SHFE & INE Fetcher
# ----------------------------------------------------------------------
def fetch_shfe_ine(date_str: str, exchange: str, store: RawStore, *, ine_symbols=None) -> List[dict]:
    clean_date = date_str.replace("-", "")
    domain = "www.shfe.com.cn" if exchange == "SHFE" else "www.ine.cn"
    is_shfe = exchange == "SHFE"
    if is_shfe:
        url = f"https://{domain}/data/busiparamdata/future/Settlement{clean_date}.dat"
    else:
        url = f"https://{domain}/data/tradedata/future/dailydata/js{clean_date}.dat"

    fees_url = f"https://www.shfe.com.cn/data/busiparamdata/future/Settlement{clean_date}.dat"
    fee_data = json.loads(store.get("SHFE", date_str, fees_url, browser_fallback=True))
    data = fee_data if is_shfe else json.loads(store.get("INE", date_str, url, margin=True, browser_fallback=True))
    if str(data.get("report_date", "")).strip() != clean_date:
        raise ValueError(f"Official margin report_date mismatch: {exchange} {date_str}")
    if str(fee_data.get("report_date", "")).strip() != clean_date:
        raise ValueError(f"Official fee report_date mismatch: {exchange} {date_str}")
    fees_by_symbol = {item["INSTRUMENTID"].strip(): item for item in fee_data.get("Settlement", [])}
    cursor = data.get("Settlement" if is_shfe else "o_cursor", [])
    records = []
    for item in cursor:
        raw_symbol = item.get("INSTRUMENTID", "").strip()
        if not raw_symbol:
            continue

        raw_prod = item.get("PRODUCTID", "").strip().lower().replace("_f", "")
        variety_match = re.match(r"([A-Za-z]+)", raw_symbol)
        variety = variety_match.group(1).lower() if variety_match else raw_prod

        # INE's own dated margin inventory identifies its contracts, including
        # future products absent from a hard-coded variety list. Production
        # supplies that inventory when splitting SHFE's combined fee response.
        if is_shfe and (raw_symbol in ine_symbols if ine_symbols is not None else variety in INE_PRODUCTS):
            continue
        fee_item = fees_by_symbol.get(raw_symbol)
        if fee_item is None and exchange == "INE" and ("TRADEFEEUNIT" in item or "TRADEFEERATIO" in item):
            fee_item = item
        # Early INE daily files carry fees and a validated report_date, but no
        # row date. Settlement rows must always carry their own matching date.
        fallback_day = clean_date if exchange == "INE" and fee_item is item else ""
        if fee_item is None or str(fee_item.get("TRADINGDAY", fallback_day)).strip() != clean_date:
            raise ValueError(f"Missing or mismatched official fee row date: {date_str} {raw_symbol}")

        spec_long = clean_num(item.get("SPEC_LONGMARGINRATIO" if is_shfe else "SPECLONGMARGINRATIO"))
        spec_short = clean_num(item.get("SPEC_SHORTMARGINRATIO" if is_shfe else "SPECSHORTMARGINRATIO"))
        hedge_long = clean_num(item.get("LONGMARGINRATIO" if is_shfe else "HEDGLONGMARGINRATIO"))
        hedge_short = clean_num(item.get("SHORTMARGINRATIO" if is_shfe else "HEDGSHORTMARGINRATIO"))
        settle = clean_num(item.get("SETTLEMENTPRICE"))

        long_ratio = round(spec_long * 100, 4) if spec_long is not None else None
        short_ratio = round(spec_short * 100, 4) if spec_short is not None else None
        h_long_ratio = round(hedge_long * 100, 4) if hedge_long is not None else None
        h_short_ratio = round(hedge_short * 100, 4) if hedge_short is not None else None

        fee_ratio = clean_num(fee_item.get("TRADEFEERATION") or fee_item.get("TRADEFEERATIO"))
        fee_unit = clean_num(fee_item.get("TRADEFEEUNIT"))
        deliv_unit = clean_num(fee_item.get("COMMODITYDELIVERYFEEUNIT") or fee_item.get("COMMODITYDELIVFEEUNIT"))
        deliv_ratio = clean_num(fee_item.get("COMMODITYDELIVERYFEERATION") or fee_item.get("COMMODITYDELIVFEERATIO"))
        ratio_scale = 10000

        if fee_unit is not None and fee_unit > 0:
            fee_type = "cny_per_lot"
            open_fee = fee_unit
        elif fee_ratio is not None and fee_ratio > 0:
            fee_type = "rate_per_10k"
            open_fee = round(fee_ratio * ratio_scale, 4)
        elif fee_unit is not None or fee_ratio is not None:
            fee_type = "cny_per_lot"
            open_fee = 0.0
        else:
            fee_type = ""
            open_fee = None

        close_yesterday_fee = open_fee
        # Official prmsummary displays DISCOUNTRATE * 100 as a percentage.
        # The raw value is the multiplier, including 0 and values above 1.
        discount = clean_num(fee_item.get("DISCOUNTRATE"))
        if discount is None:
            # Bound specifically to official launch fee exemption notice:
            # 上能发〔2018〕13号《关于原油期货上市有关事项的通知》
            # Applicable scope: INE crude oil (sc) from launch (2018-03-26) until parameter file integration (2018-10-24).
            # "原油期货交易手续费为人民币20元/手，平今仓交易免收交易手续费。"
            # Canonical URL: https://www.ine.cn/publicnotice/notice/201803/t20180312_811177.html
            # SHA-256: d3aa2ae4ae1814e9c1e2743fd9e91b56cf9e3fb78c0b62a66375b4eb8b55ca6a
            if exchange == "INE" and variety == "sc" and "2018-03-26" <= date_str < "2018-10-24":
                discount = 0.0
            else:
                raise ValueError(f"Missing official DISCOUNTRATE: {date_str} {raw_symbol}")
        if not 0 <= discount < float("inf") or open_fee is None:
            raise ValueError(f"Missing or invalid official fee fields: {date_str} {raw_symbol}")
        close_today_fee = round(open_fee * discount, 10)

        if deliv_unit is not None and deliv_unit > 0:
            deliv_fee = deliv_unit
        elif deliv_ratio is not None and deliv_ratio > 0:
            deliv_fee = round(deliv_ratio * ratio_scale, 4)
        elif (deliv_unit is not None or deliv_ratio is not None) and all(
            value is None or value == 0 for value in (deliv_unit, deliv_ratio)
        ):
            deliv_fee = 0.0
        else:
            deliv_fee = None

        records.append({
            "date": date_str,
            "exchange": exchange,
            "symbol": raw_symbol,
            "variety": variety,
            "buy_margin_percent": long_ratio,
            "sell_margin_percent": short_ratio,
            "hedge_buy_margin_percent": h_long_ratio,
            "hedge_sell_margin_percent": h_short_ratio,
            "settle_price": settle,
            "fee_type": fee_type,
            "open_fee": open_fee,
            "close_yesterday_fee": close_yesterday_fee,
            "close_today_fee": close_today_fee,
            "delivery_fee": deliv_fee,
        })
    return records


# ----------------------------------------------------------------------
# 2. CZCE Fetcher
# ----------------------------------------------------------------------
class CzceTableParser(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.active = False
        self.cell = None
        self.row = []
        self.rows = []

    def handle_starttag(self, tag, attrs):
        if tag == "table" and dict(attrs).get("id") == "tab1":
            self.active = True
        if self.active and tag == "tr":
            # Historical official pages omit </tr> between data rows.
            if self.row:
                self.rows.append(self.row)
            self.row = []
        if self.active and tag in {"td", "th"}:
            self.cell = []

    def handle_data(self, data):
        if self.cell is not None:
            self.cell.append(data)

    def handle_endtag(self, tag):
        if self.active and tag in {"td", "th"} and self.cell is not None:
            self.row.append("".join(self.cell).strip())
            self.cell = None
        if self.active and tag == "tr" and self.row:
            self.rows.append(self.row)
            self.row = []
        if self.active and tag == "table":
            if self.row:
                self.rows.append(self.row)
                self.row = []
            self.active = False


def fetch_czce(date_str: str, store: RawStore) -> List[dict]:
    clean_date = date_str.replace("-", "")
    year = clean_date[:4]
    url = f"https://www.czce.com.cn/cn/DFSStaticFiles/Future/{year}/{clean_date}/FutureDataClearParams.txt"

    html_url = url.removesuffix(".txt") + ".htm"
    # Existing evidence indexes retain the official HTML version of the same
    # table. Parse it directly instead of substituting a previously derived CSV.
    if html_url in store.index:
        url = html_url
    raw_body = store.get("CZCE", date_str, url)
    try:
        text = raw_body.decode("utf-8-sig")
    except UnicodeDecodeError:
        if date_str >= "2018-01-01":
            raise
        text = raw_body.decode("gbk")
    source_date = re.search(r"\b(\d{4}-\d{2}-\d{2})\b", text)
    if not source_date or source_date.group(1) != date_str:
        raise ValueError(f"CZCE official table date mismatch: {date_str}")
    if "<table" in text.lower():
        parser = CzceTableParser()
        parser.feed(text)
        lines = ["|".join(row) for row in parser.rows]
    else:
        lines = [line.strip() for line in text.splitlines() if line.strip()]
    if len(lines) < 2:
        return []

    header_idx = -1
    for idx, line in enumerate(lines[:5]):
        if "合约代码" in line:
            header_idx = idx
            break

    if header_idx == -1:
        return []

    headers = [col.strip() for col in lines[header_idx].split("|")]
    col_map = {col: i for i, col in enumerate(headers)}

    def find_col(candidates):
        for c in candidates:
            for k, idx in col_map.items():
                if c in k:
                    return idx
        return None

    symbol_col = find_col(["合约代码", "品种合约"])
    settle_col = find_col(["当日结算价", "结算价"])
    buy_margin_col = find_col(["买交易保证金率"])
    sell_margin_col = find_col(["卖交易保证金率"])
    margin_col = find_col(["交易保证金率", "保证金率"])
    trade_fee_col = find_col(["交易手续费"])
    fee_style_col = find_col(["手续费收取方式"])
    close_today_col = find_col(["日内平今仓交易手续费", "平今仓手续费"])
    half_close_today_col = find_col(["平今手续费减半"])
    deliv_col = find_col(["交割手续费"])

    has_margin = (buy_margin_col is not None and sell_margin_col is not None) or margin_col is not None
    use_legacy_close_today = (
        close_today_col is None
        and half_close_today_col is not None
        and date_str < CZCE_NUMERIC_CLOSE_TODAY_START
    )
    if symbol_col is None or not has_margin or trade_fee_col is None or (close_today_col is None and not use_legacy_close_today):
        raise ValueError(f"CZCE required official columns missing: {date_str}")

    min_row_len = max(
        c for c in (symbol_col, buy_margin_col, sell_margin_col, margin_col) if c is not None
    )
    records = []
    for line in lines[header_idx + 1 :]:
        if "小计" in line or "合计" in line or "总计" in line:
            continue
        parts = [p.strip() for p in line.split("|")]
        if len(parts) <= min_row_len:
            continue

        symbol = parts[symbol_col]
        if not symbol or not re.match(r"^[A-Za-z0-9]+$", symbol):
            continue

        variety_match = re.match(r"^([A-Za-z]+)", symbol)
        variety = variety_match.group(1).upper() if variety_match else ""

        if buy_margin_col is not None and sell_margin_col is not None:
            buy_margin_val = clean_num(parts[buy_margin_col])
            sell_margin_val = clean_num(parts[sell_margin_col])
        else:
            buy_margin_val = clean_num(parts[margin_col])
            sell_margin_val = buy_margin_val
        settle_val = clean_num(parts[settle_col]) if settle_col is not None else None

        style_val = parts[fee_style_col] if fee_style_col is not None and len(parts) > fee_style_col else ""
        # Legacy official tables omit the mode column and quote CNY per lot.
        if not style_val.strip() or "绝对值" in style_val:
            fee_type = "cny_per_lot"
        elif "比例值" in style_val:
            fee_type = "rate_per_10k"
        else:
            raise ValueError(f"Unknown CZCE fee mode: {style_val!r} on {date_str}")
        open_fee = clean_num(parts[trade_fee_col]) if trade_fee_col is not None and len(parts) > trade_fee_col else None
        close_yesterday_fee = open_fee
        if use_legacy_close_today:
            half_val = parts[half_close_today_col] if len(parts) > half_close_today_col else ""
            close_today_fee = _resolve_czce_legacy_close_today_fee(
                date_str, variety, open_fee, fee_type, half_val
            )
        else:
            close_today_fee = clean_num(parts[close_today_col]) if close_today_col is not None and len(parts) > close_today_col else None
        deliv_fee = clean_num(parts[deliv_col]) if deliv_col is not None and len(parts) > deliv_col else None

        records.append({
            "date": date_str,
            "exchange": "CZCE",
            "symbol": symbol,
            "variety": variety,
            "buy_margin_percent": buy_margin_val,
            "sell_margin_percent": sell_margin_val,
            "hedge_buy_margin_percent": buy_margin_val,
            "hedge_sell_margin_percent": sell_margin_val,
            "settle_price": settle_val,
            "fee_type": fee_type,
            "open_fee": open_fee,
            "close_yesterday_fee": close_yesterday_fee,
            "close_today_fee": close_today_fee,
            "delivery_fee": deliv_fee,
        })
    return records


# ----------------------------------------------------------------------
# 3. CFFEX Fetcher
# ----------------------------------------------------------------------
def get_cffex_catalog(
    store: RawStore,
    min_date: Optional[str] = None,
) -> List[Tuple[str, str]]:
    catalog = []
    base_url = "http://www.cffex.com.cn/cn/jscs.html"
    first_page = store.get("CFFEX", None, base_url, key="catalog-0001", refresh=True).decode("utf-8")

    match = re.search(r"jump\('(\d+)'\)", first_page)
    if not match:
        raise ValueError("Official CFFEX catalog pagination is missing")
    total_pages = int(match.group(1))
    if total_pages < 1:
        raise ValueError("Official CFFEX catalog has no pages")

    logger.info(f"Scanning CFFEX catalog (up to {total_pages} pages)...")
    visited_urls = set()
    for page in range(1, total_pages + 1):
        page_url = base_url if page == 1 else f"http://www.cffex.com.cn/cn/jscs_{page}.html"
        page_text = first_page if page == 1 else store.get(
            "CFFEX", None, page_url, key=f"catalog-{page:04d}", refresh=True,
        ).decode("utf-8")
        page_dates = []
        for href in re.findall(r'href=[\"\']([^\"\']*\.csv)[\"\']', page_text):
            if href not in visited_urls:
                visited_urls.add(href)
                date_match = re.search(r"(\d{8})_1\.csv", href)
                if date_match:
                    d_raw = date_match.group(1)
                    d_fmt = f"{d_raw[:4]}-{d_raw[4:6]}-{d_raw[6:8]}"
                    full_url = "http://www.cffex.com.cn" + href if href.startswith("/") else href
                    catalog.append((d_fmt, full_url))
                    page_dates.append(d_fmt)
        time.sleep(0.05)
        if not page_dates:
            raise ValueError(f"Official CFFEX catalog page {page} contains no parameter snapshots")
        if min_date and page_dates and all(d < min_date for d in page_dates):
            break

    cffex_raw = store.root / "cffex"
    if cffex_raw.exists():
        for path in cffex_raw.glob("????-??-??.json"):
            d_fmt = path.stem
            try:
                meta = json.loads(path.read_text(encoding="utf-8"))
                url = meta.get("canonical_url")
                if url and (d_fmt, url) not in catalog:
                    catalog.append((d_fmt, url))
            except Exception:
                pass

    catalog = sorted(list(dict.fromkeys(catalog)), key=lambda x: x[0])
    return catalog


def fetch_cffex_file(date_str: str, file_url: str, store: RawStore) -> List[dict]:
    body = store.get("CFFEX", date_str, file_url)
    lines = [line.strip() for line in body.decode("gbk").splitlines() if line.strip()]
    if not lines or date_str.replace("-", "") not in " ".join(lines[:2]):
        raise ValueError(f"CFFEX official snapshot title/date mismatch: {date_str}")
    if len(lines) < 2:
        return []

    header_idx = -1
    for idx, line in enumerate(lines[:5]):
        if "合约多头保证金标准" in line:
            header_idx = idx
            break

    if header_idx == -1:
        return []

    reader = csv.reader(lines[header_idx:])
    try:
        headers = next(reader)
    except StopIteration:
        return []

    header_map = {h.strip(): i for i, h in enumerate(headers)}
    symbol_idx = header_map.get("期货合约") or 0
    long_idx = header_map.get("合约多头保证金标准") or 1
    short_idx = header_map.get("合约空头保证金标准") or 2
    fee_idx = header_map.get("交易手续费标准")
    deliv_idx = header_map.get("交割手续费标准")
    close_today_idx = header_map.get("平今仓收取率")
    if fee_idx is None or close_today_idx is None:
        raise ValueError(f"CFFEX required official fee columns missing: {date_str}")

    records = []
    for row in reader:
        if not row or len(row) <= max(symbol_idx, long_idx, short_idx):
            continue
        symbol = row[symbol_idx].strip()
        if not re.match(r"^[A-Z0-9]+$", symbol):
            continue

        variety_match = re.match(r"^([A-Z]+)", symbol)
        variety = variety_match.group(1) if variety_match else ""

        long_val = clean_num(row[long_idx])
        short_val = clean_num(row[short_idx])

        fee_str = row[fee_idx].strip() if fee_idx is not None and len(row) > fee_idx else ""
        deliv_str = row[deliv_idx].strip() if deliv_idx is not None and len(row) > deliv_idx else ""
        close_ratio_str = row[close_today_idx].strip() if close_today_idx is not None and len(row) > close_today_idx else ""

        if "万分之" in fee_str:
            fee_type = "rate_per_10k"
            open_fee = clean_num(fee_str.replace("万分之", ""))
        elif "元/手" in fee_str:
            fee_type = "cny_per_lot"
            open_fee = clean_num(fee_str.replace("元/手", ""))
        else:
            fee_type = "rate_per_10k"
            open_fee = clean_num(fee_str)

        close_yesterday_fee = open_fee
        ratio_pct = clean_num(close_ratio_str.replace("%", ""))
        if ratio_pct is not None and open_fee is not None:
            close_today_fee = 0.0 if ratio_pct == 0.0 else round(open_fee * (ratio_pct / 100.0), 4)
        else:
            close_today_fee = None

        deliv_fee = clean_num(deliv_str.replace("万分之", "").replace("元/手", "")) if deliv_str else None

        records.append({
            "date": date_str,
            "exchange": "CFFEX",
            "symbol": symbol,
            "variety": variety,
            "buy_margin_percent": long_val,
            "sell_margin_percent": short_val,
            "hedge_buy_margin_percent": long_val,
            "hedge_sell_margin_percent": short_val,
            "settle_price": None,
            "fee_type": fee_type,
            "open_fee": open_fee,
            "close_yesterday_fee": close_yesterday_fee,
            "close_today_fee": close_today_fee,
            "delivery_fee": deliv_fee,
        })
    return records


def forward_fill_cffex_daily(snapshot_csv: str, output_csv: str, trading_days: List[str]):
    """
    Forward-fill CFFEX snapshot parameters across all trading days.
    """
    if not os.path.exists(snapshot_csv) or not trading_days:
        raise ValueError("CFFEX forward-fill requires verified snapshots and trading days")
    snapshots = {}
    with open(snapshot_csv, "r", encoding="utf-8") as f:
        reader = csv.DictReader(f)
        for r in reader:
            d = r.get("date")
            if d:
                snapshots.setdefault(d, []).append(r)

    snapshot_dates = sorted(snapshots.keys())
    if not snapshot_dates:
        raise ValueError("CFFEX forward-fill has no verified snapshots")

    daily_records = []
    for day in trading_days:
        valid_snapshots = [s for s in snapshot_dates if s <= day]
        if not valid_snapshots:
            raise ValueError(f"No official CFFEX baseline snapshot for {day}")
        latest_s = valid_snapshots[-1]
        for row in snapshots[latest_s]:
            r_copy = dict(row)
            r_copy["date"] = day
            daily_records.append(r_copy)

    with open(output_csv, "w", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=CSV_COLUMNS)
        writer.writeheader()
        writer.writerows(daily_records)
    logger.info(f"[CFFEX] Generated forward-filled daily table: {output_csv} ({len(daily_records)} rows across {len(trading_days)} days)")


# ----------------------------------------------------------------------
# 4. GFEX Fetcher
# ----------------------------------------------------------------------
def parse_dce_gfex(data: dict, day: str, exchange: str) -> List[dict]:
    if exchange == "DCE":
        if data.get("success") is not True:
            raise ValueError(f"Official DCE response failed: {day}: {data.get('msg')}")
    elif str(data.get("code")) != "0":
        raise ValueError(f"Official GFEX response failed: {day}: {data.get('msg')}")
    if exchange == "GFEX" and data.get("param", {}).get("trade_date") != [day.replace("-", "")]:
        raise ValueError(f"GFEX official trade_date mismatch: {day}")
    records = []
    for item in data.get("data", []):
        symbol = item.get("contractId", "").strip()
        if not symbol:
            raise ValueError(f"Official {exchange} row has no contract: {day}")
        match = re.match(r"^([a-zA-Z]+)", symbol)
        variety = item.get("varietyOrder", "").strip() if exchange == "DCE" else (match.group(1).lower() if match else "")
        style = item.get("style", "").strip()
        if style not in {"绝对值", "比例值"}:
            raise ValueError(f"Unknown official {exchange} fee style: {day} {symbol}: {style!r}")
        record = {
            "date": day, "exchange": exchange, "symbol": symbol, "variety": variety,
            "settle_price": clean_num(item.get("clearPrice")),
            "fee_type": "cny_per_lot" if style == "绝对值" else "rate_per_10k",
            "open_fee": clean_num(item.get("openFee")),
            "close_yesterday_fee": clean_num(item.get("offsetFee")),
            "close_today_fee": clean_num(item.get("shortOffsetFee")),
            "intraday_open_fee": clean_num(item.get("shortOpenFee")),
            "delivery_fee": None,
        }
        for field, source in [("buy_margin_percent", "specBuyRate"),
                              ("sell_margin_percent", "specSellRate"),
                              ("hedge_buy_margin_percent", "hedgeBuyRate"),
                              ("hedge_sell_margin_percent", "hedgeSellRate")]:
            value = clean_num(item.get(source))
            record[field] = round(value * 100, 4) if value is not None else None
        records.append(record)
    return records


def require_gfex_settlement(day: str):
    """Validate the full official GFEX payload before it can be trusted or cached."""

    from collection_transport import OfficialContentError

    def validate(body: bytes) -> None:
        # Transport-ish (retryable on another client/proxy/runner): non-JSON,
        # HTML/anti-bot challenge, non-object, or a JSON body that is not the
        # official success envelope (code != "0"), which an edge or gateway
        # can also answer with HTTP 200.
        payload = json.loads(body)
        if not isinstance(payload, dict):
            raise ValueError("Official response is not a JSON object")
        if str(payload.get("code")) != "0":
            raise ValueError("Official GFEX response is not a success envelope")
        # Business (never retried): a well-formed official success payload that
        # still fails the trade date, fee style or field checks would be answered
        # identically by every egress, so it must fail hard on the first runner.
        try:
            parse_dce_gfex(payload, day, "GFEX")
        except Exception as error:
            raise OfficialContentError(f"Official GFEX content rejected: {day}: {error}") from error

    return validate


def fetch_gfex_day(day: str, store: RawStore) -> List[dict]:
    url = GFEX_SETTLEMENT_URL
    # GFEX intermittently answers 524/566 or a 200 HTML challenge page from
    # datacenter runners. Validate the complete official payload inside the
    # transport attempt so an invalid body (including through a proxy) spends
    # the next client and is never cached as success.
    body = store.get("GFEX", day, url, form={"trade_date": day.replace("-", ""), "variety": ""},
                     body_validator=require_gfex_settlement(day))
    return parse_dce_gfex(json.loads(body), day, "GFEX")


def run_gfex_online_diagnostic(day: str, *, force_form_fallback: bool = True) -> dict:
    """Probe GFEX through the real Chrome session without touching update state."""
    from datetime import date

    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", day):
        raise ValueError("Diagnostic date must use YYYY-MM-DD")
    date.fromisoformat(day)
    day_compact = day.replace("-", "")
    diagnostics = {}
    url = GFEX_SETTLEMENT_URL
    try:
        body = fetch_gfex_chrome(
            url,
            method="POST",
            timeout=20,
            data={"trade_date": day_compact, "variety": ""},
            force_form_fallback=force_form_fallback,
            diagnostics=diagnostics,
        )
    except requests.HTTPError as error:
        match = re.search(r"HTTP (\d{3})", str(error))
        if match and "top_level_form_status" not in diagnostics:
            diagnostics["top_level_form_status"] = int(match.group(1))
        diagnostics.update(result="request_failed", error_type=type(error).__name__)
        return diagnostics
    try:
        payload = json.loads(body)
        if not isinstance(payload, dict):
            raise ValueError("GFEX response is not a JSON object")
        records = parse_dce_gfex(payload, day, "GFEX")
    except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
        diagnostics["result"] = "invalid_official_response"
        diagnostics["error_type"] = type(error).__name__
        return diagnostics
    diagnostics["result"] = "valid_official_json"
    diagnostics["records"] = len(records)
    diagnostics["trade_date"] = day
    return diagnostics


def _open_dce_page(playwright):
    """Retry only browser initialization, replacing a failed session once."""
    from official_access import guard_browser, remaining
    from playwright.sync_api import Error as BrowserError
    from collection_transport import current, TransportUnavailable
    context = current()

    def budget(milliseconds):
        seconds = remaining()
        return milliseconds if seconds is None else max(1, min(milliseconds, int(seconds * 1000)))

    attempts = (1, 2) if context is None else (
        (1,) if context.stage == "primary" else tuple(range(1, 3 - len(context.ledger["dce_sessions"]))))
    if not attempts:
        raise TransportUnavailable("DCE browser session budget exhausted")
    for attempt in attempts:
        browser = None
        ready = False
        phase = "launch"
        try:
            chrome = get_chrome_path()
            options = {"headless": False, "args": ["--disable-blink-features=AutomationControlled", "--no-sandbox"]}
            if chrome:
                options["executable_path"] = chrome
            else:
                options["channel"] = "chrome"
            remaining()
            if context is not None:
                context.reserve_dce_session()
            session_attempt = (context.attempt("BROWSER", "http://www.dce.com.cn/", "chrome")
                               if context is not None else nullcontext())
            with session_attempt:
                browser = playwright.chromium.launch(**options)
                page = browser.new_page()
                guard_browser(page)
                for phase, url, settle_ms in (
                    ("home", "http://www.dce.com.cn/", 3500),
                    ("report", "http://www.dce.com.cn/frontend/dcereport/#/zh/queryFutAndOptSettle?variety=all&tradeType=1", 4000),
                ):
                    logger.info("[DCE] Browser initialization attempt=%s phase=%s", attempt, phase)
                    response = page.goto(url, wait_until="domcontentloaded", timeout=budget(30000))
                    logger.info("[DCE] Navigation phase=%s status=%s", phase, None if response is None else response.status)
                    if context is not None and (response is None or response.status >= 500):
                        raise TransportUnavailable(f"DCE navigation HTTP {None if response is None else response.status}")
                    page.wait_for_timeout(budget(settle_ms))
                ready = True
                return browser, page
        except (BrowserError, TransportUnavailable) as error:
            logger.warning("[DCE] Initialization failed attempt=%s phase=%s: %s", attempt, phase, error)
            if context is not None:
                remaining()
                if not isinstance(error, TransportUnavailable) and not _browser_transport_error(error):
                    raise
                if attempt == attempts[-1]:
                    raise TransportUnavailable(f"DCE browser initialization unavailable; phase={phase}: {error}") from error
            elif attempt == 2:
                raise RuntimeError(f"DCE browser initialization failed after 2 sessions; phase={phase}: {error}") from error
        finally:
            if browser is not None and not ready:
                browser.close()
        # The old browser is closed before waiting or creating another session.
        time.sleep(budget(2000) / 1000)


def _fetch_dce_active(page, url, params):
    from collection_transport import current, TransportUnavailable
    from official_access import remaining
    from playwright.sync_api import Error as BrowserError
    seconds = remaining()
    timeout = 30000 if seconds is None else max(1, min(30000, int(seconds * 1000)))
    with current().attempt("POST", url, "chrome", json=params):
        try:
            result = page.evaluate("""async (args) => {
                const response = await fetch('/dcereport/publicweb/tradepara/futAndOptSettle', {
                    signal: AbortSignal.timeout(args.timeout), method: 'POST',
                    headers: {'Content-Type': 'application/json', 'clientid': 'web',
                        'access-control-allow-origin-type': '*'}, body: JSON.stringify(args.params)
                });
                return {status: response.status,
                    body: Array.from(new Uint8Array(await response.arrayBuffer()))};
            }""", {"params": params, "timeout": timeout})
        except BrowserError as error:
            remaining()
            if _browser_transport_error(error):
                raise TransportUnavailable(f"DCE API transport unavailable: {error}") from error
            raise
        if result["status"] != 200:
            raise TransportUnavailable(f"DCE API HTTP {result['status']}")
        return bytes(result["body"])


def collect_dce(days: List[str], output_csv: str, store: RawStore, futures_only: bool = False):
    url = "http://www.dce.com.cn/dcereport/publicweb/tradepara/futAndOptSettle"
    pending = []
    for day in days:
        body = store.cached("DCE", day, url)
        if body is None:
            if store.offline:
                raise FileNotFoundError(f"Offline official DCE raw missing: {day}")
            pending.append(day)
        else:
            records = validate_records(parse_dce_gfex(json.loads(body), day, "DCE"), "DCE", day, futures_only)
            append_records_to_csv(output_csv, records)
    if not pending:
        return

    from playwright.sync_api import sync_playwright

    with sync_playwright() as playwright:
        browser, page = _open_dce_page(playwright)
        try:
            from official_access import remaining
            for i, day in enumerate(pending, 1):
                remaining()
                if i % 20 == 1 or i == len(pending):
                    logger.info(f"[DCE] Collecting day {i}/{len(pending)}: {day}")
                params = {"varietyId": "all", "tradeDate": day.replace("-", ""), "tradeType": "1", "lang": "zh"}
                from collection_transport import current
                if current() is not None:
                    body = _fetch_dce_active(page, url, params)
                else:
                    result = page.evaluate("""async (params) => {
                    const response = await fetch('/dcereport/publicweb/tradepara/futAndOptSettle', {
                        signal: AbortSignal.timeout(30000),
                        method: 'POST', headers: {'Content-Type': 'application/json', 'clientid': 'web',
                          'access-control-allow-origin-type': '*'}, body: JSON.stringify(params)
                    });
                    if (!response.ok) throw new Error('Official DCE HTTP ' + response.status);
                    return await response.text();
                    }""", params)
                    body = result.encode("utf-8")
                records = validate_records(parse_dce_gfex(json.loads(body), day, "DCE"), "DCE", day, futures_only)
                store.save("DCE", day, url, body, request={"method": "POST", "json": params})
                append_records_to_csv(output_csv, records)
                page.wait_for_timeout(50)
        finally:
            browser.close()


# ----------------------------------------------------------------------
# CLI Orchestration
# ----------------------------------------------------------------------
def parse_args():
    parser = argparse.ArgumentParser(description="Collect official Chinese futures settlement parameters and margins.")
    parser.add_argument(
        "--exchanges",
        nargs="+",
        default=["SHFE", "INE", "CZCE", "CFFEX", "GFEX", "DCE"],
        choices=["ALL", "SHFE", "INE", "CZCE", "CFFEX", "GFEX", "DCE"],
        help="Target exchanges to collect (default: ALL)",
    )
    parser.add_argument("--output-dir", default="data/settle_params", help="Output directory for CSVs")
    parser.add_argument("--start-date", default="2020-01-01", help="Start date (YYYY-MM-DD)")
    parser.add_argument("--end-date", default=time.strftime("%Y-%m-%d"), help="End date (YYYY-MM-DD)")
    parser.add_argument("--workers", type=int, default=10, help="Parallel worker threads")
    parser.add_argument("--overwrite", action="store_true",
                        help="Allow atomic replacement of existing target CSVs; never retain their old rows")
    parser.add_argument("--raw-dir", type=Path,
                        help="Official raw cache root (default: OUTPUT_DIR/raw)")
    parser.add_argument("--evidence-dir", type=Path, default=Path("data/official-evidence"),
                        help="Official SHA-indexed original documents and TSV manifests")
    parser.add_argument("--provenance-dir", type=Path, help="Retain exact response bytes and CSV digests for the fresh SQLite rebuild")
    parser.add_argument("--offline", action="store_true",
                        help="Read official cache only; missing/invalid raw is a hard failure")
    parser.add_argument("--futures-only", action="store_true",
                        help="Exclude CFFEX option-month parameters; DCE monthly-average futures remain included")
    parser.add_argument(
        "--forward-fill-cffex",
        action="store_true",
        help="Generate cffex_settle_params_daily.csv by forward-filling snapshots across all trading days",
    )
    parser.add_argument(
        "--allow-unselected",
        action="store_true",
        help="Allow output directory to contain unselected CSVs from other exchanges",
    )
    return parser.parse_args()


def collect_parallel(days: List[str], exchange: str, output: str,
                     store: RawStore, workers: int, futures_only: bool):
    def fetch(day):
        if exchange in {"SHFE", "INE"}:
            return fetch_shfe_ine(day, exchange, store)
        if exchange == "CZCE":
            return fetch_czce(day, store)
        return fetch_gfex_day(day, store)

    # Bound completed-but-not-written responses, including during offline replay.
    with ThreadPoolExecutor(max_workers=workers) as executor:
        for offset in range(0, len(days), max(workers * 2, 1)):
            batch = days[offset:offset + max(workers * 2, 1)]
            futures = {day: executor.submit(fetch, day) for day in batch}
            for day in batch:
                records = validate_records(futures[day].result(), exchange, day, futures_only)
                append_records_to_csv(output, records)


def prepare_csv(path: Path):
    with path.open("w", encoding="utf-8", newline="") as handle:
        csv.DictWriter(handle, fieldnames=CSV_COLUMNS).writeheader()


def main():
    args = parse_args()
    if args.workers < 1:
        raise ValueError("--workers must be positive")
    target_exchanges = (["SHFE", "INE", "CZCE", "CFFEX", "GFEX", "DCE"]
                        if "ALL" in args.exchanges else list(dict.fromkeys(args.exchanges)))
    if args.forward_fill_cffex and "CFFEX" not in target_exchanges:
        target_exchanges.append("CFFEX")
    output_dir = Path(args.output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    target_names = [f"{exchange.lower()}_settle_params.csv" for exchange in target_exchanges]
    if args.forward_fill_cffex:
        target_names.append("cffex_settle_params_daily.csv")
    existing_csvs = set(output_dir.glob("*_settle_params.csv")) | set(
        output_dir.glob("*_settle_params_daily.csv")
    )
    unselected_csvs = sorted(str(path) for path in existing_csvs if path.name not in target_names)
    if unselected_csvs and not args.allow_unselected:
        raise FileExistsError(
            "Output directory contains unselected settlement CSVs; use an empty directory "
            "or request their corresponding outputs: " + ", ".join(unselected_csvs)
        )
    existing_targets = [str(output_dir / name) for name in target_names
                        if (output_dir / name).exists()]
    if existing_targets and not args.overwrite:
        raise FileExistsError("Target CSVs already exist; use --overwrite to replace them: "
                              + ", ".join(existing_targets))
    store = RawStore(args.raw_dir or output_dir / "raw", args.evidence_dir, args.offline)
    store.provenance_dir = args.provenance_dir
    days = trading_days(args.start_date, args.end_date, store)
    if not days:
        raise ValueError("Requested interval has no official trading days")
    logger.info("Official calendar: %s ~ %s, %s trading days; offline=%s",
                args.start_date, args.end_date, len(days), args.offline)

    # All requested sources must finish before any derived output is replaced.
    # Every mode rebuilds only the requested range; old business CSVs are never inputs.
    with tempfile.TemporaryDirectory(prefix=".settle-", dir=output_dir) as temporary:
        staged_dir = Path(temporary)
        replacements = []
        for exchange in target_exchanges:
            filename = f"{exchange.lower()}_settle_params.csv"
            staged = staged_dir / filename
            prepare_csv(staged)
            if exchange == "CFFEX":
                catalog = get_cffex_catalog(store, min_date=days[0])
                eligible = [(day, url) for day, url in catalog if day <= args.end_date]
                baselines = [(day, url) for day, url in eligible if day <= days[0]]
                if not baselines:
                    raise ValueError(f"No official CFFEX snapshot at or before {days[0]}")
                baseline = max(baselines)
                selected = [baseline] + [(day, url) for day, url in eligible if baseline[0] < day]
                for day, url in sorted(selected):
                    records = validate_records(fetch_cffex_file(day, url, store), exchange, day, args.futures_only)
                    append_records_to_csv(str(staged), records)
                if args.forward_fill_cffex:
                    daily_name = "cffex_settle_params_daily.csv"
                    daily = staged_dir / daily_name
                    forward_fill_cffex_daily(str(staged), str(daily), days)
                    replacements.append((daily, output_dir / daily_name))
            else:
                expected = [day for day in days if (exchange != "GFEX" or day >= "2022-12-22") and (exchange != "INE" or day >= "2018-03-26")]
                if exchange == "DCE":
                    collect_dce(expected, str(staged), store, args.futures_only)
                else:
                    collect_parallel(expected, exchange, str(staged), store,
                                     1 if exchange == "GFEX" else args.workers,
                                     args.futures_only)
                # Validate complete daily coverage; a partially populated old day
                # never suppresses a fresh collection attempt.
                remaining = set(expected) - get_existing_dates_in_csv(str(staged))
                if remaining:
                    raise RuntimeError(f"Uncollected official {exchange} days: {sorted(remaining)}")
            deduplicate_and_sort_csv(str(staged))
            replacements.append((staged, output_dir / filename))
            logger.info("[%s] Verified source-derived CSV staged", exchange)
        for staged, destination in replacements:
            os.replace(staged, destination)
    if args.provenance_dir:
        manifest = {
            "from": args.start_date, "through": args.end_date,
            "csv_files": {destination.name: hashlib.sha256(destination.read_bytes()).hexdigest()
                          for _, destination in replacements},
            "documents": [store.sources[key] for key in sorted(store.sources)],
        }
        (args.provenance_dir / "settlement_sources.json").write_text(
            json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
    logger.info("All requested official sources collected; CSVs atomically replaced")


if __name__ == "__main__":
    main()
