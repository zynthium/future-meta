import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import collect_settle_params as collector


class Historical20162017SupportTests(unittest.TestCase):
    def test_2016_approved_calendar_returns_244_trading_days(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = collector.RawStore(Path(tmp), Path(tmp), offline=True)
            days = collector.trading_days("2016-01-01", "2016-12-31", store)
        self.assertEqual(len(days), 244)
        self.assertEqual(days[0], "2016-01-04")
        self.assertEqual(days[-1], "2016-12-30")
        for holiday in ("2016-01-01", "2016-02-08", "2016-04-04", "2016-05-02", "2016-06-09", "2016-09-15", "2016-10-03"):
            self.assertNotIn(holiday, days)

    def test_fetch_czce_gbk_split_margins_and_legacy_close_today_rules(self):
        # Verify 2017-06-22 legacy GBK table (all 16 products) reconciles 16/16
        # against the 2017-06-23 official numeric table.
        legacy_table = "\n".join([
            "\t\t郑州商品交易所期货结算参数表(2017-06-22)",
            "合约代码|当日结算价|是否单边市|连续单边市天数|买交易保证金率(%)|卖交易保证金率(%)|交易手续费|交割手续费|平今手续费减半",
            "CF707|15,060.00|N|0|10.00|12.00|6.00|160.00|N",
            "FG707|1,355.00|N|0|10.00|10.00|3.00|20.00|N",
            "JR707|3,335.00|N|0|10.00|10.00|3.00|20.00|N",
            "LR707|2,837.00|N|0|10.00|10.00|3.00|20.00|N",
            "MA707|2,333.00|N|0|10.00|10.00|2.00|10.00|N",
            "OI707|6,272.00|N|0|10.00|10.00|2.50|10.00|Y",
            "PM707|2,338.00|N|0|10.00|10.00|5.00|50.00|N",
            "RI707|2,625.00|N|0|10.00|10.00|2.50|20.00|N",
            "RM707|2,288.00|N|0|10.00|10.00|2.00|10.00|N",
            "RS707|5,102.00|N|0|20.00|20.00|2.00|10.00|N",
            "SF707|5,946.00|N|0|10.00|10.00|3.00|35.00|Y",
            "SM707|6,600.00|N|0|10.00|10.00|3.00|35.00|N",
            "SR707|6,447.00|N|0|10.00|10.00|3.00|10.00|Y",
            "TA707|4,746.00|N|0|10.00|10.00|3.00|10.00|Y",
            "WH707|2,511.00|N|0|10.00|10.00|2.50|20.00|Y",
            "ZC707|604.80|N|0|10.00|10.00|6.00|20,000.00|N",
        ]).encode("gbk")

        with tempfile.TemporaryDirectory() as tmp:
            store = collector.RawStore(Path(tmp), Path(tmp), offline=True)
            url = "https://www.czce.com.cn/cn/DFSStaticFiles/Future/2017/20170622/FutureDataClearParams.txt"
            store.save("CZCE", "2017-06-22", url, legacy_table)
            records = collector.validate_records(
                collector.fetch_czce("2017-06-22", store), "CZCE", "2017-06-22", futures_only=True
            )

        by_var = {r["variety"]: r for r in records}
        # Split buy/sell margins preserved accurately.
        self.assertEqual(by_var["CF"]["buy_margin_percent"], 10.0)
        self.assertEqual(by_var["CF"]["sell_margin_percent"], 12.0)

        # Exact 16/16 match against official 2017-06-23 numeric close-today table.
        expected_2017_06_23 = {
            "CF": 6.0, "FG": 24.0, "JR": 3.0, "LR": 3.0,
            "MA": 6.0, "OI": 0.0, "PM": 5.0, "RI": 2.5,
            "RM": 3.0, "RS": 2.0, "SF": 0.0, "SM": 6.0,
            "SR": 0.0, "TA": 0.0, "WH": 0.0, "ZC": 15.0,
        }
        self.assertEqual(
            {k: v["close_today_fee"] for k, v in by_var.items()},
            expected_2017_06_23,
        )

    def test_fetch_czce_surcharge_transitions_for_zc_fg_rm(self):
        def parse_one(day: str, row: str) -> dict:
            body = (
                f"\t郑州商品交易所期货结算参数表({day})\n"
                "合约代码|当日结算价|是否单边市|连续单边市天数|买交易保证金率(%)|卖交易保证金率(%)|交易手续费|交割手续费|平今手续费减半\n"
                f"{row}\n"
            ).encode("gbk")
            with tempfile.TemporaryDirectory() as tmp:
                store = collector.RawStore(Path(tmp), Path(tmp), offline=True)
                url = f"https://www.czce.com.cn/cn/DFSStaticFiles/Future/{day[:4]}/{day.replace('-', '')}/FutureDataClearParams.txt"
                store.save("CZCE", day, url, body)
                return collector.fetch_czce(day, store)[0]

        self.assertEqual(parse_one("2016-10-26", "ZC701|500|N|0|6|6|6.00|20000|N")["close_today_fee"], 6.0)
        self.assertEqual(parse_one("2016-10-27", "ZC701|500|N|0|6|6|6.00|20000|N")["close_today_fee"], 12.0)
        self.assertEqual(parse_one("2016-11-01", "ZC701|500|N|0|6|6|6.00|20000|N")["close_today_fee"], 24.0)
        self.assertEqual(parse_one("2016-11-09", "ZC701|500|N|0|6|6|6.00|20000|N")["close_today_fee"], 30.0)
        self.assertEqual(parse_one("2017-02-23", "ZC705|500|N|0|8|8|6.00|20000|N")["close_today_fee"], 30.0)
        self.assertEqual(parse_one("2017-02-24", "ZC705|500|N|0|8|8|6.00|20000|N")["close_today_fee"], 15.0)
        self.assertEqual(parse_one("2017-03-20", "RM705|2398|N|0|6|6|3.00|10|N")["close_today_fee"], 6.0)
        self.assertEqual(parse_one("2017-03-21", "RM705|2407|N|0|6|6|2.00|10|N")["close_today_fee"], 3.0)

    def test_fetch_czce_rejects_legacy_flag_on_or_after_2017_06_23_and_gbk_on_2018(self):
        legacy_on_2017_06_23 = (
            "\t郑州商品交易所期货结算参数表(2017-06-23)\n"
            "合约代码|当日结算价|是否单边市|连续单边市天数|买交易保证金率(%)|卖交易保证金率(%)|交易手续费|交割手续费|平今手续费减半\n"
            "CF707|15010|N|0|10|10|6.00|160|N\n"
        ).encode("utf-8-sig")
        gbk_on_2018 = (
            "\t郑州商品交易所期货结算参数表(2018-01-02)\n"
            "合约代码|当日结算价|是否单边市|连续单边市天数|买交易保证金率(%)|卖交易保证金率(%)|交易手续费|交割手续费|平今仓手续费\n"
            "CF805|15010|N|0|7|7|4.30|20|0.00\n"
        ).encode("gbk")
        with tempfile.TemporaryDirectory() as tmp:
            store = collector.RawStore(Path(tmp), Path(tmp), offline=True)
            store.save(
                "CZCE", "2017-06-23",
                "https://www.czce.com.cn/cn/DFSStaticFiles/Future/2017/20170623/FutureDataClearParams.txt",
                legacy_on_2017_06_23,
            )
            with self.assertRaises(ValueError):
                collector.fetch_czce("2017-06-23", store)

            store.save(
                "CZCE", "2018-01-02",
                "https://www.czce.com.cn/cn/DFSStaticFiles/Future/2018/20180102/FutureDataClearParams.txt",
                gbk_on_2018,
            )
            with self.assertRaises(UnicodeDecodeError):
                collector.fetch_czce("2018-01-02", store)


if __name__ == "__main__":
    unittest.main()
