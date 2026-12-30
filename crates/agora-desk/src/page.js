"use strict";

// What the person reads. Every text of the page goes through `textContent`, never as HTML.
const TEXTS = {
  fr: {
    linking: "Connexion…",
    linked: "Relié",
    cut: "Coupé",
    close: "Fermer la séance",
    menu: "Menu",
    open: "La page est ouverte",
    empty: "Il n’y a encore rien ici.",
    locked: "Ouvre ta page",
    phrase: "Ta phrase",
    hint: "Celle que tu as choisie sur cet ordinateur.",
    unlock: "Ouvrir",
    opening: "Ouverture…",
    ended: "La séance est fermée. Donne ta phrase pour continuer.",
    wrong: "Ce n’est pas la bonne phrase.",
    wait: (time) => `Trop d’erreurs. Réessaie dans ${time}.`,
    failed: (why) => `La page n’a pas pu s’ouvrir : ${why}`,
    gone: "Agora ne répond pas. Lance « agora desk » dans un terminal.",
    seconds: (n) => (n > 1 ? `${n} secondes` : "1 seconde"),
    minutes: (n) => `${n} minutes`,
  },
  en: {
    linking: "Connecting…",
    linked: "Connected",
    cut: "Cut off",
    close: "Close the session",
    menu: "Menu",
    open: "The page is open",
    empty: "There is nothing here yet.",
    locked: "Open your page",
    phrase: "Your passphrase",
    hint: "The one you chose on this computer.",
    unlock: "Open",
    opening: "Opening…",
    ended: "The session is closed. Give your passphrase to go on.",
    wrong: "This is not the right passphrase.",
    wait: (time) => `Too many errors. Try again in ${time}.`,
    failed: (why) => `The page could not open: ${why}`,
    gone: "Agora does not answer. Run “agora desk” in a terminal.",
    seconds: (n) => (n > 1 ? `${n} seconds` : "1 second"),
    minutes: (n) => `${n} minutes`,
  },
};
const lang = navigator.languages.map((l) => l.slice(0, 2).toLowerCase()).find((l) => TEXTS[l]) ?? "en";
const text = TEXTS[lang];
const at = (id) => document.getElementById(id);

/** How long the page rests before it asks again, when it has no session or no answer. */
const REST = 3000;

// The token lives as long as the tab. It goes in a header, never in an address or a cookie.
let token = sessionStorage.getItem("session");
let mark = "0";
let wake = () => {};

function call(route, headers, body) {
  if (token !== null) headers["Agora-Session"] = token;
  headers["Content-Type"] = "application/octet-stream";
  return fetch(route, { method: "POST", headers, body });
}

function show(state) {
  const link = at("link");
  if (link.dataset.state === state) return;
  link.dataset.state = state;
  link.textContent = text[state];
}

function say(words) {
  at("said").textContent = words;
  at("phrase").setAttribute("aria-invalid", String(words !== ""));
}

/** Shows the lock or the room, for the session that the page has or not. */
function turn(words = "") {
  const open = token !== null;
  at("room").hidden = at("close").hidden = !open;
  at("lock").hidden = open;
  document.title = `${open ? text.open : text.locked} · Agora`;
  say(words);
  at(open ? "title" : "phrase").focus();
}

function forget(words) {
  token = null;
  sessionStorage.removeItem("session");
  turn(words);
}

function time(seconds) {
  return seconds > 60 ? text.minutes(Math.ceil(seconds / 60)) : text.seconds(seconds);
}

async function unlock(event) {
  event.preventDefault();
  const button = at("unlock");
  if (button.getAttribute("aria-disabled") === "true") return;
  button.setAttribute("aria-disabled", "true");
  button.textContent = text.opening;
  say("");
  const phrase = at("phrase");
  let words;
  try {
    // The same letters can be typed as different bytes: NFC gives them one form.
    const answer = await call("/api/do", { "Agora-Do": "unlock" }, phrase.value.normalize("NFC"));
    const said = await answer.text();
    show("linked");
    const wait = answer.headers.get("Retry-After");
    if (answer.ok) {
      token = said;
      sessionStorage.setItem("session", token);
    } else if (wait !== null) {
      words = text.wait(time(Number(wait)));
      if (answer.status === 403) words = `${text.wrong} ${words}`;
    } else {
      words = answer.status === 403 ? text.wrong : text.failed(said);
    }
  } catch {
    show("cut");
    words = text.gone;
  }
  phrase.value = "";
  button.removeAttribute("aria-disabled");
  button.textContent = text.unlock;
  turn(words);
  wake();
}

async function close() {
  // The page forgets the token even when nobody answers: then the program is gone, and the
  // session with it.
  const left = call("/api/do", { "Agora-Do": "close" }, "");
  forget();
  try {
    await left;
  } catch {
    show("cut");
  }
}

/** Waits for news, again and again. It is also how the page knows that it is linked. */
async function listen() {
  for (;;) {
    const used = token;
    let rest = true;
    try {
      const answer = await call("/api/news", { "Agora-Mark": mark }, "");
      await answer.arrayBuffer();
      show("linked");
      if (answer.ok) {
        mark = answer.headers.get("Agora-Mark");
        rest = false;
      } else if (answer.status === 401 && used !== null && used === token) {
        forget(text.ended);
      }
    } catch {
      show("cut");
    }
    if (rest) {
      await new Promise((done) => {
        wake = done;
        setTimeout(done, REST);
      });
    }
  }
}

document.documentElement.lang = lang;
for (const part of document.querySelectorAll("[data-text]")) {
  part.textContent = text[part.dataset.text];
}
at("menu").setAttribute("aria-label", text.menu);
at("form").addEventListener("submit", unlock);
at("close").addEventListener("click", close);
show("linking");
turn();
listen();
