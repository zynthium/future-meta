#!/usr/bin/env python3
"""Atomic, small publication snapshots in the orphan `data` branch."""

import base64
import copy
import json
import os
import re
import subprocess
import time
from datetime import date, datetime

EXCHANGES = ("CFFEX", "CZCE", "DCE", "GFEX", "INE", "SHFE")
BRANCH = "data"
MANIFEST_URL = (
    "https://raw.githubusercontent.com/zynthium/future-meta/data/manifest.json"
)
EXCEPTION_KEY_RE = re.compile(
    r"^(CFFEX|CZCE|DCE|GFEX|INE|SHFE)\.[A-Za-z0-9]+@(\d{4}-\d{2}-\d{2})$"
)


_NON_TRANSIENT_API_MARKERS = (
    "http 400",
    "http 401",
    "http 403",
    "http 404",
    "http 409",
    "http 422",
    "not a fast forward",
    "reference does not exist",
    "bad credentials",
)
_TRANSIENT_API_MARKERS = (
    "unexpected end of json input",
    "unexpected eof",
    "invalid json response",
    "http 500",
    "http 502",
    "http 503",
    "http 504",
    "bad gateway",
    "service unavailable",
    "gateway timeout",
    "connection reset",
    "broken pipe",
    "i/o timeout",
    "tls handshake timeout",
    "context deadline exceeded",
    "timed out",
    "temporarily unavailable",
)
_GET_RETRY_DELAYS = (1, 3)


def _is_transient_api_error(message):
    lower = str(message).lower()
    if any(marker in lower for marker in _NON_TRANSIENT_API_MARKERS):
        return False
    if any(marker in lower for marker in _TRANSIENT_API_MARKERS):
        return True
    return bool(re.search(r"\beof\b", lower))


