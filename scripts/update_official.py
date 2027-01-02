#!/usr/bin/env python3
"""Official missing-day updates from a client archive and a small Git checkpoint."""

import argparse
from collections import deque
import hashlib
import json
import os
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

import data_branch as branch
import publish_data
from update_schedule import (
    access_deadline,
    attempt_slot,
    collection_target,
    decide as scheduled_decision,
    evaluate_attempt_guard,
)

ROOT = Path(__file__).resolve().parents[1]


def utcnow():
    return datetime.now(timezone.utc).isoformat()


def daemon(*args):
    command = [
        "cargo",
        "run",
        "-q",
        "-p",
        "future-meta-tools",
        "--",
        *[str(a) for a in args],
    ]
    tail = deque(maxlen=20)
    with subprocess.Popen(
        command,
        cwd=ROOT,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    ) as proc:
        assert proc.stderr is not None
        for line in proc.stderr:
            sys.stderr.write(line)
            sys.stderr.flush()
            stripped = line.strip()
            if stripped:
                tail.append(stripped[-600:])
        returncode = proc.wait()
    if returncode != 0:
        detail = "; ".join(tail)[-600:]
        subcmd = str(args[0]) if args else "daemon"
        message = f"future-meta-tools {subcmd} exited with status {returncode}"
        if detail:
            message = f"{message}: {detail}"
        raise RuntimeError(message)


def restore_archive(manifest, work):
    path = work / "baseline.fmeta.zst"
    body = publish_data.download_asset(manifest["mirrors"][0], manifest["size"] + 1)
    if (
        len(body) != manifest["size"]
        or hashlib.sha256(body).hexdigest() != manifest["sha256"]
    ):
        raise ValueError("Published archive checksum mismatch")
    path.write_bytes(body)
    daemon("inspect-archive", "--archive", path, "--out", work / "baseline.json")
    return path, json.loads((work / "baseline.json").read_text())


def cleanup_publication(repository, parent, manifest, state):
    publish_data.cleanup(repository, parent, manifest, state)
    if state.get("retired_releases"):
        state = dict(state, retired_releases=[])
        parent = branch.commit(
            repository,
            parent,
            manifest,
            state,
            "data: finish verified Release retention",
        )
        publish_data.verify_live(repository, parent, manifest, state)
    return parent


