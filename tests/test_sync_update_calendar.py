import hashlib
import json
import os
import sys
import tempfile
import unittest
from datetime import date, datetime
from pathlib import Path
from unittest.mock import patch
from zoneinfo import ZoneInfo

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import incremental_inputs  # noqa: E402
import sync_update_calendar as sync_cal  # noqa: E402
import update_schedule  # noqa: E402

CHINA = ZoneInfo("Asia/Shanghai")

SHFE_2026_BODY = """
<!doctype html><html><body>
<div class="main_content"><div class="main_detail"><div class="detail_content">
<div class="article_title" id="no_article_empty">  2026年休市安排  </div>
<div class="article_title" id="article_empty" style="display: none;"> 休市安排 </div>
<div class="article_content_item"><div class="TRS_Editor">
<div>一、元旦：1月1日（星期四）至1月3日（星期六）休市，1月5日（星期一）起照常开市。1月4日（星期日）为周末休市。2025年12月31日（星期三）晚上不进行夜盘交易。&nbsp;</div>
<div>二、春节：2月15日（星期日）至2月23日（星期一）休市，2月24日（星期二）起照常开市。2月14日（星期六）、2月28日（星期六）为周末休市。2月13日（星期五）晚上不进行夜盘交易。&nbsp;</div>
<div>三、清明节：4月4日（星期六）至4月6日（星期一）休市，4月7日（星期二）起照常开市。4月3日（星期五）晚上不进行夜盘交易。&nbsp;</div>
<div>四、劳动节：5月1日（星期五）至5月5日（星期二）休市，5月6日（星期三）起照常开市。5月9日（星期六）为周末休市。4月30日（星期四）晚上不进行夜盘交易。&nbsp;</div>
<div>五、端午节：6月19日（星期五）至6月21日（星期日）休市，6月22日（星期一）起照常开市。6月18日（星期四）晚上不进行夜盘交易。&nbsp;</div>
<div>六、中秋节：9月25日（星期五）至9月27日（星期日）休市，9月28日（星期一）起照常开市。9月24日（星期四）晚上不进行夜盘交易。&nbsp;</div>
<div>七、国庆节：10月1日（星期四）至10月7日（星期三）休市，10月8日（星期四）起照常开市。9月20日（星期日）、10月10日（星期六）为周末休市。9月30日（星期三）晚上不进行夜盘交易。&nbsp;</div>
</div></div>
</div></div></div>
<div class="m_content_detail"><div class="m_content_tt">2026年休市安排</div></div>
</body></html>
""".encode("utf-8")

SHFE_2027_SYNTHETIC_BODY = """
<!doctype html><html><body>
<div class="article_title" id="no_article_empty">2027年休市安排</div>
<div class="article_content_item"><div class="TRS_Editor">
<div>一、元旦：1月1日至3日休市，1月4日（星期一）起照常开市。2026年12月31日（星期四）晚上不进行夜盘交易。</div>
<div>二、春节：2月5日（星期五）至2月13日（星期六）休市，2月15日（星期一）起照常开市。1月31日（星期日）、2月14日（星期日）为周末休市。2月4日（星期四）晚上不进行夜盘交易。</div>
<div>三、清明节：4月3日（星期六）至4月5日（星期一）休市，4月6日（星期二）起照常开市。4月2日（星期五）晚上不进行夜盘交易。</div>
<div>四、劳动节：5月1日（星期六）至5月5日（星期三）休市，5月6日（星期四）起照常开市。5月8日（星期六）为周末休市。4月30日（星期五）晚上不进行夜盘交易。</div>
<div>五、端午节：6月9日（星期三）休市，6月10日（星期四）起照常开市。6月8日（星期二）晚上不进行夜盘交易。</div>
<div>六、中秋节：9月15日（星期三）休市，9月16日（星期四）起照常开市。9月14日（星期二）晚上不进行夜盘交易。</div>
<div>七、国庆节：10月1日（星期五）至10月7日（星期四）休市，10月8日（星期五）起照常开市。9月26日（星期日）、10月9日（星期六）为周末休市。9月30日（星期四）晚上不进行夜盘交易。</div>
</div></div>
</body></html>
""".encode("utf-8")

