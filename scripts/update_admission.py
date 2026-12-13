#!/usr/bin/env python3
"""Read-only GitHub admission and freshness checks; never contact exchanges."""

import argparse
from datetime import date
import json
import os
from pathlib import Path
import re
import subprocess

import ci_scope
import data_branch as branch
import publish_data
import update_schedule as schedule

ROOT = Path(__file__).resolve().parents[1]
COMMIT_SHA_RE = re.compile(r"^[a-f0-9]{40}$")
SHA256_RE = re.compile(r"^[a-f0-9]{64}$")
SEMVER_RE = re.compile(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")


def _valid_schema5_sdk_version(value):
    match = SEMVER_RE.fullmatch(value)
    if match is None:
        return False
    return tuple(int(part) for part in match.groups()) >= (0, 10, 0)


def verified_ci(repository):
    """Require successful full CI for the same executable inputs as HEAD.

    A documentation-only push can reuse an earlier full check. Its own green
    documentation job cannot conceal a failed or unchecked code change.
    """
    runs = branch.api(
        repository,
        "actions/workflows/ci.yml/runs?branch=main&event=push&status=success&per_page=100",
    )["workflow_runs"]
    for run in runs:
        sha = run["head_sha"]
        ancestor = subprocess.run(
            ["git", "merge-base", "--is-ancestor", sha, "HEAD"],
            cwd=ROOT,
            capture_output=True,
            check=False,
        )
        if ancestor.returncode == 1:
            continue
        if ancestor.returncode != 0:
            raise RuntimeError("Cannot verify CI commit ancestry")
        if not ci_scope.documentation_only(ci_scope.changed_paths(ROOT, sha)):
            continue
        jobs = branch.api(repository, f"actions/runs/{run['id']}/jobs?per_page=100")[
            "jobs"
        ]
        if any(
            job["name"] == "code" and job["conclusion"] == "success" for job in jobs
        ):
            return run["html_url"]
    return None


def checkpoint(state):
    # branch.read / read_locked_v4_for_migration already validates six-exchange checkpoints.
    return next(iter(state["checked_through"].values()))


def verify_through(repository, target):
    if date.fromisoformat(target).isoformat() != target:
        raise ValueError("Checkpoint target must use YYYY-MM-DD")
    commit, _, state = branch.read(repository)
    checked = checkpoint(state)
    return {
        "should_update": False,
        "ok": checked >= target,
        "mode": "verify",
        "reason": "checkpoint_verified" if checked >= target else "missed_update",
        "target_through": target,
        "checked_through": checked,
        "data_commit": commit,
        "last_attempt": state.get("last_attempt"),
    }


def assess(repository, now=None, health_only=False, force_retry=False):
    now = schedule.china_time(now)
    mode = "health_only" if health_only else "normal"
    if health_only:
        expected = schedule.latest_completed_slot(now)
        commit, _, state = branch.read(repository)
        checked = checkpoint(state)
        result = {
            "should_update": False,
            "ok": checked >= expected["target_through"],
            "mode": mode,
            "evaluated_at": now.isoformat(),
            "checked_through": checked,
            "data_commit": commit,
            **expected,
        }
        if not result["ok"]:
            result.update(
                reason="missed_update",
                last_attempt=state.get("last_attempt"),
            )
        else:
            result["reason"] = "checkpoint_verified"
        return result

    gate = schedule.decide(now)
    commit, _, state = branch.read(repository)
    checked = checkpoint(state)
    result = {
        **gate,
        "should_update": False,
        "ok": True,
        "mode": mode,
        "checked_through": checked,
        "data_commit": commit,
    }
    if not gate["should_update"]:
        expected = schedule.latest_completed_slot(now)
        result.update(expected)
        if checked < expected["target_through"]:
            return {
                **result,
                "ok": False,
                "reason": "missed_update",
                "last_attempt": state.get("last_attempt"),
            }
        return {**result, "reason": "checkpoint_verified"}

    target = gate.get("target_through") or schedule.collection_target(now)
    result["target_through"] = target
    if checked >= target:
        return {**result, "reason": "already_checked"}

    guard = schedule.evaluate_attempt_guard(
        state, target, now, force_retry=force_retry
    )
    if not guard["allowed"]:
        blocked = {
            **result,
            "ok": False,
            "reason": guard["reason"],
            "last_attempt": state.get("last_attempt"),
        }
        for key in (
            "retry_after",
            "cooldown_remaining_seconds",
            "attempt_number",
            "max_attempts",
        ):
            if key in guard and guard[key] is not None:
                blocked[key] = guard[key]
        return blocked

    ci_url = verified_ci(repository)
    if not ci_url:
        return {**result, "ok": False, "reason": "ci_not_verified"}
    return {
        **result,
        "should_update": True,
        "slot": schedule.attempt_slot(target, guard["attempt_number"]),
        "attempt_number": guard["attempt_number"],
        "force_retry": bool(force_retry),
        "reason": "catchup_admitted",
        "ci_url": ci_url,
    }


def _assess_migration(
    repository,
    mode,
    *,
    ref,
    expected_data_commit="",
    expected_v4_sha256="",
    candidate_release_tag="",
    candidate_v5_sha256="",
    sdk_version="",
):
    if mode == "stage_schema5_candidate" and (
        candidate_release_tag or candidate_v5_sha256 or sdk_version
    ):
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "unexpected_migration_inputs",
        }
    if ref != "refs/heads/main":
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "migration_requires_main_ref",
        }
    if not (
        COMMIT_SHA_RE.fullmatch(expected_data_commit)
        and SHA256_RE.fullmatch(expected_v4_sha256)
    ):
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "invalid_migration_inputs",
        }
    if mode == "migrate_schema5" and (
        not (
            re.fullmatch(publish_data.TAG_PATTERN, candidate_release_tag)
            and SHA256_RE.fullmatch(candidate_v5_sha256)
            and candidate_v5_sha256 != expected_v4_sha256
        )
        or (sdk_version and not _valid_schema5_sdk_version(sdk_version))
    ):
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "invalid_migration_inputs",
        }
    ci_url = verified_ci(repository)
    if not ci_url:
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "ci_not_verified",
        }
    try:
        if mode == "stage_schema5_candidate":
            cutover_state = "ready_v4"
            commit, _, state = branch.read_locked_v4_for_migration(
                repository, expected_data_commit, expected_v4_sha256
            )
        else:
            cutover_state, commit, _, state = branch.inspect_cutover_state(
                repository,
                expected_data_commit,
                expected_v4_sha256,
                candidate_release_tag,
                candidate_v5_sha256,
            )
    except ValueError as error:
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "baseline_mismatch",
            "error": str(error),
        }
    if (
        mode == "migrate_schema5"
        and cutover_state == "ready_v4"
        and candidate_release_tag == state["current_release"]
    ):
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "candidate_matches_current_release",
        }
    reason = (
        "migrate_schema5_readback_resume"
        if mode == "migrate_schema5" and cutover_state == "already_target_v5"
        else f"{mode}_admitted"
    )
    result = {
        "should_update": False,
        "ok": True,
        "mode": mode,
        "reason": reason,
        "ci_url": ci_url,
        "data_commit": commit,
        "v4_sha256": expected_v4_sha256,
        "checked_through": checkpoint(state),
    }
    if mode == "migrate_schema5":
        result["sdk_version"] = sdk_version or "0.10.0"
    return result