def update(args):
    if getattr(args, "offline_smoke", False):
        raise ValueError("offline smoke requires the explicit runner stage entrypoint")
    republish = args.republish_current
    gate = None if republish else scheduled_decision()
    parent, manifest, old_state = branch.read(args.repo)
    if republish:
        args.work_dir.mkdir(parents=True, exist_ok=False)
        restore_archive(manifest, args.work_dir)
        parent = branch.commit(
            args.repo, parent, manifest, old_state, "data: verify publication access"
        )
        publish_data.verify_live(args.repo, parent, manifest, old_state)
        parent = cleanup_publication(args.repo, parent, manifest, old_state)
        return {
            "publish": False,
            "reason": "current_publication_verified",
            "commit": parent,
        }
    evaluated = datetime.fromisoformat(gate["evaluated_at"])
    from incremental_inputs import (
        closed_weekdays_for_range,
        collect_interval,
        resolve_trading_suspensions,
        trading_dates,
    )

    prior = next(iter(old_state["checked_through"].values()))
    start = (datetime.fromisoformat(prior).date() + timedelta(days=1)).isoformat()
    target = gate.get("target_through") or collection_target(evaluated)
    days = trading_dates(start, target)
    if not days:
        return {"publish": False, "reason": "already_checked"}
    guard = evaluate_attempt_guard(
        old_state,
        days[-1],
        evaluated,
        force_retry=bool(getattr(args, "force_retry", False)),
    )
    if not guard["allowed"]:
        return {"publish": False, "reason": guard["reason"]}
    slot = attempt_slot(days[-1], guard["attempt_number"])
    run_id = os.environ.get("GITHUB_RUN_ID", "local-" + utcnow())
    run_url = (
        f"https://github.com/{args.repo}/actions/runs/{run_id}"
        if "GITHUB_RUN_ID" in os.environ
        else None
    )
    started = branch.begin_attempt(
        old_state,
        slot,
        utcnow(),
        run_url,
        run_id,
        target_through=days[-1],
        attempt_number=guard["attempt_number"],
    )
    parent = branch.commit(
        args.repo, parent, manifest, started, "data: begin official check"
    )
    # Only official transports read this deadline; GitHub publication may finish
    # after the collection window without contacting an exchange again.
    previous_deadline = os.environ.get("FUTURE_META_ACCESS_DEADLINE")
    os.environ["FUTURE_META_ACCESS_DEADLINE"] = access_deadline(gate)
    published = False
    try:
        args.work_dir.mkdir(parents=True, exist_ok=False)
        archive_path, archive = restore_archive(manifest, args.work_dir)
        rules = json.loads(args.rules.read_text())
        if rules["schema"] != 1:
            raise ValueError("Unsupported approved rules schema")
        snapshots, versions, exceptions, expiry_revisions = collect_interval(
            archive, started, rules, days, args.work_dir / "collected"
        )
        trading_suspensions = resolve_trading_suspensions(
            archive, rules, days, snapshots, expiry_revisions
        )
        batch = {
            "baseline_sha256": manifest["sha256"],
            "previous_through": prior,
            "trading_days": days,
            "generated_at": started["last_attempt"]["started_at"],
            "snapshots": snapshots,
            "without_observations": exceptions.get("without_observations", []),
            "expiry_revisions": expiry_revisions,
            "trading_suspensions": trading_suspensions,
            "closed_weekdays": closed_weekdays_for_range(
                int(prior[:4]), int(days[-1][:4])
            ),
        }
        batch_path = args.work_dir / "batch.json"
        batch_path.write_text(json.dumps(batch))
        source = args.work_dir / "publication"
        daemon(
            "update-archive",
            "--archive",
            archive_path,
            "--input",
            batch_path,
            "--out",
            source,
        )
        report = json.loads((source / "update-report.json").read_text())
        from new_product_admission import verify_publication

        verify_publication(args.work_dir, rules, versions, days[-1], daemon,
                           previous_versions=started["source_versions"], snapshots=snapshots)
        state = branch.finish_attempt(
            started,
            "changed" if report["changed"] else "unchanged",
            utcnow(),
            through=days[-1],
        )
        state.update(source_versions=versions, exceptions=exceptions)
        new_commit = publish_data.publish(
            source if report["changed"] else None,
            args.repo,
            os.environ.get("GITHUB_SHA", "main"),
            parent,
            manifest,
            started,
            state,
        )
        published = True
        actual_commit, actual_manifest, actual_state = branch.read(args.repo)
        if actual_commit != new_commit:
            raise ValueError("Data branch changed during public verification")
        new_commit = cleanup_publication(
            args.repo, new_commit, actual_manifest, actual_state
        )
        return {
            "publish": bool(report["changed"]),
            "reason": "changed" if report["changed"] else "unchanged",
            "commit": new_commit,
            "checked_through": days[-1],
        }
    except Exception as error:
        if not published:
            failed = branch.finish_attempt(
                started,
                "failed",
                utcnow(),
                error=type(error).__name__ + ": " + str(error),
            )
            try:
                branch.commit(
                    args.repo,
                    parent,
                    manifest,
                    failed,
                    "data: record failed official check",
                )
            except Exception as status_error:
                print(
                    f"Failed to finalize check status; inspect Actions run: {status_error}",
                    file=sys.stderr,
                )
        raise
    finally:
        if previous_deadline is None:
            os.environ.pop("FUTURE_META_ACCESS_DEADLINE", None)
        else:
            os.environ["FUTURE_META_ACCESS_DEADLINE"] = previous_deadline


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default="zynthium/future-meta")
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument(
        "--rules", type=Path, default=ROOT / "config/official-rules.json"
    )
    parser.add_argument(
        "--republish-current",
        action="store_true",
        help="Verify current public state without exchange access",
    )
    parser.add_argument("--phase", choices=("prepare", "check", "primary", "backup", "tertiary", "finalize"))
    parser.add_argument("--runner", choices=("ubuntu-latest", "macos-15-intel", "windows-latest"))
    parser.add_argument("--offline-smoke", action="store_true", help="Test runner handoff with blocked official transports")
    parser.add_argument("--force-retry", action="store_true", help="Bypass post-failure cooldown when missing days remain")
    args = parser.parse_args()
    if args.offline_smoke and (not args.phase or args.republish_current):
        parser.error("offline smoke requires a runner phase and cannot republish current data")
    if args.phase:
        if args.republish_current:
            parser.error("Runner stages cannot republish current data")
        from runner_update import dispatch

        result = dispatch(args)
    else:
        result = update(args)
    print(json.dumps(result), flush=True)


if __name__ == "__main__":
    main()