EXPECTED_2027_CLOSED = [
    "2027-01-01",
    "2027-02-05",
    "2027-02-08",
    "2027-02-09",
    "2027-02-10",
    "2027-02-11",
    "2027-02-12",
    "2027-04-05",
    "2027-05-03",
    "2027-05-04",
    "2027-05-05",
    "2027-06-09",
    "2027-09-15",
    "2027-10-01",
    "2027-10-04",
    "2027-10-05",
    "2027-10-06",
    "2027-10-07",
]


def _make_cffex_xml(year, month, holidays):
    docs = [f"<doc><pubdate>{year:04d}-{month:02d}-15</pubdate><title><![CDATA[IF2701上市]]></title></doc>"]
    for day, title in holidays:
        docs.append(f"<doc><pubdate>{day}</pubdate><title><![CDATA[{title}]]></title></doc>")
    return f'<?xml version="1.0" encoding="UTF-8"?><docs>{"".join(docs)}</docs>'.encode("utf-8")


def _cffex_year_payloads(year, closed_weekdays):
    by_month = {m: [] for m in range(1, 13)}
    for iso in closed_weekdays:
        m = int(iso[5:7])
        title = "休市" if iso.endswith("01-01") else "假日休市"
        by_month[m].append((iso, title))
    # Include a weekend holiday and adjacent-year event to verify filtering.
    by_month[1].append((f"{year:04d}-01-02", "假日休市"))
    by_month[1].append((f"{year - 1:04d}-12-31", "假日休市"))
    return {
        sync_cal.CFFEX_MONTH_URL.format(year=year, month=m): _make_cffex_xml(year, m, by_month[m])
        for m in range(1, 13)
    }


def _fake_response(status_code=200, content=b"", content_type="application/xml"):
    return type(
        "Response",
        (),
        {
            "status_code": status_code,
            "content": content,
            "headers": {"Content-Type": content_type},
        },
    )()


def _base_2026_calendar():
    checked_in = json.loads((ROOT / "config/update-calendar.json").read_text(encoding="utf-8"))
    return {"schema": checked_in["schema"], "years": {"2026": checked_in["years"]["2026"]}}


