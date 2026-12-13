#!/usr/bin/env python3
"""Controlled two-step Schema 4 -> Schema 5 candidate staging and index cutover (§10.5)."""

import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import re
from urllib.request import Request, urlopen

import data_branch as branch
import publish_data
import update_official as update

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_BOUNDARIES = ROOT / "config/migration-boundaries.json"
DEFAULT_CALENDAR = ROOT / "config/update-calendar.json"
DEFAULT_SDK_VERSION = "0.10.0"
SEMVER_RE = re.compile(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")
MIN_SCHEMA5_SDK_VERSION = (0, 10, 0)
PRESERVED_STATE_FIELDS = branch.CUTOVER_PRESERVED_STATE_FIELDS


def _fetch_json(url, *, headers=None, timeout=30):
    req_headers = {
        "User-Agent": publish_data.USER_AGENT,
        "Accept": "application/json",
    }
    if headers:
        req_headers.update(headers)
    with urlopen(Request(url, headers=req_headers), timeout=timeout) as response:
        return json.loads(response.read(2_000_000))


def verify_sdk_release(
    repository,
    version=DEFAULT_SDK_VERSION,
    *,
    gh_fn=publish_data.gh,
    fetch_json_fn=_fetch_json,
):
    """Confirm v{version} SDK is live and non-yanked on GitHub Release, crates.io, and PyPI."""
    raw_version = str(version or "")
    match = SEMVER_RE.fullmatch(raw_version)
    if match is None:
        raise ValueError(f"Invalid SDK version: {version!r}")
    if tuple(int(part) for part in match.groups()) < MIN_SCHEMA5_SDK_VERSION:
        raise ValueError(f"Schema 5 cutover requires SDK version >= 0.10.0: {version!r}")
    version = raw_version
    tag = f"v{version}"
    gh_result = gh_fn(
        "release",
        "view",
        tag,
        "--repo",
        repository,
        "--json",
        "tagName,isDraft,assets",
    )
    release = json.loads(gh_result.stdout)
    if release.get("isDraft") or not release.get("assets"):
        raise ValueError(f"GitHub SDK Release {tag} is missing assets or still draft")

    crate = fetch_json_fn(f"https://crates.io/api/v1/crates/future-meta/{version}")
    crate_ver = crate.get("version") or {}
    if crate_ver.get("num") != version or crate_ver.get("yanked") is not False:
        raise ValueError(f"crates.io future-meta {version} is unavailable or yanked")

    pypi = fetch_json_fn(f"https://pypi.org/pypi/future-meta/{version}/json")
    pypi_info = pypi.get("info") or {}
    pypi_urls = pypi.get("urls") or []
    if (
        pypi_info.get("version") != version
        or not pypi_urls
        or not any(not u.get("yanked", False) for u in pypi_urls)
    ):
        raise ValueError(f"PyPI future-meta {version} is unavailable or yanked")

    return {
        "sdk_version": version,
        "github_release": tag,
        "github_assets": len(release["assets"]),
        "crates_io": True,
        "pypi": True,
    }


def _sha256_hex(data):
    return hashlib.sha256(data).hexdigest()


def _download_exact(url, expected_sha256, *, expected_size=None, download_fn=publish_data.download_asset):
    limit = (expected_size + 1) if expected_size is not None else 64 * 1024 * 1024
    body = download_fn(url, limit)
    if expected_size is not None and len(body) != expected_size:
        raise ValueError(
            f"Downloaded asset length mismatch for {url}: expected {expected_size}, got {len(body)}"
        )
    actual_sha = _sha256_hex(body)
    if actual_sha != expected_sha256:
        raise ValueError(
            f"Downloaded asset SHA-256 mismatch for {url}: expected {expected_sha256}, got {actual_sha}"
        )
    return body


def stage_candidate(
    repo,
    work_dir,
    expected_data_commit,
    expected_v4_sha256,
    target_sha,
    *,
    ref=None,
    boundaries_path=DEFAULT_BOUNDARIES,
    calendar_path=DEFAULT_CALENDAR,
    daemon_fn=update.daemon,
    download_fn=publish_data.download_asset,
    ensure_release_fn=publish_data.ensure_release,
):
    """Migrate locked v4 baseline offline/isolated and stage an immutable Schema 5 Release."""
    effective_ref = os.environ.get("GITHUB_REF", "") if ref is None else ref
    if effective_ref != "refs/heads/main":
        raise ValueError("Schema 5 candidate staging must run on refs/heads/main")
    work_dir = Path(work_dir)
    work_dir.mkdir(parents=True, exist_ok=True)

    commit_sha, old_manifest, old_state = branch.read_locked_v4_for_migration(
        repo, expected_data_commit, expected_v4_sha256
    )
    through = next(iter(old_state["checked_through"].values()))

    v4_bytes = _download_exact(
        old_manifest["mirrors"][0],
        expected_v4_sha256,
        expected_size=old_manifest["size"],
        download_fn=download_fn,
    )
    v4_path = work_dir / "v4.fmeta.zst"
    v4_path.write_bytes(v4_bytes)

    v5_path = work_dir / "latest.fmeta.zst"
    raw_manifest_path = work_dir / "raw-manifest.json"
    migration_report_path = work_dir / "migration-report.json"
    equiv_report_path = work_dir / "equivalence-report.json"

    daemon_fn(
        "migrate-schema5",
        "--archive",
        v4_path,
        "--expected-v4-sha256",
        expected_v4_sha256,
        "--boundaries",
        boundaries_path,
        "--calendar",
        calendar_path,
        "--out",
        v5_path,
        "--manifest-out",
        raw_manifest_path,
        "--report",
        migration_report_path,
    )
    daemon_fn(
        "verify-schema5-equivalence",
        "--v4-archive",
        v4_path,
        "--v5-archive",
        v5_path,
        "--boundaries",
        boundaries_path,
        "--calendar",
        calendar_path,
        "--through",
        through,
        "--report",
        equiv_report_path,
    )

    equiv_report = json.loads(equiv_report_path.read_text())
    if equiv_report.get("unapproved_diffs_count") != 0:
        raise ValueError(
            f"Equivalence check reported unapproved diffs: {equiv_report.get('unapproved_diffs_count')}"
        )

    v5_bytes = v5_path.read_bytes()
    v5_sha = _sha256_hex(v5_bytes)
    candidate_manifest = json.loads(raw_manifest_path.read_text())
    if (
        candidate_manifest.get("schema_version") != 5
        or "fee_effective_from" in candidate_manifest
        or candidate_manifest.get("sha256") != v5_sha
        or candidate_manifest.get("size") != len(v5_bytes)
    ):
        raise ValueError("Invalid generated Schema 5 candidate manifest")

    tag = publish_data.release_tag(candidate_manifest)
    if tag == old_state["current_release"]:
        raise ValueError("Candidate Release tag cannot collide with current v4 Release")

    url = ensure_release_fn(repo, target_sha, tag, v5_path, candidate_manifest)
    candidate_manifest["mirrors"] = [url]

    preview_state = copy.deepcopy(old_state)
    preview_state.update(
        archive_sha256=v5_sha,
        previous_release=old_state["current_release"],
        current_release=tag,
    )
    branch.validate(candidate_manifest, preview_state)

    (work_dir / "candidate-manifest.json").write_text(
        json.dumps(candidate_manifest, ensure_ascii=False, indent=2) + "\n"
    )
    summary = {
        "mode": "stage_schema5_candidate",
        "data_commit": commit_sha,
        "checked_through": through,
        "v4_sha256": expected_v4_sha256,
        "v5_sha256": v5_sha,
        "v5_size": len(v5_bytes),
        "candidate_release_tag": tag,
        "candidate_manifest_url": url,
        "equivalence_unapproved_diffs": equiv_report["unapproved_diffs_count"],
        "data_branch_untouched": True,
    }
    (work_dir / "stage-summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    )
    return summary


def _verify_candidate_release(repo, candidate_release_tag, release_info_fn):
    rel = release_info_fn(repo, candidate_release_tag)
    if (
        rel is None
        or rel.get("isDraft")
        or not (rel.get("body") or "").startswith(publish_data.MARKER)
    ):
        raise ValueError(
            f"Candidate Release {candidate_release_tag} is missing, draft, or unmanaged"
        )
    return rel


def _verify_live_readback(
    repo,
    work_dir,
    commit_sha,
    manifest,
    state,
    candidate_v5_sha256,
    *,
    daemon_fn,
    download_fn,
    verify_live_fn,
):
    verify_live_fn(repo, commit_sha, manifest, state)
    readback_bytes = _download_exact(
        manifest["mirrors"][0],
        candidate_v5_sha256,
        expected_size=manifest["size"],
        download_fn=download_fn,
    )
    readback_path = work_dir / "readback.fmeta.zst"
    readback_path.write_bytes(readback_bytes)
    readback_inspect_path = work_dir / "readback-inspect.json"
    daemon_fn(
        "inspect-archive",
        "--archive",
        readback_path,
        "--out",
        readback_inspect_path,
    )
    readback_inspected = json.loads(readback_inspect_path.read_text())
    if (
        readback_inspected.get("generated_at") != manifest["generated_at"]
        or f"{readback_inspected.get('history_start')}T00:00:00+08:00"
        != manifest["history_start"]
        or f"{readback_inspected.get('last_fee_change_date')}T00:00:00+08:00"
        != manifest["history_end"]
    ):
        raise ValueError(
            "Readback archive metadata disagrees with live Schema 5 manifest"
        )
    return readback_bytes


def migrate_cutover(
    repo,
    work_dir,
    expected_data_commit,
    expected_v4_sha256,
    candidate_release_tag,
    candidate_v5_sha256,
    *,
    ref=None,
    sdk_version=DEFAULT_SDK_VERSION,
    boundaries_path=DEFAULT_BOUNDARIES,
    calendar_path=DEFAULT_CALENDAR,
    daemon_fn=update.daemon,
    download_fn=publish_data.download_asset,
    release_info_fn=publish_data.release_info,
    verify_sdk_fn=verify_sdk_release,
    commit_fn=branch.commit,
    verify_live_fn=publish_data.verify_live,
):
    """Verify staged Schema 5 Release without re-encoding and atomically switch `data`."""
    effective_ref = os.environ.get("GITHUB_REF", "") if ref is None else ref
    if effective_ref != "refs/heads/main":
        raise ValueError("Schema 5 cutover must run on refs/heads/main")
    if not re.fullmatch(publish_data.TAG_PATTERN, str(candidate_release_tag or "")):
        raise ValueError(f"Invalid candidate_release_tag: {candidate_release_tag!r}")
    if not re.fullmatch(r"[a-f0-9]{64}", str(candidate_v5_sha256 or "")):
        raise ValueError(f"Invalid candidate_v5_sha256: {candidate_v5_sha256!r}")
    if candidate_v5_sha256 == expected_v4_sha256:
        raise ValueError("Candidate v5 SHA-256 cannot equal v4 SHA-256")

    work_dir = Path(work_dir)
    work_dir.mkdir(parents=True, exist_ok=True)

    cutover_state, commit_sha, head_manifest, head_state = branch.inspect_cutover_state(
        repo,
        expected_data_commit,
        expected_v4_sha256,
        candidate_release_tag,
        candidate_v5_sha256,
    )
    _verify_candidate_release(repo, candidate_release_tag, release_info_fn)
    candidate_url = publish_data.asset_url(
        repo, candidate_release_tag, "latest.fmeta.zst"
    )

    if cutover_state == "already_target_v5":
        new_manifest, new_state = head_manifest, head_state
        if new_manifest["mirrors"][0] != candidate_url:
            raise ValueError(
                "Target v5 mirror URL disagrees with candidate_release_tag"
            )
        if publish_data.release_tag(new_manifest) != candidate_release_tag:
            raise ValueError(
                "Target v5 manifest Release tag disagrees with candidate_release_tag"
            )
        sdk_check = verify_sdk_fn(repo, sdk_version)
        readback_bytes = _verify_live_readback(
            repo,
            work_dir,
            commit_sha,
            new_manifest,
            new_state,
            candidate_v5_sha256,
            daemon_fn=daemon_fn,
            download_fn=download_fn,
            verify_live_fn=verify_live_fn,
        )
        through = next(iter(new_state["checked_through"].values()))
        summary = {
            "mode": "migrate_schema5",
            "recovery_mode": "readback_only_resume",
            "data_commit_reused": True,
            "previous_data_commit": expected_data_commit,
            "new_data_commit": commit_sha,
            "v4_sha256": expected_v4_sha256,
            "v5_sha256": candidate_v5_sha256,
            "v5_size": len(readback_bytes),
            "current_release": candidate_release_tag,
            "previous_release": new_state["previous_release"],
            "retired_releases": new_state["retired_releases"],
            "checked_through": through,
            "equivalence_unapproved_diffs": None,
            "sdk": sdk_check,
            "readback_verified": True,
            "cleanup_performed": False,
        }
        (work_dir / "cutover-summary.json").write_text(
            json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
        )
        return summary

    old_manifest, old_state = head_manifest, head_state
    if candidate_release_tag == old_state["current_release"]:
        raise ValueError("Candidate Release tag equals current v4 Release")

    v4_bytes = _download_exact(
        old_manifest["mirrors"][0],
        expected_v4_sha256,
        expected_size=old_manifest["size"],
        download_fn=download_fn,
    )
    v4_path = work_dir / "v4.fmeta.zst"
    v4_path.write_bytes(v4_bytes)

    v5_bytes = _download_exact(
        candidate_url,
        candidate_v5_sha256,
        download_fn=download_fn,
    )
    v5_path = work_dir / "candidate.fmeta.zst"
    v5_path.write_bytes(v5_bytes)

    inspect_path = work_dir / "candidate-inspect.json"
    daemon_fn("inspect-archive", "--archive", v5_path, "--out", inspect_path)
    inspected = json.loads(inspect_path.read_text())

    if inspected["history_start"] > inspected["last_fee_change_date"]:
        raise ValueError("Candidate archive history bounds are inverted")

    generated_at = inspected["generated_at"]
    new_manifest = {
        "schema_version": 5,
        "data_version": generated_at,
        "generated_at": generated_at,
        "history_start": f"{inspected['history_start']}T00:00:00+08:00",
        "history_end": f"{inspected['last_fee_change_date']}T00:00:00+08:00",
        "artifact": "latest.fmeta.zst",
        "sha256": candidate_v5_sha256,
        "size": len(v5_bytes),
        "mirrors": [candidate_url],
    }
    if publish_data.release_tag(new_manifest) != candidate_release_tag:
        raise ValueError(
            "Candidate Release tag disagrees with inspected Schema 5 archive metadata"
        )

    through = next(iter(old_state["checked_through"].values()))
    equiv_report_path = work_dir / "equivalence-report.json"
    daemon_fn(
        "verify-schema5-equivalence",
        "--v4-archive",
        v4_path,
        "--v5-archive",
        v5_path,
        "--boundaries",
        boundaries_path,
        "--calendar",
        calendar_path,
        "--through",
        through,
        "--report",
        equiv_report_path,
    )
    equiv_report = json.loads(equiv_report_path.read_text())
    if equiv_report.get("unapproved_diffs_count") != 0:
        raise ValueError(
            f"Cutover equivalence gate failed: {equiv_report.get('unapproved_diffs_count')}"
        )

    sdk_check = verify_sdk_fn(repo, sdk_version)

    new_state = copy.deepcopy(old_state)
    retired = set(old_state.get("retired_releases", []))
    if old_state.get("previous_release"):
        retired.add(old_state["previous_release"])
    new_state.update(
        archive_sha256=candidate_v5_sha256,
        current_release=candidate_release_tag,
        previous_release=old_state["current_release"],
        retired_releases=sorted(retired),
    )
    for field in PRESERVED_STATE_FIELDS:
        if new_state.get(field) != old_state.get(field):
            raise ValueError(f"Cutover unexpectedly mutated state field `{field}`")

    branch.validate(new_manifest, new_state)
    new_commit = commit_fn(
        repo,
        commit_sha,
        new_manifest,
        new_state,
        "data: cut over to Archive Wire Schema 5",
    )

    _verify_live_readback(
        repo,
        work_dir,
        new_commit,
        new_manifest,
        new_state,
        candidate_v5_sha256,
        daemon_fn=daemon_fn,
        download_fn=download_fn,
        verify_live_fn=verify_live_fn,
    )

    summary = {
        "mode": "migrate_schema5",
        "recovery_mode": "normal_cutover",
        "data_commit_reused": False,
        "previous_data_commit": commit_sha,
        "new_data_commit": new_commit,
        "v4_sha256": expected_v4_sha256,
        "v5_sha256": candidate_v5_sha256,
        "v5_size": len(v5_bytes),
        "current_release": candidate_release_tag,
        "previous_release": new_state["previous_release"],
        "retired_releases": new_state["retired_releases"],
        "checked_through": through,
        "equivalence_unapproved_diffs": equiv_report["unapproved_diffs_count"],
        "sdk": sdk_check,
        "readback_verified": True,
        "cleanup_performed": False,
    }
    (work_dir / "cutover-summary.json").write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n"
    )
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    stage = sub.add_parser("stage-candidate")
    stage.add_argument("--repo", default="zynthium/future-meta")
    stage.add_argument("--work-dir", type=Path, required=True)
    stage.add_argument("--expected-data-commit", required=True)
    stage.add_argument("--expected-v4-sha256", required=True)
    stage.add_argument("--target-sha", required=True)
    stage.add_argument("--boundaries", type=Path, default=DEFAULT_BOUNDARIES)
    stage.add_argument("--calendar", type=Path, default=DEFAULT_CALENDAR)

    cutover = sub.add_parser("migrate-cutover")
    cutover.add_argument("--repo", default="zynthium/future-meta")
    cutover.add_argument("--work-dir", type=Path, required=True)
    cutover.add_argument("--expected-data-commit", required=True)
    cutover.add_argument("--expected-v4-sha256", required=True)
    cutover.add_argument("--candidate-release-tag", required=True)
    cutover.add_argument("--candidate-v5-sha256", required=True)
    cutover.add_argument("--sdk-version", default=DEFAULT_SDK_VERSION)
    cutover.add_argument("--boundaries", type=Path, default=DEFAULT_BOUNDARIES)
    cutover.add_argument("--calendar", type=Path, default=DEFAULT_CALENDAR)

    args = parser.parse_args()
    if args.command == "stage-candidate":
        result = stage_candidate(
            args.repo,
            args.work_dir,
            args.expected_data_commit,
            args.expected_v4_sha256,
            args.target_sha,
            boundaries_path=args.boundaries,
            calendar_path=args.calendar,
        )
    else:
        result = migrate_cutover(
            args.repo,
            args.work_dir,
            args.expected_data_commit,
            args.expected_v4_sha256,
            args.candidate_release_tag,
            args.candidate_v5_sha256,
            sdk_version=args.sdk_version,
            boundaries_path=args.boundaries,
            calendar_path=args.calendar,
        )
    print(json.dumps(result, ensure_ascii=False, indent=2), flush=True)


if __name__ == "__main__":
    main()
