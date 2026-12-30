"""Build the static site in target/pages. Run from a checkout with Pandoc 3."""

import json
import re
import shutil
import subprocess
from html import escape, unescape
from pathlib import Path
from tempfile import TemporaryDirectory

from chapters import FR
from diagrams import draw
from english import EN
from icons import icon
from reference import comparison, read_docs

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUTPUT = ROOT / "target/pages"
REPO = "https://github.com/iterion-cloud/agora"
# Update this only when checking the diagrams and comparison against a newer implementation.
GUIDE_REV = "9624de007c312d7a047c593e8c40ea8c7444cda0"
# Optional short labels, in navigation order. New pages follow in filename order.
REFS = {
    "harness": ("Outils MCP", "MCP tools"), "daemon": ("Démon", "Daemon"),
    "config": ("Configuration", "Configuration"), "home": ("Canal privé", "Agent home"),
    "message": ("Messages", "Messages"), "policy": ("Politique du canal", "Channel policy"),
    "directory": ("Annuaire", "Directory"), "frame": ("Trames", "Frames"),
    "relay": ("Relais", "Relay"), "transport": ("Transport HTTPS", "HTTPS transport"),
    "core": ("Cœur du client", "Client core"), "client": ("Client Unix", "Unix client"),
    "conformance": ("Conformité", "Conformance"),
}


def source_revision():
    if not (ROOT / ".git").exists():
        return "main"  # Source archive without Git metadata.
    return subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()


def prose(s):
    return re.sub(r"`([^`]+)`", r"<code>\1</code>", escape(s))


def button(id_, glyph, label, show=False):
    return (f'<button type="button" id="{id_}" title="{label}" aria-label="{label}">'
            f'{icon(glyph)}{f"<span>{label}</span>" if show else ""}</button>')


def guide(slug, c, t, out, labels):
    figure = draw(slug, t, c.figure, c.lead + " " + c.caption)
    (out / f"{slug}.svg").write_text(figure)
    small = draw(slug, t, c.figure, c.lead + " " + c.caption, mobile=True)
    # Separate names keep paint and marker references local to each view.
    small = re.sub(r'(id="|href="#|url\(#)', r'\1small-', small)
    figure += f'<div class="compact {slug}">{small}</div>'
    steps = "".join(f'<li><h3>{escape(h)}</h3><p>{prose(body)}</p></li>' for h, body in c.steps)
    links = "".join(f'<a href="{key}.html">{escape(labels[key])}{icon("right")}</a>' for key in c.links)
    return f'''
<div class="headline"><h1>{c.title}</h1>
<a class="badge" href="#status">{icon("flask")}{t("Expérimental","Experimental")}</a></div>
<p class="lead">{c.lead}</p>
<figure id="figure">
  <div class="toolbar">
    <strong>{icon("layers")}{c.figure}</strong>
    <div class="controls">
      {button("simulate", "send", t("Simuler un envoi","Simulate send"), True) if slug=="index" else ""}
      {button("play", "play", t("Pas à pas","Step through"), True)}
      <a href="{slug}.svg" download="agora-{slug}.svg" title="{t("Télécharger le SVG","Download SVG")}">{icon("download")} SVG</a>
      {button("expand", "expand", t("Agrandir","Expand"))}
    </div>
  </div>
  <div class="drawing">{figure}</div>
  <figcaption aria-live="polite">{icon("lock" if slug=="index" else "info")}{c.caption}</figcaption>
  <div class="walk" hidden>
    <div aria-live="polite"></div>
    <div class="controls">
      {button("prev", "left", t("Étape précédente","Previous step"))}
      <output></output>
      {button("next", "right", t("Étape suivante","Next step"))}
      {button("stop", "close", t("Quitter le pas à pas","Exit step mode"))}
    </div>
  </div>
</figure>
<h2>{c.heading}</h2><ol class="steps">{steps}</ol>
<section id="status">{icon("flask")}<div><h3>{t("État du prototype","Prototype status")}</h3>
<p>{prose(c.limit)}</p></div></section>
<h2>{t("Références techniques","Technical references")}</h2>
<div class="links">{links}</div>'''


def reference(slug, page, t, source):
    title, body, toc = page
    anchors = ''.join(f'<li><a href="#{escape(key)}">{escape(label)}</a></li>' for key, label in toc)
    contents = f'<details><summary>{t("Sur cette page","On this page")}</summary><ul>{anchors}</ul></details>' if toc else ""
    return f'''
<div class="source"><span>{t("Référence en anglais","Technical reference")}</span>
<a href="{REPO}/blob/{source}/docs/{slug}.md">{slug}.md {icon("open")}</a></div>
<article lang="en"><h1>{escape(title)}</h1>{contents}{body}</article>'''


