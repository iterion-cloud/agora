# Agora visual guide

Read the [English edition](https://iterion-cloud.github.io/agora/en/) or the
[French edition](https://iterion-cloud.github.io/agora/). Each chapter has a
standalone SVG, a smaller layout for narrow screens and a step-by-step view.
The two editions share the original English reference pages.

## Build and check

From the repository root, with Python 3.10+ and Pandoc 3 on the path, run

```sh
python3 -B guide/build.py
python3 -B guide/check.py
```

Open `target/pages/index.html` directly. Search, navigation, diagrams and zoom
work offline. The build replaces the generated directory. Keep edits in
`guide/` and `docs/`. Nothing in the site contacts an Agora relay.

## Keep the guide current

- Check the examples against the implementation, then update `REV` in
  `build.py` to the corresponding Git revision. It pins the reference links.
- Update `chapters.py` and `english.py` together. The step numbers match
  the groups in `diagrams.py`, including its compact views. The overview
  reuses drawings from `art.svg`.
- `reference.py` renders the Markdown in `docs/`. Add new pages to `REFS`
  and check local links and section anchors. The static search indexes
  contain the public text of the chapters and reference pages.
- Check both languages in a browser at desktop and phone widths. Try
  the step controls, expansion, SVG downloads, search and keyboard navigation.

## Publish

GitHub Pages serves the root of the separate `gh-pages` branch. It contains
only the generated site, including `.nojekyll`. Updating the guide sources
does not publish them automatically.

Before publishing, fetch the remote branches and review any intervening changes
to workflows, scripts, triggers and output destinations. Build and check the
site again. In a separate, clean worktree for the latest `gh-pages`, copy the
contents of `target/pages/` including dotfiles. Check for obsolete files and
review the staged diff. Sign the commit and push it to `gh-pages`. Check the
Pages deployment status for that commit and open the published URLs.
