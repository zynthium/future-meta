#!/usr/bin/env python3
"""Atomic, small publication snapshots in the orphan `data` branch."""

import base64
import copy
import json
import os
import re
import subprocess
from datetime import date, datetime

EXCHANGES = ("CFFEX", "CZCE", "DCE", "GFEX", "INE", "SHFE")
BRANCH = "data"
MANIFEST_URL = (
    "https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json"
)
EXCEPTION_KEY_PATTERN = re.compile(
    r"^(CFFEX|CZCE|DCE|GFEX|INE|SHFE)\.[A-Za-z0-9]+@(\d{4}-\d{2}-\d{2})$"
)


def iso_date(value):
    if not isinstance(value, str):
        raise ValueError(f"Expected date string, got {value!r}")
    if len(value) == 8 and value.isdigit():
        return datetime.strptime(value, "%Y%m%d").date().isoformat()
    parsed = date.fromisoformat(value)
    if parsed.isoformat() != value:
        raise ValueError(f"Expected YYYY-MM-DD date string, got {value!r}")
    return value


def validate_exception_key(key):
    if not isinstance(key, str):
        raise ValueError(f"Invalid schema 2 exception key: {key!r}")
    match = EXCEPTION_KEY_PATTERN.fullmatch(key)
    if match is None:
        raise ValueError(f"Invalid schema 2 exception key: {key!r}")
    day_str = match.group(2)
    try:
        parsed = date.fromisoformat(day_str)
    except ValueError as exc:
        raise ValueError(f"Invalid schema 2 exception key: {key!r}") from exc
    if parsed.isoformat() != day_str:
        raise ValueError(f"Invalid schema 2 exception key: {key!r}")
    return key


def exception_key(symbol, listing_date):
    if not isinstance(symbol, str):
        raise ValueError(f"Invalid symbol for exception key: {symbol!r}")
    return validate_exception_key(f"{symbol}@{iso_date(listing_date)}")


def validate_exceptions_schema2(exceptions):
    if not isinstance(exceptions, dict):
        raise ValueError("Invalid schema 2 exceptions container")
    assumptions = exceptions.get("assumptions")
    if assumptions is not None and not isinstance(assumptions, dict):
        raise ValueError("Invalid schema 2 assumptions map")
    assumed_expiry = exceptions.get("assumed_expiry")
    if assumed_expiry is not None:
        if not isinstance(assumed_expiry, dict):
            raise ValueError("Invalid schema 2 assumed_expiry map")
        for key, assumption_key in assumed_expiry.items():
            validate_exception_key(key)
            if not isinstance(assumption_key, str) or not assumption_key.strip():
                raise ValueError(f"Invalid assumption reference for {key!r}")
            if isinstance(assumptions, dict) and assumption_key not in assumptions:
                raise ValueError(
                    f"Missing assumption definition {assumption_key!r} for {key!r}"
                )
    without_observations = exceptions.get("without_observations")
    if without_observations is not None:
        if not isinstance(without_observations, list):
            raise ValueError("Invalid schema 2 without_observations list")
        seen = set()
        for key in without_observations:
            validate_exception_key(key)
            if key in seen:
                raise ValueError(
                    f"Duplicate schema 2 without_observations key: {key!r}"
                )
            seen.add(key)


def upgrade_state_to_schema2(state, archive):
    if state.get("schema") != 1:
        raise ValueError("Can only upgrade update-state.json from schema 1")
    by_symbol = {}
    for contract in archive.get("contracts") or []:
        by_symbol.setdefault(contract["symbol"], []).append(contract)

    def resolve(raw_symbol):
        if not isinstance(raw_symbol, str) or "@" in raw_symbol:
            raise ValueError(
                f"Expected bare symbol in schema 1 exceptions: {raw_symbol!r}"
            )
        matches = by_symbol.get(raw_symbol, [])
        if len(matches) != 1:
            raise ValueError(
                f"Cannot uniquely resolve contract identity for {raw_symbol!r} (matches={len(matches)})"
            )
        return exception_key(raw_symbol, matches[0].get("listing_date"))

    upgraded = copy.deepcopy(state)
    upgraded["schema"] = 2
    if upgraded.get("exceptions") is None:
        upgraded["exceptions"] = {}
    exceptions = upgraded["exceptions"]
    if not isinstance(exceptions, dict):
        raise ValueError("Invalid schema 1 exceptions container")

    if "assumed_expiry" in exceptions and exceptions["assumed_expiry"] is not None:
        old_assumed = exceptions["assumed_expiry"]
        if not isinstance(old_assumed, dict):
            raise ValueError("Invalid schema 1 assumed_expiry map")
        new_assumed = {}
        for sym, assumption_key in old_assumed.items():
            upgraded_key = resolve(sym)
            if upgraded_key in new_assumed:
                raise ValueError(
                    f"Duplicate upgraded assumed_expiry key: {upgraded_key!r}"
                )
            new_assumed[upgraded_key] = assumption_key
        exceptions["assumed_expiry"] = {
            k: new_assumed[k] for k in sorted(new_assumed)
        }

    if (
        "without_observations" in exceptions
        and exceptions["without_observations"] is not None
    ):
        old_without = exceptions["without_observations"]
        if not isinstance(old_without, list) or len(old_without) != len(
            set(old_without)
        ):
            raise ValueError("Invalid schema 1 without_observations list")
        exceptions["without_observations"] = sorted(
            resolve(sym) for sym in old_without
        )

    validate_exceptions_schema2(exceptions)
    return upgraded