def resolve_mode(
    repository,
    *,
    now=None,
    republish_current=False,
    offline_smoke=False,
    health_only=False,
    stage_schema5_candidate=False,
    migrate_schema5=False,
    force_retry=False,
    expected_data_commit="",
    expected_v4_sha256="",
    candidate_release_tag="",
    candidate_v5_sha256="",
    sdk_version="",
    ref=None,
):
    flags = [
        ("republish_current", bool(republish_current)),
        ("offline_smoke", bool(offline_smoke)),
        ("health_only", bool(health_only)),
        ("stage_schema5_candidate", bool(stage_schema5_candidate)),
        ("migrate_schema5", bool(migrate_schema5)),
    ]
    active = [name for name, enabled in flags if enabled]
    if len(active) > 1:
        return {
            "should_update": False,
            "ok": False,
            "mode": "conflict",
            "reason": "conflicting_modes",
            "active_modes": active,
        }
    mode = active[0] if active else "normal"
    migration_inputs = (
        expected_data_commit or "",
        expected_v4_sha256 or "",
        candidate_release_tag or "",
        candidate_v5_sha256 or "",
        sdk_version or "",
    )
    if mode not in ("stage_schema5_candidate", "migrate_schema5") and any(
        migration_inputs
    ):
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "unexpected_migration_inputs",
        }
    if mode != "normal" and force_retry:
        return {
            "should_update": False,
            "ok": False,
            "mode": mode,
            "reason": "unexpected_force_retry",
        }
    if mode == "offline_smoke":
        return {
            "should_update": True,
            "ok": True,
            "mode": "offline_smoke",
            "reason": "offline_smoke",
        }
    if mode == "republish_current":
        return {
            "should_update": False,
            "ok": True,
            "mode": "republish_current",
            "reason": "explicit_publication_verification",
        }
    if mode in ("stage_schema5_candidate", "migrate_schema5"):
        effective_ref = os.environ.get("GITHUB_REF", "") if ref is None else ref
        return _assess_migration(
            repository,
            mode,
            ref=effective_ref,
            expected_data_commit=expected_data_commit or "",
            expected_v4_sha256=expected_v4_sha256 or "",
            candidate_release_tag=candidate_release_tag or "",
            candidate_v5_sha256=candidate_v5_sha256 or "",
            sdk_version=sdk_version or "",
        )
    return assess(
        repository,
        now=now,
        health_only=(mode == "health_only"),
        force_retry=bool(force_retry),
    )


