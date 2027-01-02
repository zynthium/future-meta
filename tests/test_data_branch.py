import base64
import copy
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import data_branch as branch


def snapshot():
    manifest = {
        "schema_version": 5,
        "sha256": "a" * 64,
        "size": 123,
        "artifact": "latest.fmeta.zst",
        "data_version": "2026-10-30T11:00:00Z",
        "generated_at": "2026-10-30T11:00:00Z",
        "history_start": "2018-01-02T00:00:00+08:00",
        "history_end": "2026-10-30T00:00:00+08:00",
        "mirrors": [
            "https://github.com/zynthium/future-meta/releases/download/data-20261030T110000Z-aaaaaaaaaaaa/latest.fmeta.zst"
        ],
    }
    state = {
        "schema": 2,
        "archive_sha256": manifest["sha256"],
        "checked_through": {e: "2026-10-30" for e in branch.EXCHANGES},
        "last_attempt": None,
        "last_success_at": None,
        "current_release": "data-20261030T110000Z-aaaaaaaaaaaa",
        "previous_release": None,
        "exceptions": {
            "assumed_expiry": {},
            "assumptions": {},
            "without_observations": [],
        },
        "source_versions": {},
    }
    return manifest, state


class BranchTests(unittest.TestCase):
    def test_attempt_records_start_and_prevents_same_slot_duplicate(self):
        _, state = snapshot()
        started = branch.begin_attempt(
            state,
            "2026-11-02:evening",
            "2026-11-02T10:45:00Z",
            "https://github.com/runs/1",
            "1",
        )
        self.assertEqual(started["last_attempt"]["status"], "running")
        self.assertIsNone(started["last_success_at"])
        self.assertEqual(state["last_attempt"], None)
        with self.assertRaisesRegex(ValueError, "already attempted"):
            branch.begin_attempt(
                started, "2026-11-02:evening", "2026-11-02T10:50:00Z", "url", "2"
            )

    def test_failure_preserves_archive_and_successful_checkpoint(self):
        manifest, state = snapshot()
        state = branch.begin_attempt(
            state, "2026-11-02:evening", "2026-11-02T10:45:00Z", "url", "1"
        )
        failed = branch.finish_attempt(
            state, "failed", "2026-11-02T10:46:00Z", error="source unavailable"
        )
        self.assertEqual(failed["checked_through"], state["checked_through"])
        self.assertEqual(failed["archive_sha256"], manifest["sha256"])
        self.assertIsNone(failed["last_success_at"])
        self.assertEqual(failed["last_attempt"]["status"], "failed")

    def test_no_change_advances_check_time_but_not_manifest(self):
        manifest, state = snapshot()
        before = copy.deepcopy(manifest)
        state = branch.begin_attempt(
            state, "2026-11-02:evening", "2026-11-02T10:45:00Z", "url", "1"
        )
        finished = branch.finish_attempt(
            state, "unchanged", "2026-11-02T10:46:00Z", through="2026-11-02"
        )
        branch.validate(manifest, finished)
        self.assertEqual(finished["last_success_at"], "2026-11-02T10:46:00Z")
        self.assertEqual(set(finished["checked_through"].values()), {"2026-11-02"})
        self.assertEqual(manifest, before)

    def test_commit_contains_only_two_small_files_and_uses_nonforce_ref_update(self):
        manifest, state = snapshot()
        calls = []

        def api(repo, endpoint, method="GET", body=None):
            calls.append((endpoint, method, body))
            if endpoint == "git/ref/heads/data":
                return {"object": {"sha": "parent"}}
            if endpoint == "git/trees":
                return {"sha": "tree"}
            if endpoint == "git/commits":
                return {"sha": "commit"}
            if endpoint == "git/refs/heads/data":
                return {"object": {"sha": "commit"}}
            raise AssertionError(endpoint)

        with patch.object(branch, "api", side_effect=api):
            self.assertEqual(
                branch.commit(
                    "zynthium/future-meta", "parent", manifest, state, "checked"
                ),
                "commit",
            )
        tree = next(body for endpoint, _, body in calls if endpoint == "git/trees")
        self.assertEqual(
            {entry["path"] for entry in tree["tree"]},
            {"manifest.json", "update-state.json"},
        )
        self.assertNotIn("base_tree", tree)
        ref = calls[-1]
        self.assertEqual(ref[2], {"sha": "commit", "force": False})

    def test_stale_writer_does_not_write_any_git_objects(self):
        manifest, state = snapshot()
        with patch.object(
            branch, "api", return_value={"object": {"sha": "newer"}}
        ) as api:
            with self.assertRaisesRegex(ValueError, "changed"):
                branch.commit("zynthium/future-meta", "old", manifest, state, "checked")
            self.assertEqual(api.call_count, 1)

    def test_read_pins_both_files_to_same_commit_and_checks_archive_binding(self):
        manifest, state = snapshot()

        def api(repo, endpoint, method="GET", body=None):
            if endpoint == "git/ref/heads/data":
                return {"object": {"sha": "pinned"}}
            self.assertTrue(endpoint.endswith("?ref=pinned"))
            doc = manifest if "/manifest.json?" in endpoint else state
            return {
                "encoding": "base64",
                "content": base64.b64encode(json.dumps(doc).encode()).decode(),
            }

        with patch.object(branch, "api", side_effect=api):
            actual = branch.read("repo")
        self.assertEqual(actual, ("pinned", manifest, state))
        state["archive_sha256"] = "b" * 64
        with self.assertRaisesRegex(ValueError, "SHA"):
            branch.validate(manifest, state)

    def test_validate_rejects_v4_schema1_fee_effective_from_and_bare_exception_keys(self):
        manifest, state = snapshot()
        branch.validate(manifest, state)

        v4 = dict(manifest, schema_version=4)
        with self.assertRaisesRegex(ValueError, "Unsupported publication schema"):
            branch.validate(v4, state)

        s1 = dict(state, schema=1)
        with self.assertRaisesRegex(ValueError, "Unsupported publication schema"):
            branch.validate(manifest, s1)

        with_fef = dict(manifest, fee_effective_from="2026-10-30T00:00:00+08:00")
        with self.assertRaisesRegex(ValueError, "fee_effective_from"):
            branch.validate(with_fef, state)

        bad_hist = dict(manifest, history_start="2018-01-02")
        with self.assertRaisesRegex(ValueError, "T00:00:00\\+08:00"):
            branch.validate(bad_hist, state)

        bad_exc = copy.deepcopy(state)
        bad_exc["exceptions"]["assumptions"]["calendar-1"] = {"test": True}
        bad_exc["exceptions"]["assumed_expiry"]["CZCE.SR801"] = "calendar-1"
        with self.assertRaisesRegex(ValueError, "exception identity key"):
            branch.validate(manifest, bad_exc)

        bad_wo = copy.deepcopy(state)
        bad_wo["exceptions"]["without_observations"] = ["CFFEX.IC2702@2026-12-21", "CFFEX.IC2702@2026-12-21"]
        with self.assertRaisesRegex(ValueError, "sorted and unique"):
            branch.validate(manifest, bad_wo)


