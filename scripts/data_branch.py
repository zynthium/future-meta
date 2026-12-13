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
EXCEPTION_KEY_RE = re.compile(
    r"^(CFFEX|CZCE|DCE|GFEX|INE|SHFE)\.[A-Za-z0-9]+@(\d{4}-\d{2}-\d{2})$"
)
CUTOVER_PRESERVED_STATE_FIELDS = (
    "schema",
    "last_attempt",
    "last_success_at",
    "checked_through",
    "exceptions",
    "source_versions",
    "transport_health",
)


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


def _validate_shared(manifest, state, *, schema_version, state_schema):
    if state.get("schema") != state_schema or manifest.get("schema_version") != schema_version:
        raise ValueError("Unsupported publication schema")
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


def validate(manifest, state):
    _validate_shared(manifest, state, schema_version=5, state_schema=2)
    if "fee_effective_from" in manifest:
        raise ValueError("Schema 5 manifest must not contain fee_effective_from")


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


def _read_validated_v4(repository, commit_sha, expected_v4_sha256, *, context=""):
    manifest, state = _read_at_commit(repository, commit_sha)
    _validate_shared(manifest, state, schema_version=4, state_schema=2)
    if manifest["sha256"] != expected_v4_sha256:
        suffix = f" {context}" if context else ""
        raise ValueError(
            f"Locked v4 SHA mismatch{suffix}: expected {expected_v4_sha256}, "
            f"got {manifest['sha256']}"
        )
    return manifest, state


def read_locked_v4_for_migration(repository, expected_data_commit, expected_v4_sha256):
    """Read-only admission/migration loader for the locked pre-cutover Schema 4 + state schema 2 baseline."""
    if not re.fullmatch(r"[a-f0-9]{40}", str(expected_data_commit or "")):
        raise ValueError("expected_data_commit must be a 40-char lowercase git SHA")
    if not re.fullmatch(r"[a-f0-9]{64}", str(expected_v4_sha256 or "")):
        raise ValueError("expected_v4_sha256 must be a 64-char lowercase SHA-256")
    commit_sha = api(repository, "git/ref/heads/data")["object"]["sha"]
    if commit_sha != expected_data_commit:
        raise ValueError(
            f"Locked data commit drifted: expected {expected_data_commit}, got {commit_sha}"
        )
    manifest, state = _read_validated_v4(repository, commit_sha, expected_v4_sha256)
    return commit_sha, manifest, state


def inspect_cutover_state(
    repository,
    expected_data_commit,
    expected_v4_sha256,
    candidate_release_tag,
    candidate_v5_sha256,
):
    """Inspect `data` HEAD to distinguish locked v4 readiness from idempotent v5 readback recovery."""
    if not re.fullmatch(r"[a-f0-9]{40}", str(expected_data_commit or "")):
        raise ValueError("expected_data_commit must be a 40-char lowercase git SHA")
    if not re.fullmatch(r"[a-f0-9]{64}", str(expected_v4_sha256 or "")):
        raise ValueError("expected_v4_sha256 must be a 64-char lowercase SHA-256")
    if not re.fullmatch(r"[a-f0-9]{64}", str(candidate_v5_sha256 or "")):
        raise ValueError("candidate_v5_sha256 must be a 64-char lowercase SHA-256")
    if not isinstance(candidate_release_tag, str) or not candidate_release_tag:
        raise ValueError("candidate_release_tag must be a non-empty string")
    if candidate_v5_sha256 == expected_v4_sha256:
        raise ValueError("candidate_v5_sha256 cannot equal expected_v4_sha256")

    commit_sha = api(repository, "git/ref/heads/data")["object"]["sha"]
    if commit_sha == expected_data_commit:
        manifest, state = _read_validated_v4(repository, commit_sha, expected_v4_sha256)
        return "ready_v4", commit_sha, manifest, state

    commit_obj = api(repository, f"git/commits/{commit_sha}")
    parents = [parent.get("sha") for parent in (commit_obj or {}).get("parents", [])]
    if parents != [expected_data_commit]:
        raise ValueError(
            f"Locked data commit drifted: expected {expected_data_commit}, "
            f"got {commit_sha} (parents={parents})"
        )

    new_manifest, new_state = _read_at_commit(repository, commit_sha)
    validate(new_manifest, new_state)
    if new_manifest["sha256"] != candidate_v5_sha256:
        raise ValueError(
            f"Target v5 SHA mismatch on data branch: expected {candidate_v5_sha256}, "
            f"got {new_manifest['sha256']}"
        )
    if new_state.get("current_release") != candidate_release_tag:
        raise ValueError(
            f"Target v5 current_release mismatch: expected {candidate_release_tag}, "
            f"got {new_state.get('current_release')}"
        )

    _, old_state = _read_validated_v4(
        repository,
        expected_data_commit,
        expected_v4_sha256,
        context="on parent commit",
    )
    if candidate_release_tag == old_state["current_release"]:
        raise ValueError("Candidate Release tag equals current v4 Release")
    if new_state.get("previous_release") != old_state["current_release"]:
        raise ValueError(
            f"Target v5 previous_release drifted: expected {old_state['current_release']}, "
            f"got {new_state.get('previous_release')}"
        )
    expected_retired = set(old_state.get("retired_releases", []))
    if old_state.get("previous_release"):
        expected_retired.add(old_state["previous_release"])
    if new_state.get("retired_releases", []) != sorted(expected_retired):
        raise ValueError("Target v5 retired_releases drifted from locked v4 baseline")
    if (set(new_state) | {"retired_releases"}) != (
        set(old_state) | {"retired_releases"}
    ):
        raise ValueError("Target v5 state keys drifted from locked v4 baseline")
    for field in CUTOVER_PRESERVED_STATE_FIELDS:
        if new_state.get(field) != old_state.get(field):
            raise ValueError(f"Target v5 mutated preserved state field `{field}`")
    return "already_target_v5", commit_sha, new_manifest, new_state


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
