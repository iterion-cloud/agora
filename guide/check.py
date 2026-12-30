"""Check the generated site locally, including paths under a Pages project URL."""

import json
from html.parser import HTMLParser
from urllib.parse import urlsplit
from xml.etree import ElementTree as ET

from build import EN, FR, GUIDE_REV, HERE, OUTPUT, ROOT


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.path = path
        self.ids = set()
        self.links = []
        self.steps = set()
        self.feed(path.read_text())
        self.close()

    def handle_starttag(self, tag, attrs):
        fields = dict(attrs)
        if "id" in fields:
            key = fields["id"]
            if key in self.ids:
                raise ValueError(f"{self.path.name}: duplicate id {key}")
            self.ids.add(key)
        if "data-step" in fields:
            self.steps.add(int(fields["data-step"]))
        for attr in ["href", "src"]:
            if attr in fields:
                self.links.append(fields[attr])
        if tag == "script" and fields.get("src") not in {"app.js", "../app.js", "search.js", "theme.js", "../theme.js"}:
            raise ValueError(f"{self.path.name}: unexpected script")


def check():
    pages = {file: Page(file) for file in OUTPUT.rglob("*.html")}
    for path, page in pages.items():
        for link in page.links:
            url = urlsplit(link)
            if url.scheme == "https":
                continue
            target = (path.parent / url.path).resolve() if url.path else path
            if (url.scheme or url.netloc or not target.is_relative_to(OUTPUT)
                    or not target.is_file() or (url.fragment and url.fragment not in pages[target].ids)):
                raise ValueError(f"{path.name}: broken link {link!r}")
    assets = {"app.js", "theme.js", "style.css", "logo.svg", ".nojekyll"}
    references = {file.stem for file in (ROOT / "docs").glob("*.md")}
    sources = {line.split()[1] for line in (HERE / "matrix/links.md").read_text().splitlines()
               if line.startswith("[")}
    if any("/agora/blob/" in url and f"/blob/{GUIDE_REV}/" not in url for url in sources):
        raise ValueError("Check the comparison's code links against the reviewed revision")
    for folder, chapters in [(OUTPUT, FR), (OUTPUT / "en", EN)]:
        if missing := sources.difference(pages[folder / "matrix.html"].links):
            raise ValueError(f"{folder}: missing comparison sources: {sorted(missing)}")
        index = folder / "search.js"
        assets.add(index.relative_to(OUTPUT).as_posix())
        entries = json.loads(index.read_text().removeprefix("const pages = ").strip().removesuffix(";"))
        slugs = chapters.keys() | {"matrix"} | references
        if {entry[0] for entry in entries} != slugs or len(entries) != len(slugs):
            raise ValueError(f"{index}: search does not cover every page exactly once")
        for slug in slugs:
            path = folder / f"{slug}.html"
            assets.add(path.relative_to(OUTPUT).as_posix())
            if f"{slug}.html" not in pages[folder / "index.html"].links:
                raise ValueError(f"{path}: missing navigation link")
            if slug in chapters:
                svg = path.with_suffix(".svg")
                assets.add(svg.relative_to(OUTPUT).as_posix())
                tree = ET.parse(svg)
                found = {int(g.get("data-step")) for g in tree.iter() if "data-step" in g.attrib}
                expected = set(range(1, len(chapters[slug].steps) + 1))
                if pages[path].steps != expected or found != expected:
                    raise ValueError(f"{slug}: missing guide step")
    actual = {p.relative_to(OUTPUT).as_posix() for p in OUTPUT.rglob("*") if p.is_file()}
    if actual != assets:
        raise ValueError(f"Unexpected or missing files: {actual ^ assets}")
    print(f"Checked {len(pages)} pages, {sum(len(p.links) for p in pages.values())} links and {len(assets)} files.")


if __name__ == "__main__":
    check()