def api(repository, endpoint, method="GET", body=None):
    command = ["gh", "api", "--method", method, f"repos/{repository}/{endpoint}"]
    if body is not None:
        command += ["--input", "-"]
    result = subprocess.run(
        command,
        input=None if body is None else json.dumps(body),
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode:
        raise RuntimeError(f"GitHub {method} {endpoint}: {result.stderr.strip()}")
    return json.loads(result.stdout) if result.stdout.strip() else None


def validate(manifest, state):
    if state.get("schema") not in (1, 2) or manifest.get("schema_version") != 4:
        raise ValueError("Unsupported publication schema")
    if (
        not re.fullmatch(r"[a-f0-9]{64}", manifest["sha256"])
        or manifest["sha256"] != state["archive_sha256"]
    ):
        raise ValueError("Manifest/checkpoint SHA mismatch")
    if (
        manifest["artifact"] != "latest.fmeta.zst"
        or not isinstance(manifest["size"], int)
        or manifest["size"] <= 0
    ):
        raise ValueError("Invalid client artifact metadata")
    checkpoints = state["checked_through"]
    if set(checkpoints) != set(EXCHANGES) or len(set(checkpoints.values())) != 1:
        raise ValueError("Six-exchange checkpoint is not atomic")
    for value in checkpoints.values():
        date.fromisoformat(value)
    pattern = r"data-\d{8}T\d{6}Z-[a-f0-9]{12}"
    if not re.fullmatch(pattern, state["current_release"]):
        raise ValueError("Invalid current data Release")
    previous = state.get("previous_release")
    if previous and (
        not re.fullmatch(pattern, previous) or previous == state["current_release"]
    ):
        raise ValueError("Invalid previous data Release")
    if len(manifest["mirrors"]) != 1 or not manifest["mirrors"][0].endswith(
        f"/releases/download/{state['current_release']}/latest.fmeta.zst"
    ):
        raise ValueError("Manifest and Release tag differ")
    if state["schema"] == 2:
        validate_exceptions_schema2(state.get("exceptions"))


def read(repository):
    commit_sha = api(repository, "git/ref/heads/data")["object"]["sha"]
    documents = []
    for name in ("manifest.json", "update-state.json"):
        blob = api(repository, f"contents/{name}?ref={commit_sha}")
        if blob["encoding"] != "base64":
            raise ValueError("Expected a small JSON blob")
        documents.append(json.loads(base64.b64decode(blob["content"])))
    manifest, state = documents
    validate(manifest, state)
    return commit_sha, manifest, state


def commit(repository, parent, manifest, state, message):
    validate(manifest, state)
    if (
        parent is not None
        and api(repository, "git/ref/heads/data")["object"]["sha"] != parent
    ):
        raise ValueError("Data branch changed; refusing stale publication")
    entries = [
        {
            "path": name,
            "mode": "100644",
            "type": "blob",
            "content": json.dumps(document, ensure_ascii=False, indent=2) + "\n",
        }
        for name, document in [
            ("manifest.json", manifest),
            ("update-state.json", state),
        ]
    ]
    tree = api(repository, "git/trees", "POST", {"tree": entries})["sha"]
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
    sha = api(repository, "git/commits", "POST", body)["sha"]
    if parent is None:
        api(repository, "git/refs", "POST", {"ref": "refs/heads/data", "sha": sha})
    else:
        api(repository, "git/refs/heads/data", "PATCH", {"sha": sha, "force": False})
    return sha


def begin_attempt(state, slot, started_at, run_url, run_id):
    if state.get("last_attempt", {}) and state["last_attempt"]["slot"] == slot:
        raise ValueError("Update slot already attempted")
    updated = copy.deepcopy(state)
    updated["last_attempt"] = {
        "slot": slot,
        "started_at": started_at,
        "finished_at": None,
        "status": "running",
        "run_url": run_url,
        "run_id": str(run_id),
    }
    return updated


def finish_attempt(state, status, finished_at, through=None, error=None):
    if status not in ("failed", "unchanged", "changed"):
        raise ValueError("Invalid update outcome")
    updated = copy.deepcopy(state)
    if (
        not updated.get("last_attempt")
        or updated["last_attempt"]["status"] != "running"
    ):
        raise ValueError("No active update attempt")
    updated["last_attempt"].update(status=status, finished_at=finished_at)
    if status == "failed":
        updated["last_attempt"]["error"] = str(error)[:1000]
    else:
        if through is None or any(
            through < old for old in updated["checked_through"].values()
        ):
            raise ValueError("Successful check cannot regress")
        date.fromisoformat(through)
        if datetime.fromisoformat(finished_at).tzinfo is None:
            raise ValueError("Check timestamp requires a timezone")
        updated["last_success_at"] = finished_at
        updated["checked_through"] = {exchange: through for exchange in EXCHANGES}
    return updated
