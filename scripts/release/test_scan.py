"""Exercise nested formats without using a real name, certificate or signing key."""
import io
import lzma
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
import zipfile
import zlib

from scan import Scanner


class ReleaseScan(unittest.TestCase):
    def test_public_source_link_does_not_exempt_other_occurrences(self):
        public = {"name": "sample-login", "url": "https://github.com/sample-login/project"}
        scanner = Scanner(set(), public)
        for encoding in ("utf8", "utf-16-le", "utf-16-be"):
            scanner.check("program", public["url"].encode(encoding))
            scanner.check("extra", (public["url"] + " sample-login").encode(encoding))
        self.assertEqual(scanner.hits, {"extra"})

    def test_kernel_home_prefixes_do_not_hide_other_paths(self):
        table = b"/Users//home/" + b"\\\\Users\\\\" + b"\\Users\\"
        for extra in (b"", table, b"/Users/test", b"/home/test", b"C:\\Users\\test"):
            scanner = Scanner(set())
            scanner.blob("kernel", b"\x7fELF" + table + extra)
            self.assertEqual(bool(scanner.hits), bool(extra))
        scanner = Scanner({"Users"})
        scanner.blob("kernel", b"MZ" + table)
        self.assertEqual(scanner.hits, {"kernel"})

    def test_zip_utf16_and_png(self):
        needle = "synthetic-hidden-marker"
        text = b"Artist\0\0" + zlib.compress(needle.upper().encode())
        png = b"\x89PNG\r\n\x1a\n" + len(text).to_bytes(4, "big") + b"zTXt" + text + bytes(4)
        data = io.BytesIO()
        with zipfile.ZipFile(data, "w", compression=zipfile.ZIP_DEFLATED) as z:
            z.writestr("AndroidManifest.xml", needle.encode("utf-16-le"))
            z.writestr("icon.png", png)
        scanner = Scanner({needle})
        scanner.blob("archive", data.getvalue())
        self.assertEqual(scanner.hits, {"archive/AndroidManifest.xml", "archive/icon.png"})

    def test_inno_solid_payload_and_truncation(self):
        filters = [{"id": lzma.FILTER_LZMA2, "dict_size": 1 << 23}]
        payload = lzma.compress(b"Start\0synthetic-hidden-marker", format=lzma.FORMAT_RAW, filters=filters)
        scanner = Scanner({"synthetic-hidden-marker"})
        def framed(data):
            return zlib.crc32(data).to_bytes(4, "little") + data

        def table(data):
            filters = [{"id": lzma.FILTER_LZMA1, "dict_size": 1 << 21}]
            body = framed(b"\x5d\0\0\x20\0" + lzma.compress(data, format=lzma.FORMAT_RAW, filters=filters))
            return framed(len(body).to_bytes(8, "little") + b"\1") + body

        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "test-setup.exe"
            path.write_bytes(b"MZzlb\x1a\x16" + payload + b"Inno Setup Setup Data (7.1.1)".ljust(117, b"\0")
                             + table("synthetic-hidden-marker".encode("utf-16-le"))
                             + table(b"file list") + table(b"MZ"))
            scanner.file(path, path.name)
            self.assertIn(path.name + "/payload", scanner.hits)
            self.assertIn(path.name + "/metadata", scanner.hits)
            path.write_bytes(path.read_bytes()[:-1])
            with self.assertRaises(ValueError):
                scanner.file(path, path.name)
            path.write_bytes(path.read_bytes()[:14])
            with self.assertRaises(ValueError):
                scanner.file(path, path.name)


if __name__ == "__main__":
    unittest.main()
