"""Offline tests for the upstream report."""

from contextlib import redirect_stdout
import gzip
from http.client import HTTPResponse
import io
import json
import os
import unittest
from unittest.mock import Mock, patch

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

    def test_tsubasa_benchmark_is_independent_of_server_review_and_wire_version(self):
        original = up.read

        def read(path):
            if path == "tools/ruler/src/tsubasa.rs":
                return original(path).replace(up.constant(original(path), "VERSION"), "999.04")
            return original(path)

        with patch.object(up, "read", read), patch.object(up, "YAMABIKO_REVIEWED", "v123.05"):
            checks = {c.name: c for c in up.protocols()}
        self.assertEqual(checks["AFK-in-RL/tsubasa"].pin, "v" + up.tsubasa_verified())
        self.assertEqual(checks["AFK-in-RL/yamabiko"].pin, "v123.05")
        for repo in ("AFK-in-RL/tsubasa", "AFK-in-RL/yamabiko"):
            self.assertIn("v999.04", checks[repo].note)
            self.assertEqual(checks[repo].url, f"{up.GITHUB}{repo}/releases/latest")
        self.assertEqual(checks["Tsubasa · 协议版本"].parse("# The tsubasa wire protocol, version 3"), "3")
        self.assertEqual(checks["TUIC · 协议版本"].parse("## Version\n\n`0x0a`"), "10")

    def test_verified_server_reads_only_complete_pinned_rows_in_numeric_order(self):
        digest = "a" * 64
        first = f'("314.100", "{digest}", "{digest}"),'
        last = first.replace("314.100", "314.99")
        matrix = f"let releases = [(VERSION, SERVER_AMD64, SERVER_ARM64), {first} {last}];"
        with patch.object(up, "read", return_value=matrix + '\nlet candidate = "315.00";'):
            self.assertEqual(up.tsubasa_verified(), "314.100")
        for source in ("", matrix + "\n" + matrix, matrix.replace(first + " " + last, ""),
                       matrix.replace(first, "unknown(),"), matrix.replace("314.100", "314.100-rc"),
                       matrix.replace(digest, "short", 1), matrix.replace("SERVER_ARM64", "OTHER")):
            with self.subTest(source=source), patch.object(up, "read", return_value=source):
                with self.assertRaises(ValueError):
                    up.tsubasa_verified()

    def test_latest_stable_excludes_yanked_and_preview(self):
        data = "\n".join(json.dumps({"vers": v, "yanked": y}) for v, y in [
            ("0.9.1", False), ("0.10.1+metadata", False), ("0.11.0", True), ("1.0.0-rc.1", False)])
        self.assertEqual(up.stable(up.crate_releases(data, "0.9.1").versions), "0.10.1+metadata")
        with self.assertRaises(ValueError):
            up.stable(["1.0.0-beta"])


