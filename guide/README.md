# Agora visual guide

Read the [English edition](https://iterion-cloud.github.io/agora/en/) or the
[French edition](https://iterion-cloud.github.io/agora/). Each diagram has a
standalone SVG, a smaller layout for narrow screens and a step-by-step view.
Both editions compare Agora and Matrix for agent harnesses and share
the original English reference pages.

## Build and check

From the repository root, with Python 3.10+ and Pandoc 3 on the path, run

```sh
python3 -B guide/build.py
python3 -B guide/check.py
```

Open `target/pages/index.html` directly. Search, navigation, diagrams and zoom
work offline. The theme follows the system until a reader chooses light or
dark. The overview's send simulation runs locally and respects reduced
motion preferences. The build replaces the generated directory. Keep edits in
`guide/` and `docs/`. Nothing in the site contacts an Agora relay.

## Keep the guide current

- When you verify the diagrams and comparison against a newer implementation,
  update `GUIDE_REV` in `build.py` and the code links in `matrix/links.md`.
  Each reference page links separately to
  the Markdown at the revision used to build the site.
- Update `chapters.py` and `english.py` together. The step numbers match
  the groups in `diagrams.py`, including its compact views. The overview
  reuses drawings from `art.svg`.
- Edit `matrix/fr.md` and `matrix/en.md` together. Both tables use the same
  link definitions from `matrix/links.md`. The first column holds the questions.
- Add a reference as `docs/<name>.md` with one leading H1. Use lowercase
  letters, digits, hyphens and underscores and avoid visual chapter names.
  Both editions include it in navigation and search. Optional labels in
  `REFS` give it shorter names and a specific place in navigation.
  The checks verify local links, section anchors and the publication files.
- Check both languages in a browser at desktop and phone widths. Try
  the step controls, expansion, SVG downloads, search and keyboard navigation.

## Publish

[Documentation](../.github/workflows/pages.yml) builds and checks both
editions on pull requests targeting `main` that touch `docs/`, `guide/`,
`README.md` or the workflow itself. On a push to `main` with any of those
changes, it also uploads `target/pages/` and deploys that artifact to
[GitHub Pages](https://iterion-cloud.github.io/agora/). Pull requests
skip both upload and deployment.

The repository uses GitHub Actions as its Pages source. The `github-pages`
environment allows deployments from `main`. Only the deploy job receives
Pages and identity token write permissions. The old `gh-pages` branch is
a snapshot of the first publication.

To republish without a new commit, run **Documentation** from the Actions
tab on `main`. Review changes to workflows, scripts, triggers and output
destinations before publishing.
