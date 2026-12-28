#!/usr/bin/env python3
"""Atomic verified holiday calendar storage in the orphan `calendar` branch."""

import argparse
import base64
import copy
from datetime import date
import json
import os
from pathlib import Path
import re
import sys
import tempfile

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import data_branch  # noqa: E402
import update_schedule  # noqa: E402

BRANCH = "calendar"
FILENAME = "update-calendar.json"
DEFAULT_REPO = "zynthium/future-meta"
CFFEX_MONTH_URL = "http://www.cffex.com.cn/sj/jyrl/{year:04d}{month:02d}/index_6782.xml"

_SHA256_RE = re.compile(r"^[a-f0-9]{64}$")
_YEAR_RE = re.compile(r"^\d{4}$")


def validate_calendar(calendar):
    """Validate structure, closed weekdays, and official source provenance."""
    if not isinstance(calendar, dict) or calendar.get("schema") != 1:
        raise ValueError("Unsupported schedule calendar schema")
    years = calendar.get("years")
    if not isinstance(years, dict) or not years:
        raise ValueError("Schedule calendar must contain at least one year")

    for year_key, entry in years.items():
        if not isinstance(year_key, str) or not _YEAR_RE.fullmatch(year_key):
            raise ValueError(f"Invalid calendar year key: {year_key!r}")
        year_int = int(year_key)
        if not isinstance(entry, dict):
            raise ValueError(f"Invalid calendar entry for {year_key}")

        closed = entry.get("closed_weekdays")
        if not isinstance(closed, list):
            raise ValueError(f"closed_weekdays must be a list for {year_key}")
        parsed_days = []
        for item in closed:
            if not isinstance(item, str):
                raise ValueError(f"Invalid closed weekday entry for {year_key}: {item!r}")
            parsed = date.fromisoformat(item)
            if parsed.isoformat() != item or parsed.year != year_int or parsed.weekday() >= 5:
                raise ValueError(f"Invalid closed weekday {item!r} for year {year_key}")
            parsed_days.append(item)
        if parsed_days != sorted(set(parsed_days)):
            raise ValueError(f"closed_weekdays must be sorted and unique for {year_key}")

        sources = entry.get("sources")
        if not isinstance(sources, list) or len(sources) != 12:
            raise ValueError(f"Calendar {year_key} must record 12 monthly CFFEX sources")
        for month, src in enumerate(sources, start=1):
            expected_month = f"{year_int:04d}-{month:02d}"
            expected_url = CFFEX_MONTH_URL.format(year=year_int, month=month)
            if (
                not isinstance(src, dict)
                or src.get("month") != expected_month
                or src.get("canonical_url") != expected_url
                or not isinstance(src.get("sha256"), str)
                or not _SHA256_RE.fullmatch(src["sha256"])
            ):
                raise ValueError(f"Invalid CFFEX source metadata for {expected_month}")

        verification_sources = entry.get("verification_sources")
        if verification_sources is not None:
            if not isinstance(verification_sources, list) or not verification_sources:
                raise ValueError(f"Invalid verification_sources for {year_key}")
            for src in verification_sources:
                if (
                    not isinstance(src, dict)
                    or not isinstance(src.get("exchange"), str)
                    or not src["exchange"].strip()
                    or not isinstance(src.get("canonical_url"), str)
                    or not src["canonical_url"].startswith(("http://", "https://"))
                    or not isinstance(src.get("title"), str)
                    or not src["title"].strip()
                    or not isinstance(src.get("sha256"), str)
                    or not _SHA256_RE.fullmatch(src["sha256"])
                ):
                    raise ValueError(f"Invalid verification source metadata for {year_key}")


def merge_calendars(base_calendar, overlay_calendar):
    """Merge verified remote years onto the checked-in baseline without mutating baseline years."""
    validate_calendar(base_calendar)
    if overlay_calendar is None:
        return copy.deepcopy(base_calendar)
    validate_calendar(overlay_calendar)

    merged_years = copy.deepcopy(base_calendar["years"])
    for year_key, entry in overlay_calendar["years"].items():
        if year_key in merged_years:
            if entry["closed_weekdays"] != merged_years[year_key]["closed_weekdays"]:
                raise ValueError(
                    f"Calendar branch closed_weekdays conflict for baseline year {year_key}"
                )
            continue
        if not entry.get("verification_sources"):
            raise ValueError(
                f"Calendar branch year {year_key} requires dual-exchange verification_sources"
            )
        merged_years[year_key] = copy.deepcopy(entry)

    merged = {
        "schema": 1,
        "years": {k: merged_years[k] for k in sorted(merged_years, key=int)},
    }
    validate_calendar(merged)
    return merged


def _is_not_found(error):
    text = str(error)
    return "HTTP 404" in text or "Not Found" in text or "Reference does not exist" in text


