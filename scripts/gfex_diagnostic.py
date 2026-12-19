#!/usr/bin/env python3
"""Read-only live GFEX Chrome fallback diagnostic; never publishes data."""

import argparse
import json
import logging
import os
import sys

from collect_settle_params import run_gfex_online_diagnostic


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--date", required=True, help="GFEX trade date (YYYY-MM-DD)")
    args = parser.parse_args()

    logging.basicConfig(level=logging.INFO, format="%(asctime)s [%(levelname)s] %(message)s")
    report = {"trade_date": args.date, "runner": os.environ.get("RUNNER_LABEL", "local"),
              "mode": "read_only_forced_form_fallback"}
    try:
        result = run_gfex_online_diagnostic(args.date, force_form_fallback=True)
        report.update(result)
    except Exception as error:
        report.update(result="request_failed", error_type=type(error).__name__)
        print(json.dumps(report, ensure_ascii=False, sort_keys=True))
        raise SystemExit(1) from None

    print(json.dumps(report, ensure_ascii=False, sort_keys=True))
    if report.get("fallback_trigger") != "diagnostic_forced":
        raise SystemExit("The diagnostic did not enter the forced top-level form path")
    if report.get("top_level_form_status") not in (200, None):
        raise SystemExit("GFEX top-level form returned a non-200 HTTP response")
    if report.get("top_level_form_status") is None and report.get("result") != "valid_official_json":
        raise SystemExit("GFEX top-level form did not return valid official JSON")


if __name__ == "__main__":
    main()
