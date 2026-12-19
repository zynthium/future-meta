"""Offline workflow exercise: real ledger/cache, synthetic responses, no publishing."""

import json
from unittest.mock import patch

import collection_transport as transport
import data_branch as branch

BASE = "https://www.shfe.com.cn/__future_meta_offline_smoke__/"
FIRST, RECOVERY = BASE + "cached.dat", BASE + "recover.dat"
BODY = b'{"offline_smoke":true,"value":7}'


def response():
    import requests

    result = requests.Response()
    result.status_code = 200
    result._content = BODY
    return result


def collect(args, session):
    """Exercise cached progress and three runner-specific transport attempts."""
    import requests
    import collect_settle_params as collector
    import official_access
    import proxy_pool

    store = collector.RawStore(args.work_dir / "collected" / "raw", None, False)
    day = session["days"][0]

    def http(method, url, **kwargs):
        if args.phase == "primary" and url == FIRST:
            return response()
        if args.phase == "primary" and url == RECOVERY:
            result = response()
            result.status_code = 522
            result._content_consumed = True
            return result
        if args.phase == "backup" and url == FIRST:
            raise AssertionError("Offline smoke re-requested a cached official response")
        if args.phase in ("backup", "tertiary") and url == RECOVERY:
            raise requests.ConnectionError("intentional offline fallback transport failure")
        raise AssertionError("Offline smoke tried an unexpected or already cached HTTP request")

    def chrome(context, method, url, **kwargs):
        if args.phase == "tertiary" and url == RECOVERY:
            return response()
        raise AssertionError("Offline smoke tried an unexpected Chrome request")

    with (
        patch.object(official_access, "request", side_effect=http),
        patch.object(transport.Context, "_chrome", chrome),
        patch.object(proxy_pool.ProxyPool, "next_proxy", side_effect=proxy_pool.ProxyUnavailable("offline smoke")),
        patch.object(official_access, "guard_browser", side_effect=AssertionError("Offline smoke cannot navigate an exchange")),
    ):
        for key, url in (("first", FIRST), ("recovery", RECOVERY)):
            actual = store.get("SHFE", day, url, key=key)
            if actual != BODY:
                raise ValueError("Offline fixture response changed")
    return {"offline_smoke": True, "files": 2}


def verify(args, session, result):
    before = branch.read(args.repo)
    if before != (session["parent"], session["manifest"], session["original_state"]):
        raise ValueError("Production state changed during offline smoke")
    ledger = json.loads((args.work_dir / "transport.json").read_text())
    first = ledger["requests"][transport.request_key("GET", FIRST)]["attempts"]
    recovered = ledger["requests"][transport.request_key("GET", RECOVERY)]["attempts"]
    if len(first) != 1 or len(recovered) != 3:
        raise ValueError("Offline cross-runner request budget was not preserved")
    if any(entry.get("client") not in transport.CLIENTS for entry in recovered):
        raise ValueError("Offline workflow recorded an unknown transport client")
    if len({(entry.get("runner"), entry.get("client")) for entry in recovered}) != len(recovered):
        raise ValueError("Offline workflow repeated a (runner, client) transport attempt")
    primary_runner = session.get("primary_runner")
    backup_runner = session.get("backup_runner")
    if primary_runner and recovered[0].get("runner") != primary_runner:
        raise ValueError("Offline primary attempt did not match primary runner")
    if backup_runner and recovered[1].get("runner") != backup_runner:
        raise ValueError("Offline backup attempt did not match backup runner")
    if recovered[-1]["runner"] != session["tertiary_runner"]:
        raise ValueError("Offline recovery did not reach the third runner")
    if not result.get("offline_smoke") or result.get("files") != 2:
        raise ValueError("Incomplete offline runner handoff")
    return {"offline_smoke": True, "ok": True, "actual_exchange_requests": 0,
            "cached_file_attempts": len(first), "recovered_file_attempts": len(recovered),
            "recovered_clients": [entry["client"] for entry in recovered],
            "production_state_unchanged": True}