def read(repository):
    """Read and validate `update-calendar.json` pinned to `refs/heads/calendar`."""
    try:
        ref = data_branch.api(repository, f"git/ref/heads/{BRANCH}")
    except RuntimeError as error:
        if _is_not_found(error):
            return None, None
        raise
    commit_sha = ref["object"]["sha"]
    blob = data_branch.api(repository, f"contents/{FILENAME}?ref={commit_sha}")
    if blob.get("encoding") != "base64":
        raise ValueError("Expected a small base64-encoded calendar JSON blob")
    calendar = json.loads(base64.b64decode(blob["content"]).decode("utf-8"))
    validate_calendar(calendar)
    return commit_sha, calendar


def commit(repository, parent, calendar, message):
    """Atomically commit only `update-calendar.json` to `refs/heads/calendar` (non-force)."""
    validate_calendar(calendar)
    if parent is not None:
        current = data_branch.api(repository, f"git/ref/heads/{BRANCH}")["object"]["sha"]
        if current != parent:
            raise ValueError("Calendar branch changed; refusing stale publication")
    else:
        try:
            data_branch.api(repository, f"git/ref/heads/{BRANCH}")
        except RuntimeError as error:
            if not _is_not_found(error):
                raise
        else:
            raise ValueError("Calendar branch already exists; refusing unparented publication")

    entries = [
        {
            "path": FILENAME,
            "mode": "100644",
            "type": "blob",
            "content": json.dumps(calendar, ensure_ascii=False, indent=2) + "\n",
        }
    ]
    tree = data_branch.api(repository, "git/trees", "POST", {"tree": entries})["sha"]
    body = {
        "message": message,
        "tree": tree,
        "parents": [] if parent is None else [parent],
    }
    if os.environ.get("GITHUB_ACTIONS") == "true":
        identity = {
            "name": "github-actions[bot]",
            "email": "41898282+github-actions[bot]@users.noreply.github.com",
        }
        body.update(author=identity, committer=identity)
    sha = data_branch.api(repository, "git/commits", "POST", body)["sha"]
    if parent is None:
        data_branch.api(
            repository,
            "git/refs",
            "POST",
            {"ref": f"refs/heads/{BRANCH}", "sha": sha},
        )
    else:
        data_branch.api(
            repository,
            f"git/refs/heads/{BRANCH}",
            "PATCH",
            {"sha": sha, "force": False},
        )
    return sha


def _atomic_write_json(path, payload):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    rendered = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    with tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", dir=path.parent, prefix=f".{path.name}.", delete=False
    ) as handle:
        handle.write(rendered)
        temp_path = Path(handle.name)
    os.replace(temp_path, path)


def materialize(repository, out_path, *, base_path=None, offline=False):
    """Materialize the effective calendar (checked-in baseline + `calendar` branch overlay)."""
    base_file = Path(base_path) if base_path is not None else update_schedule.CALENDAR
    base_calendar = json.loads(base_file.read_text(encoding="utf-8"))
    if offline:
        parent, remote = None, None
    else:
        parent, remote = read(repository)
    merged = merge_calendars(base_calendar, remote)
    out = Path(out_path)
    _atomic_write_json(out, merged)
    return {
        "branch": BRANCH,
        "parent": parent or "",
        "years": sorted(merged["years"], key=int),
        "out": str(out),
    }


def _emit_github_output(github_output, pairs):
    if not github_output:
        return
    with Path(github_output).open("a", encoding="utf-8") as handle:
        for key, value in pairs.items():
            handle.write(f"{key}={value}\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)

    mat = subparsers.add_parser("materialize", help="Merge baseline and calendar branch to a file")
    mat.add_argument("--repo", default=DEFAULT_REPO)
    mat.add_argument("--out", type=Path, required=True)
    mat.add_argument("--base", type=Path)
    mat.add_argument("--offline", action="store_true")
    mat.add_argument("--github-output", type=Path)

    pub = subparsers.add_parser("commit", help="Atomically commit a validated calendar to the calendar branch")
    pub.add_argument("--repo", default=DEFAULT_REPO)
    pub.add_argument("--calendar", type=Path, required=True)
    pub.add_argument("--parent", default="")
    pub.add_argument("--message", required=True)
    pub.add_argument("--github-output", type=Path)

    args = parser.parse_args()
    if args.command == "materialize":
        result = materialize(
            args.repo,
            args.out,
            base_path=args.base,
            offline=args.offline,
        )
        _emit_github_output(
            args.github_output,
            {
                "parent": result["parent"],
                "calendar_path": str(args.out),
                "years": ",".join(result["years"]),
            },
        )
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return

    calendar = json.loads(args.calendar.read_text(encoding="utf-8"))
    parent = args.parent.strip() or None
    sha = commit(args.repo, parent, calendar, args.message)
    result = {
        "branch": BRANCH,
        "commit_sha": sha,
        "parent": parent or "",
        "years": sorted(calendar["years"], key=int),
    }
    _emit_github_output(args.github_output, {"commit_sha": sha})
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
