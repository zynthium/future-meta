#!/usr/bin/env python3
"""Offline admission for official updates; never import or contact a collector."""
import argparse
import json
import os
import re
from datetime import datetime, time, timedelta, timezone
from pathlib import Path
from zoneinfo import ZoneInfo

_DEFAULT_CALENDAR = Path(__file__).resolve().parents[1] / 'config/update-calendar.json'
CALENDAR = _DEFAULT_CALENDAR
CALENDAR_ENV = 'FUTURE_META_CALENDAR_PATH'
CHINA = ZoneInfo('Asia/Shanghai')
DAILY_SETTLEMENT_CUTOFF = time(18, 30)
HEALTH_CHECK_CUTOFF = time(20, 10)
ACCESS_BUDGET_MINUTES = 30
RETRY_COOLDOWN_MINUTES = 30
MAX_AUTO_ATTEMPTS_PER_TARGET = 3
_ISO_DAY_PREFIX = re.compile(r'^\d{4}-\d{2}-\d{2}')


def access_deadline(gate, *, budget_minutes=ACCESS_BUDGET_MINUTES):
    evaluated_at = gate.get('evaluated_at') if isinstance(gate, dict) else None
    if not isinstance(evaluated_at, str) or not evaluated_at:
        raise ValueError('Missing evaluated_at in access gate')
    evaluated = china_time(datetime.fromisoformat(evaluated_at))
    return (evaluated + timedelta(minutes=budget_minutes)).isoformat()


def china_time(now=None):
    now = now or datetime.now(CHINA)
    if now.tzinfo is None:
        raise ValueError('Schedule timestamp requires a timezone')
    return now.astimezone(CHINA)


def calendar_path(explicit=None):
    if explicit is not None:
        return Path(explicit)
    if CALENDAR != _DEFAULT_CALENDAR:
        return Path(CALENDAR)
    override = os.environ.get(CALENDAR_ENV)
    return Path(override) if override else Path(CALENDAR)


def load_calendar(path=None):
    calendar = json.loads(calendar_path(path).read_text(encoding='utf-8'))
    if calendar['schema'] != 1:
        raise ValueError('Unsupported schedule calendar schema')
    return calendar


def trading_day(day, calendar):
    year = calendar['years'].get(str(day.year))
    if year is None:
        raise ValueError(f'Official schedule calendar missing for {day.year}; update it before collecting')
    return day.weekday() < 5 and day.isoformat() not in year['closed_weekdays']


def attempt_slot(target_through, attempt_number):
    return f'{target_through}:a{attempt_number}'


def _attempt_target(attempt):
    raw = attempt.get('target_through')
    if isinstance(raw, str) and _ISO_DAY_PREFIX.fullmatch(raw):
        return raw
    slot = str(attempt.get('slot', ''))
    match = _ISO_DAY_PREFIX.match(slot)
    return match.group(0) if match else None


def _attempt_anchor(attempt):
    if attempt.get('status') == 'failed':
        # Cooldown is measured between attempt starts so a slow ~7 minute run
        # does not push the next scheduled retry past its fixed slot. Legacy
        # failed attempts without started_at still fall back to finished_at.
        raw = attempt.get('started_at') or attempt.get('finished_at')
    else:
        raw = attempt.get('started_at')
    if not isinstance(raw, str) or not raw:
        return None
    parsed = datetime.fromisoformat(raw.replace('Z', '+00:00'))
    if parsed.tzinfo is None:
        return None
    return parsed.astimezone(timezone.utc)


def evaluate_attempt_guard(
    state,
    target_through,
    now,
    *,
    force_retry=False,
    cooldown_minutes=RETRY_COOLDOWN_MINUTES,
    max_auto_attempts=MAX_AUTO_ATTEMPTS_PER_TARGET,
):
    attempt = state.get('last_attempt')
    if not attempt or attempt.get('status') not in ('failed', 'running'):
        return {'allowed': True, 'attempt_number': 1}
    same_target = _attempt_target(attempt) == target_through
    prev_attempts = max(1, int(attempt.get('attempt_number') or 1)) if same_target else 0
    next_attempt = prev_attempts + 1
    if force_retry:
        return {'allowed': True, 'attempt_number': next_attempt}
    anchor = _attempt_anchor(attempt)
    if anchor is None:
        return {
            'allowed': False,
            'reason': 'cooldown_active',
            'retry_after': None,
            'attempt_number': prev_attempts,
        }
    retry_after = anchor + timedelta(minutes=cooldown_minutes)
    now_utc = china_time(now).astimezone(timezone.utc)
    if now_utc < retry_after:
        return {
            'allowed': False,
            'reason': 'cooldown_active',
            'retry_after': retry_after.isoformat(),
            'cooldown_remaining_seconds': max(1, int((retry_after - now_utc).total_seconds())),
            'attempt_number': prev_attempts,
        }
    if prev_attempts >= max_auto_attempts:
        return {
            'allowed': False,
            'reason': 'retry_budget_exhausted',
            'attempt_number': prev_attempts,
            'max_attempts': max_auto_attempts,
        }
    return {'allowed': True, 'attempt_number': next_attempt}


def decide(now=None, calendar=None):
    now = china_time(now)
    calendar = load_calendar() if calendar is None else calendar
    trading_day(now.date(), calendar)
    target = collection_target(now, calendar)
    return {
        'should_update': True,
        'slot': 'catchup',
        'target_through': target,
        'reason': 'catchup_admitted',
        'evaluated_at': now.isoformat(),
    }


def collection_target(now, calendar=None):
    """Last completed trading date, advancing at 18:30 Asia/Shanghai."""
    now = china_time(now)
    calendar = load_calendar() if calendar is None else calendar
    day = now.date() if now.time() >= DAILY_SETTLEMENT_CUTOFF else now.date() - timedelta(days=1)
    for _ in range(370):
        if trading_day(day, calendar):
            return day.isoformat()
        day -= timedelta(days=1)
    raise ValueError('No completed trading day in approved calendar')


def latest_completed_slot(now=None, calendar=None):
    """Expected checkpoint once a trading day settles and passes the 20:10 watch."""
    now = china_time(now)
    calendar = load_calendar() if calendar is None else calendar
    trading_day(now.date(), calendar)
    day = now.date() if now.time() >= HEALTH_CHECK_CUTOFF else now.date() - timedelta(days=1)
    for _ in range(370):
        if trading_day(day, calendar):
            return {
                'slot': f'{day.isoformat()}:daily',
                'target_through': day.isoformat(),
            }
        day -= timedelta(days=1)
    raise ValueError('No completed update slot in approved calendar')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--at', type=datetime.fromisoformat, help='Offline preview timestamp with timezone')
    parser.add_argument('--github-output', type=Path)
    args = parser.parse_args()
    result = decide(args.at)
    if args.github_output:
        with args.github_output.open('a') as output:
            output.write(f"should_update={str(result['should_update']).lower()}\n")
            if 'target_through' in result:
                output.write(f"target_through={result['target_through']}\n")
    print(json.dumps(result))


if __name__ == '__main__':
    main()
