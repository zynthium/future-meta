import json
import subprocess
import sys
import tempfile
import unittest
from datetime import date, datetime, timedelta
from pathlib import Path
from unittest.mock import patch
from zoneinfo import ZoneInfo

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import update_official as update
import update_schedule as schedule


class OfficialScheduleTests(unittest.TestCase):
    def plan(self, at):
        return schedule.decide(datetime.fromisoformat(at).replace(tzinfo=ZoneInfo('Asia/Shanghai')))

    def test_anytime_admission_and_settlement_cutoff_target(self):
        cases = (
            ('2026-12-14T04:17', '2026-12-11'),
            ('2026-12-14T18:29', '2026-12-11'),
            ('2026-12-14T18:30', '2026-12-14'),
            ('2026-10-31T18:45', '2026-10-30'),
            ('2026-11-01T08:05', '2026-10-30'),
            ('2026-02-15T18:45', '2026-02-13'),
            ('2026-09-30T18:45', '2026-09-30'),
            ('2026-10-01T12:00', '2026-09-30'),
            ('2026-10-08T08:05', '2026-09-30'),
            ('2026-12-31T18:45', '2026-12-31'),
        )
        for at, expected in cases:
            with self.subTest(at=at):
                decision = self.plan(at)
                self.assertTrue(decision['should_update'])
                self.assertEqual(decision['slot'], 'catchup')
                self.assertEqual(decision['reason'], 'catchup_admitted')
                self.assertEqual(decision['target_through'], expected)

    def test_utc_time_is_converted_and_naive_time_rejected(self):
        decision = schedule.decide(datetime.fromisoformat('2026-10-30T10:45:00+00:00'))
        self.assertTrue(decision['should_update'])
        self.assertEqual(decision['target_through'], '2026-10-30')
        with self.assertRaisesRegex(ValueError, 'timezone'):
            schedule.decide(datetime(2026, 10, 30, 18, 45))

    def test_shared_deadline_adds_per_run_budget_and_rejects_missing_or_naive(self):
        for at, expected in (
            ('2026-11-02T18:45', '2026-11-02T19:15:00+08:00'),
            ('2026-12-14T04:17', '2026-12-14T04:47:00+08:00'),
            ('2026-10-08T08:05', '2026-10-08T08:35:00+08:00'),
        ):
            with self.subTest(at=at):
                self.assertEqual(schedule.access_deadline(self.plan(at)), expected)
        for gate in (
            {},
            {'should_update': False, 'reason': 'blocked'},
            {'evaluated_at': ''},
            {'evaluated_at': 123},
            {'evaluated_at': None},
        ):
            with self.subTest(gate=gate):
                with self.assertRaisesRegex(ValueError, 'Missing evaluated_at'):
                    schedule.access_deadline(gate)
        with self.assertRaisesRegex(ValueError, 'timezone'):
            schedule.access_deadline({'evaluated_at': '2026-11-02T18:45:00'})

    def test_missing_calendar_fails_closed_on_decide_target_and_health(self):
        with tempfile.TemporaryDirectory() as temp:
            calendar = Path(temp) / 'calendar.json'
            calendar.write_text(json.dumps({'schema': 1, 'years': {}}))
            with patch.object(schedule, 'CALENDAR', calendar):
                with self.assertRaisesRegex(ValueError, '2027'):
                    self.plan('2027-01-04T18:45')
                with self.assertRaisesRegex(ValueError, '2027'):
                    schedule.collection_target(
                        datetime.fromisoformat('2027-01-03T18:45+08:00')
                    )
                with self.assertRaisesRegex(ValueError, '2027'):
                    schedule.latest_completed_slot(
                        datetime.fromisoformat('2027-01-03T20:17+08:00')
                    )

    def test_cli_returns_admitted_target_without_collector_dependency(self):
        result = subprocess.run(
            [sys.executable, 'scripts/update_schedule.py', '--at', '2026-10-31T10:45:00+00:00'],
            check=True, capture_output=True, text=True,
        )
        payload = json.loads(result.stdout)
        self.assertTrue(payload['should_update'])
        self.assertEqual(payload['target_through'], '2026-10-30')

    def test_completed_slot_waits_for_20_10_cutoff_including_holiday_eve(self):
        for at, expected in (
            ('2026-11-03T20:09:59+08:00', '2026-11-02'),
            ('2026-11-03T20:10:00+08:00', '2026-11-03'),
            ('2026-11-03T12:10:00+00:00', '2026-11-03'),
            ('2026-09-30T20:09:59+08:00', '2026-09-29'),
            ('2026-09-30T20:10:00+08:00', '2026-09-30'),
            ('2026-10-01T20:17:00+08:00', '2026-09-30'),
            ('2026-10-08T08:30:00+08:00', '2026-09-30'),
        ):
            with self.subTest(at=at):
                completed = schedule.latest_completed_slot(datetime.fromisoformat(at))
                self.assertEqual(completed['target_through'], expected)
                self.assertEqual(completed['slot'], f'{expected}:daily')

    def test_collection_target_respects_18_30_cutoff(self):
        for at, target in (
            ('2026-10-08T08:07+08:00', '2026-09-30'),
            ('2026-09-28T08:07+08:00', '2026-09-24'),
            ('2026-10-08T18:29+08:00', '2026-09-30'),
            ('2026-10-08T18:30+08:00', '2026-10-08'),
        ):
            with self.subTest(at=at):
                self.assertEqual(schedule.collection_target(datetime.fromisoformat(at)), target)

    def test_failed_cooldown_uses_start_time_with_exact_boundary(self):
        state = {'last_attempt': {
            'status': 'failed', 'target_through': '2026-12-17',
            'attempt_number': 1,
            'started_at': '2026-12-17T18:50:33+08:00',
            'finished_at': '2026-12-17T18:57:27+08:00',
        }}
        for at, allowed in (
            ('19:20:32', False), ('19:20:33', True), ('19:25:34', True),
        ):
            with self.subTest(at=at):
                result = schedule.evaluate_attempt_guard(
                    state, '2026-12-17',
                    datetime.fromisoformat(f'2026-12-17T{at}+08:00'))
                self.assertEqual(result['allowed'], allowed)
                if allowed:
                    self.assertEqual(result['attempt_number'], 2)
                else:
                    self.assertEqual(result['cooldown_remaining_seconds'], 1)

    def test_attempt_guard_enforces_cooldown_budget_rollover_and_force_retry(self):
        now = datetime.fromisoformat('2026-11-03T19:20:00+08:00')
        self.assertEqual(
            schedule.evaluate_attempt_guard({}, '2026-11-03', now),
            {'allowed': True, 'attempt_number': 1},
        )
        self.assertEqual(
            schedule.evaluate_attempt_guard(
                {'last_attempt': {'status': 'unchanged', 'slot': '2026-11-02:a1'}},
                '2026-11-03',
                now,
            ),
            {'allowed': True, 'attempt_number': 1},
        )

        # Within 30-min cooldown (UTC Z timestamp)
        recent_fail = {
            'last_attempt': {
                'status': 'failed',
                'slot': '2026-11-03:a1',
                'target_through': '2026-11-03',
                'attempt_number': 1,
                'finished_at': '2026-11-03T11:05:00Z',  # 19:05+08:00
            }
        }
        blocked = schedule.evaluate_attempt_guard(recent_fail, '2026-11-03', now)
        self.assertFalse(blocked['allowed'])
        self.assertEqual(blocked['reason'], 'cooldown_active')
        self.assertEqual(blocked['cooldown_remaining_seconds'], 900)
        self.assertEqual(blocked['retry_after'], '2026-11-03T11:35:00+00:00')

        # Running attempt without timestamps fails closed into cooldown
        self.assertEqual(
            schedule.evaluate_attempt_guard(
                {'last_attempt': {'status': 'running', 'slot': '2026-11-03:a1'}},
                '2026-11-03',
                now,
            )['reason'],
            'cooldown_active',
        )

        # Past 30-min cooldown retries same target with incremented attempt number
        cooled = {
            'last_attempt': {
                'status': 'failed',
                'slot': '2026-11-03:a1',
                'target_through': '2026-11-03',
                'attempt_number': 1,
                'finished_at': '2026-11-03T18:50:00+08:00',
            }
        }
        self.assertEqual(
            schedule.evaluate_attempt_guard(cooled, '2026-11-03', now),
            {'allowed': True, 'attempt_number': 2},
        )

        # Legacy slot prefix without target_through/attempt_number still increments
        legacy = {
            'last_attempt': {
                'status': 'failed',
                'slot': '2026-11-03:evening',
                'finished_at': '2026-11-03T18:50:00+08:00',
            }
        }
        self.assertEqual(
            schedule.evaluate_attempt_guard(legacy, '2026-11-03', now),
            {'allowed': True, 'attempt_number': 2},
        )

        # Exhausted retry cap blocks automatic attempts, rollover resets cap after cooldown
        exhausted = {
            'last_attempt': {
                'status': 'failed',
                'slot': '2026-11-03:a3',
                'target_through': '2026-11-03',
                'attempt_number': 3,
                'finished_at': '2026-11-03T18:00:00+08:00',
            }
        }
        cap_blocked = schedule.evaluate_attempt_guard(exhausted, '2026-11-03', now)
        self.assertEqual(cap_blocked['reason'], 'retry_budget_exhausted')
        self.assertEqual(cap_blocked['max_attempts'], 3)
        self.assertEqual(
            schedule.evaluate_attempt_guard(exhausted, '2026-11-04', now),
            {'allowed': True, 'attempt_number': 1},
        )
        # Recent failure still enforces cooldown even when target rolls over
        self.assertEqual(
            schedule.evaluate_attempt_guard(recent_fail, '2026-11-04', now)['reason'],
            'cooldown_active',
        )

        # force_retry bypasses both cooldown and retry cap
        self.assertEqual(
            schedule.evaluate_attempt_guard(recent_fail, '2026-11-03', now, force_retry=True),
            {'allowed': True, 'attempt_number': 2},
        )
        self.assertEqual(
            schedule.evaluate_attempt_guard(exhausted, '2026-11-03', now, force_retry=True),
            {'allowed': True, 'attempt_number': 4},
        )

    def test_health_checks_also_fail_closed_on_missing_calendar_year(self):
        missing_year = max(int(y) for y in schedule.load_calendar()['years']) + 1
        probe = date(missing_year, 1, 1)
        while probe.weekday() >= 5:
            probe += timedelta(days=1)
        with self.assertRaisesRegex(ValueError, str(missing_year)):
            schedule.latest_completed_slot(
                datetime.fromisoformat(f'{probe.isoformat()}T20:17+08:00')
            )

    def test_runtime_recheck_skips_before_reading_branch_or_collecting(self):
        args=type('Args',(),{'republish_current':False})()
        with patch.object(update,'scheduled_decision',side_effect=ValueError('missing_calendar')), \
                patch.object(update.branch,'read') as read, patch.object(update,'restore_archive') as restore:
            with self.assertRaisesRegex(ValueError, 'missing_calendar'):
                update.update(args)
        read.assert_not_called()
        restore.assert_not_called()


if __name__ == '__main__':
    unittest.main()
