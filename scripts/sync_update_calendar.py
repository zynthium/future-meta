#!/usr/bin/env python3
"""Sync next year's verified exchange holiday calendar from CFFEX and SHFE."""

import argparse
import copy
import hashlib
from html.parser import HTMLParser
import json
import os
from pathlib import Path
import re
import sys
import tempfile
from datetime import date, datetime, time, timedelta

ROOT = Path(__file__).resolve().parents[1]
CALENDAR = ROOT / "config/update-calendar.json"
SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import update_schedule  # noqa: E402

CFFEX_MONTH_URL = "http://www.cffex.com.cn/sj/jyrl/{year:04d}{month:02d}/index_6782.xml"
SHFE_HOLIDAY_URL = "https://www.shfe.com.cn/services/calenderandholidays/holiday/"
USER_AGENT = "Mozilla/5.0 (compatible; future-meta-calendar-sync)"
MIN_CLOSED_WEEKDAYS = 10
DEFAULT_DEADLINE_ALERT_DAY = 26

_SHA256_RE = re.compile(r"^[a-f0-9]{64}$")
_YEAR_RE = re.compile(r"^\d{4}$")
_SECTION_HEADING_RE = re.compile(r"^[一二三四五六七八九十]+、")
_PAREN = r"(?:[（(][^）)]*[）)])?"
_DATE_ITEM = rf"(?:\d{{4}}年)?\d{{1,2}}月\d{{1,2}}日{_PAREN}"
_SHFE_RANGE_RE = re.compile(
    rf"(?:(?P<sy>\d{{4}})年)?(?P<sm>\d{{1,2}})月(?P<sd>\d{{1,2}})日{_PAREN}"
    rf"\s*至\s*"
    rf"(?:(?P<ey>\d{{4}})年)?(?:(?P<em>\d{{1,2}})月)?(?P<ed>\d{{1,2}})日{_PAREN}"
    rf"\s*(?:为节假日)?休市"
)
_SHFE_SINGLE_GROUP_RE = re.compile(
    rf"(?P<dates>{_DATE_ITEM}(?:\s*[、和]\s*{_DATE_ITEM})*)\s*(?:为节假日)?休市"
)
_SHFE_DATE_RE = re.compile(r"(?:(?P<y>\d{4})年)?(?P<m>\d{1,2})月(?P<d>\d{1,2})日")
_SHFE_REOPEN_RE = re.compile(
    rf"(?:(?P<y>\d{{4}})年)?(?P<m>\d{{1,2}})月(?P<d>\d{{1,2}})日{_PAREN}\s*起照常开市"
)


class CalendarNotPublished(RuntimeError):
    """Raised when official exchange holiday data for the target year is not published yet."""


