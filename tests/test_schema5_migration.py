import base64
import copy
import hashlib
import json
import sys
import tempfile
from types import SimpleNamespace
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import data_branch as branch
import publish_data
import schema5_migration as migration
from test_data_branch import snapshot


def locked_v4_fixture():
    manifest, state = snapshot()
    v4_body = b"locked-v4-bytes"
    v4_sha = hashlib.sha256(v4_body).hexdigest()
    v4_manifest = dict(
        manifest,
        schema_version=4,
        sha256=v4_sha,
        size=len(v4_body),
        fee_effective_from="2026-10-30T00:00:00+08:00",
    )
    state["archive_sha256"] = v4_sha
    state["exceptions"] = {
        "assumptions": {"calendar-1": {"source": "2027_assumed"}},
        "assumed_expiry": {"CFFEX.IF2702@2026-12-21": "calendar-1"},
        "without_observations": ["CFFEX.IF2702@2026-12-21"],
    }
    state["source_versions"] = {"cffex_snapshot": {"date": "2026-10-30", "sha256": "c" * 64}}
    state["last_attempt"] = {"slot": "2026-10-30:evening", "status": "unchanged"}
    state["last_success_at"] = "2026-10-30T10:50:43Z"
    state["transport_health"] = {"schema": 1, "runners": {}}
    return v4_manifest, state, v4_body, "1" * 40