if __name__ == "__main__":
    unittest.main()


class ActionsIdentityTests(unittest.TestCase):
    def test_app_token_commit_has_explicit_bot_identity(self):
        manifest, state = snapshot()
        bodies = []

        def api(repo, endpoint, method="GET", body=None):
            if endpoint == "git/ref/heads/data":
                return {"object": {"sha": "parent"}}
            if endpoint == "git/trees":
                return {"sha": "tree"}
            if endpoint == "git/commits":
                bodies.append(body)
                return {"sha": "commit"}
            return {"object": {"sha": "commit"}}

        with (
            patch.dict("os.environ", {"GITHUB_ACTIONS": "true"}),
            patch.object(branch, "api", side_effect=api),
        ):
            branch.commit("repo", "parent", manifest, state, "verify")
        self.assertEqual(bodies[0]["author"]["name"], "github-actions[bot]")
        self.assertEqual(bodies[0]["committer"], bodies[0]["author"])


class TransientApiAndRefRecoveryTests(unittest.TestCase):
    def test_get_api_retries_transient_errors_and_never_retries_4xx_or_post(self):
        from types import SimpleNamespace

        responses = [
            SimpleNamespace(returncode=1, stdout="", stderr="unexpected end of JSON input"),
            SimpleNamespace(returncode=0, stdout='{"ok": true}', stderr=""),
        ]
        with (
            patch.object(branch.subprocess, "run", side_effect=responses) as run_mock,
            patch.object(branch.time, "sleep") as sleep_mock,
        ):
            self.assertEqual(branch.api("repo", "git/ref/heads/data"), {"ok": True})
        self.assertEqual(run_mock.call_count, 2)
        sleep_mock.assert_called_once()

        # Non-transient 404 is not retried.
        with (
            patch.object(
                branch.subprocess,
                "run",
                return_value=SimpleNamespace(returncode=1, stdout="", stderr="gh: Not Found (HTTP 404)"),
            ) as run_mock,
            patch.object(branch.time, "sleep") as sleep_mock,
        ):
            with self.assertRaisesRegex(RuntimeError, "HTTP 404"):
                branch.api("repo", "git/ref/heads/data")
        self.assertEqual(run_mock.call_count, 1)
        sleep_mock.assert_not_called()

        # Non-GET POST is never blindly retried even on transient EOF.
        with (
            patch.object(
                branch.subprocess,
                "run",
                return_value=SimpleNamespace(returncode=1, stdout="", stderr="unexpected end of JSON input"),
            ) as run_mock,
            patch.object(branch.time, "sleep") as sleep_mock,
        ):
            with self.assertRaisesRegex(RuntimeError, "unexpected end of JSON input"):
                branch.api("repo", "git/commits", "POST", {"message": "x"})
        self.assertEqual(run_mock.call_count, 1)
        sleep_mock.assert_not_called()

    def test_update_ref_nonforce_three_state_readback_and_no_422_retry(self):
        # 1. Transient PATCH error where remote ref already reached target sha -> succeeds.
        calls = []

        def landed_api(repo, endpoint, method="GET", body=None):
            calls.append((method, endpoint))
            if method == "PATCH":
                raise RuntimeError("GitHub PATCH git/refs/heads/data: unexpected end of JSON input")
            return {"object": {"sha": "new-sha"}}

        with patch.object(branch, "api", side_effect=landed_api), patch.object(branch.time, "sleep") as sleep_mock:
            branch.update_ref_nonforce("repo", "data", "parent-sha", "new-sha")
        self.assertEqual(calls, [("PATCH", "git/refs/heads/data"), ("GET", "git/ref/heads/data")])
        sleep_mock.assert_not_called()

        # 2. Transient PATCH error where remote ref still equals parent -> retries once and succeeds.
        calls = []

        def retry_api(repo, endpoint, method="GET", body=None):
            calls.append((method, endpoint))
            if method == "PATCH" and len([c for c in calls if c[0] == "PATCH"]) == 1:
                raise RuntimeError("GitHub PATCH git/refs/heads/data: HTTP 502 Bad Gateway")
            if method == "GET":
                return {"object": {"sha": "parent-sha"}}
            return {"object": {"sha": "new-sha"}}

        with patch.object(branch, "api", side_effect=retry_api), patch.object(branch.time, "sleep") as sleep_mock:
            branch.update_ref_nonforce("repo", "data", "parent-sha", "new-sha")
        self.assertEqual(
            calls,
            [
                ("PATCH", "git/refs/heads/data"),
                ("GET", "git/ref/heads/data"),
                ("PATCH", "git/refs/heads/data"),
            ],
        )
        sleep_mock.assert_called_once()

        # 3. Transient PATCH error where remote ref moved to third-party sha -> concurrent conflict, no retry.
        def conflict_api(repo, endpoint, method="GET", body=None):
            if method == "PATCH":
                raise RuntimeError("GitHub PATCH git/refs/heads/data: unexpected end of JSON input")
            return {"object": {"sha": "other-sha"}}

        with patch.object(branch, "api", side_effect=conflict_api), patch.object(branch.time, "sleep") as sleep_mock:
            with self.assertRaisesRegex(ValueError, "changed during ref update"):
                branch.update_ref_nonforce("repo", "data", "parent-sha", "new-sha")
        sleep_mock.assert_not_called()

        # 4. HTTP 422 non-fast-forward raises immediately without readback or retry.
        calls = []

        def non_ff_api(repo, endpoint, method="GET", body=None):
            calls.append((method, endpoint))
            raise RuntimeError("GitHub PATCH git/refs/heads/data: Update is not a fast forward (HTTP 422)")

        with patch.object(branch, "api", side_effect=non_ff_api), patch.object(branch.time, "sleep") as sleep_mock:
            with self.assertRaisesRegex(RuntimeError, "HTTP 422"):
                branch.update_ref_nonforce("repo", "data", "parent-sha", "new-sha")
        self.assertEqual(calls, [("PATCH", "git/refs/heads/data")])
        sleep_mock.assert_not_called()