class SyncUpdateCalendarTests(unittest.TestCase):
    def test_checked_in_calendar_passes_schema_validation(self):
        calendar = json.loads((ROOT / "config/update-calendar.json").read_text(encoding="utf-8"))
        sync_cal.validate_calendar(calendar)

    def test_parse_cffex_month_xml_filters_and_fails_closed(self):
        body = _make_cffex_xml(
            2027,
            1,
            [
                ("2027-01-01", "休市"),
                ("2027-01-02", "假日休市"),  # Saturday -> ignored
                ("2026-12-31", "假日休市"),  # Prior year -> ignored
            ],
        )
        self.assertEqual(sync_cal.parse_cffex_month_xml(2027, 1, body), {"2027-01-01"})

        missing_month = _make_cffex_xml(2027, 2, []).replace(b"2027-02-15", b"2027-01-31")
        with self.assertRaisesRegex(ValueError, "does not cover 2027-02"):
            sync_cal.parse_cffex_month_xml(2027, 2, missing_month)

        with self.assertRaisesRegex(ValueError, "XML root"):
            sync_cal.parse_cffex_month_xml(2027, 1, b"<notdocs/>")

        unknown_title = _make_cffex_xml(2027, 6, [("2027-06-09", "端午节暂停交易")])
        with self.assertRaisesRegex(ValueError, "Unrecognized CFFEX calendar holiday title"):
            sync_cal.parse_cffex_month_xml(2027, 6, unknown_title)

    def test_detects_cffex_unpublished_404_and_html_error_page(self):
        self.assertTrue(sync_cal.is_cffex_not_published(404, "text/html", b""))
        html_404 = b'<!DOCTYPE html><html><body><a class="blue_404">error</a></body></html>'
        self.assertTrue(sync_cal.is_cffex_not_published(200, "text/html; charset=gb2312", html_404))
        self.assertTrue(sync_cal.is_cffex_not_published(200, "", html_404))
        valid_xml = b'<?xml version="1.0" encoding="UTF-8"?><docs></docs>'
        self.assertFalse(sync_cal.is_cffex_not_published(200, "application/xml", valid_xml))

    def test_fetch_cffex_year_fast_fails_and_rejects_stub_xmls(self):
        calls = []

        def unpublished(method, url, **kwargs):
            calls.append(url)
            return _fake_response(200, b"<!DOCTYPE html><html><a class='blue_404'></a></html>", "text/html")

        with patch("official_access.request", side_effect=unpublished):
            with self.assertRaises(sync_cal.CalendarNotPublished):
                sync_cal.fetch_cffex_year(2027)
        self.assertEqual(len(calls), 1)

        stub_payloads = _cffex_year_payloads(2027, ["2027-01-01"])
        with patch(
            "official_access.request",
            side_effect=lambda method, url, **kwargs: _fake_response(200, stub_payloads[url]),
        ):
            with self.assertRaisesRegex(sync_cal.CalendarNotPublished, "only 1 closed weekdays"):
                sync_cal.fetch_cffex_year(2027)

    def test_parse_shfe_holiday_html_2026_verbatim_and_2027_synthetic(self):
        checked_in = json.loads((ROOT / "config/update-calendar.json").read_text(encoding="utf-8"))
        title_2026, closed_2026 = sync_cal.parse_shfe_holiday_html(2026, SHFE_2026_BODY)
        self.assertEqual(title_2026, "2026年休市安排")
        self.assertEqual(closed_2026, checked_in["years"]["2026"]["closed_weekdays"])

        title_2027, closed_2027 = sync_cal.parse_shfe_holiday_html(2027, SHFE_2027_SYNTHETIC_BODY)
        self.assertEqual(title_2027, "2027年休市安排")
        self.assertEqual(closed_2027, EXPECTED_2027_CLOSED)

        with self.assertRaises(sync_cal.CalendarNotPublished):
            sync_cal.parse_shfe_holiday_html(2027, SHFE_2026_BODY)

        overlap_body = SHFE_2027_SYNTHETIC_BODY.replace(
            "1月4日（星期一）起照常开市".encode("utf-8"),
            "1月1日（星期五）起照常开市".encode("utf-8"),
        )
        with self.assertRaisesRegex(ValueError, "reopen date overlapped"):
            sync_cal.parse_shfe_holiday_html(2027, overlap_body)

        bad_clause = SHFE_2027_SYNTHETIC_BODY.replace(
            "6月9日（星期三）休市".encode("utf-8"),
            "端午节另行通知休市".encode("utf-8"),
        )
        with self.assertRaisesRegex(ValueError, "Unparseable SHFE closure"):
            sync_cal.parse_shfe_holiday_html(2027, bad_clause)

    def test_cross_year_shfe_range_keeps_only_target_year_weekdays(self):
        cross_year = SHFE_2027_SYNTHETIC_BODY.replace(
            "1月1日至3日休市".encode("utf-8"),
            "2026年12月31日至2027年1月3日休市".encode("utf-8"),
        )
        _, closed = sync_cal.parse_shfe_holiday_html(2027, cross_year)
        self.assertEqual(closed, EXPECTED_2027_CLOSED)

    def test_sync_calendar_updates_atomically_on_dual_exchange_match(self):
        cffex_map = _cffex_year_payloads(2027, EXPECTED_2027_CLOSED)
        seen_deadlines = []

        def fake_request(method, url, **kwargs):
            seen_deadlines.append(os.environ.get("FUTURE_META_ACCESS_DEADLINE"))
            if url == sync_cal.SHFE_HOLIDAY_URL:
                return _fake_response(200, SHFE_2027_SYNTHETIC_BODY, "text/html")
            return _fake_response(200, cffex_map[url], "application/xml")

        with tempfile.TemporaryDirectory() as tmp:
            cal_path = Path(tmp) / "update-calendar.json"
            original = _base_2026_calendar()
            cal_path.write_text(json.dumps(original, indent=2) + "\n", encoding="utf-8")

            with patch("official_access.request", side_effect=fake_request):
                result, code = sync_cal.sync_calendar(
                    cal_path, now=datetime(2026, 12, 17, 18, 40, tzinfo=CHINA)
                )

            self.assertEqual(code, 0)
            self.assertTrue(result["updated"])
            self.assertEqual(result["year"], 2027)
            self.assertEqual(result["closed_weekdays"], EXPECTED_2027_CLOSED)
            self.assertEqual(len(seen_deadlines), 13)
            self.assertEqual(set(seen_deadlines), {"2026-12-17T19:10:00+08:00"})
            self.assertIsNone(os.environ.get("FUTURE_META_ACCESS_DEADLINE"))

            updated = json.loads(cal_path.read_text(encoding="utf-8"))
            sync_cal.validate_calendar(updated)
            self.assertEqual(updated["years"]["2026"], original["years"]["2026"])
            self.assertEqual(updated["years"]["2027"]["closed_weekdays"], EXPECTED_2027_CLOSED)
            self.assertEqual(len(updated["years"]["2027"]["sources"]), 12)
            self.assertEqual(
                updated["years"]["2027"]["verification_sources"],
                [
                    {
                        "exchange": "SHFE",
                        "canonical_url": sync_cal.SHFE_HOLIDAY_URL,
                        "title": "2027年休市安排",
                        "sha256": hashlib.sha256(SHFE_2027_SYNTHETIC_BODY).hexdigest(),
                    }
                ],
            )
            self.assertFalse(update_schedule.trading_day(date(2027, 1, 1), updated))
            self.assertTrue(update_schedule.trading_day(date(2027, 2, 4), updated))
            self.assertFalse(update_schedule.trading_day(date(2027, 2, 5), updated))
            self.assertEqual(
                incremental_inputs.trading_dates("2026-12-31", "2027-01-05", calendar_path=cal_path),
                ["2026-12-31", "2027-01-04", "2027-01-05"],
            )

            with patch("official_access.request", side_effect=AssertionError("no network")):
                again, code2 = sync_cal.sync_calendar(
                    cal_path, year=2027, now=datetime(2026, 12, 19, 10, 0, tzinfo=CHINA)
                )
            self.assertEqual((code2, again["status"], again["updated"]), (0, "already_present", False))

    def test_mismatch_between_cffex_and_shfe_fails_without_writing(self):
        cffex_map = _cffex_year_payloads(2027, EXPECTED_2027_CLOSED + ["2027-02-04"])

        def fake_request(method, url, **kwargs):
            if url == sync_cal.SHFE_HOLIDAY_URL:
                return _fake_response(200, SHFE_2027_SYNTHETIC_BODY, "text/html")
            return _fake_response(200, cffex_map[url], "application/xml")

        with tempfile.TemporaryDirectory() as tmp:
            cal_path = Path(tmp) / "update-calendar.json"
            original_text = json.dumps(_base_2026_calendar(), indent=2) + "\n"
            cal_path.write_text(original_text, encoding="utf-8")

            with patch("official_access.request", side_effect=fake_request):
                with self.assertRaisesRegex(ValueError, "differ for 2027"):
                    sync_cal.sync_calendar(
                        cal_path, now=datetime(2026, 12, 17, 18, 40, tzinfo=CHINA)
                    )
            self.assertEqual(cal_path.read_text(encoding="utf-8"), original_text)

    def test_access_window_deadline_and_rollover_edge_cases(self):
        seen_deadlines = []

        def fake_404(method, url, **kwargs):
            seen_deadlines.append(os.environ.get("FUTURE_META_ACCESS_DEADLINE"))
            return _fake_response(404, b"", "text/html")

        with tempfile.TemporaryDirectory() as tmp:
            cal_path = Path(tmp) / "update-calendar.json"
            cal_path.write_text(json.dumps(_base_2026_calendar(), indent=2) + "\n", encoding="utf-8")

            with patch("official_access.request", side_effect=AssertionError("no network")):
                check_res, check_code = sync_cal.sync_calendar(
                    cal_path, check_needed=True, now=datetime(2026, 12, 13, 18, 40, tzinfo=CHINA)
                )
                self.assertEqual((check_code, check_res["status"], check_res["needed"]), (0, "needed", True))

            with patch("official_access.request", side_effect=fake_404):
                weekend_res, weekend_code = sync_cal.sync_calendar(
                    cal_path, now=datetime(2026, 12, 13, 18, 40, tzinfo=CHINA)
                )
                self.assertEqual((weekend_code, weekend_res["status"]), (0, "not_yet_published"))
                self.assertEqual(seen_deadlines[-1], "2026-12-13T19:10:00+08:00")

                past_outside_res, past_outside_code = sync_cal.sync_calendar(
                    cal_path, now=datetime(2026, 12, 26, 18, 40, tzinfo=CHINA)
                )
                self.assertEqual((past_outside_code, past_outside_res["status"]), (1, "missing_past_deadline"))
                self.assertEqual(seen_deadlines[-1], "2026-12-26T19:10:00+08:00")

                before_dl, code_before = sync_cal.sync_calendar(
                    cal_path, now=datetime(2026, 12, 21, 18, 40, tzinfo=CHINA)
                )
                self.assertEqual((code_before, before_dl["status"]), (0, "not_yet_published"))

                on_dl, code_on = sync_cal.sync_calendar(
                    cal_path, now=datetime(2026, 12, 28, 18, 40, tzinfo=CHINA)
                )
                self.assertEqual((code_on, on_dl["status"]), (1, "missing_past_deadline"))

                dec31_res, dec31_code = sync_cal.sync_calendar(
                    cal_path, now=datetime(2026, 12, 31, 18, 40, tzinfo=CHINA)
                )
                self.assertEqual((dec31_code, dec31_res["status"]), (1, "missing_past_deadline"))

                jan4_res, jan4_code = sync_cal.sync_calendar(
                    cal_path, now=datetime(2027, 1, 4, 8, 5, tzinfo=CHINA)
                )
                self.assertEqual((jan4_code, jan4_res["status"]), (1, "missing_past_deadline"))

    def test_sync_calendar_workflow_security_and_isolation(self):
        workflow = (ROOT / ".github/workflows/sync-calendar.yml").read_text(encoding="utf-8")
        for expected in (
            "persist-credentials: false",
            "cancel-in-progress: false",
            "contents: write",
            "calendar_branch.py materialize",
            "--check-needed",
            "steps.check.outputs.needed == 'true'",
            "steps.sync.outputs.updated == 'true'",
            "FUTURE_META_CALENDAR_PATH: data/calendar-sync/update-calendar.json",
            "calendar_branch.py commit",
            "--parent \"$PARENT_SHA\"",
        ):
            self.assertIn(expected, workflow)

        for removed in ("pull-requests: write", "gh pr create", "--force-with-lease="):
            self.assertNotIn(removed, workflow)

        materialize_idx = workflow.index("calendar_branch.py materialize")
        check_idx = workflow.index("--check-needed")
        pip_idx = workflow.index("pip install --require-hashes -r requirements/calendar.txt")
        self.assertLess(materialize_idx, check_idx)
        self.assertLess(check_idx, pip_idx)

        ci_workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        update_workflow = (ROOT / ".github/workflows/update-fee-data.yml").read_text(encoding="utf-8")
        self.assertNotIn("sync_update_calendar.py", ci_workflow)
        self.assertNotIn("sync_update_calendar.py", update_workflow)


if __name__ == "__main__":
    unittest.main()