class Report(unittest.TestCase):
    def test_tsubasa_daily_compares_verified_and_reviewed_releases_only(self):
        checks = [c for c in up.inventory(critical_only=True)[0] if c.name.startswith("AFK-in-RL/")]
        current = {c.url: json.dumps({"tag_name": c.pin}) for c in checks}
        benchmark = up.constant(up.read("tools/ruler/src/tsubasa.rs"), "VERSION")
        with patch.object(up, "fetch", side_effect=current.__getitem__), redirect_stdout(io.StringIO()) as output:
            self.assertEqual(up.report(checks, {}), 0)
        text = output.getvalue()
        self.assertIn("重大差异 0", text)
        self.assertIn("一致 2", text)
        self.assertIn("服务端已验证互通", text)
        self.assertIn("客户端仅审阅", text)
        self.assertIn(f"性能基准固定在 `v{benchmark}`", text)
        for check in checks:
            for release, result in [
                ({"tag_name": "v999.99"}, "重大差异"),
                ({"tag_name": "v999.99", "draft": True}, "检查失败"),
                ({"tag_name": "v999.99", "prerelease": True}, "检查失败"),
                ({"tag_name": "v999.99-rc"}, "检查失败"),
                ({}, "检查失败"),
            ]:
                with self.subTest(repo=check.name, release=release), \
                        patch.object(up, "fetch", return_value=json.dumps(release)):
                    status, _, value = up.compare((check.url, [check]))[0]
                    self.assertEqual(status, result)
                    if result == "重大差异":
                        self.assertEqual(value, "v999.99")

    def test_rejects_short_or_partial_index_even_at_a_record_boundary(self):
        record = b'{"vers": "2.10.12", "yanked": false}\n'
        check = up.Check(up.BUILD, "demo", "2.10.12", up.crate_url("demo"),
                         lambda data: up.crate_releases(data, "2.10.12"))
        compressed = gzip.compress(record)
        for status, headers, body, expected in [
            (200, f"Content-Length: {2 * len(record)}", record, 1),
            (206, f"Content-Length: {len(record)}", record, 1),
            (200, f"Content-Range: bytes 0-{len(record)-1}/{2 * len(record)}", record, 1),
            (200, f"Content-Length: {len(compressed)}\r\nContent-Encoding: gzip", compressed, 0),
        ]:
            with self.subTest(status=status, headers=headers):
                socket = Mock()
                head = f"HTTP/1.1 {status} OK\r\n{headers}\r\n\r\n".encode()
                socket.makefile.return_value = io.BytesIO(head + body)
                response = HTTPResponse(socket)
                response.begin()
                with patch.object(up, "urlopen", return_value=response), redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(up.report([check], {}), expected)
                self.assertIn("请求失败" if expected else "一致 1", output.getvalue())

    def test_quinn_updates_in_both_locked_series_and_a_new_series(self):
        original = up.read
        lock = "".join(f'[[package]]\nname="quinn-udp"\nversion="{v}"\nsource="registry"\n'
                       for v in ("0.5.16", "0.6.3"))
        with patch.object(up, "read", lambda path: lock if path == "Cargo.lock" else original(path)):
            checks = [c for c in up.inventory()[0] if c.name == "quinn-udp"]
        data = "\n".join(json.dumps({"vers": v, "yanked": False})
                         for v in ("0.5.16", "0.6.3", "0.5.17", "0.7.0"))
        with patch.object(up, "fetch", return_value=data) as fetch, redirect_stdout(io.StringIO()) as output:
            self.assertEqual(up.report(checks, {}), 0)
        fetch.assert_called_once()
        for pair in ("`0.5.16`|`0.5.17`", "`0.6.3`|`0.6.3`", "`0.6.3`|`0.7.0`"):
            self.assertIn(pair, output.getvalue())

    def test_snell_ruler_divergence_and_updates_alongside_new_major(self):
        original = up.read

        def read(path):
            source = original(path)
            if path.endswith("/src/fetch.rs"):
                pins = up.match(r"SNELL_SERVERS: [^\n]+ = \[([\s\S]*?)^\];", source)
                pin = "6.0.1" if "/ruler/" in path else "6.0.0"
                return source.replace(pins, f'\n("v5.0.1", ""), ("v{pin}", ""),\n')
            return source

        with patch.object(up, "read", read):
            checks = [c for c in up.inventory(critical_only=True)[0] if c.name.startswith("Snell")]
        data = "### v7.0.0\n### v6.0.1\n### v5.0.2"
        with patch.object(up, "fetch", return_value=data):
            rows = up.compare((checks[0].url, checks))
        self.assertEqual({(c.name, c.pin, v) for _, c, v in rows}, {
            ("Snell", "5.0.1", "5.0.2"),
            ("Snell · conformance", "6.0.0", "6.0.1"),
            ("Snell · ruler", "6.0.1", "6.0.1"),
            ("Snell · ruler · 全部系列", "6.0.1", "7.0.0"),
        })

    def test_preview_channel_and_inno_setup_major(self):
        original = up.constant

        def constant(text, name, function=None):
            if name == "SING_BOX_VERSION":
                return "1.14.7"
            if function == "sing_box":
                return "1.15.0-alpha.14"
            return original(text, name, function)

        with patch.object(up, "constant", constant):
            checks = {c.name: c for c in up.protocols()}
        preview = checks["sing-box · conformance"]
        stable = checks["sing-box · ruler"]
        releases = [{"tag_name": "v1.14.8", "draft": False, "prerelease": False},
                    {"tag_name": "v1.15.0-alpha.16", "draft": True, "prerelease": True},
                    {"tag_name": "v1.15.0-alpha.15", "draft": False, "prerelease": True}]
        self.assertEqual(preview.parse(json.dumps(releases)), "v1.15.0-alpha.15")
        self.assertTrue(stable.url.endswith("/releases/latest"))
        self.assertEqual(stable.parse(json.dumps(releases[0])), "v1.14.8")
        with patch.object(up, "fetch", return_value=json.dumps(releases[:2])):
            self.assertEqual(up.compare((preview.url, [preview]))[0][0], "检查失败")
        inno = up.github(up.BUILD, "jrsoftware/issrc", "is-7_1_1")
        self.assertEqual(up.comparison(inno, "is-8_0_0")[0], "重大差异")
        self.assertEqual(up.comparison(inno, "is-7_2_0")[0], "差异")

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
            hits, incomplete = up.advisories("npm", versions)
        self.assertFalse(incomplete)
        self.assertIn("demo 2.0.0", hits[0])
        self.assertIn("https://osv.dev/vulnerability/TEST-42", hits[0])
        self.assertEqual(call.call_args.args[1]["queries"][0]["version"], "1.0.0")
        for results in [[{}], [{}, {"next_page_token": "more"}], [{}, {"error": "invalid"}]]:
            with patch.object(up, "fetch", return_value=json.dumps({"results": results})), \
                    redirect_stdout(io.StringIO()) as output:
                self.assertEqual(up.report([], {"npm": versions}), 1)
            self.assertNotIn("命中 0", output.getvalue())
        with patch.object(up, "fetch", side_effect=TimeoutError), redirect_stdout(io.StringIO()) as output:
            self.assertEqual(up.report([], {"npm": versions}), 1)
        self.assertNotIn("命中 0", output.getvalue())

    def test_paginated_osv_keeps_confirmed_hits_and_marks_the_incomplete_query(self):
        results = [{"vulns": [{"id": "TEST-1"}]},
                   {"vulns": [{"id": "TEST-2"}], "next_page_token": "secret-token"}]
        with patch.object(up, "fetch", return_value=json.dumps({"results": results})), \
                redirect_stdout(io.StringIO()) as output:
            self.assertEqual(up.report([], {"npm": [("a", "1"), ("b", "2")]}), 1)
        text = output.getvalue()
        for fragment in ("`a 1` [TEST-1]", "`b 2` [TEST-2]", "`b 2` · 后续分页未查询", "检查未完成"):
            self.assertIn(fragment, text)
        self.assertNotIn("secret-token", text)
        self.assertNotIn("已检查 npm", text)

    def test_token_is_not_forwarded_to_registries_or_redirects(self):
        with patch.dict(os.environ, GITHUB_TOKEN="dummy"), patch.object(up, "urlopen") as send:
            response = send.return_value.__enter__.return_value
            response.status, response.headers = 200, {}
            response.read.return_value = b"{}"
            up.fetch(up.GITHUB + "a/b/releases/latest")
            github = send.call_args.args[0]
            self.assertEqual(github.get_header("Authorization"), "Bearer dummy")
            self.assertNotIn("Authorization", github.headers)
            up.fetch(up.OSV, {"queries": []})
            self.assertFalse(send.call_args.args[0].has_header("Authorization"))


if __name__ == "__main__":
    unittest.main()
