import contextlib
import io
import json
import sys
from pathlib import Path
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
import gfex_diagnostic
import gfex_proxy_diagnostic
import proxy_pool


def run_main(module, argv_date="2026-12-18"):
    """Run ``module.main()``; return (exit code/message, parsed printed report)."""
    stdout = io.StringIO()
    code = 0
    with patch.object(sys, "argv", [module.__name__, "--date", argv_date]), \
            contextlib.redirect_stdout(stdout):
        try:
            module.main()
        except SystemExit as exit_info:
            code = exit_info.code
    lines = [line for line in stdout.getvalue().splitlines() if line.startswith("{")]
    return code, json.loads(lines[0]) if lines else None


class GfexDiagnosticExitTests(unittest.TestCase):
    def run_with(self, result=None, error=None):
        mock = Mock(side_effect=error) if error else Mock(return_value=result)
        with patch.object(gfex_diagnostic, "run_gfex_online_diagnostic", mock):
            code, report = run_main(gfex_diagnostic)
        mock.assert_called_once_with("2026-12-18", force_form_fallback=True)
        return code, report

    def test_real_http_5xx_then_valid_form_json_succeeds(self):
        code, report = self.run_with({
            "request_context_status": 522,
            "fallback_trigger": "real_http_5xx",
            "top_level_form_status": 200,
            "result": "valid_official_json",
            "records": 10,
        })
        self.assertEqual(code, 0)
        self.assertEqual(report["fallback_trigger"], "real_http_5xx")

    def test_diagnostic_forced_then_valid_form_json_succeeds(self):
        code, report = self.run_with({
            "request_context_status": 200,
            "fallback_trigger": "diagnostic_forced",
            "top_level_form_status": 200,
            "result": "valid_official_json",
        })
        self.assertEqual(code, 0)
        self.assertEqual(report["mode"], "read_only_forced_form_fallback")

    def test_request_context_exception_without_trigger_still_succeeds_if_form_valid(self):
        code, _ = self.run_with({"top_level_form_status": 200, "result": "valid_official_json"})
        self.assertEqual(code, 0)

    def test_form_200_with_invalid_official_response_fails(self):
        code, report = self.run_with({
            "fallback_trigger": "diagnostic_forced",
            "top_level_form_status": 200,
            "result": "invalid_official_response",
        })
        self.assertIsInstance(code, str)
        self.assertIn("valid official JSON", code)
        self.assertEqual(report["result"], "invalid_official_response")

    def test_form_non_200_fails_with_status_message(self):
        code, _ = self.run_with({
            "fallback_trigger": "real_http_5xx",
            "top_level_form_status": 522,
            "result": "request_failed",
        })
        self.assertIsInstance(code, str)
        self.assertIn("non-200", code)
        self.assertIn("522", code)

    def test_form_path_not_entered_fails_even_with_valid_result(self):
        for report in (
            {"fallback_trigger": "diagnostic_forced", "result": "valid_official_json"},
            {"fallback_trigger": "not_used", "result": "valid_official_json"},
            {"result": "request_failed"},
        ):
            code, _ = self.run_with(dict(report))
            self.assertIsInstance(code, str)
            self.assertIn("did not enter", code)

    def test_exception_prints_report_and_fails(self):
        code, report = self.run_with(error=RuntimeError("boom"))
        self.assertEqual(code, 1)
        self.assertEqual(report["result"], "request_failed")
        self.assertEqual(report["error_type"], "RuntimeError")

    def test_report_is_printed_before_failure(self):
        code, report = self.run_with({"fallback_trigger": "diagnostic_forced"})
        self.assertIsInstance(code, str)
        self.assertEqual(report["trade_date"], "2026-12-18")


class GfexProxyDiagnosticExitTests(unittest.TestCase):
    @staticmethod
    def response(status=200, body=b"{}"):
        return Mock(status_code=status, headers={"Content-Type": "application/json; charset=utf-8",
                                                 "Server": "edgeone"}, content=body)

    def run_with(self, response=None, request_error=None, proxy_error=None, validator_error=None):
        select = Mock(side_effect=proxy_error) if proxy_error else Mock(return_value="http://127.0.0.1:1")
        request = Mock(side_effect=request_error) if request_error else Mock(return_value=response)
        validator = Mock(side_effect=validator_error) if validator_error else Mock()
        with patch.object(gfex_proxy_diagnostic.proxy_pool, "select_proxy", select), \
                patch.object(gfex_proxy_diagnostic.official_access, "request", request), \
                patch.object(gfex_proxy_diagnostic, "require_gfex_settlement",
                             Mock(return_value=validator)):
            return run_main(gfex_proxy_diagnostic)

    def test_valid_official_json_succeeds_without_leaking_proxy(self):
        body = json.dumps({"data": [{"a": 1}, {"a": 2}]}).encode()
        code, report = self.run_with(self.response(body=body))
        self.assertEqual(code, 0)
        self.assertEqual(report["result"], "valid_official_json")
        self.assertEqual(report["records"], 2)
        self.assertNotIn("127.0.0.1", json.dumps(report))

    def test_non_200_fails(self):
        code, report = self.run_with(self.response(status=522))
        self.assertEqual(code, 1)
        self.assertEqual(report["result"], "http_error")

    def test_invalid_official_body_fails(self):
        code, report = self.run_with(self.response(), validator_error=ValueError("bad"))
        self.assertEqual(code, 1)
        self.assertEqual(report["result"], "invalid_official_response")

    def test_request_exception_fails(self):
        code, report = self.run_with(request_error=ConnectionError("down"))
        self.assertEqual(code, 1)
        self.assertEqual(report["result"], "request_failed")

    def test_proxy_unavailable_fails_before_any_request(self):
        code, report = self.run_with(proxy_error=proxy_pool.ProxyUnavailable("none"))
        self.assertEqual(code, 1)
        self.assertEqual(report["result"], "proxy_unavailable")


if __name__ == "__main__":
    unittest.main()
