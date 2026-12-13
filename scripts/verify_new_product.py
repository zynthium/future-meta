#!/usr/bin/env python3
"""Read-only official GFEX.li review with one run's bounded runner handoff."""

import argparse
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
from unittest.mock import patch

import requests

import collection_transport as transport
from collect_settle_params import RawStore
import data_branch as branch
from new_product_admission import binding, expiry_date, validate
from new_product_discovery import discover, ROOTS
import official_access
from runner_update import write
from update_schedule import ACCESS_BUDGET_MINUTES, access_deadline, decide

ROOT = Path(__file__).resolve().parents[1]
RULES = ROOT / 'config/official-rules.json'
SMOKE_HOME = ROOTS['GFEX']
SMOKE_NOTICE = SMOKE_HOME + '__offline_review__/launch.html'
SMOKE_CONTRACT = SMOKE_HOME + '__offline_review__/contract.html'


def digest(body):
    return hashlib.sha256(body).hexdigest()


def output(**values):
    if os.environ.get('GITHUB_OUTPUT'):
        with Path(os.environ['GITHUB_OUTPUT']).open('a') as handle:
            for key, value in values.items():
                handle.write(f'{key}={str(value).lower() if isinstance(value, bool) else value}\n')


def identity():
    return {key: os.environ[key] for key in ('GITHUB_REPOSITORY', 'GITHUB_RUN_ID',
                                           'GITHUB_RUN_ATTEMPT', 'GITHUB_SHA')}


def claim_name(gate):
    return 'new-product-claim-' + gate['evaluated_at'][:10] + '-' + gate['slot']


def ensure_unclaimed(repo, name):
    # The workflow's shared production concurrency group serializes this check
    # and the claim upload. Claims contain no originals and outlive the slot.
    for page in range(1, 101):
        artifacts = branch.api(repo, f'actions/artifacts?per_page=100&page={page}')['artifacts']
        if any(item['name'] == name for item in artifacts):
            raise ValueError('Official review slot already claimed; do not rerun')
        if len(artifacts) < 100:
            return
    raise ValueError('Cannot establish whether review slot was already claimed')


def prepare(work, smoke):
    if os.environ['GITHUB_RUN_ATTEMPT'] != '1':
        raise ValueError('Review workflow reruns cannot reset consumed request budgets')
    gate = None if smoke else decide()
    if gate is not None and not gate['should_update']:
        raise ValueError('Official review not admitted: ' + gate['reason'])
    deadline = ((datetime.now(timezone.utc) + timedelta(minutes=30)).isoformat()
                if smoke else access_deadline(gate))
    baseline = list(branch.read(os.environ['GITHUB_REPOSITORY']))
    name = 'new-product-smoke-' + os.environ['GITHUB_RUN_ID'] if smoke else claim_name(gate)
    if not smoke:
        attempt = baseline[2].get('last_attempt') or {}
        target = gate.get('target_through') or gate['evaluated_at'][:10]
        last_slot = str(attempt.get('slot') or '')
        if (
            attempt.get('status') == 'running'
            or attempt.get('target_through') == target
            or last_slot.startswith(gate['evaluated_at'][:10] + ':')
            or last_slot.startswith(target + ':')
        ):
            raise ValueError('Production collection already consumed this target')
        ensure_unclaimed(os.environ['GITHUB_REPOSITORY'], name)
    work.mkdir(parents=True, exist_ok=False)
    session = dict(schema=1, identity=identity(), offline_smoke=smoke, deadline=deadline,
                   rules_sha256=digest(RULES.read_bytes()), baseline=baseline, gate=gate)
    write(work / 'session.json', session)
    write(work / 'claim.json', dict(name=name, **session))
    output(claim_name=name)


