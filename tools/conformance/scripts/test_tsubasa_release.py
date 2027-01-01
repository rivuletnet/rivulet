"""Exercise the release trigger without network access or executing downloaded files."""
import gzip
import hashlib
import io
import json
import tarfile
import unittest
from unittest.mock import patch

import tsubasa_release as rel


class Release(unittest.TestCase):
    @staticmethod
    def metadata(version):
        return dict(tag_name="v" + version, draft=False, prerelease=False, assets=[dict(
            name=f"tsubasa-{version}-linux-amd64.tar.gz", state="uploaded",
            browser_download_url=rel.download_url(version), digest="sha256:" + "a" * 64)])

    def setUp(self):
        pins = patch.object(rel.upstream, "tsubasa_releases", return_value=[
            {"version": "314.99", "server": {"amd64": "a" * 64}}])
        pins.start()
        self.addCleanup(pins.stop)

    def test_only_newer_stable_releases_trigger_automatic_execution(self):
        current = json.dumps(self.metadata("314.99"))
        self.assertFalse(rel.candidate(current, False)[2])
        self.assertTrue(rel.candidate(current, True)[2])
        new = self.metadata("314.100")
        self.assertEqual(rel.candidate(json.dumps(new), False), ("314.100", "a" * 64, True))
        for invalid in [dict(new, draft=True), dict(new, prerelease=True), self.metadata("314.98"),
                        dict(new, tag_name="v314.100\noutput=x"), dict(new, assets=[]),
                        dict(new, assets=new["assets"] * 2)]:
            with self.assertRaises(ValueError):
                rel.candidate(json.dumps(invalid), True)

    def test_replaced_or_unverifiable_archive_is_not_run(self):
        for change in [dict(state="new"), dict(digest="sha256:" + "b" * 64),
                       dict(digest=""), dict(browser_download_url="https://example.org/file")]:
            release = self.metadata("314.99")
            release["assets"][0].update(change)
            with self.assertRaises(ValueError):
                rel.candidate(json.dumps(release), True)

    def test_only_one_regular_server_member_is_read_after_verification(self):
        name = rel.asset("314.99") + "/tsubasa-tun"
        for paths in [[name], ["../" + name], [name, name], [name + "/"], ["link"]]:
            out = io.BytesIO()
            with tarfile.open(fileobj=out, mode="w") as archive:
                for path in paths:
                    if path == "link":
                        info = tarfile.TarInfo(name)
                        info.type = tarfile.SYMTYPE
                        info.linkname = "/etc/passwd"
                    else:
                        info = tarfile.TarInfo(path)
                        info.size = 3
                    archive.addfile(info, io.BytesIO(b"abc"))
            data = gzip.compress(out.getvalue())
            digest = hashlib.sha256(data).hexdigest()
            with self.assertRaises(ValueError):
                rel.extract(data, "314.99", "b" * 64)
            if paths == [name]:
                self.assertEqual(rel.extract(data, "314.99", digest), b"abc")
            else:
                with self.assertRaises(ValueError):
                    rel.extract(data, "314.99", digest)


if __name__ == "__main__":
    unittest.main()