def emit(result, github_output=None):
    if github_output:
        with github_output.open("a") as output:
            output.write(f"should_update={str(result['should_update']).lower()}\n")
            output.write(f"target_through={result.get('target_through', '')}\n")
            output.write(f"mode={result.get('mode', 'verify')}\n")
    encoded = json.dumps(result, ensure_ascii=False, indent=2)
    print(encoded)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with Path(summary).open("a") as report:
            report.write(
                "### Official update admission / checkpoint\n\n```json\n"
                + encoded
                + "\n```\n"
            )
    if not result["ok"]:
        print(
            f"::error::Official update blocked: {result['reason']}; "
            f"checked={result.get('checked_through')}, required={result.get('target_through')}"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default="zynthium/future-meta")
    parser.add_argument("--github-output", type=Path)
    parser.add_argument(
        "--verify-through", help="Only verify the explicit admitted target"
    )
    parser.add_argument("--republish-current", action="store_true")
    parser.add_argument("--offline-smoke", action="store_true")
    parser.add_argument("--health-only", action="store_true")
    parser.add_argument("--stage-schema5-candidate", action="store_true")
    parser.add_argument("--migrate-schema5", action="store_true")
    parser.add_argument("--force-retry", action="store_true")
    parser.add_argument("--expected-data-commit", default="")
    parser.add_argument("--expected-v4-sha256", default="")
    parser.add_argument("--candidate-release-tag", default="")
    parser.add_argument("--candidate-v5-sha256", default="")
    parser.add_argument("--sdk-version", default="")
    parser.add_argument("--ref", default=None)
    args = parser.parse_args()
    if args.verify_through:
        result = verify_through(args.repo, args.verify_through)
    else:
        result = resolve_mode(
            args.repo,
            republish_current=args.republish_current,
            offline_smoke=args.offline_smoke,
            health_only=args.health_only,
            stage_schema5_candidate=args.stage_schema5_candidate,
            migrate_schema5=args.migrate_schema5,
            force_retry=args.force_retry,
            expected_data_commit=args.expected_data_commit,
            expected_v4_sha256=args.expected_v4_sha256,
            candidate_release_tag=args.candidate_release_tag,
            candidate_v5_sha256=args.candidate_v5_sha256,
            sdk_version=args.sdk_version,
            ref=args.ref,
        )
    emit(result, args.github_output)
    if not result["ok"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
