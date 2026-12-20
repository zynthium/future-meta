"""One workflow's bounded transport ledger and small historical health summary.

The ledger is a temporary handoff, never a replacement for the approved archive.
Only aggregate health (six hosts, three runners, three clients) belongs in state.
Public-proxy attempts consume ledger budget but never skew that health.
"""

from contextlib import contextmanager
from contextvars import ContextVar
import hashlib
import json as jsonlib
import logging
import math
import os
from pathlib import Path
import re
import tempfile
import time
from urllib.parse import parse_qsl, urlencode, urlsplit, urlunsplit

RUNNERS = ('ubuntu-latest', 'macos-15-intel', 'windows-latest')
CLIENTS = ('requests', 'curl_cffi', 'chrome')
HOSTS = ('shfe.com.cn', 'ine.cn', 'dce.com.cn', 'czce.com.cn', 'gfex.com.cn', 'cffex.com.cn')
PRIOR_WEIGHT = 2.0
MAX_PROXY_ROTATIONS_PER_RUNNER = 3
_ACTIVE = ContextVar('official_collection_transport', default=None)


def failure_details(error):
    """Keep bounded transport facts, never response bodies or exception URLs."""
    detail = {'error_type': type(error).__name__[:64], 'reason': 'other'}
    message = str(error).lower()
    response = getattr(error, 'response', None)
    status = getattr(response, 'status_code', None)
    match = re.search(r'official (?:chrome )?http (\d{3})\b', message)
    if type(status) is not int and match:
        status = int(match[1])
    if type(status) is int and 100 <= status <= 599:
        detail.update(http_status=status, reason='http')
    curl = re.search(r'curl:\s*\((\d{1,3})\)', message)
    if curl:
        detail['curl_code'] = int(curl[1])
    if detail['reason'] != 'http':
        for reason, terms in (
            ('certificate', ('certificate',)),
            ('proxy', ('proxy',)),
            ('dns', ('resolve host', 'failed to resolve', 'name resolution', 'nameresolutionerror',
                     'getaddrinfo failed', 'nodename nor servname', 'name or service not known')),
            ('tls', ('ssl', 'tls')),
            ('timeout', ('timeout', 'timed out', 'aborterror')),
            ('reset', ('reset',)),
            ('refused', ('refused',)),
            ('browser_fetch', ('failed to fetch',)),
            ('invalid_body', ('body validation failed',)),
        ):
            if any(term in message for term in terms):
                detail['reason'] = reason
                break
    return detail


class TransportUnavailable(RuntimeError):
    """Network/HTTP attempts are exhausted on this runner; no business verdict."""


class OfficialContentError(ValueError):
    """A well-formed official response carries a deterministic business error.

    Unlike a transport failure (HTML/anti-bot page, non-JSON body, bad HTTP
    status), another client, proxy or runner would receive the same official
    verdict. It is therefore never retried or handed off, and not a
    ``requests`` or ``OSError`` subclass so ``Context.fetch`` cannot swallow it.
    """


def current():
    return _ACTIVE.get()


def canonical_url(url):
    parsed = urlsplit(url)
    host = (parsed.hostname or '').lower()
    port = parsed.port
    netloc = host if port in (None, 80 if parsed.scheme == 'http' else 443) else f'{host}:{port}'
    return urlunsplit((parsed.scheme.lower(), netloc, parsed.path or '/',
                       urlencode(sorted(parse_qsl(parsed.query, keep_blank_values=True))), ''))


def request_key(method, url, *, data=None, json=None):
    # Distinguish a JSON object from a URL-encoded form, including its trade date.
    identity = [method.upper(), canonical_url(url), data, json]
    encoded = jsonlib.dumps(identity, sort_keys=True, separators=(',', ':'), ensure_ascii=False)
    return hashlib.sha256(encoded.encode()).hexdigest()


def _host(url):
    import official_access

    official_access.validate_url(url)
    hostname = urlsplit(url).hostname
    if hostname == 'shfe.cn' or hostname.endswith('.shfe.cn'):
        return 'shfe.com.cn'
    return next(host for host in HOSTS if hostname == host or hostname.endswith('.' + host))