class _ShfeHolidayParser(HTMLParser):
    """Extract the desktop title and first holiday content block from SHFE HTML."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self._title_depth = 0
        self._title_parts = []
        self.title = None
        self._content_depth = 0
        self._content_done = False
        self._content_parts = []

    def handle_starttag(self, tag, attrs):
        attr_map = dict(attrs)
        classes = set((attr_map.get("class") or "").split())
        if tag == "div":
            if self._title_depth > 0:
                self._title_depth += 1
            elif self.title is None and attr_map.get("id") == "no_article_empty":
                self._title_depth = 1

            if self._content_depth > 0:
                self._content_depth += 1
                self._content_parts.append("\n")
            elif not self._content_done and "article_content_item" in classes:
                self._content_depth = 1
        elif self._content_depth > 0 and tag in ("p", "br", "li", "tr"):
            self._content_parts.append("\n")

    def handle_endtag(self, tag):
        if tag == "div":
            if self._title_depth > 0:
                self._title_depth -= 1
                if self._title_depth == 0:
                    self.title = "".join(self._title_parts)
            if self._content_depth > 0:
                self._content_depth -= 1
                self._content_parts.append("\n")
                if self._content_depth == 0:
                    self._content_done = True
        elif self._content_depth > 0 and tag in ("p", "li", "tr"):
            self._content_parts.append("\n")

    def handle_data(self, data):
        if self._title_depth > 0:
            self._title_parts.append(data)
        if self._content_depth > 0:
            self._content_parts.append(data)

    @property
    def content_text(self):
        return "".join(self._content_parts) if self._content_done else None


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


def select_target_year(calendar, now=None, explicit_year=None):
    """Choose the next missing year unless an explicit target year is requested."""
    now_cn = update_schedule.china_time(now)
    if explicit_year is not None:
        if not isinstance(explicit_year, int) or isinstance(explicit_year, bool) or not 2000 <= explicit_year <= 2100:
            raise ValueError(f"Invalid target calendar year: {explicit_year!r}")
        return explicit_year
    return now_cn.year if str(now_cn.year) not in calendar["years"] else now_cn.year + 1


def access_gate(now, calendar, target_year):
    """Check the official exchange window, handling year-boundary rollover safely."""
    now_cn = update_schedule.china_time(now)
    try:
        return update_schedule.decide(now_cn, calendar=calendar)
    except ValueError:
        day = now_cn.date()
        evening = time(18, 30) <= now_cn.time() < time(20)
        morning = time(8) <= now_cn.time() < time(8, 20)
        if day.weekday() >= 5:
            return {"should_update": False, "slot": None, "reason": "weekend", "evaluated_at": now_cn.isoformat()}
        if not evening and not morning:
            return {
                "should_update": False,
                "slot": None,
                "reason": "outside_access_window",
                "evaluated_at": now_cn.isoformat(),
            }
        if str(day.year) in calendar["years"]:
            if not update_schedule.trading_day(day, calendar):
                return {
                    "should_update": False,
                    "slot": None,
                    "reason": "exchange_holiday",
                    "evaluated_at": now_cn.isoformat(),
                }
            if evening and update_schedule.weekday_neighbor(day, 1).year == target_year:
                return {
                    "should_update": True,
                    "slot": "evening",
                    "reason": "session_due",
                    "evaluated_at": now_cn.isoformat(),
                }
            raise
        return {
            "should_update": True,
            "slot": "evening" if evening else "holiday_morning",
            "reason": "session_due",
            "evaluated_at": now_cn.isoformat(),
        }


def is_cffex_not_published(status_code, content_type, body):
    """Detect CFFEX unpublished-month 404 responses (including 200 HTML error pages)."""
    if status_code == 404:
        return True
    if status_code != 200:
        return False
    ctype = (content_type or "").lower()
    stripped = body.lstrip().lower()
    return (
        "html" in ctype
        or stripped.startswith((b"<!doctype html", b"<html"))
        or b"a.blue_404" in body
    )


def parse_cffex_month_xml(year, month, body):
    """Parse one monthly CFFEX jyrl XML and return closed weekdays belonging to `year`."""
    import xml.etree.ElementTree as ET

    root = ET.fromstring(body)
    if root.tag != "docs":
        raise ValueError(f"Invalid official CFFEX calendar XML root for {year:04d}-{month:02d}")
    events = [
        ((doc.findtext("pubdate") or "").strip(), (doc.findtext("title") or "").strip())
        for doc in root.findall("doc")
    ]
    prefix = f"{year:04d}-{month:02d}-"
    if not any(day.startswith(prefix) for day, _ in events):
        raise ValueError(f"Official CFFEX calendar does not cover {year:04d}-{month:02d}")

    closed = set()
    for day, title in events:
        if title in ("假日休市", "休市") or title.endswith("休市"):
            parsed = date.fromisoformat(day)
            if parsed.year == year and parsed.weekday() < 5:
                closed.add(parsed.isoformat())
        elif any(word in title for word in ("休市", "节", "假")):
            raise ValueError(f"Unrecognized CFFEX calendar holiday title: {title!r}")
    return closed


def _extract_shfe_sections(text):
    lines = [
        line.strip()
        for line in text.replace("\xa0", " ").replace("\u3000", " ").splitlines()
        if line.strip()
    ]
    sections = []
    current = None
    stopped = False
    for line in lines:
        if _SECTION_HEADING_RE.match(line):
            if current is not None:
                sections.append(current)
            current = line
            stopped = False
        elif current is not None and not stopped:
            if line.startswith(("特此公告", "上海期货交易所", "附件")):
                stopped = True
            else:
                current += "\n" + line
    if current is not None:
        sections.append(current)
    if not sections:
        sections = [
            line
            for line in lines
            if "休市" in line and not line.startswith(("特此公告", "上海期货交易所", "附件"))
        ]
    return sections


def _resolve_shfe_range(year, match):
    sy_raw, sm_raw, sd_raw = match.group("sy"), match.group("sm"), match.group("sd")
    ey_raw, em_raw, ed_raw = match.group("ey"), match.group("em"), match.group("ed")
    sm, sd = int(sm_raw), int(sd_raw)
    em = int(em_raw) if em_raw else sm
    ed = int(ed_raw)

    if sy_raw and ey_raw:
        sy, ey = int(sy_raw), int(ey_raw)
    elif sy_raw:
        sy = int(sy_raw)
        ey = sy + 1 if em < sm else sy
    elif ey_raw:
        ey = int(ey_raw)
        sy = ey - 1 if sm > em else ey
    else:
        ey = year
        sy = year - 1 if sm == 12 and em == 1 else year

    start = date(sy, sm, sd)
    end = date(ey, em, ed)
    if start > end or (end - start).days > 20:
        raise ValueError(f"Invalid SHFE holiday date range: {match.group(0)!r}")
    days = []
    cur = start
    while cur <= end:
        days.append(cur)
        cur += timedelta(days=1)
    return days


def parse_shfe_holiday_html(year, body):
    """Parse SHFE holiday notice HTML for `year` and return (title, sorted_closed_weekdays)."""
    try:
        html = body.decode("utf-8", errors="strict")
    except UnicodeDecodeError as exc:
        raise ValueError("Invalid UTF-8 in SHFE holiday page") from exc

    parser = _ShfeHolidayParser()
    parser.feed(html)
    parser.close()

    if parser.title is None or parser.content_text is None:
        raise ValueError("Unexpected SHFE holiday page structure")
    title = " ".join(parser.title.split())
    expected_title = f"{year}年休市安排"
    if title != expected_title:
        raise CalendarNotPublished(
            f"SHFE holiday schedule for {year} not yet published (latest: {title!r})"
        )

    sections = _extract_shfe_sections(parser.content_text)
    if len(sections) < 5:
        raise ValueError(f"Expected at least 5 SHFE holiday sections, found {len(sections)}")

    closed_weekdays = set()
    reopen_dates = set()
    for section in sections:
        for match in _SHFE_REOPEN_RE.finditer(section):
            ry = int(match.group("y")) if match.group("y") else year
            reopen_dates.add(date(ry, int(match.group("m")), int(match.group("d"))).isoformat())

        section_parsed = []
        closure_sentences = 0
        for raw_sentence in re.split(r"[。\n]+", section):
            sentence = re.sub(r"[^，,;；]*不进行夜盘交易", "", raw_sentence)
            sentence = re.sub(r"[^，,;；]*为周末休市", "", sentence).strip()
            if "休市" not in sentence:
                continue
            closure_sentences += 1
            sentence_dates = []

            def _consume_range(m):
                parsed = _resolve_shfe_range(year, m)
                sentence_dates.extend(parsed)
                return " "

            remainder = _SHFE_RANGE_RE.sub(_consume_range, sentence)
            for group_match in _SHFE_SINGLE_GROUP_RE.finditer(remainder):
                for date_match in _SHFE_DATE_RE.finditer(group_match.group("dates")):
                    dy = int(date_match.group("y")) if date_match.group("y") else year
                    sentence_dates.append(
                        date(dy, int(date_match.group("m")), int(date_match.group("d")))
                    )
            if not sentence_dates:
                raise ValueError(f"Unparseable SHFE closure sentence: {raw_sentence!r}")
            section_parsed.extend(sentence_dates)

        if closure_sentences == 0 or not section_parsed:
            raise ValueError(f"SHFE holiday section missing closure dates: {section!r}")
        for d in section_parsed:
            if d.year == year and d.weekday() < 5:
                closed_weekdays.add(d.isoformat())

    overlap = closed_weekdays & reopen_dates
    if overlap:
        raise ValueError(f"SHFE reopen date overlapped closed weekdays: {sorted(overlap)}")
    if len(closed_weekdays) < MIN_CLOSED_WEEKDAYS:
        raise ValueError(
            f"SHFE holiday schedule for {year} yielded only {len(closed_weekdays)} closed weekdays"
        )
    return title, sorted(closed_weekdays)


def fetch_cffex_year(year):
    """Fetch and parse all 12 monthly CFFEX calendar XMLs for `year`."""
    import official_access

    closed = set()
    sources = []
    with official_access.restrict_domains(("cffex.com.cn",)):
        for month in range(1, 13):
            url = CFFEX_MONTH_URL.format(year=year, month=month)
            response = official_access.request(
                "GET", url, headers={"User-Agent": USER_AGENT}, timeout=15
            )
            if is_cffex_not_published(
                response.status_code, response.headers.get("Content-Type"), response.content
            ):
                raise CalendarNotPublished(
                    f"CFFEX calendar not yet published for {year:04d}-{month:02d}"
                )
            if response.status_code != 200:
                raise RuntimeError(f"Official CFFEX calendar HTTP {response.status_code}: {url}")
            closed.update(parse_cffex_month_xml(year, month, response.content))
            sources.append(
                {
                    "month": f"{year:04d}-{month:02d}",
                    "canonical_url": url,
                    "sha256": hashlib.sha256(response.content).hexdigest(),
                }
            )
    if len(closed) < MIN_CLOSED_WEEKDAYS:
        raise CalendarNotPublished(
            f"CFFEX {year} calendar XMLs have only {len(closed)} closed weekdays; "
            "holiday schedule not yet populated"
        )
    return sorted(closed), sources


def fetch_shfe_year(year):
    """Fetch and parse SHFE's official annual holiday schedule page for `year`."""
    import official_access

    with official_access.restrict_domains(("shfe.com.cn",)):
        response = official_access.request(
            "GET", SHFE_HOLIDAY_URL, headers={"User-Agent": USER_AGENT}, timeout=15
        )
        if response.status_code != 200:
            raise RuntimeError(
                f"Official SHFE holiday page HTTP {response.status_code}: {SHFE_HOLIDAY_URL}"
            )
        title, closed_weekdays = parse_shfe_holiday_html(year, response.content)
        source = {
            "exchange": "SHFE",
            "canonical_url": SHFE_HOLIDAY_URL,
            "title": title,
            "sha256": hashlib.sha256(response.content).hexdigest(),
        }
        return title, closed_weekdays, source


