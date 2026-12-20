#!/usr/bin/env python3
"""Read-only live GFEX Chrome fallback diagnostic; never publishes data."""

import argparse
import json
import logging
import os
import sys

from collect_settle_params import run_gfex_online_diagnostic


def diagnostic_failure(report):
    """Return an accurate failure message, or None when the diagnostic succeeded.

    Success requires the top-level form path to have actually run (it records
    ``top_level_form_status`` whatever triggered it: ``diagnostic_forced``,
    ``real_http_5xx``, ``non_json_response`` or a failed request context) and the
    resulting body to be valid official JSON.
    """
    form_status = report.get("top_level_form_status")
    if form_status is None:
        return "The diagnostic did not enter the top-level form path"
    if form_status != 200:
        return f"GFEX top-level form returned non-200 HTTP {form_status}"
    if report.get("result") != "valid_official_json":
        return "GFEX top-level form did not return valid official JSON"
    return None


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
    failure = diagnostic_failure(report)
    if failure:
        raise SystemExit(failure)


if __name__ == "__main__":
    main()