def _health(value=None):
    buckets = {}
    for item in (value or {}).get('buckets', []):
        key = (item.get('host'), item.get('runner'), item.get('client'))
        if key[0] not in HOSTS or key[1] not in RUNNERS or key[2] not in CLIENTS:
            continue
        success, failure = item.get('success', 0), item.get('failure', 0)
        duration = item.get('duration_seconds', 0)
        if (type(success) is not int or type(failure) is not int or min(success, failure) < 0
                or not isinstance(duration, (int, float)) or not math.isfinite(duration) or duration < 0):
            raise ValueError('Invalid transport health bucket')
        # Bounded counters retain recent performance instead of an ever-growing log.
        while success + failure > 200:
            success, failure, duration = success // 2, failure // 2, duration / 2
        buckets[key] = dict(host=key[0], runner=key[1], client=key[2], success=success,
                            failure=failure, duration_seconds=round(duration, 6))
    return {'version': 1, 'buckets': [buckets[key] for key in sorted(buckets)]}


def preferred_runners(history):
    totals = {runner: [0, 0, 0.0] for runner in RUNNERS[:2]}
    for item in _health(history)['buckets']:
        if item['runner'] not in totals:
            continue
        total = totals[item['runner']]
        total[0] += item['success']
        total[1] += item['success'] + item['failure']
        total[2] += item['duration_seconds']
    if any(total[1] < 3 for total in totals.values()):
        return RUNNERS
    return tuple(sorted(totals, key=lambda runner: (
        -totals[runner][0] / totals[runner][1],
        totals[runner][2] / totals[runner][1], RUNNERS.index(runner)))) + RUNNERS[2:]


def _record_metric(health, host, attempt):
    health = _health(health)
    if attempt.get('egress') == 'proxy':
        # Rotating public proxies are not the runner's own network path.
        return health
    key = (host, attempt['runner'], attempt['client'])
    bucket = next((item for item in health['buckets'] if
                   (item['host'], item['runner'], item['client']) == key), None)
    if bucket is None:
        bucket = dict(host=host, runner=key[1], client=key[2], success=0, failure=0, duration_seconds=0)
        health['buckets'].append(bucket)
    bucket['success' if attempt['outcome'] == 'success' else 'failure'] += 1
    bucket['duration_seconds'] += attempt.get('duration_seconds', 0)
    return _health(health)


def read_health(path, history=None):
    path = Path(path)
    if not path.exists():
        return _health(history)
    ledger = jsonlib.loads(path.read_text())
    health = _health(ledger['health'])
    # A finalizer can summarize a killed primary without activating collection.
    for item in ledger['requests'].values():
        for attempt in item['attempts']:
            if attempt['outcome'] == 'running':
                health = _record_metric(health, item['host'], attempt)
    return health