def api(repository, endpoint, method="GET", body=None):
    command = ["gh", "api", "--method", method, f"repos/{repository}/{endpoint}"]
    if body is not None:
        command += ["--input", "-"]
    payload = None if body is None else json.dumps(body)
    max_attempts = (len(_GET_RETRY_DELAYS) + 1) if method.upper() == "GET" else 1
    for attempt in range(max_attempts):
        result = subprocess.run(
            command,
            input=payload,
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode:
            message = f"GitHub {method} {endpoint}: {result.stderr.strip()}"
            if attempt + 1 < max_attempts and _is_transient_api_error(message):
                time.sleep(_GET_RETRY_DELAYS[attempt])
                continue
            raise RuntimeError(message)
        if not result.stdout.strip():
            return None
        try:
            return json.loads(result.stdout)
        except json.JSONDecodeError as error:
            message = f"GitHub {method} {endpoint}: invalid JSON response: {error}"
            if attempt + 1 < max_attempts:
                time.sleep(_GET_RETRY_DELAYS[attempt])
                continue
            raise RuntimeError(message) from error


def update_ref_nonforce(repository, branch_name, parent, sha):
    """Advance an existing ref non-forcefully with transient readback verification."""
    endpoint = f"git/refs/heads/{branch_name}"
    ref_endpoint = f"git/ref/heads/{branch_name}"
    for retry_used in (False, True):
        try:
            api(repository, endpoint, "PATCH", {"sha": sha, "force": False})
            return
        except RuntimeError as error:
            if not _is_transient_api_error(error):
                raise
            current = api(repository, ref_endpoint)["object"]["sha"]
            if current == sha:
                return
            if current != parent:
                raise ValueError(
                    f"{branch_name} branch changed during ref update ({parent} -> {current}); refusing retry"
                ) from error
            if retry_used:
                raise
            time.sleep(1)


def _validate_exception_key(key):
    if not isinstance(key, str):
        raise ValueError("Exception identity key must be a string")
    match = EXCEPTION_KEY_RE.fullmatch(key)
    if not match:
        raise ValueError(f"Invalid exception identity key: {key!r}")
    date.fromisoformat(match.group(2))


def _validate_exceptions(state):
    exceptions = state.get("exceptions")
    if not isinstance(exceptions, dict):
        raise ValueError("Invalid exceptions payload")
    assumptions = exceptions.get("assumptions")
    if not isinstance(assumptions, dict):
        raise ValueError("Invalid exception assumptions map")
    assumed_expiry = exceptions.get("assumed_expiry")
    if not isinstance(assumed_expiry, dict):
        raise ValueError("Invalid assumed_expiry map")
    for key, assumption_key in assumed_expiry.items():
        _validate_exception_key(key)
        if not isinstance(assumption_key, str) or assumption_key not in assumptions:
            raise ValueError(f"Missing assumption reference for {key}")
    without_obs = exceptions.get("without_observations")
    if not isinstance(without_obs, list):
        raise ValueError("Invalid without_observations list")
    for key in without_obs:
        _validate_exception_key(key)
    if without_obs != sorted(set(without_obs)):
        raise ValueError("without_observations must be sorted and unique")


def _validate_manifest_date(raw, field):
    if not isinstance(raw, str) or not raw.endswith("T00:00:00+08:00"):
        raise ValueError(f"Manifest {field} must use YYYY-MM-DDT00:00:00+08:00 format")
    date.fromisoformat(raw[:10])
    return raw[:10]


def validate(manifest, state):
    if state.get("schema") != 2 or manifest.get("schema_version") != 5:
        raise ValueError("Unsupported publication schema")
    if "fee_effective_from" in manifest:
        raise ValueError("Schema 5 manifest must not contain fee_effective_from")
    if (
        not re.fullmatch(r"[a-f0-9]{64}", str(manifest.get("sha256", "")))
        or manifest["sha256"] != state.get("archive_sha256")
    ):
        raise ValueError("Manifest/checkpoint SHA mismatch")
    if (
        manifest.get("artifact") != "latest.fmeta.zst"
        or type(manifest.get("size")) is not int
        or manifest["size"] <= 0
    ):
        raise ValueError("Invalid client artifact metadata")
    generated = datetime.fromisoformat(str(manifest.get("generated_at", "")))
    if generated.tzinfo is None:
        raise ValueError("Manifest generation time requires a timezone")
    start_day = _validate_manifest_date(manifest.get("history_start"), "history_start")
    end_day = _validate_manifest_date(manifest.get("history_end"), "history_end")
    if start_day > end_day:
        raise ValueError("Invalid manifest history range")
    checkpoints = state.get("checked_through")
    if (
        not isinstance(checkpoints, dict)
        or set(checkpoints) != set(EXCHANGES)
        or len(set(checkpoints.values())) != 1
    ):
        raise ValueError("Six-exchange checkpoint is not atomic")
    for value in checkpoints.values():
        date.fromisoformat(value)
    pattern = r"data-\d{8}T\d{6}Z-[a-f0-9]{12}"
    if not re.fullmatch(pattern, str(state.get("current_release", ""))):
        raise ValueError("Invalid current data Release")
    previous = state.get("previous_release")
    if previous and (
        not re.fullmatch(pattern, previous) or previous == state["current_release"]
    ):
        raise ValueError("Invalid previous data Release")
    mirrors = manifest.get("mirrors")
    if (
        not isinstance(mirrors, list)
        or len(mirrors) != 1
        or not str(mirrors[0]).endswith(
            f"/releases/download/{state['current_release']}/latest.fmeta.zst"
        )
    ):
        raise ValueError("Manifest and Release tag differ")
    _validate_exceptions(state)


def _read_at_commit(repository, commit_sha):
    documents = []
    for name in ("manifest.json", "update-state.json"):
        blob = api(repository, f"contents/{name}?ref={commit_sha}")
        if blob["encoding"] != "base64":
            raise ValueError("Expected a small JSON blob")
        documents.append(json.loads(base64.b64decode(blob["content"])))
    return documents[0], documents[1]


def read(repository):
    commit_sha = api(repository, "git/ref/heads/data")["object"]["sha"]
    manifest, state = _read_at_commit(repository, commit_sha)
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
        update_ref_nonforce(repository, BRANCH, parent, sha)
    return sha


def begin_attempt(state, slot, started_at, run_url, run_id, *, target_through=None, attempt_number=None):
    if state.get("last_attempt", {}) and state["last_attempt"]["slot"] == slot:
        raise ValueError("Update slot already attempted")
    if target_through is not None:
        date.fromisoformat(target_through)
    if attempt_number is not None and (type(attempt_number) is not int or attempt_number < 1):
        raise ValueError("Invalid attempt number")
    updated = copy.deepcopy(state)
    attempt = {
        "slot": slot,
        "started_at": started_at,
        "finished_at": None,
        "status": "running",
        "run_url": run_url,
        "run_id": str(run_id),
    }
    if target_through is not None:
        attempt["target_through"] = target_through
    if attempt_number is not None:
        attempt["attempt_number"] = attempt_number
    updated["last_attempt"] = attempt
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
