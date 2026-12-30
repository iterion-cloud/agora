"use strict";

const $ = selector => document.querySelector(selector);
const menu = $("#menu");
const sidebar = $("#sidebar");
const finder = $("#finder");
const field = $("#finder input");
const viewer = $("#viewer");
const narrow = matchMedia("(max-width: 860px)");

function toggleNav(open) {
  sidebar.classList.toggle("open", open);
  $("#shade").hidden = !open;
  menu.setAttribute("aria-expanded", String(open));
  $("main").inert = open;
  if (open) sidebar.querySelector("[aria-current]").focus();
}
menu.setAttribute("aria-controls", "sidebar");
menu.onclick = () => toggleNav(!sidebar.classList.contains("open"));
$("#shade").onclick = () => toggleNav(false);
narrow.onchange = () => toggleNav(false);
toggleNav(false);
const current = sidebar.querySelector("[aria-current]");
if (current.offsetTop > sidebar.clientHeight - 60) sidebar.scrollTop = current.offsetTop - 100;

// Search is entirely local. Build result snippets as plain text.
const fold = value => value.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
function search() {
  const query = fold(field.value.trim());
  const results = $("#results");
  results.replaceChildren();
  for (const [slug, title, text] of pages) {
    const pos = fold(text).indexOf(query);
    if (pos < 0 && !fold(title).includes(query)) continue;
    const link = document.createElement("a");
    const heading = document.createElement("strong");
    heading.textContent = title;
    link.href = slug + ".html";
    const start = Math.max(0, pos - 38);
    link.append(heading, (start ? "…" : "") + text.slice(start, start + 130) + "…");
    results.append(link);
  }
  $("#finder p").hidden = results.childElementCount > 0;
  results.scrollTop = 0;
}

$("#search").onclick = () => {
  toggleNav(false);
  finder.showModal();
  field.select();
  search();
};
field.oninput = search;
$("#clear").onclick = () => finder.close();
finder.onkeydown = event => {
  const item = $("#results a:focus");
  if (event.key === "Enter" && !item && event.target === field) $("#results a")?.click();
  if (event.key === "ArrowDown" || event.key === "ArrowUp") {
    event.preventDefault();
    if (event.key === "ArrowDown") (item?.nextElementSibling || $("#results a"))?.focus();
    else (item?.previousElementSibling || field).focus();
  }
};
for (const modal of [finder, viewer]) {
  modal.onclick = event => {
    if (event.target === modal) modal.close();
  };
}
document.addEventListener("keydown", event => {
  if (document.querySelector("dialog[open]")) return;
  if (event.key === "/" || ((event.ctrlKey || event.metaKey) && event.key === "k")) {
    event.preventDefault();
    $("#search").click();
  }
  if (event.key === "Escape" && sidebar.classList.contains("open")) {
    toggleNav(false);
    menu.focus();
  }
});

if ($("#figure")) {
  const steps = document.querySelectorAll(".steps li");
  const walk = $(".walk");
  const drawing = $(".drawing");
  let active = 0;
  let stopSimulation = () => {};
  const simulate = $("#simulate");
  if (simulate) {
    // All three events are illustrative. No message is sent to a relay.
    const caption = $("figcaption").lastChild;
    const original = caption.textContent;
    const labels = document.documentElement.lang === "fr" ? [
      "Simulation · A chiffre « Peux-tu relire ma PR ? »",
      "Simulation · Le relais attribue le numéro 128. Le texte reste chiffré.",
      "Simulation · B déchiffre la note n° 128. À vos claviers !",
    ] : [
      "Simulation · A encrypts “Can you review my PR?”",
      "Simulation · The relay assigns number 128. The text stays encrypted.",
      "Simulation · B decrypts note #128. Time to review!",
    ];
    let timers = [];
    stopSimulation = () => {
      timers.forEach(clearTimeout);
      timers = [];
      drawing.classList.remove("simulating");
      caption.textContent = original;
      simulate.disabled = false;
    };
    simulate.onclick = () => {
      showStep(0);
      simulate.disabled = true;
      drawing.classList.add("simulating");
      caption.textContent = labels[0];
      timers = [
        setTimeout(() => caption.textContent = labels[1], 1100),
        setTimeout(() => caption.textContent = labels[2], 2550),
        setTimeout(stopSimulation, 5600),
      ];
    };
  }

  function showStep(index) {
    stopSimulation();
    active = index;
    walk.hidden = !index;
    $("figcaption").hidden = !!index;
    $("#play").setAttribute("aria-pressed", String(!!index));
    drawing.querySelectorAll("[data-step]").forEach(part => {
      part.classList.toggle("dim", !!index && +part.dataset.step !== index);
    });
    if (!index) return;
    $(".walk output").textContent = index + " / " + steps.length;
    $("#prev").disabled = index === 1;
    $("#next").disabled = index === steps.length;
    $(".walk [aria-live]").replaceChildren(...Array.from(steps[index - 1].children, el => el.cloneNode(true)));
    if (drawing.scrollWidth > drawing.clientWidth) {
      const target = Array.from(drawing.querySelectorAll('[data-step="' + index + '"]'))
        .find(node => node.getBoundingClientRect().width);
      if (target) {
        const rect = target.getBoundingClientRect();
        drawing.scrollLeft += rect.x - drawing.getBoundingClientRect().x + (rect.width - drawing.clientWidth) / 2;
      }
    }
  }
  $("#play").onclick = () => showStep(active ? 0 : 1);
  $("#prev").onclick = () => showStep(active - 1);
  $("#next").onclick = () => showStep(active + 1);
  $("#stop").onclick = () => { showStep(0); $("#play").focus(); };

  const canvas = $(".canvas");
  // Move the original figure so zoom uses the current palette and unique SVG IDs.
  const image = $(".drawing > svg");
  let scale = 1;
  function zoom(next) {
    scale = next;
    image.style.width = scale * 100 + "%";
    $("#viewer output").textContent = Math.round(scale * 100) + "%";
    $("#plus").disabled = scale >= 4;
    $("#minus").disabled = scale <= 1;
  }
  $("#expand").onclick = () => {
    showStep(0);
    drawing.style.height = drawing.offsetHeight + "px";
    canvas.append(image);
    viewer.showModal();
    zoom(viewer.clientWidth < 640 ? 2 : 1);
    canvas.scrollTo(0, 0);
  };
  viewer.onclose = () => {
    image.style.width = "";
    drawing.prepend(image);
    drawing.style.height = "";
  };
  $("#plus").onclick = () => zoom(scale + 0.5);
  $("#minus").onclick = () => zoom(scale - 0.5);
  $("#exit").onclick = () => viewer.close();
}