class Context:
    def __init__(self, path, stage, runner, history=None):
        if stage not in ('primary', 'backup', 'tertiary') or runner not in RUNNERS:
            raise ValueError('Unknown collection stage or runner')
        self.path, self.stage, self.runner = Path(path), stage, runner
        self._proxy_pool = None
        if self.path.exists():
            self.ledger = jsonlib.loads(self.path.read_text())
            if self.ledger.get('version') != 1:
                raise ValueError('Unsupported transport ledger')
        else:
            self.ledger = {'version': 1, 'requests': {}, 'dce_sessions': [], 'health': _health(history)}
        # A killed runner may leave its consumed attempt unfinished. Its failure
        # still counts and, crucially, never refunds the request budget.
        for item in self.ledger['requests'].values():
            for attempt in item['attempts']:
                if attempt['outcome'] == 'running':
                    attempt['outcome'] = 'failure'
                    attempt['duration_seconds'] = 0
                    self._metric(item['host'], attempt)
        self._save()

    def _save(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile('w', encoding='utf-8', dir=self.path.parent,
                                         prefix=self.path.name + '.', delete=False) as handle:
            temporary = Path(handle.name)
            jsonlib.dump(self.ledger, handle, sort_keys=True, separators=(',', ':'))
            handle.flush()
            os.fsync(handle.fileno())
        try:
            os.replace(temporary, self.path)
        finally:
            temporary.unlink(missing_ok=True)

    def health(self):
        return _health(self.ledger['health'])

    def _metric(self, host, attempt):
        self.ledger['health'] = _record_metric(self.ledger['health'], host, attempt)

    def reserve_dce_session(self):
        import official_access

        official_access.remaining()
        sessions = self.ledger['dce_sessions']
        if len(sessions) >= 2 or (self.stage == 'primary' and any(
                item['stage'] == 'primary' for item in sessions)):
            raise TransportUnavailable('DCE browser session budget exhausted on this runner')
        sessions.append({'stage': self.stage, 'runner': self.runner})
        self._save()

    @contextmanager
    def attempt(self, method, url, client, *, data=None, json=None, egress=None):
        import official_access

        host = _host(url)
        official_access.remaining()
        key = request_key(method, url, data=data, json=json)
        item = self.ledger['requests'].setdefault(key, {'host': host, 'attempts': []})
        runners_used = {entry['runner'] for entry in item['attempts']}
        runner_attempts = [entry for entry in item['attempts'] if entry['runner'] == self.runner]
        if client not in CLIENTS or (self.runner not in runners_used and len(runners_used) >= 3):
            raise TransportUnavailable('Official logical request budget exhausted')
        if egress is None:
            if any(entry.get('egress') is None for entry in runner_attempts):
                raise TransportUnavailable('Official direct request budget exhausted on this runner')
        elif egress == 'proxy':
            if (client not in ('requests', 'curl_cffi')
                    or sum(1 for entry in runner_attempts if entry.get('egress') == 'proxy') >= MAX_PROXY_ROTATIONS_PER_RUNNER):
                raise TransportUnavailable('Official proxy request budget exhausted on this runner')
        else:
            raise ValueError('Unknown official egress')
        attempt = {'runner': self.runner, 'client': client, 'outcome': 'running'}
        if egress is not None:
            attempt['egress'] = egress
        item['attempts'].append(attempt)
        self._save()  # Spend the attempt durably before starting the network.
        started = time.monotonic()
        try:
            yield
        except BaseException as error:
            attempt['outcome'] = 'failure'
            attempt.update(failure_details(error))
            logging.getLogger(__name__).warning(
                'Official transport failure: %s',
                jsonlib.dumps(dict(host=host, **attempt), sort_keys=True),
            )
            raise
        else:
            attempt['outcome'] = 'success'
        finally:
            attempt['duration_seconds'] = round(time.monotonic() - started, 6)
            self._metric(host, attempt)
            self._save()

    def _client_stats(self, host, client):
        r_ok = r_fail = o_ok = o_fail = 0
        r_dur = o_dur = 0.0
        for item in self.health()['buckets']:
            if item['host'] != host or item['client'] != client:
                continue
            if item['runner'] == self.runner:
                r_ok += item['success']
                r_fail += item['failure']
                r_dur += item['duration_seconds']
            else:
                o_ok += item['success']
                o_fail += item['failure']
                o_dur += item['duration_seconds']
        return r_ok, r_fail, r_dur, o_ok, o_fail, o_dur

    def _client_order(self, host, allowed):
        def sort_key(client):
            r_ok, r_fail, r_dur, o_ok, o_fail, o_dur = self._client_stats(host, client)
            r_tot = r_ok + r_fail
            o_tot = o_ok + o_fail
            prior = (o_ok + 1.0) / (o_tot + 2.0) if o_tot > 0 else 0.5
            score = (r_ok + PRIOR_WEIGHT * prior) / (r_tot + PRIOR_WEIGHT)
            if r_tot > 0:
                avg_dur = r_dur / r_tot
            elif o_tot > 0:
                avg_dur = o_dur / o_tot
            else:
                avg_dur = float('inf')
            return (-round(score, 9), avg_dur, CLIENTS.index(client))

        return sorted(allowed, key=sort_key)

    def _chrome(self, method, url, **kwargs):
        import requests
        from collect_settle_params import fetch_chrome, fetch_gfex_chrome
        response = requests.Response()
        response.status_code = 200
        response.url = url
        # GFEX answers some datacenter clients with a 200 EdgeOne JS challenge
        # that a plain bounded fetch cannot solve, so it gets a real page
        # session. Every other exchange keeps the local blank-document fetch.
        if _host(url) == 'gfex.com.cn':
            response._content = fetch_gfex_chrome(url, method=method, **kwargs)
        else:
            response._content = fetch_chrome(url, method=method, **kwargs)
        return response

    def _get_proxy_pool(self):
        if self._proxy_pool is None:
            import proxy_pool

            self._proxy_pool = proxy_pool.ProxyPool()
        return self._proxy_pool

    def _select_proxy(self, *, host, require_https, exclude=()):
        import official_access
        import proxy_pool

        seconds = official_access.remaining()
        budget = (proxy_pool.SELECTION_BUDGET_SECONDS if seconds is None
                  else min(proxy_pool.SELECTION_BUDGET_SECONDS, seconds))
        try:
            return self._get_proxy_pool().next_proxy(
                host=host,
                budget_seconds=budget,
                exclude=exclude,
                require_https=require_https,
            )
        except proxy_pool.ProxyUnavailable:
            return None

    def _execute_attempt(self, method, url, client, *, body_validator=None, proxy=None, **kwargs):
        import official_access
        import requests

        with self.attempt(method, url, client, data=kwargs.get('data'), json=kwargs.get('json'),
                          egress='proxy' if proxy is not None else None):
            if client == 'chrome':
                response = self._chrome(method, url, **kwargs)
            elif proxy is not None:
                try:
                    response = official_access.request(method, url, client=client, proxy=proxy, **kwargs)
                except ValueError as error:
                    # An untrusted public proxy may answer with an off-site,
                    # empty or looping redirect. That is a bad egress, not a
                    # business verdict: rotate or hand off instead of aborting.
                    raise requests.ConnectionError('Official proxy response rejected') from error
            else:
                response = official_access.request(method, url, client=client, **kwargs)
            if response.status_code != 200:
                status = response.status_code
                response.close()
                raise requests.HTTPError(f'Official HTTP {status}', response=response)
            if body_validator is not None:
                # A 200 anti-bot/maintenance page is a transport
                # failure, not a success: recording it as success
                # would burn the logical request and block the
                # backup runner's remaining client.
                try:
                    body_validator(response.content)
                except OfficialContentError:
                    # Deterministic official verdict: attempt is recorded as a
                    # failure by the ledger, but nothing retries it.
                    response.close()
                    raise
                except Exception as error:
                    response.close()
                    raise requests.ConnectionError(
                        f'Official response body validation failed: {type(error).__name__}') from error
            return response

    def fetch(self, method, url, body_validator=None, **kwargs):
        import requests

        host = _host(url)
        key = request_key(method, url, data=kwargs.get('data'), json=kwargs.get('json'))
        attempts = self.ledger['requests'].get(key, {}).get('attempts', [])
        used_runners = {item['runner'] for item in attempts}
        if len(used_runners) < 3 and any(item['outcome'] == 'success' for item in attempts):
            raise ValueError('Official request already succeeded; original cache is required, refusing re-fetch')
        # Reserve one runner slot per stage, keeping Chrome off the primary.
        allowed = CLIENTS[:2] if self.stage == 'primary' else CLIENTS
        used_clients = {item['client'] for item in attempts}
        clients = [client for client in self._client_order(host, allowed) if client not in used_clients]
        if not clients or len(used_runners) >= 3 or self.runner in used_runners:
            raise TransportUnavailable('Official logical request budget exhausted on this runner')
        client = clients[0]
        try:
            return self._execute_attempt(method, url, client, body_validator=body_validator, **kwargs)
        except (requests.RequestException, ConnectionError, TimeoutError) as error:
            last_error = jsonlib.dumps(failure_details(error), sort_keys=True)

        # For HTTP clients, rotate up to MAX_PROXY_ROTATIONS_PER_RUNNER verified
        # public proxies on this runner before handing off to the next runner.
        if client in ('requests', 'curl_cffi'):
            require_https = urlsplit(url).scheme.lower() == 'https'
            tried_proxies = set()
            for _ in range(MAX_PROXY_ROTATIONS_PER_RUNNER):
                proxy = self._select_proxy(host=host, require_https=require_https, exclude=tried_proxies)
                if proxy is None:
                    break
                tried_proxies.add(proxy)
                try:
                    return self._execute_attempt(method, url, client, body_validator=body_validator,
                                                 proxy=proxy, **kwargs)
                except (requests.RequestException, ConnectionError, TimeoutError) as error:
                    self._get_proxy_pool().mark_failed(host, proxy)
                    last_error = jsonlib.dumps(failure_details(error), sort_keys=True)
        raise TransportUnavailable(f'Official transport unavailable on {self.runner}: {url}; {last_error}')


@contextmanager
def activate(path, stage, runner, history=None):
    context = Context(path, stage, runner, history)
    token = _ACTIVE.set(context)
    try:
        yield context
    finally:
        _ACTIVE.reset(token)
        context._save()
