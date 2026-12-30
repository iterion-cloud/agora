"use strict";

// Resolve the preference before the first paint, even on direct reference links.
(() => {
  const key = "agora.documentation.theme";
  const root = document.documentElement;
  const system = matchMedia("(prefers-color-scheme: dark)");
  function apply(theme) {
    root.dataset.theme = theme;
    root.dataset.scheme = theme === "system" ? (system.matches ? "dark" : "light") : theme;
  }
  function restore() {
    let saved;
    try {
      saved = localStorage.getItem(key);
    } catch { /* Local files and private tabs can disable storage. */ }
    apply(saved === "light" || saved === "dark" ? saved : "system");
    const select = document.getElementById("theme");
    if (select) select.value = root.dataset.theme;
  }
  restore();
  system.addEventListener("change", () => apply(root.dataset.theme));
  window.addEventListener("storage", event => {
    if (event.key === key || event.key === null) restore();
  });
  document.addEventListener("DOMContentLoaded", () => {
    const select = document.getElementById("theme");
    select.value = root.dataset.theme;
    select.onchange = () => {
      apply(select.value);
      try {
        if (select.value === "system") localStorage.removeItem(key);
        else localStorage.setItem(key, select.value);
      } catch { /* The selection still applies to the current page. */ }
    };
  });
})();