def load(work, smoke, *, check_window=True):
    session = json.loads((work / 'session.json').read_text())
    if (session.get('schema') != 1 or session.get('identity') != identity()
            or session.get('offline_smoke') != smoke
            or session.get('rules_sha256') != digest(RULES.read_bytes())):
        raise ValueError('Review handoff belongs to different code, rules or workflow attempt')
    if check_window:
        deadline = datetime.fromisoformat(session['deadline'])
        if deadline.tzinfo is None or datetime.now(timezone.utc) >= deadline:
            raise ValueError('Review access deadline expired')
        if not smoke:
            evaluated = datetime.fromisoformat(session['gate']['evaluated_at'])
            if deadline > evaluated + timedelta(minutes=ACCESS_BUDGET_MINUTES, seconds=60):
                raise ValueError('Review handoff deadline exceeds per-run access budget')
            gate = decide()
            if (not gate['should_update']
                    or claim_name(gate) != claim_name(session['gate'])):
                raise ValueError('Review continuation has no matching official window')
    if list(branch.read(os.environ['GITHUB_REPOSITORY'])) != session['baseline']:
        raise ValueError('Production baseline changed during read-only review')
    return session


@contextmanager
def smoke_site(stage):
    """Synthetic documents exercise the real discovery, cache and ledger."""
    contract = '''<table>
    <tr><td>交易品种</td><td>测试品种</td></tr><tr><td>交易代码</td><td>AA</td></tr>
    <tr><td>交易单位</td><td>1吨/手</td></tr><tr><td>报价单位</td><td>元/吨</td></tr>
    <tr><td>最小变动价位</td><td>20元/吨</td></tr><tr><td>合约月份</td><td>1-12月</td></tr>
    <tr><td>最后交易日</td><td>合约月份的第10个交易日</td></tr></table>'''
    site = {
        SMOKE_HOME: '<a href="' + SMOKE_NOTICE + '">新品种上市通知</a>',
        SMOKE_NOTICE: '测试品种期货合约自2026年11月26日（星期四）起上市交易。'
                      '首批上市交易合约为AA2706。<a href="' + SMOKE_CONTRACT + '">测试品种期货合约</a>',
        SMOKE_CONTRACT: contract,
    }

    def response(url):
        result = requests.Response()
        result.status_code, result.url = 200, url
        result._content = ('<html><body>' + site[url] + '</body></html>').encode()
        return result

    def http(method, url, **kwargs):
        if stage == 'primary' and url == SMOKE_HOME:
            return response(url)
        if stage == 'primary' and url == SMOKE_NOTICE:
            raise requests.ConnectionError('intentional offline transport failure')
        if stage == 'backup' and url == SMOKE_CONTRACT:
            return response(url)
        raise AssertionError('Offline review attempted unexpected HTTP access')

    def chrome(context, method, url, **kwargs):
        if stage == 'backup' and url == SMOKE_NOTICE:
            return response(url)
        raise AssertionError('Offline review attempted unexpected Chrome access')

    from curl_cffi import requests as curl_requests
    import collect_settle_params
    with (patch.object(official_access, 'request', side_effect=http),
          patch.object(transport.Context, '_chrome', chrome),
          patch.object(curl_requests, 'request', side_effect=AssertionError('Offline review cannot use curl')),
          patch.object(collect_settle_params, 'fetch_chrome', side_effect=AssertionError('Offline review cannot launch Chrome')),
          patch.object(requests, 'request', side_effect=AssertionError('Offline review cannot access network')),
          patch.object(official_access, 'guard_browser', side_effect=AssertionError('Offline review cannot navigate'))):
        yield


