"""Check local files and heading fragments in the rendered VitePress site."""

import os
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit


class Page(HTMLParser):
    def __init__(self, html):
        super().__init__()
        self.ids = set()
        self.links = []
        self.feed(html)

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.add(attrs["id"])
        if tag == "a" and attrs.get("href"):
            self.links.append(attrs["href"])


def check_site(root, base="/"):
    pages = {
        base + path.relative_to(root).as_posix(): Page(path.read_text(encoding="utf-8"))
        for path in root.rglob("*.html")
    }
    if base + "index.html" not in pages:
        raise SystemExit("Build the documentation before checking links.")

    broken = set()
    for source, page in pages.items():
        for href in page.links:
            url = urlsplit(urljoin(source, href))
            if url.scheme or url.netloc:
                continue
            target = unquote(url.path)
            if target.endswith("/"):
                target += "index.html"
            if target not in pages and target + ".html" in pages:
                target += ".html"
            if target not in pages:
                if not (target.startswith(base) and (root / target[len(base):]).is_file()):
                    broken.add((source, href))
            elif url.fragment and unquote(url.fragment) not in pages[target].ids:
                broken.add((source, href))
    if broken:
        raise SystemExit("\n".join(f"{source}: broken link {href}" for source, href in sorted(broken)))


if __name__ == "__main__":
    check_site(Path(__file__).resolve().parents[2] / "docs/.vitepress/dist",
               os.environ.get("DOCS_BASE", "/"))
