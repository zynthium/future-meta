#!/usr/bin/env python3
"""Read-only live GFEX proxy fallback probe; never publishes data."""

import argparse
import datetime
import json
import os
import time

from collect_settle_params import GFEX_SETTLEMENT_URL, USER_AGENT, require_gfex_settlement
import official_access
import proxy_pool


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--date", required=True, help="GFEX trade date (YYYY-MM-DD)")
    args = parser.parse_args()
    datetime.date.fromisoformat(args.date)

    report = {
        "trade_date": args.date,
        "runner": os.environ.get("RUNNER_LABEL", "local"),
        "mode": "read_only_proxy_probe",
    }
    started = time.monotonic()
    try:
        proxy = proxy_pool.select_proxy(budget_seconds=proxy_pool.SELECTION_BUDGET_SECONDS)
        report["proxy_selected"] = True
    except proxy_pool.ProxyUnavailable as error:
        report.update(result="proxy_unavailable", error_type=type(error).__name__)
        report["elapsed_seconds"] = round(time.monotonic() - started, 2)
        print(json.dumps(report, ensure_ascii=False, sort_keys=True))
        raise SystemExit(1) from None

    try:
        response = official_access.request(
            "POST",
            GFEX_SETTLEMENT_URL,
            client="curl_cffi",
            proxy=proxy,
            headers={"User-Agent": USER_AGENT},
            data={"trade_date": args.date.replace("-", ""), "variety": ""},
            timeout=30,
        )
        report["http_status"] = response.status_code
        report["content_type"] = response.headers.get("Content-Type", "").split(";")[0]
        report["server"] = response.headers.get("Server", "")
        report["bytes"] = len(response.content)
        if response.status_code != 200:
            report.update(result="http_error")
        else:
            try:
                require_gfex_settlement(args.date)(response.content)
                records = json.loads(response.content).get("data", [])
                report.update(result="valid_official_json", records=len(records))
            except Exception as error:
                report.update(result="invalid_official_response", error_type=type(error).__name__)
    except Exception as error:
        report.update(result="request_failed", error_type=type(error).__name__)

    report["elapsed_seconds"] = round(time.monotonic() - started, 2)
    print(json.dumps(report, ensure_ascii=False, sort_keys=True))
    if report.get("result") != "valid_official_json":
        raise SystemExit(1)


if __name__ == "__main__":
    main()
