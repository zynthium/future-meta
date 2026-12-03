"""Read-only hosted review never publishes or opens a new collection budget."""

import copy
from datetime import datetime
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import verify_new_product as review


class VerifyNewProductTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.work = Path(self.temp.name) / 'review'
        self.environment = patch.dict(os.environ, GITHUB_REPOSITORY='test/repo', GITHUB_RUN_ID='123',
                                      GITHUB_RUN_ATTEMPT='1', GITHUB_SHA='a' * 40)
        self.environment.start()
        self.addCleanup(patch.stopall)
        patch.object(review, 'print', create=True).start()
        patch.object(review.branch, 'commit', side_effect=AssertionError('Read-only review cannot publish')).start()
        patch.object(review.official_access, 'request', side_effect=AssertionError('Unmocked official HTTP')).start()
        patch.object(review.transport.Context, '_chrome', side_effect=AssertionError('Unmocked official Chrome')).start()
        self.gate = review.decide(datetime.fromisoformat('2026-12-04T18:30:00+08:00'))
        self.baseline = ['b' * 40, {'sha256': 'c' * 64}, {'last_attempt': {}}]
        patch.object(review.branch, 'read', side_effect=lambda repo: tuple(copy.deepcopy(self.baseline))).start()

    def test_real_discovery_and_handoff_smoke_without_any_network_or_publication(self):
        review.prepare(self.work, True)
        primary = review.collect(self.work, 'primary', True)
        self.assertTrue(primary['needs_backup'])
        self.assertFalse(primary['complete'])
        backup = review.collect(self.work, 'backup', True)
        self.assertTrue(backup['complete'])
        self.assertEqual(backup['bundle']['launch_symbols'], ['GFEX.aa2706'])
        review.finalize(self.work, True)
        report = json.loads((self.work / 'report.json').read_text())
        self.assertTrue(report['ok'])
        self.assertEqual(report['actual_exchange_requests'], 0)
        self.assertTrue(report['production_state_unchanged'])
        self.assertEqual(sum(len(r['attempts']) for r in report['attempts']), 5)

    def test_ordinary_morning_or_closed_window_stops_before_baseline_or_transport(self):
        for timestamp in ('2026-12-04T08:05:00+08:00', '2026-12-03T20:30:00+08:00'):
            with self.subTest(timestamp=timestamp), patch.object(review, 'decide', return_value=review.decide(
                    datetime.fromisoformat(timestamp))), patch.object(review.branch, 'read') as read:
                with self.assertRaisesRegex(ValueError, 'not admitted'):
                    review.prepare(self.work, False)
                read.assert_not_called()
        self.assertFalse(self.work.exists())

    def test_reruns_and_existing_claim_or_production_attempt_cannot_reset_budget(self):
        with patch.dict(os.environ, GITHUB_RUN_ATTEMPT='2'), self.assertRaisesRegex(ValueError, 'reruns'):
            review.prepare(self.work, True)
        with patch.object(review.branch, 'api', return_value={
                'artifacts': [{'name': review.claim_name(self.gate)}]}), self.assertRaisesRegex(ValueError, 'already claimed'):
            review.ensure_unclaimed('test/repo', review.claim_name(self.gate))
        self.baseline[2]['last_attempt'] = {'slot': '2026-12-04:evening'}
        with patch.object(review, 'decide', return_value=self.gate), patch.object(
                review.branch, 'read', return_value=tuple(self.baseline)), self.assertRaisesRegex(ValueError, 'consumed'):
            review.prepare(self.work, False)

    def test_handoff_identity_rules_and_baseline_are_rechecked(self):
        review.prepare(self.work, True)
        for key in ('GITHUB_SHA', 'GITHUB_RUN_ID', 'GITHUB_RUN_ATTEMPT'):
            with self.subTest(key=key), patch.dict(os.environ, {key: 'different'}), self.assertRaisesRegex(ValueError, 'different code'):
                review.load(self.work, True)
        session_path = self.work / 'session.json'
        session = json.loads(session_path.read_text())
        session.update(offline_smoke=False, baseline=copy.deepcopy(self.baseline))
        review.write(session_path, session)
        with patch.object(review.branch, 'read', return_value=('changed', {}, {})), self.assertRaisesRegex(ValueError, 'baseline changed'):
            review.load(self.work, False, check_window=False)
        session['rules_sha256'] = '0' * 64
        review.write(session_path, session)
        with self.assertRaisesRegex(ValueError, 'different code'):
            review.load(self.work, False, check_window=False)

    def test_backup_requires_persisted_primary_ledger_and_failed_business_validation_is_terminal(self):
        review.prepare(self.work, True)
        review.collect(self.work, 'primary', True)
        (self.work / 'transport.json').unlink()
        with self.assertRaisesRegex(ValueError, 'No resumable'):
            review.collect(self.work, 'backup', True)
        self.assertFalse((self.work / 'stage-backup.json').exists())

    def test_parse_failure_does_not_retry_and_cannot_be_reported_as_success(self):
        review.prepare(self.work, True)
        with patch.object(review, 'discover', side_effect=ValueError('Conflicting official evidence')):
            report = review.collect(self.work, 'primary', True)
        self.assertFalse(report['complete'])
        self.assertFalse(report['needs_backup'])
        with self.assertRaisesRegex(ValueError, 'remain unpublished'):
            review.finalize(self.work, True)
        with self.assertRaisesRegex(ValueError, 'already entered'):
            review.collect(self.work, 'primary', True)

    def test_report_cannot_be_reused_from_another_session(self):
        review.prepare(self.work, True)
        review.collect(self.work, 'primary', True)
        path = self.work / 'stage-primary.json'
        report = json.loads(path.read_text())
        report.update(complete=True, session_sha256='0' * 64)
        review.write(path, report)
        with self.assertRaisesRegex(ValueError, 'another session'):
            review.finalize(self.work, True)
