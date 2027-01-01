"""Offline tests for the upstream report."""

from contextlib import redirect_stdout
import io
import json
import os
import unittest
from unittest.mock import patch

import upstream as up


class Inventory(unittest.TestCase):
    def test_real_sources(self):
        # Exercise the actual readers in the workflow's sparse checkout.
        checks, packages = up.inventory()
        by_name = {c.name: c for c in checks}
        pins = json.loads(up.read("tools/conformance/naive-upstream.json"))
        self.assertEqual(by_name["klzgrad/naiveproxy"].pin, pins["tag"])
        self.assertEqual(by_name["NaiveProxy · BoringSSL"].pin, pins["boringssl"])
        for name in ("quinn-proto", "boring-sys", "rustls"):
            check = by_name[name]
            self.assertEqual(check.scope, up.TLS)
            self.assertIn((name, check.pin), packages["crates.io"])
        self.assertNotIn("rivulet-cli", {name for name, _ in packages["crates.io"]})
        self.assertEqual(by_name["proptest"].scope, up.TEST)
        self.assertEqual(by_name["panel · vite"].url, by_name["docs · vite"].url)
        self.assertIn(("vite", by_name["docs · vite"].pin), packages["npm"])
        self.assertEqual(set(packages), {"crates.io", "npm", "NuGet", "Maven", "PyPI"})

    def test_daily_check_keeps_all_advisory_queries(self):
        full, packages = up.inventory()
        daily, daily_packages = up.inventory(critical_only=True)
        self.assertEqual(daily_packages, packages)
        self.assertLess(len(daily), len(full))
        self.assertEqual({c.scope for c in daily}, {up.TLS, up.PROTOCOL})
        self.assertTrue({"quinn-proto", "boring-sys", "AFK-in-RL/tsubasa"} <= {c.name for c in daily})

    def test_shared_tsubasa_pin_and_separate_wire_version(self):
        original = up.read

        def read(path):
            if path == "tools/ruler/src/tsubasa.rs":
                return original(path).replace(up.constant(original(path), "VERSION"), "123.04")
            return original(path)

        with patch.object(up, "read", read):
            checks = {c.name: c for c in up.protocols()}
        for repo in ("AFK-in-RL/tsubasa", "AFK-in-RL/yamabiko"):
            self.assertEqual(checks[repo].pin, "v123.04")
        self.assertEqual(checks["Tsubasa · 协议版本"].parse("# The tsubasa wire protocol, version 3"), "3")
        self.assertEqual(checks["TUIC · 协议版本"].parse("## Version\n\n`0x0a`"), "10")

    def test_latest_stable_excludes_yanked_and_preview(self):
        data = "\n".join(json.dumps({"vers": v, "yanked": y}) for v, y in [
            ("0.9.1", False), ("0.10.1+metadata", False), ("0.11.0", True), ("1.0.0-rc.1", False)])
        self.assertEqual(up.crate_version(data), "0.10.1+metadata")
        with self.assertRaises(ValueError):
            up.stable(["1.0.0-beta"])


class Report(unittest.TestCase):
    def test_failed_sources_do_not_hide_other_results(self):
        checks = [up.github(up.PROTOCOL, "a/b", "v1.1"),
                  up.github(up.TEST, "a/b", "v1.2"),
                  up.github(up.BUILD, "a/c", "v1.0"),
                  up.github(up.BUILD, "a/d", "v1.0")]

        def fetch(url):
            if url == checks[2].url:
                raise TimeoutError()
            if url == checks[3].url:
                return json.dumps({"tag_name": "v1.0\n| injected |"})
            return json.dumps({"tag_name": "v1.2"})

        with patch.object(up, "fetch", side_effect=fetch) as call, redirect_stdout(io.StringIO()) as output:
            self.assertEqual(up.report(checks, {}), 1)
        self.assertEqual(call.call_count, 3)
        text = output.getvalue()
        for expected in ("重大差异 1", "一致 1", "失败 2", "请求失败", "检查失败", "跳过",
                         "https://github.com/a/b/releases/latest"):
            self.assertIn(expected, text)
        self.assertNotIn("injected", text)

    def test_advisory_batches_are_ordered_and_fail_closed(self):
        versions = [("demo", "1.0.0"), ("demo", "2.0.0")]
        good = {"results": [{}, {"vulns": [{"id": "TEST-42"}]}]}
        with patch.object(up, "fetch", return_value=json.dumps(good)) as call:
            hits = up.advisories("npm", versions)
        self.assertIn("demo 2.0.0", hits[0])
        self.assertIn("https://osv.dev/vulnerability/TEST-42", hits[0])
        self.assertEqual(call.call_args.args[1]["queries"][0]["version"], "1.0.0")
        for results in [[{}], [{}, {"next_page_token": "more"}], [{}, {"error": "invalid"}]]:
            with patch.object(up, "fetch", return_value=json.dumps({"results": results})):
                with self.assertRaises(ValueError):
                    up.advisories("npm", versions)
        with patch.object(up, "fetch", side_effect=TimeoutError), redirect_stdout(io.StringIO()) as output:
            self.assertEqual(up.report([], {"npm": versions}), 1)
        self.assertNotIn("命中 0", output.getvalue())

    def test_token_is_not_forwarded_to_registries_or_redirects(self):
        with patch.dict(os.environ, GITHUB_TOKEN="dummy"), patch.object(up, "urlopen") as send:
            send.return_value.__enter__.return_value.read.return_value = b"{}"
            up.fetch(up.GITHUB + "a/b/releases/latest")
            github = send.call_args.args[0]
            self.assertEqual(github.get_header("Authorization"), "Bearer dummy")
            self.assertNotIn("Authorization", github.headers)
            up.fetch(up.OSV, {"queries": []})
            self.assertFalse(send.call_args.args[0].has_header("Authorization"))


if __name__ == "__main__":
    unittest.main()
