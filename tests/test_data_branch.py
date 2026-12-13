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

    def test_read_locked_v4_for_migration_is_pinned_and_isolated(self):
        manifest, state = snapshot()
        v4_manifest = dict(manifest, schema_version=4, fee_effective_from="2026-10-30T00:00:00+08:00")
        locked_commit = "1" * 40

        def make_api(head_sha, doc_manifest, doc_state):
            def api(repo, endpoint, method="GET", body=None):
                if endpoint == "git/ref/heads/data":
                    return {"object": {"sha": head_sha}}
                doc = doc_manifest if f"/manifest.json?ref={head_sha}" in endpoint else doc_state
                return {"encoding": "base64", "content": base64.b64encode(json.dumps(doc).encode()).decode()}
            return api

        with patch.object(branch, "api", side_effect=make_api(locked_commit, v4_manifest, state)):
            got = branch.read_locked_v4_for_migration("repo", locked_commit, v4_manifest["sha256"])
        self.assertEqual(got, (locked_commit, v4_manifest, state))

        with patch.object(branch, "api", side_effect=make_api("2" * 40, v4_manifest, state)):
            with self.assertRaisesRegex(ValueError, "drifted"):
                branch.read_locked_v4_for_migration("repo", locked_commit, v4_manifest["sha256"])

        with patch.object(branch, "api", side_effect=make_api(locked_commit, manifest, state)):
            with self.assertRaisesRegex(ValueError, "Unsupported publication schema"):
                branch.read_locked_v4_for_migration("repo", locked_commit, manifest["sha256"])

        with patch.object(branch, "api", side_effect=make_api(locked_commit, v4_manifest, state)):
            with self.assertRaisesRegex(ValueError, "SHA mismatch"):
                branch.read_locked_v4_for_migration("repo", locked_commit, "b" * 64)

    def test_inspect_cutover_state_handles_ready_v4_target_v5_and_rejects_drift(self):
        v5_manifest, v5_state = snapshot()
        v5_sha = "b" * 64
        v5_tag = f"data-20261102T105000Z-{v5_sha[:12]}"
        v5_manifest.update(
            sha256=v5_sha,
            mirrors=[
                f"https://github.com/zynthium/future-meta/releases/download/{v5_tag}/latest.fmeta.zst"
            ],
        )
        v5_state.update(
            archive_sha256=v5_sha,
            current_release=v5_tag,
            previous_release="data-20261030T110000Z-aaaaaaaaaaaa",
            retired_releases=[],
            last_attempt={"slot": "2026-10-30:evening", "status": "unchanged"},
            last_success_at="2026-10-30T10:50:43Z",
            transport_health={"schema": 1, "runners": {}},
        )
        v4_manifest = dict(
            v5_manifest,
            schema_version=4,
            sha256="a" * 64,
            fee_effective_from="2026-10-30T00:00:00+08:00",
            mirrors=[
                "https://github.com/zynthium/future-meta/releases/download/data-20261030T110000Z-aaaaaaaaaaaa/latest.fmeta.zst"
            ],
        )
        v4_state = copy.deepcopy(v5_state)
        v4_state.update(
            archive_sha256="a" * 64,
            current_release="data-20261030T110000Z-aaaaaaaaaaaa",
            previous_release=None,
        )
        v4_state.pop("retired_releases")

        locked_commit = "1" * 40
        target_commit = "2" * 40

        def make_api(head_sha, commits_docs, commit_parents):
            def api(repo, endpoint, method="GET", body=None):
                if endpoint == "git/ref/heads/data":
                    return {"object": {"sha": head_sha}}
                if endpoint.startswith("git/commits/"):
                    sha = endpoint.split("/")[-1]
                    return {"sha": sha, "parents": [{"sha": p} for p in commit_parents[sha]]}
                ref = endpoint.split("?ref=")[1]
                doc_manifest, doc_state = commits_docs[ref]
                doc = doc_manifest if endpoint.startswith("contents/manifest.json") else doc_state
                return {
                    "encoding": "base64",
                    "content": base64.b64encode(json.dumps(doc).encode()).decode(),
                }

            return api

        docs = {
            locked_commit: (v4_manifest, v4_state),
            target_commit: (v5_manifest, v5_state),
        }
        with patch.object(
            branch,
            "api",
            side_effect=make_api(locked_commit, docs, {}),
        ):
            status, commit, manifest, state = branch.inspect_cutover_state(
                "repo", locked_commit, "a" * 64, v5_tag, v5_sha
            )
        self.assertEqual((status, commit, manifest, state), ("ready_v4", locked_commit, v4_manifest, v4_state))

        with patch.object(
            branch,
            "api",
            side_effect=make_api(target_commit, docs, {target_commit: [locked_commit]}),
        ):
            status, commit, manifest, state = branch.inspect_cutover_state(
                "repo", locked_commit, "a" * 64, v5_tag, v5_sha
            )
        self.assertEqual(
            (status, commit, manifest, state),
            ("already_target_v5", target_commit, v5_manifest, v5_state),
        )

        # Wrong parent commit rejected
        with patch.object(
            branch,
            "api",
            side_effect=make_api(target_commit, docs, {target_commit: ["9" * 40]}),
        ):
            with self.assertRaisesRegex(ValueError, "drifted"):
                branch.inspect_cutover_state(
                    "repo", locked_commit, "a" * 64, v5_tag, v5_sha
                )

        # Mutated preserved field rejected (even when six-exchange atomic)
        bad_state = copy.deepcopy(v5_state)
        bad_state["checked_through"] = {e: "2026-11-02" for e in branch.EXCHANGES}
        with patch.object(
            branch,
            "api",
            side_effect=make_api(
                target_commit,
                {locked_commit: (v4_manifest, v4_state), target_commit: (v5_manifest, bad_state)},
                {target_commit: [locked_commit]},
            ),
        ):
            with self.assertRaisesRegex(ValueError, "checked_through"):
                branch.inspect_cutover_state(
                    "repo", locked_commit, "a" * 64, v5_tag, v5_sha
                )

        # Retired releases drift rejected
        bad_retired = copy.deepcopy(v5_state)
        bad_retired["retired_releases"] = ["data-20261029T110000Z-cccccccccccc"]
        with patch.object(
            branch,
            "api",
            side_effect=make_api(
                target_commit,
                {locked_commit: (v4_manifest, v4_state), target_commit: (v5_manifest, bad_retired)},
                {target_commit: [locked_commit]},
            ),
        ):
            with self.assertRaisesRegex(ValueError, "retired_releases drifted"):
                branch.inspect_cutover_state(
                    "repo", locked_commit, "a" * 64, v5_tag, v5_sha
                )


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