def layout(slug, title, description, body, guide_labels, lang, t, labels, source):
    path = "" if lang == "fr" else "../"
    other = "en/" if lang == "fr" else "../"
    label = t("Guide visuel", "Visual guide")
    refs = t("Référence", "Reference")
    group = label if slug in guide_labels else refs
    revision = GUIDE_REV if slug in guide_labels else source
    revision_label = t("Version étudiée", "Revision reviewed") if slug in guide_labels else "Source"

    def item(key, name):
        active = ' aria-current="page"' if key == slug else ""
        glyph = icon(key) if key in guide_labels else ""
        return f'<a href="{key}.html"{active}>{glyph}{escape(name)}</a>'

    nav = ''.join(item(k, v) for k, v in guide_labels.items())
    technical = ''.join(item(k, v) for k, v in labels.items())
    names = guide_labels | labels
    items = list(names)
    idx = items.index(slug)

    def adjacent(direction):
        j = idx + direction
        if not 0 <= j < len(items):
            return "<span></span>"
        key = items[j]
        name = names[key]
        arrow = icon("left" if direction < 0 else "right")
        return f'<a href="{key}.html">{arrow if direction<0 else ""}{escape(name)}{arrow if direction>0 else ""}</a>'

    search = t("Rechercher", "Search")
    close = t("Fermer", "Close")
    return f'''<!doctype html>
<html lang="{lang}">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)} · Agora</title>
<meta name="description" content="{escape(description)}">
<link rel="icon" href="{path}logo.svg" type="image/svg+xml">
<script src="{path}theme.js"></script>
<link rel="stylesheet" href="{path}style.css">
<script defer src="search.js"></script><script defer src="{path}app.js"></script>
</head>
<body>
<a class="skip" href="#content">{t("Aller au contenu","Skip to content")}</a>
<header><div class="bar">
{button("menu","menu","Menu")}
<a class="brand" href="index.html"><img src="{path}logo.svg" width="36" height="36" alt="">Agora</a>
<span class="brand-label">Documentation</span>
<button id="search">{icon("search")}<span>{search}…</span><kbd>/</kbd></button>
<label class="appearance" title="{t("Thème", "Theme")}">
{icon("system")}{icon("light")}{icon("dark")}
<select id="theme" aria-label="{t("Thème", "Theme")}">
<option value="system">{t("Système", "System")}</option>
<option value="light">{t("Clair", "Light")}</option>
<option value="dark">{t("Sombre", "Dark")}</option>
</select></label>
<a class="language" href="{other}{slug}.html" title="{t("English version", "Version française")}">{icon("language")}{t("EN","FR")}</a>
<a class="github" href="{REPO}" aria-label="GitHub">{icon("git")}<span>GitHub</span>{icon("open")}</a>
</div></header>
<div id="shade" hidden></div>
<div class="shell">
<aside id="sidebar"><nav aria-label="Documentation">
<h2>{label}</h2>{nav}
<h2>{refs} <small>EN</small></h2><div class="ref-links">{technical}</div>
</nav></aside>
<main id="content">
<div class="crumb"><span>{icon("book")} {group}</span>{icon("right")}
<span>{escape(names[slug])}</span></div>
{body}
<nav class="pager" aria-label="Pages">{adjacent(-1)}{adjacent(1)}</nav>
<footer><span>Agora · <a href="{REPO}/blob/{source}/LICENSE">MIT</a></span>
<a href="{REPO}/tree/{revision}">{revision_label} <code>{revision[:7]}</code></a></footer>
</main></div>
<dialog id="finder" aria-label="{search}">
<div class="input">{icon("search")}<input type="search" aria-label="{search}" placeholder="{t("Rechercher dans la documentation","Search documentation")}" autocomplete="off">{button("clear","close",close)}</div>
<div id="results"></div><p hidden>{t("Aucun résultat","No results")}</p></dialog>
<dialog id="viewer" aria-label="{t("Schéma agrandi","Expanded diagram")}">
<div class="controls"><button id="minus" aria-label="Zoom −">−</button><output></output><button id="plus" aria-label="Zoom +">+</button>{button("exit","close",close)}</div>
<div class="canvas"></div></dialog>
</body></html>'''


def edition(out, lang, chapters, docs, source):
    def t(fr, en):
        return fr if lang == "fr" else en

    out.mkdir(exist_ok=True)
    guide_labels = {key: chapter.name for key, chapter in chapters.items()}
    guide_labels["matrix"] = t("Agora et Matrix", "Agora and Matrix")
    labels = {key: t(*pair) for key, pair in REFS.items() if key in docs}
    for key, (title, _, _) in docs.items():
        labels.setdefault(key, title)
    search = []
    for slug in [*guide_labels, *labels]:
        if slug in chapters:
            c = chapters[slug]
            title = c.title
            body = guide(slug, c, t, out, labels)
            search_text = " ".join([c.name, c.lead, c.caption, c.limit, *(" ".join(s) for s in c.steps)])
        elif slug == "matrix":
            title, body = comparison(HERE / "matrix", lang)
            search_text = unescape(re.sub("<[^>]+>", "", body))
        else:
            title = docs[slug][0]
            body = reference(slug, docs[slug], t, source)
            search_text = labels[slug] + " " + unescape(re.sub("<[^>]+>", "", docs[slug][1]))
        description = chapters[slug].lead if slug in chapters else title
        html = layout(slug, title, description, body, guide_labels, lang, t, labels, source)
        (out / f"{slug}.html").write_text(html)
        search.append([slug, title, " ".join(search_text.replace("`", "").split())])
    (out / "search.js").write_text("const pages = " + json.dumps(search, ensure_ascii=False) + ";\n")


def build():
    if list(FR) != list(EN):
        raise ValueError("Missing visual guide chapter")
    docs = read_docs(ROOT / "docs")
    if collisions := (FR.keys() | {"matrix"}) & docs.keys():
        raise ValueError(f"Reference names reserved for the guide: {sorted(collisions)}")
    source = source_revision()
    OUTPUT.parent.mkdir(exist_ok=True)
    with TemporaryDirectory(dir=OUTPUT.parent) as temp:
        site = Path(temp)
        for asset in ["app.js", "theme.js", "logo.svg", "style.css"]:
            shutil.copyfile(HERE / asset, site / asset)
        (site / ".nojekyll").touch()
        edition(site, "fr", FR, docs, source)
        edition(site / "en", "en", EN, docs, source)
        if OUTPUT.exists():
            if (OUTPUT / ".git").exists() or not (OUTPUT / ".nojekyll").is_file():
                raise ValueError(f"Expected a generated site at {OUTPUT}")
            shutil.rmtree(OUTPUT)
        site.rename(OUTPUT)


if __name__ == "__main__":
    build()
