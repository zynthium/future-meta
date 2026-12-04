"""Synthetic official document fixtures exercise parsing, not live site coverage."""

import copy
import hashlib
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from new_product_rules import parse_bundle


CONTRACT = '''<table>
<tr><td>交易品种</td><td>测试品种</td></tr>
<tr><td>交易代码</td><td>AA</td></tr>
<tr><td>交易单位</td><td>1吨/手</td></tr>
<tr><td>报价单位</td><td>元（人民币）/吨</td></tr>
<tr><td>最小变动价位</td><td>20元/吨</td></tr>
<tr><td>合约月份</td><td>1-12月</td></tr>
<tr><td>最后交易日</td><td>合约月份的第10个交易日</td></tr>
</table>'''.encode()
LAUNCH = '''<article>测试品种期货合约自2026年11月26日（星期四）起上市交易。
首批上市交易合约为AA2706、AA2707。</article>'''.encode()


class NewProductRulesTests(unittest.TestCase):
    def setUp(self):
        self.args = dict(
            exchange="GFEX", product="aa",
            contract_url="https://www.gfex.com.cn/contract.html", contract_body=CONTRACT,
            launch_url="https://www.gfex.com.cn/launch.html", launch_body=LAUNCH,
            observed="2026-11-26",
        )

    def test_same_validated_interface_accepts_six_exchange_identities(self):
        for exchange, domain in [
            ("SHFE", "shfe.com.cn"), ("INE", "ine.cn"), ("GFEX", "gfex.com.cn"),
            ("DCE", "dce.com.cn"), ("CZCE", "czce.com.cn"), ("CFFEX", "cffex.com.cn"),
        ]:
            with self.subTest(exchange=exchange):
                args = dict(self.args, exchange=exchange,
                            product="AA" if exchange in ("CZCE", "CFFEX") else "aa",
                            contract_url=f"https://www.{domain}/contract.html",
                            launch_url=f"https://www.{domain}/launch.html")
                if exchange == "CZCE":
                    args["launch_body"] = LAUNCH.replace(b"2706", b"706").replace(b"2707", b"707")
                result = parse_bundle(**args)
                self.assertEqual((result["lot_size"], result["tick_size"]), (1.0, 20.0))
                self.assertEqual(result["launch_date"], "2026-11-26")
                self.assertEqual(len(result["launch_symbols"]), 2)
                self.assertEqual(result["expiry_rule"], {"kind": "nth_trading_day", "ordinal": 10})
                self.assertEqual(result["sources"][0]["sha256"], hashlib.sha256(CONTRACT).hexdigest())

    def test_observation_date_never_becomes_launch_date(self):
        result = parse_bundle(**dict(self.args, observed="2026-12-03"))
        self.assertEqual(result["launch_date"], "2026-11-26")
        with self.assertRaisesRegex(ValueError, "after observation"):
            parse_bundle(**dict(self.args, observed="2026-11-25"))

    def test_source_must_belong_to_requested_exchange(self):
        for url in ["https://finance.sina.com.cn/spec", "https://www.dce.com.cn/spec",
                    "https://gfex.com.cn.attacker.example/spec", "https://user@gfex.com.cn/spec"]:
            with self.subTest(url=url), self.assertRaisesRegex(ValueError, "its exchange"):
                parse_bundle(**dict(self.args, contract_url=url))

    def test_options_or_script_cannot_supply_futures_launch(self):
        for body in [
            LAUNCH.replace("期货合约自".encode(), "期权合约自".encode()),
            b"<script>" + LAUNCH + b"</script>",
            LAUNCH.replace(b"AA2706", b"AA2706-C-100"),
        ]:
            with self.subTest(body=body), self.assertRaises(ValueError):
                parse_bundle(**dict(self.args, launch_body=body))

    def test_launch_weekday_must_match_calendar_date(self):
        with self.assertRaisesRegex(ValueError, "weekday/date mismatch"):
            parse_bundle(**dict(self.args, launch_body=LAUNCH.replace(
                "星期四".encode(), "星期五".encode()
            )))

    def test_ambiguous_or_missing_dates_fail(self):
        for body in [LAUNCH.replace(b"2026", b""),
                     LAUNCH + LAUNCH.replace(b"26", b"27")]:
            with self.subTest(body=body), self.assertRaises(ValueError):
                parse_bundle(**dict(self.args, launch_body=body))

    def test_multiplier_tick_units_code_and_lifecycle_must_be_explicit(self):
        for old, new in [
            (b"AA", b"BB"), ("1吨/手".encode(), "1张/手".encode()),
            (b"20", b"0"), (b"20", b"20/50"),
            ("合约月份的第10个交易日".encode(), "交易所另行通知".encode()),
        ]:
            with self.subTest(new=new), self.assertRaises(ValueError):
                parse_bundle(**dict(self.args, contract_body=CONTRACT.replace(old, new)))

    def test_conflicting_contract_tables_fail_without_mutation(self):
        original = copy.deepcopy(self.args)
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            parse_bundle(**dict(self.args, contract_body=CONTRACT + CONTRACT.replace(b"20", b"50")))
        self.assertEqual(self.args, original)

    def test_repeated_contract_tables_ignore_only_fully_empty_layout_cells(self):
        padded = CONTRACT.replace(b'</table>', b'<tr><td> </td><td>\t</td></tr></table>')
        result = parse_bundle(**dict(self.args, contract_body=padded + CONTRACT))
        self.assertEqual((result['lot_size'], result['tick_size']), (1, 20))
        scoped = CONTRACT.replace(b'</table>', '<tr><td></td><td>仅适用于指定合约</td></tr></table>'.encode())
        with self.assertRaisesRegex(ValueError, 'ambiguous'):
            parse_bundle(**dict(self.args, contract_body=scoped + CONTRACT))

    def test_explicit_quote_denominators_and_exact_metric_conversion(self):
        from new_product_rules import specification_values
        cases = [
            ("元/500千克", "5吨/手", "1元/500千克", (10, 1)),
            ("元/克", "1000克/手", "0.05元/克", (1000, 0.05)),
            ("元/张", "10张/手", "0.5元/张", (10, 0.5)),
            ("点", "每点人民币300元", "0.2点", (300, 0.2)),
            ("百元净价报价", "面值为200万元人民币的国债", "0.002元", (20000, 0.002)),
        ]
        for quote, lot, tick, expected in cases:
            with self.subTest(quote=quote):
                self.assertEqual(specification_values(dict(报价单位=quote, 交易单位=lot, 最小变动价位=tick)), expected)

    def test_lifecycle_profiles_require_explicit_closed_day_adjustment(self):
        from new_product_rules import lifecycle_rule
        from new_product_admission import expiry_date
        rules = {"lifecycle_calendars": {"2027": {"closed_weekdays": []}}}
        for text, expected in [
            ("合约月份的15日(遇国家法定节假日顺延)", "2027-08-16"),
            ("合约到期月份的第三个星期五(遇国家法定节假日顺延)", "2027-08-20"),
            ("合约月份倒数第4个交易日", "2027-08-26"),
        ]:
            with self.subTest(text=text):
                bundle = dict(exchange="GFEX", expiry_rule=lifecycle_rule(text))
                self.assertEqual(expiry_date(rules, bundle, "aa2708", "2026-11-26")[0], expected)
        bundle["expiry_rule"] = lifecycle_rule("合约月份的15日")
        with self.assertRaisesRegex(ValueError, "without adjustment"):
            expiry_date(rules, bundle, "aa2708", "2026-11-26")
