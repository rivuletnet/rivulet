"""Offline tests for the Tsubasa capability ledger and daily report."""

from contextlib import redirect_stderr, redirect_stdout
import io
import json
import unittest
from unittest.mock import patch

import tsubasa_capabilities as cap
import upstream

SPEC = """# The tsubasa wire protocol, version 2

Version 2 defines these capabilities:

| bit | name | meaning |
|---|---|---|
| 0 | alpha | first |
| 1, 2; 9 to 11 | retired | old |
| 32 | beta | second |

### 3.4 No common version

Some other rule.
"""
UNTRUSTED = "[click](https://invalid.example) <!-- @someone --> ::warning::"


class Capabilities(unittest.TestCase):
    def test_reviewed_ledger(self):
        base, coverage = cap.load()
        source = upstream.ROOT / "crates/protocols/tsubasa/src"
        for path in {p for item in coverage.values() for p in item["evidence"]}:
            self.assertTrue((source / path).is_file(), path)
        bits = cap.expanded(base["definitions"])
        self.assertEqual(set(bits), set(range(33)) - {30})
        offered = {int(bit) for bit, row in coverage.items() if row["status"] == "按条件声明"}
        self.assertEqual(offered, {0, 3, 5, 7, 8, 15, 18, 20, 25})
        for bit in ("4", "19", "31"):
            self.assertEqual(coverage[bit]["status"], "未实现")

    def test_ledger_requires_complete_unambiguous_coverage(self):
        original = upstream.read(cap.LEDGER)
        for broken in [
            original.replace('"coverage":', '"coverage": {}, "coverage":'),
            original.replace('"25": {', '"30": {'),
            original.replace('"status": "未实现"', '"status": "已支持"'),
            original.replace('"evidence":', '"missing":'),
            original.replace("Knocks", UNTRUSTED),
        ]:
            with self.subTest(), patch.object(upstream, "read", return_value=broken), \
                    patch.object(upstream, "fetch") as fetch, redirect_stdout(io.StringIO()) as out:
                self.assertEqual(cap.main([]), 1)
                self.assertNotIn(UNTRUSTED, out.getvalue())
                fetch.assert_not_called()

    def test_table_boundaries_ranges_and_unique_bits(self):
        for broken in [
            "", SPEC + SPEC, SPEC + cap.HEADER, SPEC.split("###")[0],
            SPEC.replace("Version 2", "Version 3"),
            SPEC.replace("|---|", "|--|"),
            SPEC.replace("| 0 | alpha | first |", "broken"),
            SPEC.replace("alpha", ""),
            SPEC.replace("second", "split | cell"),
            SPEC.replace("| 32", "\n| 32"),
            SPEC.replace("9 to 11", "11 to 9"),
            SPEC.replace("9 to 11", "2-11"),
            *[SPEC.replace("| 32", f"| {bit}") for bit in ("0", "10", "1, 1", "-1", "64", "２")],
            SPEC.replace(SPEC[SPEC.index("| 0"):SPEC.index("\n\n###")], ""),
        ]:
            with self.subTest(broken=broken), self.assertRaises(ValueError):
                cap.parse(broken)

    def run_report(self, *responses):
        baseline = {"tag": "v314.72", **cap.parse(SPEC)}
        with patch.object(cap, "load", return_value=(baseline, {})), \
                patch.object(upstream, "fetch", side_effect=responses) as fetch, \
                redirect_stdout(io.StringIO()) as out:
            status = cap.main([])
        self.assertEqual([call.args[0] for call in fetch.call_args_list],
                         [f"{cap.RAW}/{ref}/PROTOCOL.md" for ref in ("v314.72", "main", "HEAD")])
        self.assertNotIn(UNTRUSTED, out.getvalue())
        return status, out.getvalue()

    def test_exact_match_and_snapshot(self):
        status, report = self.run_report(SPEC, SPEC, SPEC)
        self.assertEqual(status, 0)
        self.assertEqual(report.count("与基线一致"), 3)
        with patch.object(upstream, "fetch", return_value=SPEC), redirect_stdout(io.StringIO()) as out:
            self.assertEqual(cap.main(["--snapshot", "v315.01"]), 0)
        snapshot = json.loads(out.getvalue())
        self.assertEqual(snapshot["tag"], "v315.01")
        self.assertEqual(set(cap.expanded(snapshot["definitions"])), {0, 1, 2, 9, 10, 11, 32})
        self.assertNotIn("alpha", out.getvalue())

    def test_added_removed_reused_and_changed_bits(self):
        changed = SPEC.replace("alpha", UNTRUSTED).replace("second", "changed")
        changed = changed.replace("1, 2; 9 to 11", "1, 9").replace(
            "| 32", "| 10 | reuse | new |\n| 63 | next | new |\n| 32")
        status, report = self.run_report(SPEC, changed, SPEC)
        self.assertEqual(status, 2)
        self.assertIn("新增 bit 63", report)
        self.assertIn("移除 bit 2, 11", report)
        self.assertIn("名称或定义改变 bit 0, 10, 32", report)
        self.assertIn("协议版本未变", report)

    def test_body_drift_in_pinned_tag_and_new_wire_version(self):
        status, report = self.run_report(SPEC + UNTRUSTED, SPEC, SPEC)
        self.assertEqual(status, 2)
        self.assertIn("协议版本未变，规范指纹改变", report)
        self.assertNotIn("名称或定义改变", report)
        status, report = self.run_report(SPEC, SPEC, SPEC.replace("ersion 2", "ersion 3"))
        self.assertEqual(status, 2)
        self.assertIn("协议版本 2 → 3", report)

    def test_failure_overrides_review_and_keeps_other_results(self):
        status, report = self.run_report(TimeoutError(UNTRUSTED), UNTRUSTED, SPEC + "edit")
        self.assertEqual(status, 1)
        for label in ("请求失败", "解析失败", "需审阅"):
            self.assertIn(label, report)

    def test_ref_is_not_an_arbitrary_url_or_branch(self):
        with patch.object(upstream, "fetch") as fetch, redirect_stderr(io.StringIO()):
            for tag in ("HEAD", "../main", "v2.1?query", "v2.1\n"):
                self.assertEqual(cap.main(["--snapshot", tag]), 1)
            fetch.assert_not_called()


if __name__ == "__main__":
    unittest.main()