class Schema5MigrationTests(unittest.TestCase):
    def test_stage_candidate_publishes_release_without_mutating_data_branch(self):
        v4_manifest, v4_state, v4_body, commit_sha = locked_v4_fixture()
        v5_body = b"schema5-candidate-bytes"
        v5_sha = hashlib.sha256(v5_body).hexdigest()
        rel_calls = []

        def daemon(*args):
            cmd = args[0]
            if cmd == "migrate-schema5":
                Path(args[args.index("--out") + 1]).write_bytes(v5_body)
                Path(args[args.index("--manifest-out") + 1]).write_text(
                    json.dumps(
                        {
                            "schema_version": 5,
                            "data_version": "2026-10-30T18:50:00.123456+08:00",
                            "generated_at": "2026-10-30T18:50:00.123456+08:00",
                            "history_start": "2018-01-02T00:00:00+08:00",
                            "history_end": "2026-10-30T00:00:00+08:00",
                            "artifact": "latest.fmeta.zst",
                            "sha256": v5_sha,
                            "size": len(v5_body),
                            "mirrors": [],
                        }
                    )
                )
                Path(args[args.index("--report") + 1]).write_text(
                    json.dumps({"v5_sha256": v5_sha})
                )
            elif cmd == "verify-schema5-equivalence":
                Path(args[args.index("--report") + 1]).write_text(
                    json.dumps({"unapproved_diffs_count": 0})
                )
            else:
                raise AssertionError(cmd)

        def ensure_release(repo, target, tag, artifact, doc):
            rel_calls.append((repo, target, tag, artifact.read_bytes()))
            return publish_data.asset_url(repo, tag, "latest.fmeta.zst")

        with (
            tempfile.TemporaryDirectory() as temp,
            patch.object(
                branch,
                "read_locked_v4_for_migration",
                return_value=(commit_sha, v4_manifest, v4_state),
            ),
            patch.object(branch, "commit", side_effect=AssertionError("must not commit data branch")),
        ):
            summary = migration.stage_candidate(
                "repo",
                Path(temp),
                commit_sha,
                v4_manifest["sha256"],
                "d" * 40,
                ref="refs/heads/main",
                daemon_fn=daemon,
                download_fn=lambda url, limit: v4_body,
                ensure_release_fn=ensure_release,
            )
            self.assertEqual(summary["v5_sha256"], v5_sha)
            self.assertTrue(summary["data_branch_untouched"])
            self.assertEqual(len(rel_calls), 1)
            self.assertEqual(rel_calls[0][2], f"data-20261030T105000Z-{v5_sha[:12]}")
            self.assertEqual(rel_calls[0][3], v5_body)
            cm = json.loads((Path(temp) / "candidate-manifest.json").read_text())
            self.assertEqual(cm["mirrors"][0], summary["candidate_manifest_url"])
            self.assertNotIn("fee_effective_from", cm)

    def test_migrate_cutover_reuses_exact_candidate_and_preserves_state_fields(self):
        v4_manifest, v4_state, v4_body, commit_sha = locked_v4_fixture()
        v5_body = b"exact-candidate-v5-bytes"
        v5_sha = hashlib.sha256(v5_body).hexdigest()
        tag = f"data-20261030T105000Z-{v5_sha[:12]}"
        candidate_url = publish_data.asset_url("repo", tag, "latest.fmeta.zst")
        commands = []
        committed = []

        def daemon(*args):
            commands.append(args[0])
            if args[0] == "inspect-archive":
                Path(args[args.index("--out") + 1]).write_text(
                    json.dumps(
                        {
                            "generated_at": "2026-10-30T18:50:00.123456+08:00",
                            "history_start": "2018-01-02",
                            "last_fee_change_date": "2026-10-30",
                        }
                    )
                )
            elif args[0] == "verify-schema5-equivalence":
                Path(args[args.index("--report") + 1]).write_text(
                    json.dumps({"unapproved_diffs_count": 0})
                )
            else:
                raise AssertionError(f"Unexpected daemon command {args[0]}")

        def download(url, limit):
            if url == candidate_url:
                return v5_body
            if url == v4_manifest["mirrors"][0]:
                return v4_body
            raise AssertionError(url)

        def commit(repo, parent, new_manifest, new_state, message):
            committed.append((parent, copy.deepcopy(new_manifest), copy.deepcopy(new_state)))
            return "2" * 40

        with (
            tempfile.TemporaryDirectory() as temp,
            patch.object(
                branch,
                "inspect_cutover_state",
                return_value=("ready_v4", commit_sha, v4_manifest, v4_state),
            ),
            patch.object(publish_data, "cleanup", side_effect=AssertionError("no cleanup during cutover")),
        ):
            summary = migration.migrate_cutover(
                "repo",
                Path(temp),
                commit_sha,
                v4_manifest["sha256"],
                tag,
                v5_sha,
                ref="refs/heads/main",
                daemon_fn=daemon,
                download_fn=download,
                release_info_fn=lambda repo, t: {"tagName": t, "isDraft": False, "body": publish_data.MARKER},
                verify_sdk_fn=lambda repo, ver: {"sdk_version": ver, "ok": True},
                commit_fn=commit,
                verify_live_fn=lambda *a: None,
            )
        self.assertEqual(summary["new_data_commit"], "2" * 40)
        self.assertEqual(summary["recovery_mode"], "normal_cutover")
        self.assertFalse(summary["data_commit_reused"])
        self.assertFalse(summary["cleanup_performed"])
        self.assertEqual(summary["sdk"]["sdk_version"], "0.10.0")
        # Must NEVER re-encode during cutover
        self.assertEqual(commands, ["inspect-archive", "verify-schema5-equivalence", "inspect-archive"])
        _, new_manifest, new_state = committed[0]
        self.assertEqual(new_manifest["schema_version"], 5)
        self.assertEqual(new_manifest["history_start"], "2018-01-02T00:00:00+08:00")
        self.assertEqual(new_manifest["history_end"], "2026-10-30T00:00:00+08:00")
        self.assertNotIn("fee_effective_from", new_manifest)
        self.assertEqual(new_state["archive_sha256"], v5_sha)
        self.assertEqual(new_state["current_release"], tag)
        self.assertEqual(new_state["previous_release"], v4_state["current_release"])
        for field in migration.PRESERVED_STATE_FIELDS:
            self.assertEqual(new_state[field], v4_state[field])

    def test_cutover_rejects_draft_release_sha_mismatch_and_sdk_failure(self):
        v4_manifest, v4_state, v4_body, commit_sha = locked_v4_fixture()
        v5_body = b"exact-candidate-v5-bytes"
        v5_sha = hashlib.sha256(v5_body).hexdigest()
        tag = f"data-20261030T105000Z-{v5_sha[:12]}"

        with tempfile.TemporaryDirectory() as temp, patch.object(
            branch,
            "inspect_cutover_state",
            return_value=("ready_v4", commit_sha, v4_manifest, v4_state),
        ):
            with self.assertRaisesRegex(ValueError, "missing, draft"):
                migration.migrate_cutover(
                    "repo",
                    Path(temp) / "draft",
                    commit_sha,
                    v4_manifest["sha256"],
                    tag,
                    v5_sha,
                    ref="refs/heads/main",
                    release_info_fn=lambda r, t: {"tagName": t, "isDraft": True, "body": publish_data.MARKER},
                )
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                migration.migrate_cutover(
                    "repo",
                    Path(temp) / "bad-sha",
                    commit_sha,
                    v4_manifest["sha256"],
                    tag,
                    v5_sha,
                    ref="refs/heads/main",
                    download_fn=lambda url, limit: v4_body if url == v4_manifest["mirrors"][0] else b"tampered",
                    release_info_fn=lambda r, t: {"tagName": t, "isDraft": False, "body": publish_data.MARKER},
                )

    def test_verify_sdk_release_checks_all_three_channels(self):
        for ver in ("0.10.0", "1.0.0"):
            with self.subTest(ver=ver):
                def ok_gh(*args, ver=ver, **kwargs):
                    return SimpleNamespace(
                        stdout=json.dumps(
                            {"tagName": f"v{ver}", "isDraft": False, "assets": [{"name": "a.whl"}]}
                        )
                    )

                def ok_json(url, ver=ver):
                    if "crates.io" in url:
                        return {"version": {"num": ver, "yanked": False}}
                    return {"info": {"version": ver}, "urls": [{"filename": "x.whl"}]}

                if ver == "0.10.0":
                    out = migration.verify_sdk_release(
                        "repo", gh_fn=ok_gh, fetch_json_fn=ok_json
                    )
                else:
                    out = migration.verify_sdk_release(
                        "repo", ver, gh_fn=ok_gh, fetch_json_fn=ok_json
                    )
                self.assertEqual(out["sdk_version"], ver)
                self.assertTrue(out["crates_io"] and out["pypi"])

                with self.assertRaisesRegex(ValueError, "yanked"):
                    migration.verify_sdk_release(
                        "repo",
                        ver,
                        gh_fn=ok_gh,
                        fetch_json_fn=lambda u, ver=ver, ok_json=ok_json: {
                            "version": {"num": ver, "yanked": True}
                        }
                        if "crates.io" in u
                        else ok_json(u),
                    )
                with self.assertRaisesRegex(ValueError, "yanked"):
                    migration.verify_sdk_release(
                        "repo",
                        ver,
                        gh_fn=ok_gh,
                        fetch_json_fn=lambda u, ver=ver, ok_json=ok_json: {
                            "info": {"version": ver},
                            "urls": [{"filename": "x.whl", "yanked": True}],
                        }
                        if "pypi.org" in u
                        else ok_json(u),
                    )

        with self.assertRaisesRegex(ValueError, ">= 0.10.0"):
            migration.verify_sdk_release("repo", "0.9.1")
        for bad in ("v0.10.0", "0.010.0", ""):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "Invalid SDK version"):
                migration.verify_sdk_release("repo", bad)

    def test_cutover_timeout_recovery_resumes_readback_only_without_recommit_or_reencode(self):
        v4_manifest, v4_state, v4_body, commit_sha = locked_v4_fixture()
        v5_body = b"exact-candidate-v5-bytes"
        v5_sha = hashlib.sha256(v5_body).hexdigest()
        tag = f"data-20261030T105000Z-{v5_sha[:12]}"
        candidate_url = publish_data.asset_url("repo", tag, "latest.fmeta.zst")

        head_sha = [commit_sha]
        docs = {commit_sha: (copy.deepcopy(v4_manifest), copy.deepcopy(v4_state))}
        parents = {commit_sha: []}
        commit_counter = [0]

        def fake_api(repo, endpoint, method="GET", body=None):
            if endpoint == "git/ref/heads/data" and method == "GET":
                return {"object": {"sha": head_sha[0]}}
            if endpoint.startswith("git/commits/") and method == "GET":
                sha = endpoint.split("/")[-1]
                return {"sha": sha, "parents": [{"sha": p} for p in parents[sha]]}
            if endpoint.startswith("contents/") and method == "GET":
                ref = endpoint.split("?ref=")[1]
                m_doc, s_doc = docs[ref]
                doc = m_doc if endpoint.startswith("contents/manifest.json") else s_doc
                return {
                    "encoding": "base64",
                    "content": base64.b64encode(json.dumps(doc).encode()).decode(),
                }
            raise AssertionError(f"Unexpected api call {method} {endpoint}")

        def fake_commit(repo, parent, new_manifest, new_state, message):
            commit_counter[0] += 1
            new_sha = "2" * 40
            docs[new_sha] = (copy.deepcopy(new_manifest), copy.deepcopy(new_state))
            parents[new_sha] = [parent]
            head_sha[0] = new_sha
            return new_sha

        commands_run1 = []
        commands_run2 = []

        def make_daemon(log):
            def daemon(*args):
                log.append(args[0])
                if args[0] == "inspect-archive":
                    Path(args[args.index("--out") + 1]).write_text(
                        json.dumps(
                            {
                                "generated_at": "2026-10-30T18:50:00.123456+08:00",
                                "history_start": "2018-01-02",
                                "last_fee_change_date": "2026-10-30",
                            }
                        )
                    )
                elif args[0] == "verify-schema5-equivalence":
                    Path(args[args.index("--report") + 1]).write_text(
                        json.dumps({"unapproved_diffs_count": 0})
                    )
                else:
                    raise AssertionError(args[0])

            return daemon

        def download(url, limit):
            if url == candidate_url:
                return v5_body
            if url == v4_manifest["mirrors"][0]:
                return v4_body
            raise AssertionError(url)

        with (
            tempfile.TemporaryDirectory() as temp,
            patch.object(branch, "api", side_effect=fake_api),
            patch.object(publish_data, "cleanup", side_effect=AssertionError("no cleanup during cutover")),
        ):
            # Attempt 1 commits v5 on `data`, then times out during raw readback
            with self.assertRaisesRegex(TimeoutError, "raw CDN timeout"):
                migration.migrate_cutover(
                    "repo",
                    Path(temp) / "attempt1",
                    commit_sha,
                    v4_manifest["sha256"],
                    tag,
                    v5_sha,
                    ref="refs/heads/main",
                    daemon_fn=make_daemon(commands_run1),
                    download_fn=download,
                    release_info_fn=lambda r, t: {"tagName": t, "isDraft": False, "body": publish_data.MARKER},
                    verify_sdk_fn=lambda r, v: {"sdk_version": v, "ok": True},
                    commit_fn=fake_commit,
                    verify_live_fn=lambda *a: (_ for _ in ()).throw(TimeoutError("raw CDN timeout")),
                )
            self.assertEqual(commit_counter[0], 1)
            self.assertEqual(head_sha[0], "2" * 40)
            self.assertEqual(commands_run1, ["inspect-archive", "verify-schema5-equivalence"])

            # Attempt 2 detects exact target v5 commit and runs readback-only resume
            summary = migration.migrate_cutover(
                "repo",
                Path(temp) / "attempt2",
                commit_sha,
                v4_manifest["sha256"],
                tag,
                v5_sha,
                ref="refs/heads/main",
                daemon_fn=make_daemon(commands_run2),
                download_fn=download,
                release_info_fn=lambda r, t: {"tagName": t, "isDraft": False, "body": publish_data.MARKER},
                verify_sdk_fn=lambda r, v: {"sdk_version": v, "ok": True},
                commit_fn=lambda *a: (_ for _ in ()).throw(AssertionError("must not re-commit")),
                verify_live_fn=lambda *a: None,
            )
            self.assertEqual(summary["recovery_mode"], "readback_only_resume")
            self.assertTrue(summary["data_commit_reused"])
            self.assertEqual(summary["new_data_commit"], "2" * 40)
            self.assertEqual(summary["previous_data_commit"], commit_sha)
            self.assertIsNone(summary["equivalence_unapproved_diffs"])
            self.assertTrue(summary["readback_verified"])
            self.assertFalse(summary["cleanup_performed"])
            self.assertEqual(commands_run2, ["inspect-archive"])

            # Drifted third commit on `data` is rejected cleanly
            drift_sha = "3" * 40
            docs[drift_sha] = copy.deepcopy(docs["2" * 40])
            parents[drift_sha] = ["9" * 40]
            head_sha[0] = drift_sha
            with self.assertRaisesRegex(ValueError, "Locked data commit drifted"):
                migration.migrate_cutover(
                    "repo",
                    Path(temp) / "attempt3",
                    commit_sha,
                    v4_manifest["sha256"],
                    tag,
                    v5_sha,
                    ref="refs/heads/main",
                    daemon_fn=make_daemon(commands_run2),
                    download_fn=download,
                    release_info_fn=lambda r, t: {"tagName": t, "isDraft": False, "body": publish_data.MARKER},
                    verify_sdk_fn=lambda r, v: {"sdk_version": v, "ok": True},
                    commit_fn=lambda *a: (_ for _ in ()).throw(AssertionError("must not re-commit")),
                    verify_live_fn=lambda *a: None,
                )


if __name__ == "__main__":
    unittest.main()
