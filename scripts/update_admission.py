#!/usr/bin/env python3
"""Read-only GitHub admission and freshness checks; never contact exchanges."""

import argparse
from datetime import date
import json
import os
from pathlib import Path
import subprocess

import ci_scope
import data_branch as branch
import update_schedule as schedule

ROOT = Path(__file__).resolve().parents[1]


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
    # branch.read already validates six-exchange checkpoints.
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


def resolve_mode(
    repository,
    *,
    now=None,
    republish_current=False,
    offline_smoke=False,
    health_only=False,
    force_retry=False,
):
    flags = [
        ("republish_current", bool(republish_current)),
        ("offline_smoke", bool(offline_smoke)),
        ("health_only", bool(health_only)),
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
    parser.add_argument("--force-retry", action="store_true")
    args = parser.parse_args()
    if args.verify_through:
        result = verify_through(args.repo, args.verify_through)
    else:
        result = resolve_mode(
            args.repo,
            republish_current=args.republish_current,
            offline_smoke=args.offline_smoke,
            health_only=args.health_only,
            force_retry=args.force_retry,
        )
    emit(result, args.github_output)
    if not result["ok"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