def _atomic_write_json(path, payload):
    path.parent.mkdir(parents=True, exist_ok=True)
    rendered = json.dumps(payload, ensure_ascii=False, indent=2) + "\n"
    with tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", dir=path.parent, prefix=f".{path.name}.", delete=False
    ) as handle:
        handle.write(rendered)
        temp_path = Path(handle.name)
    os.replace(temp_path, path)


def sync_calendar(
    calendar_path=CALENDAR,
    *,
    year=None,
    now=None,
    check_needed=False,
    dry_run=False,
    deadline_alert_day=DEFAULT_DEADLINE_ALERT_DAY,
):
    """Check or sync the next missing year's verified exchange holiday calendar."""
    calendar_path = Path(calendar_path)
    calendar = json.loads(calendar_path.read_text(encoding="utf-8"))
    validate_calendar(calendar)

    now_cn = update_schedule.china_time(now)
    target_year = select_target_year(calendar, now_cn, explicit_year=year)
    already = str(target_year) in calendar["years"]

    if check_needed:
        return (
            {
                "status": "already_present" if already else "needed",
                "needed": not already,
                "year": target_year,
                "updated": False,
            },
            0,
        )

    if already:
        return (
            {
                "status": "already_present",
                "needed": False,
                "year": target_year,
                "updated": False,
            },
            0,
        )

    past_deadline = now_cn.date() >= date(target_year - 1, 12, deadline_alert_day)
    gate = access_gate(now_cn, calendar, target_year)
    if not gate["should_update"]:
        status = "missing_past_deadline" if past_deadline else "skipped"
        return (
            {
                "status": status,
                "needed": True,
                "year": target_year,
                "reason": gate["reason"],
                "updated": False,
            },
            1 if past_deadline else 0,
        )

    prior_deadline = os.environ.get("FUTURE_META_ACCESS_DEADLINE")
    os.environ["FUTURE_META_ACCESS_DEADLINE"] = update_schedule.access_deadline(gate)
    try:
        try:
            cffex_closed, cffex_sources = fetch_cffex_year(target_year)
            shfe_title, shfe_closed, shfe_source = fetch_shfe_year(target_year)
        except CalendarNotPublished as exc:
            status = "missing_past_deadline" if past_deadline else "not_yet_published"
            return (
                {
                    "status": status,
                    "needed": True,
                    "year": target_year,
                    "updated": False,
                    "detail": str(exc),
                },
                1 if past_deadline else 0,
            )
    finally:
        if prior_deadline is None:
            os.environ.pop("FUTURE_META_ACCESS_DEADLINE", None)
        else:
            os.environ["FUTURE_META_ACCESS_DEADLINE"] = prior_deadline

    if cffex_closed != shfe_closed:
        cffex_only = sorted(set(cffex_closed) - set(shfe_closed))
        shfe_only = sorted(set(shfe_closed) - set(cffex_closed))
        raise ValueError(
            f"CFFEX and SHFE holiday schedules differ for {target_year}: "
            f"cffex_only={cffex_only}, shfe_only={shfe_only}"
        )

    updated = copy.deepcopy(calendar)
    updated_years = dict(updated["years"])
    updated_years[str(target_year)] = {
        "closed_weekdays": cffex_closed,
        "sources": cffex_sources,
        "verification_sources": [shfe_source],
    }
    updated["years"] = {k: updated_years[k] for k in sorted(updated_years, key=int)}
    validate_calendar(updated)

    if not dry_run:
        _atomic_write_json(calendar_path, updated)

    return (
        {
            "status": "updated",
            "needed": False,
            "year": target_year,
            "updated": True,
            "closed_weekdays_count": len(cffex_closed),
            "closed_weekdays": cffex_closed,
            "shfe_title": shfe_title,
            "shfe_sha256": shfe_source["sha256"],
            "cffex_sources": cffex_sources,
        },
        0,
    )