def collect(work, stage, smoke):
    session = load(work, smoke)
    runner = 'ubuntu-latest' if stage == 'primary' else 'macos-15-intel'
    report_path = work / f'stage-{stage}.json'
    if report_path.exists():
        raise ValueError('Review stage already entered; refusing replay')
    if stage == 'backup':
        previous = json.loads((work / 'stage-primary.json').read_text())
        if not previous.get('needs_backup') or not (work / 'transport.json').exists():
            raise ValueError('No resumable primary ledger; refusing fresh backup round')
    report = dict(stage=stage, runner=runner, complete=False, needs_backup=False,
                  offline_smoke=smoke, session_sha256=digest((work / 'session.json').read_bytes()))
    write(report_path, report)
    old_deadline = os.environ.get('FUTURE_META_ACCESS_DEADLINE')
    os.environ['FUTURE_META_ACCESS_DEADLINE'] = session['deadline']
    try:
        with transport.activate(work / 'transport.json', stage, runner):
            from contextlib import nullcontext
            with smoke_site(stage) if smoke else nullcontext():
                bundle = discover('GFEX', 'aa' if smoke else 'li', '2026-11-26',
                                  RawStore(work / 'raw', None, False))
                bundle['binding_sha256'] = binding(bundle)
                validate('GFEX.' + bundle['product'], bundle, '2026-11-26')
                rules = json.loads(RULES.read_text())
                expiries = {symbol: expiry_date(rules, bundle, symbol.split('.')[1], '2026-11-26')[0]
                            for symbol in bundle['launch_symbols']}
                report.update(complete=True, bundle=bundle, launch_expiries=expiries)
    except transport.TransportUnavailable as error:
        report.update(needs_backup=stage == 'primary', error=transport.failure_details(error))
    except Exception as error:
        report['error'] = transport.failure_details(error)
        # A bounded parser error aids offline repair, without retaining originals.
        if isinstance(error, ValueError):
            report['validation_error'] = str(error)[:400]
    finally:
        if old_deadline is None:
            os.environ.pop('FUTURE_META_ACCESS_DEADLINE', None)
        else:
            os.environ['FUTURE_META_ACCESS_DEADLINE'] = old_deadline
        write(report_path, report)
        output(needs_backup=report['needs_backup'])
        print(json.dumps(report, ensure_ascii=False))
    return report


def finalize(work, smoke):
    session = load(work, smoke, check_window=False)
    reports = [json.loads(path.read_text()) for path in
               (work / 'stage-primary.json', work / 'stage-backup.json') if path.exists()]
    expected_digest = digest((work / 'session.json').read_bytes())
    if any(r.get('session_sha256') != expected_digest for r in reports):
        raise ValueError('Review report belongs to another session')
    successful = next((r for r in reversed(reports) if r.get('complete')), None)
    ledger_path = work / 'transport.json'
    ledger = json.loads(ledger_path.read_text()) if ledger_path.exists() else {'requests': {}}
    attempts = [dict(request_sha256=key, host=item['host'], attempts=item['attempts'])
                for key, item in ledger['requests'].items()]
    if smoke and successful:
        first = ledger['requests'][transport.request_key('GET', SMOKE_HOME)]['attempts']
        recovered = ledger['requests'][transport.request_key('GET', SMOKE_NOTICE)]['attempts']
        if (len(first) != 1 or [a['client'] for a in recovered] != list(transport.CLIENTS)
                or [a['runner'] for a in recovered] != ['ubuntu-latest'] * 2 + ['macos-15-intel']):
            raise ValueError('Offline review failed cache or cross-runner budget assertions')
    result = dict(ok=successful is not None, offline_smoke=smoke, stages=reports,
                  identity=session['identity'], rules_sha256=session['rules_sha256'],
                  production_state_unchanged=True, attempts=attempts)
    if smoke:
        result['actual_exchange_requests'] = 0
    write(work / 'report.json', result)
    print(json.dumps(result, ensure_ascii=False))
    if not successful:
        raise ValueError('Official new-product review incomplete; main and data must remain unpublished')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--phase', choices=('prepare', 'check', 'primary', 'backup', 'finalize'), required=True)
    parser.add_argument('--work-dir', type=Path, required=True)
    parser.add_argument('--offline-smoke', action='store_true')
    args = parser.parse_args()
    if args.phase == 'prepare':
        prepare(args.work_dir, args.offline_smoke)
    elif args.phase == 'check':
        load(args.work_dir, args.offline_smoke)
    elif args.phase == 'finalize':
        finalize(args.work_dir, args.offline_smoke)
    else:
        collect(args.work_dir, args.phase, args.offline_smoke)


if __name__ == '__main__':
    main()
