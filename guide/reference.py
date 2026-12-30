"""Render Agora's Markdown reference pages with Pandoc 3."""

import re
import subprocess
from pathlib import Path
from xml.etree import ElementTree as ET


# Pandoc passes raw HTML through from GitHub Markdown. Only publish the
# structural elements and attributes used by the reference pages.
TAGS = set("""
    a blockquote br code del em h1 h2 h3 h4 h5 h6 hr li ol p pre strong
    table tbody td th thead tr ul
""".split())
ATTRIBUTES = {"id", "class", "type", "start", "title", "href"}


def _render(path: Path) -> ET.Element:
    if path.is_symlink() or not re.fullmatch(r"[a-z0-9_-]+", path.stem):
        raise ValueError(f"{path}: expected a regular Markdown file")
    html = subprocess.check_output(
        ["pandoc", "--sandbox", "--quiet", "--from=gfm", "--to=html5",
         "--no-highlight", "--wrap=none"],
        input=path.read_text(encoding="utf-8"), encoding="utf-8",
    )
    root = ET.fromstring(f"<article>{html}</article>")
    for node in root.iter():
        if node is root:
            continue
        if node.tag not in TAGS or node.attrib.keys() - ATTRIBUTES:
            raise ValueError(f"{path}: unsupported markup in <{node.tag}>")
    if len(root.findall(".//h1")) != 1 or root[0].tag != "h1":
        raise ValueError(f"{path}: expected a single leading H1")
    return root


def read_docs(folder: Path) -> dict[str, tuple[str, str, list[tuple[str, str]]]]:
    """Return each file's title, HTML body and H2 navigation, keyed by stem."""
    pages = {p.name: _render(p) for p in sorted(folder.glob("*.md"))}
    anchors = {}
    for name, page in pages.items():
        ids = [node.attrib["id"] for node in page.iter()
               if "id" in node.attrib and node.tag != "h1"]
        anchors[name] = set(ids)
        if len(anchors[name]) != len(ids):
            raise ValueError(f"{name}: duplicate anchor")

    docs = {}
    for name, page in pages.items():
        title = "".join(page[0].itertext())
        page.remove(page[0])
        for link in page.iter("a"):
            href = link.get("href", "")
            if href.startswith("https://"):
                continue
            target, sep, section = href.partition("#")
            if (not href or (target or name) not in pages
                    or (sep and section not in anchors[target or name])):
                raise ValueError(f"{name}: broken or unsupported link {href!r}")
            if target:
                link.set("href", Path(target).stem + ".html" + sep + section)

        toc = [(h.attrib["id"], "".join(h.itertext())) for h in page.iter("h2")]
        body = "".join(ET.tostring(node, encoding="unicode", method="html") for node in page)
        docs[Path(name).stem] = title, body, toc
    return docs
