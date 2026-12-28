import re
import unittest
from pathlib import Path


def job_blocks(workflow):
    """Split a workflow into ``{job name: full job text}`` using job boundaries."""
    jobs = re.split(r"^jobs:\n", workflow, maxsplit=1, flags=re.MULTILINE)[1]
    parts = re.split(r"^  ([A-Za-z0-9_-]+):\n", jobs, flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2]))


class UpdateFeeWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = Path(".github/workflows/update-fee-data.yml").read_text()
        cls.gfex_diagnostic = Path(".github/workflows/gfex-diagnostic.yml").read_text()

    def test_archive_increment_and_serialized_publication(self):
        self.assertIn("scripts/update_official.py", self.workflow)
        self.assertIn("cancel-in-progress: false", self.workflow)
        for obsolete in (
            "SEED_URL",
            "INPUTS_URL",
            "pages: write",
            "id-token: write",
            "github-pages",
            "upload-pages-artifact",
            "deploy-pages",
            "package_official_inputs",
            "update-collected",
        ):
            self.assertNotIn(obsolete, self.workflow)
        self.assertIn("contents: write", self.workflow)
        self.assertIn("persist-credentials: false", self.workflow)

    def test_lightweight_admission_and_runtime_collector(self):
        for expected in (
            'cron: "17 12 * * 1-5"',
            "health_only:",
            "force_retry:",
            "--force-retry",
            "needs: admission",
            "scripts/calendar_branch.py",
            "--out data/calendar-runtime/calendar.json",
            "FUTURE_META_CALENDAR_PATH",
            "data/official-update/calendar.json",
            "scripts/update_admission.py",
            '--github-output "$GITHUB_OUTPUT"',
            "actions: read",
            "fetch-depth: 0",
            "xvfb-run -a python",
            "playwright install --with-deps chrome",
        ):
            self.assertIn(expected, self.workflow)
        self.assertIn(
            "needs.admission.outputs.prepared == 'true'", self.workflow
        )
        self.assertIn("force_retry:", self.workflow)
        self.assertIn('PYTHONUTF8: "1"', self.workflow)
        self.assertEqual(self.workflow.count("--force-retry"), 2)
        self.assertNotIn("cloudflare", self.workflow.lower())

    def test_update_does_not_repeat_ci_and_postcheck_requires_explicit_target(self):
        self.assertNotIn('cargo test', self.workflow)
        self.assertNotIn('unittest discover', self.workflow)
        for expected in (
            'needs: [admission, update]',
            'needs.update.result != \'skipped\'',
            'inputs.republish_current != true',
            'TARGET_THROUGH: ${{ needs.admission.outputs.target_through }}',
            '--verify-through "$TARGET_THROUGH"',
        ):
            self.assertIn(expected, self.workflow)

    def test_health_crons_cannot_collect_even_if_delayed_into_access_window(self):
        self.assertIn("github.event.schedule == '17 12 * * 1-5'", self.workflow)
        self.assertIn("inputs.health_only", self.workflow)
        self.assertIn('args+=(--health-only)', self.workflow)

    def test_republish_is_explicit_and_uses_same_verified_entrypoint(self):
        self.assertIn("republish_current:", self.workflow)
        self.assertIn("--republish-current", self.workflow)
        self.assertIn('--repo "$GITHUB_REPOSITORY"', self.workflow)

    def test_diagnostics_exclude_originals_and_maintenance_packages(self):
        self.assertIn("if: always()", self.workflow)
        self.assertIn("retention-days: 3", self.workflow)
        self.assertIn("set -euo pipefail", self.workflow)
        diagnostics = self.workflow.split("- name: Retain summary diagnostics only", 1)[1].split("  verify:", 1)[0]
        for forbidden in (
            "data/official-update/raw",
            "collected/raw",
            "official-inputs",
            "sqlite.gz",
            "settlement-evidence/",
        ):
            self.assertNotIn(forbidden, diagnostics)

    def test_gfex_diagnostic_compares_linux_and_windows_without_writes(self):
        for expected in (
            "contents: read",
            "fail-fast: false",
            "runner: ubuntu-latest",
            "runner: windows-latest",
            "runs-on: ${{ matrix.runner }}",
            "gfex-diagnostic-${{ matrix.runner }}-${{ github.run_id }}-${{ github.run_attempt }}",
            "RUNNER_LABEL: ${{ matrix.runner }}",
            "proxy-probe:",
            "gfex_proxy_diagnostic.py",
            "gfex-proxy-diagnostic-${{ matrix.runner }}-${{ github.run_id }}-${{ github.run_attempt }}",
        ):
            self.assertIn(expected, self.gfex_diagnostic)
        self.assertNotIn("contents: write", self.gfex_diagnostic)
        self.assertNotIn("update-fee-data.yml", self.gfex_diagnostic)
        for forbidden in ("data_branch.py", "update_official.py", "publish_data.py"):
            self.assertNotIn(forbidden, self.gfex_diagnostic)
        jobs = job_blocks(self.gfex_diagnostic)
        self.assertEqual(set(jobs), {"diagnose", "proxy-probe"})
        for name, block in jobs.items():
            self.assertIn("permissions: {contents: read}", block, name)
            self.assertNotIn("contents: write", block, name)

    def test_gfex_diagnostic_does_not_share_production_concurrency_group(self):
        group = re.compile(r"^concurrency:\n  group: (\S+)\n  cancel-in-progress: false$", re.MULTILINE)
        production = group.search(self.workflow)
        diagnostic = group.search(self.gfex_diagnostic)
        self.assertIsNotNone(production)
        self.assertIsNotNone(diagnostic)
        self.assertNotEqual(diagnostic.group(1), production.group(1))
        self.assertEqual(diagnostic.group(1), "future-meta-gfex-diagnostic")

    def test_job_blocks_cover_full_job_bodies(self):
        jobs = job_blocks(self.workflow)
        self.assertEqual(
            set(jobs),
            {"admission", "primary", "backup", "tertiary", "update", "verify", "cleanup-handoff"},
        )
        self.assertIn("permissions: {contents: write}", jobs["update"])
        self.assertNotIn("permissions: {contents: write}", jobs["primary"])

    def test_temporary_handoff_is_run_and_attempt_bound_and_deleted(self):
        self.assertIn("future-meta-handoff-${{ github.run_id }}-${{ github.run_attempt }}", self.workflow)
        self.assertEqual(self.workflow.count("retention-days: 1"), 4)
        self.assertIn("cleanup-handoff:", self.workflow)
        self.assertIn("permissions: {actions: write}", self.workflow)
        self.assertIn("artifact['name'] in names", self.workflow)
        self.assertNotIn("curl_cffi", self.workflow.split("  admission:", 1)[0])

    def test_alternate_runner_continues_with_read_only_collection_permissions(self):
        self.assertIn("runs-on: ${{ needs.admission.outputs.primary_runner }}", self.workflow)
        self.assertIn("runs-on: ${{ needs.admission.outputs.backup_runner }}", self.workflow)
        self.assertIn("needs.primary.outputs.needs_backup == 'true'", self.workflow)
        self.assertIn("needs.primary.outputs.safe_prepare_resume == 'true'", self.workflow)
        self.assertIn("if: always() && steps.collect.outcome == 'skipped'", self.workflow)
        self.assertNotIn("needs.primary.outputs.collection_started != 'true'", self.workflow)
        self.assertIn("--phase primary", self.workflow)
        self.assertIn("--phase backup", self.workflow)
        self.assertIn("--phase tertiary", self.workflow)
        self.assertIn("runs-on: ${{ needs.admission.outputs.tertiary_runner }}", self.workflow)
        self.assertIn("--phase finalize", self.workflow)
        jobs = job_blocks(self.workflow)
        for name in ("primary", "backup", "tertiary"):
            block = jobs[name]
            self.assertIn("runs-on:", block)
            self.assertIn("permissions: {contents: read}", block)
            self.assertNotIn("contents: write", block)

    def test_offline_smoke_is_explicit_and_does_not_enter_checkpoint_verifier(self):
        self.assertIn("offline_smoke:", self.workflow)
        self.assertIn("--offline-smoke", self.workflow)
        self.assertIn("inputs.offline_smoke != true", self.workflow)

    def test_cancelled_runs_cannot_start_backup_collection_or_publication(self):
        for job in ("backup", "tertiary", "update", "verify"):
            block = self.workflow.split(f"  {job}:\n", 1)[1].split("    runs-on:", 1)[0]
            self.assertIn("!cancelled()", block)

    def test_temporary_schema5_migration_bridge_is_removed(self):
        for obsolete in (
            "stage_schema5_candidate",
            "migrate_schema5",
            "expected_data_commit",
            "expected_v4_sha256",
            "candidate_release_tag",
            "candidate_v5_sha256",
            "schema5_migration.py",
            "stage-schema5-candidate",
            "migrate-schema5",
        ):
            self.assertNotIn(obsolete, self.workflow)
        for expected in (
            "republish_current:",
            "offline_smoke:",
            "health_only:",
            "force_retry:",
            "mode: ${{ steps.slot.outputs.mode }}",
        ):
            self.assertIn(expected, self.workflow)


if __name__ == "__main__":
    unittest.main()
