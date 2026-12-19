import importlib
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

import requests

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import official_access as access
import collect_settle_params as collector
import proxy_pool

URL = 'https://www.shfe.com.cn/data/example.dat'


class CollectionTransportTests(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(importlib.util.find_spec('collection_transport'), 'production transport context is missing')
        self.transport = importlib.import_module('collection_transport')
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.path = Path(self.temp.name) / 'transport.json'
        self.remaining = patch.object(access, 'remaining', return_value=None).start()
        self.sleep = patch.object(self.transport.time, 'sleep').start()
        self.addCleanup(patch.stopall)
        for module, name in ((access, 'request'), (collector, 'fetch_chrome'),
                             (collector, 'fetch_gfex_chrome')):
            patch.object(module, name, side_effect=AssertionError('Unmocked official transport')).start()
        # Never contact the public proxy list from an offline test unless it opts in.
        patch.object(proxy_pool, 'select_proxy',
                     side_effect=proxy_pool.ProxyUnavailable('offline test')).start()

    def activate(self, stage='primary', runner='ubuntu-latest', **kwargs):
        return self.transport.activate(self.path, stage, runner, **kwargs)

    def test_three_runner_handoff_uses_one_transport_attempt_each(self):
        clients = []

        def fail(method, url, **kwargs):
            ledger = json.loads(self.path.read_text())
            attempts = next(iter(ledger['requests'].values()))['attempts']
            self.assertEqual(len(attempts), len(clients) + 1)
            self.assertEqual(attempts[-1]['outcome'], 'running')
            clients.append(kwargs['client'])
            raise requests.ConnectionError('reset')

        with patch.object(access, 'request', side_effect=fail), self.activate() as context:
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        self.assertEqual(clients, ['requests'])
        response = requests.Response()
        response.status_code = 200
        response._content = b'\x00\xfffixture'
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')), self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        with patch.object(context.__class__, '_chrome', return_value=response) as chrome, self.activate('tertiary', 'windows-latest') as backup:
            self.assertEqual(collector.fetch_with_retry(URL).content, b'\x00\xfffixture')
            chrome.assert_called_once()
            self.assertEqual(sum(item['success'] for item in backup.health()['buckets']), 1)
        ledger = json.loads(self.path.read_text())
        self.assertEqual(len(next(iter(ledger['requests'].values()))['attempts']), 3)
        with patch.object(context.__class__, '_chrome') as chrome, self.activate('tertiary', 'windows-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
            chrome.assert_not_called()

    def test_three_failures_exhaust_the_shared_budget(self):
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')) as http, self.activate('primary', 'ubuntu-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL, max_retries=99)
        self.assertEqual(http.call_count, 1)
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')), self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL, max_retries=99)
        with patch.object(self.transport.Context, '_chrome', side_effect=requests.ConnectionError('chrome reset')) as chrome, self.activate('tertiary', 'windows-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL, max_retries=99)
        chrome.assert_called_once()

    def test_each_failed_client_keeps_safe_diagnostics_across_handoff(self):
        response = requests.Response()
        response.status_code = 403
        response.url = URL + '?token=secret'
        errors = [requests.HTTPError('HTTP rejected token=secret', response=response),
                  requests.ConnectionError('curl: (60) SSL certificate problem token=secret')]
        with patch.object(access, 'request', side_effect=errors), self.activate():
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        with patch.object(access, 'request', side_effect=requests.ConnectionError('curl: (60) SSL certificate problem token=secret')), self.activate('backup', 'macos-15-intel') as context:
            with self.assertRaises(self.transport.TransportUnavailable) as error:
                collector.fetch_with_retry(URL)
            self.assertNotIn('secret', str(error.exception))
            health = context.health()
        with patch.object(self.transport.Context, '_chrome', side_effect=requests.ConnectionError(
                'Page.evaluate: TypeError: Failed to fetch token=secret')), self.activate('tertiary', 'windows-latest') as context:
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
            health = context.health()
        ledger = json.loads(self.path.read_text())
        attempts = next(iter(ledger['requests'].values()))['attempts']
        self.assertEqual([a['reason'] for a in attempts], ['http', 'certificate', 'browser_fetch'])
        self.assertEqual(attempts[0]['http_status'], 403)
        self.assertEqual(attempts[1]['curl_code'], 60)
        self.assertNotIn('secret', json.dumps(ledger))
        self.assertNotIn('error_type', json.dumps(health))

    def test_non_200_response_preserves_status_and_chrome_http_is_classified(self):
        response = requests.Response()
        response.status_code = 429
        response._content_consumed = True
        with patch.object(access, 'request', return_value=response), self.activate():
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        with patch.object(access, 'request', return_value=response), self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        with patch.object(self.transport.Context, '_chrome', side_effect=requests.HTTPError('Official Chrome HTTP 429')), self.activate('tertiary', 'windows-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        attempts = next(iter(json.loads(self.path.read_text())['requests'].values()))['attempts']
        self.assertEqual([a['http_status'] for a in attempts], [429, 429, 429])
        self.assertEqual(self.transport.failure_details(requests.HTTPError('Official Chrome HTTP 503')),
                         {'error_type': 'HTTPError', 'http_status': 503, 'reason': 'http'})

    def _ok_response(self, body):
        response = requests.Response()
        response.status_code = 200
        response._content = body
        return response

    def test_html_200_is_transport_failure_and_next_client_is_tried(self):
        responses = [self._ok_response(b'<html><title>blocked</title></html>')]
        with patch.object(access, 'request', side_effect=responses), self.activate():
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL, body_validator=collector.require_json_object)
        with patch.object(access, 'request', return_value=self._ok_response(b'{"code":"0","data":[]}')), self.activate('backup', 'macos-15-intel'):
            fetched = collector.fetch_with_retry(URL, body_validator=collector.require_json_object)
        self.assertEqual(fetched.content, b'{"code":"0","data":[]}')
        attempts = next(iter(json.loads(self.path.read_text())['requests'].values()))['attempts']
        self.assertEqual([(a['client'], a['outcome']) for a in attempts],
                         [('requests', 'failure'), ('curl_cffi', 'success')])
        self.assertEqual(attempts[0]['reason'], 'invalid_body')
        self.sleep.assert_not_called()

    def test_html_failure_keeps_chrome_available_on_third_runner(self):
        html = self._ok_response(b'<html>challenge</html>')
        with patch.object(access, 'request', return_value=html), self.activate():
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL, body_validator=collector.require_json_object)
        valid = self._ok_response(b'{"code":"0","data":[]}')
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')), self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL, body_validator=collector.require_json_object)
        with patch.object(self.transport.Context, '_chrome', return_value=valid) as chrome, self.activate('tertiary', 'windows-latest'):
            self.assertEqual(collector.fetch_with_retry(URL, body_validator=collector.require_json_object).content,
                             b'{"code":"0","data":[]}')
            chrome.assert_called_once()
        attempts = next(iter(json.loads(self.path.read_text())['requests'].values()))['attempts']
        self.assertEqual([a['outcome'] for a in attempts], ['failure', 'failure', 'success'])
        self.assertEqual([a['reason'] for a in attempts[:2]], ['invalid_body', 'reset'])

    def test_tertiary_chrome_html_exhausts_budget_as_transport_failure(self):
        for stage, runner in zip(('primary', 'backup'), self.transport.RUNNERS):
            with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')), self.activate(stage, runner):
                with self.assertRaises(self.transport.TransportUnavailable):
                    collector.fetch_with_retry(URL, body_validator=collector.require_json_object)
        html = self._ok_response(b'<html>maintenance</html>')
        with patch.object(self.transport.Context, '_chrome', return_value=html) as chrome, self.activate('tertiary', 'windows-latest') as context:
            for _ in range(2):
                with self.assertRaises(self.transport.TransportUnavailable):
                    collector.fetch_with_retry(URL, body_validator=collector.require_json_object)
            health = context.health()
        chrome.assert_called_once()
        attempts = next(iter(json.loads(self.path.read_text())['requests'].values()))['attempts']
        self.assertEqual(len(attempts), 3)
        self.assertEqual(attempts[-1]['reason'], 'invalid_body')
        bucket = next(b for b in health['buckets'] if b['host'] == 'shfe.com.cn' and b['client'] == 'chrome')
        self.assertEqual((bucket['success'], bucket['failure']), (0, 1))

    def test_deadline_and_source_errors_are_hard_failures(self):
        for error in (access.AccessWindowClosed('closed'), ValueError('source rejected')):
            with self.subTest(error=error), patch.object(access, 'request', side_effect=error) as http, self.activate():
                with self.assertRaises(type(error)):
                    collector.fetch_with_retry(URL + '?error=' + type(error).__name__)
                http.assert_called_once()

    def test_raw_cache_hit_does_not_spend_transport_budget(self):
        store = collector.RawStore(Path(self.temp.name) / 'raw', None, False)
        store.save('SHFE', '2026-11-03', URL, b'cached')
        with patch.object(access, 'request') as http, self.activate():
            self.assertEqual(store.get('SHFE', '2026-11-03', URL), b'cached')
            http.assert_not_called()
        self.assertEqual(json.loads(self.path.read_text())['requests'], {})

    def test_request_identity_canonicalizes_query_and_form_but_keeps_trade_date(self):
        key = self.transport.request_key
        first = key('POST', URL + '?b=2&a=1#fragment', data={'trade_date': '20261103', 'v': ''})
        self.assertEqual(first, key('post', URL + '?a=1&b=2', data={'v': '', 'trade_date': '20261103'}))
        self.assertNotEqual(first, key('POST', URL + '?a=1&b=2', data={'trade_date': '20261104', 'v': ''}))
        self.assertNotEqual(first, key('POST', URL + '?a=1&b=2', json={'trade_date': '20261103', 'v': ''}))

    def test_history_aggregates_by_fixed_dimensions_without_request_urls(self):
        response = Mock(status_code=200)
        with patch.object(access, 'request', return_value=response), self.activate() as context:
            for number in range(10):
                context.fetch('GET', URL + '?day=' + str(number))
            health = context.health()
        self.assertEqual(len(health['buckets']), 1)
        self.assertEqual(health['buckets'][0]['success'], 10)
        self.assertNotIn('example.dat', json.dumps(health))
        with self.activate('backup', 'macos-15-intel', history=health) as context:
            self.assertEqual(context.health(), health)

    def test_runner_preference_requires_observations_then_compares_actual_success_rate(self):
        preference = self.transport.preferred_runners
        self.assertEqual(preference(None), ('ubuntu-latest', 'macos-15-intel', 'windows-latest'))
        history = {'version': 1, 'buckets': [
            {'host': 'shfe.com.cn', 'runner': 'ubuntu-latest', 'client': 'requests', 'success': 1, 'failure': 4, 'duration_seconds': 3},
            {'host': 'shfe.com.cn', 'runner': 'macos-15-intel', 'client': 'requests', 'success': 4, 'failure': 1, 'duration_seconds': 10},
        ]}
        self.assertEqual(preference(history), ('macos-15-intel', 'ubuntu-latest', 'windows-latest'))

    def test_dce_session_budget_survives_runner_handoff(self):
        with self.activate() as context:
            context.reserve_dce_session()
            with self.assertRaises(self.transport.TransportUnavailable):
                context.reserve_dce_session()
        with self.activate('backup', 'macos-15-intel') as context:
            context.reserve_dce_session()
            with self.assertRaises(self.transport.TransportUnavailable):
                context.reserve_dce_session()
        self.assertEqual(len(json.loads(self.path.read_text())['dce_sessions']), 2)

    def test_persistence_failure_is_not_misclassified_as_network_failure(self):
        with self.activate() as context:
            with patch.object(context, '_save', side_effect=OSError('disk failed')), patch.object(access, 'request') as http:
                with self.assertRaises(OSError):
                    collector.fetch_with_retry(URL)
                http.assert_not_called()

    def test_backup_refresh_reuses_validated_raw_cache(self):
        store = collector.RawStore(Path(self.temp.name) / 'raw', None, False)
        store.save('SHFE', '2026-11-03', URL, b'cached')
        with patch.object(access, 'request') as http, self.activate('backup', 'macos-15-intel'):
            self.assertEqual(store.get('SHFE', '2026-11-03', URL, refresh=True), b'cached')
            http.assert_not_called()

    def test_read_health_counts_killed_attempt_without_requiring_activation(self):
        with self.activate() as context:
            ledger = context.ledger
        ledger['requests']['fixture'] = {'host': 'shfe.com.cn', 'attempts': [
            {'runner': 'ubuntu-latest', 'client': 'requests', 'outcome': 'running'}]}
        self.path.write_text(json.dumps(ledger))
        for _ in range(2):
            health = self.transport.read_health(self.path)
            self.assertEqual(sum(item['failure'] for item in health['buckets']), 1)
        self.assertEqual(json.loads(self.path.read_text()), ledger)

    def test_killed_attempt_keeps_its_budget_and_is_counted_as_failure_once(self):
        with self.activate() as context:
            ledger = context.ledger
        ledger['requests']['fixture'] = {'host': 'shfe.com.cn', 'attempts': [
            {'runner': 'ubuntu-latest', 'client': 'requests', 'outcome': 'running'}]}
        self.path.write_text(json.dumps(ledger))
        for _ in range(2):
            with self.activate('backup', 'macos-15-intel') as context:
                self.assertEqual(sum(item['failure'] for item in context.health()['buckets']), 1)
                self.assertEqual(len(context.ledger['requests']['fixture']['attempts']), 1)

    def test_gfex_handoff_uses_healthiest_unused_client_on_each_runner(self):
        gfex_url = 'http://www.gfex.com.cn/u/interfacesWebTiFutAndOptSettle/loadList'
        data = {'trade_date': '20261215', 'variety': ''}
        history = {'version': 1, 'buckets': [
            {'host': 'gfex.com.cn', 'runner': 'macos-15-intel', 'client': 'requests', 'success': 65, 'failure': 4, 'duration_seconds': 199.0},
            {'host': 'gfex.com.cn', 'runner': 'macos-15-intel', 'client': 'curl_cffi', 'success': 0, 'failure': 4, 'duration_seconds': 2.2},
            {'host': 'gfex.com.cn', 'runner': 'ubuntu-latest', 'client': 'requests', 'success': 7, 'failure': 0, 'duration_seconds': 13.8},
            {'host': 'gfex.com.cn', 'runner': 'ubuntu-latest', 'client': 'chrome', 'success': 2, 'failure': 1, 'duration_seconds': 5.2},
        ]}
        rejected = self._ok_response(b'')
        rejected.status_code = 522
        rejected._content_consumed = True
        with patch.object(access, 'request', return_value=rejected) as http, self.activate('primary', 'macos-15-intel', history=history):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        self.assertEqual(http.call_args.kwargs['client'], 'requests')
        with patch.object(self.transport.Context, '_chrome', side_effect=requests.ConnectionError('reset')) as chrome, self.activate('backup', 'ubuntu-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        chrome.assert_called_once()
        valid = self._ok_response(b'{"code":"0","data":[]}')
        with patch.object(access, 'request', return_value=valid) as http, self.activate('tertiary', 'windows-latest'):
            self.assertIs(collector.fetch_with_retry(gfex_url, method='POST', data=data), valid)
        self.assertEqual(http.call_args.kwargs['client'], 'curl_cffi')
        key = self.transport.request_key('POST', gfex_url, data=data)
        attempts = json.loads(self.path.read_text())['requests'][key]['attempts']
        self.assertEqual([(a['runner'], a['client'], a['outcome']) for a in attempts], [
            ('macos-15-intel', 'requests', 'failure'),
            ('ubuntu-latest', 'chrome', 'failure'),
            ('windows-latest', 'curl_cffi', 'success'),
        ])
        self.sleep.assert_not_called()

    def test_runner_evidence_outweighs_other_runner_prior(self):
        ine_url = 'https://www.ine.cn/data/tradedata/future/dailydata/js20261215.dat'
        history = {'version': 1, 'buckets': [
            {'host': 'ine.cn', 'runner': 'macos-15-intel', 'client': 'requests', 'success': 53, 'failure': 0, 'duration_seconds': 43.0},
            {'host': 'ine.cn', 'runner': 'ubuntu-latest', 'client': 'requests', 'success': 3, 'failure': 3, 'duration_seconds': 17.0},
            {'host': 'ine.cn', 'runner': 'ubuntu-latest', 'client': 'curl_cffi', 'success': 4, 'failure': 2, 'duration_seconds': 14.0},
        ]}
        seen = []

        def ok(method, url, **kwargs):
            seen.append(kwargs['client'])
            return self._ok_response(b'{}')

        with patch.object(access, 'request', side_effect=ok), self.activate('primary', 'ubuntu-latest', history=history):
            collector.fetch_with_retry(ine_url)
        self.assertEqual(seen, ['curl_cffi'])

    def test_backup_prefers_chrome_when_chrome_health_is_higher(self):
        history = {'version': 1, 'buckets': [
            {'host': 'shfe.com.cn', 'runner': 'macos-15-intel', 'client': 'requests', 'success': 1, 'failure': 5, 'duration_seconds': 6.0},
            {'host': 'shfe.com.cn', 'runner': 'macos-15-intel', 'client': 'curl_cffi', 'success': 0, 'failure': 4, 'duration_seconds': 2.0},
            {'host': 'shfe.com.cn', 'runner': 'ubuntu-latest', 'client': 'chrome', 'success': 10, 'failure': 0, 'duration_seconds': 15.0},
        ]}
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')) as http, self.activate('primary', 'macos-15-intel', history=history):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        self.assertEqual(http.call_count, 1)
        valid = self._ok_response(b'ok')
        with patch.object(self.transport.Context, '_chrome', return_value=valid) as chrome, self.activate('backup', 'ubuntu-latest'):
            self.assertIs(collector.fetch_with_retry(URL), valid)
        chrome.assert_called_once()

    def test_gfex_chrome_uses_the_challenge_session_not_a_blank_document_fetch(self):
        gfex_url = 'http://www.gfex.com.cn/u/interfacesWebTiFutAndOptSettle/loadList'
        data = {'trade_date': '20261215', 'variety': ''}
        history = {'version': 1, 'buckets': [
            {'host': 'gfex.com.cn',
             'runner': 'ubuntu-latest', 'client': 'chrome', 'success': 3, 'failure': 0, 'duration_seconds': 1.0},
        ]}
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')), \
                patch.object(collector, 'fetch_gfex_chrome', return_value=b'{"code":"0","data":[]}') as gfex, \
                patch.object(collector, 'fetch_chrome') as bounded, \
                self.activate('backup', 'ubuntu-latest', history=history):
            fetched = collector.fetch_with_retry(gfex_url, method='POST', data=data, timeout=30,
                                                 body_validator=collector.require_json_object)
        self.assertEqual(fetched.content, b'{"code":"0","data":[]}')
        gfex.assert_called_once_with(gfex_url, method='POST', headers={'User-Agent': collector.USER_AGENT},
                                     timeout=30, data=data)
        bounded.assert_not_called()

    def test_other_exchanges_keep_the_bounded_chrome_fetch(self):
        history = {'version': 1, 'buckets': [
            {'host': 'shfe.com.cn',
             'runner': 'ubuntu-latest', 'client': 'chrome', 'success': 3, 'failure': 0, 'duration_seconds': 1.0},
        ]}
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')), \
                patch.object(collector, 'fetch_chrome', return_value=b'ok') as bounded, \
                patch.object(collector, 'fetch_gfex_chrome') as gfex, \
                self.activate('backup', 'ubuntu-latest', history=history):
            fetched = collector.fetch_with_retry(URL)
        self.assertEqual(fetched.content, b'ok')
        bounded.assert_called_once()
        gfex.assert_not_called()

    def test_primary_keeps_best_http_client_when_both_have_only_failures(self):
        history = {'version': 1, 'buckets': [
            {'host': 'shfe.com.cn', 'runner': 'macos-15-intel', 'client': client,
             'success': 0, 'failure': 4, 'duration_seconds': 4.0}
            for client in ('requests', 'curl_cffi')
        ]}
        with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')) as http, self.activate('primary', 'macos-15-intel', history=history):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        self.assertEqual(http.call_args.kwargs['client'], 'requests')
        valid = self._ok_response(b'ok')
        with patch.object(self.transport.Context, '_chrome', return_value=valid) as chrome, self.activate('backup', 'ubuntu-latest'):
            self.assertIs(collector.fetch_with_retry(URL), valid)
        chrome.assert_called_once()

    def test_failed_request_cannot_spend_another_attempt_on_the_same_runner(self):
        for _ in range(2):
            with patch.object(access, 'request', side_effect=requests.ConnectionError('reset')) as http, self.activate():
                with self.assertRaises(self.transport.TransportUnavailable):
                    collector.fetch_with_retry(URL)
        http.assert_not_called()
        attempts = next(iter(json.loads(self.path.read_text())['requests'].values()))['attempts']
        self.assertEqual(len(attempts), 1)

    def _gfex_fixture(self):
        return ('http://www.gfex.com.cn/u/interfacesWebTiFutAndOptSettle/loadList',
                {'trade_date': '20261215', 'variety': ''})

    def test_gfex_backup_http_attempt_uses_verified_proxy_egress_within_budget(self):
        gfex_url, data = self._gfex_fixture()
        proxy = 'http://93.184.216.34:8080'
        rejected = self._ok_response(b'')
        rejected.status_code = 522
        rejected._content_consumed = True
        valid = self._ok_response(b'{"code":"0","param":{"trade_date":["20261215"]},"data":[]}')
        calls = []

        def http(method, url, **kwargs):
            calls.append(kwargs)
            return rejected if len(calls) == 1 else valid

        with patch.object(access, 'request', side_effect=http), \
                patch.object(proxy_pool, 'select_proxy') as unused, \
                self.activate('primary', 'ubuntu-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        unused.assert_not_called()
        with patch.object(access, 'request', side_effect=http), \
                patch.object(proxy_pool, 'select_proxy', return_value=proxy) as select, \
                self.activate('backup', 'macos-15-intel'):
            self.assertIs(collector.fetch_with_retry(gfex_url, method='POST', data=data), valid)
        select.assert_called_once()
        self.assertNotIn('proxy', calls[0])
        self.assertEqual(calls[1]['client'], 'curl_cffi')
        self.assertEqual(calls[1]['proxy'], proxy)
        key = self.transport.request_key('POST', gfex_url, data=data)
        ledger = json.loads(self.path.read_text())
        attempts = ledger['requests'][key]['attempts']
        self.assertEqual([(a['runner'], a['client'], a['outcome'], a.get('egress')) for a in attempts], [
            ('ubuntu-latest', 'requests', 'failure', None),
            ('macos-15-intel', 'curl_cffi', 'success', 'proxy'),
        ])
        self.assertNotIn('93.184.216.34', json.dumps(ledger))

    def test_gfex_proxy_unavailable_falls_back_to_direct_without_extra_attempt(self):
        gfex_url, data = self._gfex_fixture()
        rejected = self._ok_response(b'')
        rejected.status_code = 522
        rejected._content_consumed = True
        valid = self._ok_response(b'{"code":"0","param":{"trade_date":["20261215"]},"data":[]}')
        calls = []

        def http(method, url, **kwargs):
            calls.append(kwargs)
            return rejected

        with patch.object(access, 'request', side_effect=http), self.activate('primary', 'ubuntu-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        with patch.object(access, 'request', side_effect=http), \
                patch.object(proxy_pool, 'select_proxy',
                             side_effect=proxy_pool.ProxyUnavailable('none')) as select, \
                self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        select.assert_called_once()
        self.assertNotIn('proxy', calls[1])
        with patch.object(self.transport.Context, '_chrome', return_value=valid) as chrome, \
                patch.object(proxy_pool, 'select_proxy') as reserve_select, \
                self.activate('tertiary', 'windows-latest'):
            self.assertIs(collector.fetch_with_retry(gfex_url, method='POST', data=data), valid)
        chrome.assert_called_once()
        reserve_select.assert_not_called()
        key = self.transport.request_key('POST', gfex_url, data=data)
        attempts = json.loads(self.path.read_text())['requests'][key]['attempts']
        self.assertEqual([(a['runner'], a['client'], a['outcome']) for a in attempts], [
            ('ubuntu-latest', 'requests', 'failure'),
            ('macos-15-intel', 'curl_cffi', 'failure'),
            ('windows-latest', 'chrome', 'success'),
        ])
        self.assertTrue(all('egress' not in a for a in attempts))

    def test_proxy_egress_is_scoped_to_gfex_and_never_repeated(self):
        rejected = self._ok_response(b'')
        rejected.status_code = 503
        rejected._content_consumed = True
        with patch.object(access, 'request', return_value=rejected), \
                patch.object(proxy_pool, 'select_proxy') as primary_select, \
                self.activate('primary', 'ubuntu-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        with patch.object(access, 'request', return_value=rejected), \
                patch.object(proxy_pool, 'select_proxy') as backup_select, \
                self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(URL)
        primary_select.assert_not_called()
        backup_select.assert_not_called()

        gfex_url, data = self._gfex_fixture()
        proxy = 'http://93.184.216.34:8080'
        rejected_gfex = self._ok_response(b'')
        rejected_gfex.status_code = 522
        rejected_gfex._content_consumed = True
        valid = self._ok_response(b'{"code":"0","param":{"trade_date":["20261215"]},"data":[]}')
        with patch.object(access, 'request', return_value=rejected_gfex), \
                self.activate('primary', 'ubuntu-latest'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        with patch.object(access, 'request', side_effect=requests.ConnectionError('proxy tunnel refused')), \
                patch.object(proxy_pool, 'select_proxy', return_value=proxy) as select, \
                self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable) as error:
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        select.assert_called_once()
        self.assertNotIn('93.184.216.34', str(error.exception))
        with patch.object(self.transport.Context, '_chrome', return_value=valid) as chrome, \
                patch.object(proxy_pool, 'select_proxy') as reserve_select, \
                self.activate('tertiary', 'windows-latest'):
            self.assertIs(collector.fetch_with_retry(gfex_url, method='POST', data=data), valid)
        chrome.assert_called_once()
        reserve_select.assert_not_called()
        key = self.transport.request_key('POST', gfex_url, data=data)
        attempts = json.loads(self.path.read_text())['requests'][key]['attempts']
        self.assertEqual([a.get('egress') for a in attempts], [None, 'proxy', None])
        self.assertEqual(attempts[1]['reason'], 'proxy')
        self.assertEqual(len(attempts), 3)

    def test_gfex_http_reserve_after_chrome_can_still_use_its_single_proxy_egress(self):
        gfex_url, data = self._gfex_fixture()
        proxy = 'http://93.184.216.34:8080'
        rejected = self._ok_response(b'')
        rejected.status_code = 522
        rejected._content_consumed = True
        valid = self._ok_response(b'{"code":"0","param":{"trade_date":["20261215"]},"data":[]}')
        history = {'version': 1, 'buckets': [
            {'host': 'gfex.com.cn', 'runner': 'macos-15-intel', 'client': 'chrome',
             'success': 3, 'failure': 0, 'duration_seconds': 1.0},
        ]}
        with patch.object(access, 'request', return_value=rejected), self.activate(
                'primary', 'ubuntu-latest', history=history):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        with patch.object(self.transport.Context, '_chrome',
                          side_effect=requests.ConnectionError('reset')), \
                self.activate('backup', 'macos-15-intel'):
            with self.assertRaises(self.transport.TransportUnavailable):
                collector.fetch_with_retry(gfex_url, method='POST', data=data)
        with patch.object(access, 'request', return_value=valid) as http, \
                patch.object(proxy_pool, 'select_proxy', return_value=proxy) as select, \
                self.activate('tertiary', 'windows-latest'):
            self.assertIs(collector.fetch_with_retry(gfex_url, method='POST', data=data), valid)
        select.assert_called_once()
        self.assertEqual(http.call_args.kwargs['proxy'], proxy)
        key = self.transport.request_key('POST', gfex_url, data=data)
        attempts = json.loads(self.path.read_text())['requests'][key]['attempts']
        self.assertEqual([(a['client'], a.get('egress')) for a in attempts],
                         [('requests', None), ('chrome', None), ('curl_cffi', 'proxy')])


if __name__ == '__main__':
    unittest.main()

class CurlClientTests(unittest.TestCase):
    def test_curl_uses_chrome_profile_and_checks_each_redirect_deadline(self):
        import types
        curl = types.SimpleNamespace(request=Mock(), RequestsError=RuntimeError)
        first = Mock(status_code=307, headers={'Location': '/second'})
        final = Mock(status_code=200)
        curl.request.side_effect = [first, final]
        with patch.dict(sys.modules, {'curl_cffi': types.SimpleNamespace(requests=curl)}), patch.object(access, 'remaining', side_effect=[10, 4]) as remaining, patch.object(access.requests, 'request') as default:
            actual = access.request('POST', URL, client='curl_cffi', data={'trade_date': '20261103'}, timeout=30,
                                    headers={'User-Agent': collector.USER_AGENT, 'clientid': 'web'})
        self.assertIs(actual, final)
        self.assertEqual(remaining.call_count, 2)
        self.assertEqual([call.kwargs['timeout'] for call in curl.request.call_args_list], [10, 4])
        self.assertTrue(all(call.kwargs['impersonate'] == 'chrome' for call in curl.request.call_args_list))
        self.assertTrue(all('User-Agent' not in call.kwargs['headers'] for call in curl.request.call_args_list))
        self.assertTrue(all(call.kwargs['headers']['clientid'] == 'web' for call in curl.request.call_args_list))
        default.assert_not_called()

    def test_curl_external_redirect_and_expired_window_never_send_next_hop(self):
        import types
        for destination, error in [('https://example.com/escape', ValueError), ('/second', access.AccessWindowClosed)]:
            with self.subTest(destination=destination):
                curl = types.SimpleNamespace(request=Mock(return_value=Mock(status_code=302, headers={'Location': destination})), RequestsError=RuntimeError)
                with patch.dict(sys.modules, {'curl_cffi': types.SimpleNamespace(requests=curl)}), patch.object(access, 'remaining', side_effect=[10, access.AccessWindowClosed('closed')]):
                    with self.assertRaises(error):
                        access.request('GET', URL, client='curl_cffi')
                curl.request.assert_called_once()
