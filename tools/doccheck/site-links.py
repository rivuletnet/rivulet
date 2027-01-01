"""Check local files and heading fragments in the rendered VitePress site."""

import os
import re
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit


class Page(HTMLParser):
    def __init__(self, html):
        super().__init__()
        self.lang = None
        self.ids = set()
        self.links = []
        self.feed(html)

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "html":
            self.lang = attrs.get("lang")
        if "id" in attrs:
            self.ids.add(attrs["id"])
        if tag == "a" and attrs.get("href"):
            self.links.append(attrs["href"])


SITE = "https://rivuletnet.github.io/rivulet/"


def readme_links(repo):
    """The links of the READMEs into the published manual, relative to its root."""
    return {
        (path.name, "/" + link)
        for path in repo.glob("README*.md")
        for link in re.findall(re.escape(SITE) + r"([^)\s]*)", path.read_text(encoding="utf-8"))
    }


def check_languages(pages, base):
    """Check the rendered language switch, including directory index pages."""
    languages = {"en/": "en", "ru/": "ru", "": "zh-CN"}
    problems = []
    for source, page in pages.items():
        path = source.removeprefix(base)
        if path == "404.html":
            continue
        prefix = next(key for key in languages if path.startswith(key))
        if page.lang != languages[prefix]:
            problems.append(f"{source}: expected lang={languages[prefix]}, found {page.lang}")
        path = path.removeprefix(prefix)
        slug = path.removesuffix(".html")
        if path == "index.html" or path.endswith("/index.html"):
            slug = path.removesuffix("index.html")
        for other in languages:
            if other != prefix and base + other + slug not in page.links:
                problems.append(f"{source}: no language link to {base + other + slug}")
    if problems:
        raise SystemExit("\n".join(sorted(problems)))


def check_site(root, base="/", outside=()):
    pages = {
        base + path.relative_to(root).as_posix(): Page(path.read_text(encoding="utf-8"))
        for path in root.rglob("*.html")
    }
    if base + "index.html" not in pages:
        raise SystemExit("Build the documentation before checking links.")

    check_languages(pages, base)
    links = [(source, href) for source, page in pages.items() for href in page.links]
    links += [(source, base + href.lstrip("/")) for source, href in outside]
    broken = set()
    for source, href in links:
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
    repo = Path(__file__).resolve().parents[2]
    check_site(repo / "docs/.vitepress/dist", os.environ.get("DOCS_BASE", "/"), readme_links(repo))