def _emit_github_output(github_output, result):
    if not github_output:
        return
    with Path(github_output).open("a", encoding="utf-8") as handle:
        for key in ("needed", "updated", "year", "status"):
            if key in result:
                val = result[key]
                formatted = str(val).lower() if isinstance(val, bool) else str(val)
                handle.write(f"{key}={formatted}\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--calendar", type=Path, default=CALENDAR)
    parser.add_argument("--year", type=int)
    parser.add_argument(
        "--at",
        type=datetime.fromisoformat,
        help="Offline/explicit evaluation timestamp with timezone",
    )
    parser.add_argument("--check-needed", action="store_true")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--deadline-alert-day", type=int, default=DEFAULT_DEADLINE_ALERT_DAY)
    parser.add_argument("--github-output", type=Path)
    args = parser.parse_args()

    result, exit_code = sync_calendar(
        args.calendar,
        year=args.year,
        now=args.at,
        check_needed=args.check_needed,
        dry_run=args.dry_run,
        deadline_alert_day=args.deadline_alert_day,
    )
    _emit_github_output(args.github_output, result)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    if exit_code:
        print(
            f"::error::Calendar sync failed ({result['status']}) for year {result['year']}",
            file=sys.stderr,
        )
        raise SystemExit(exit_code)


if __name__ == "__main__":
    main()
