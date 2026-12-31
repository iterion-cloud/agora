"use strict";

// What the person reads. Every text of the page goes through `textContent`, never as HTML.
const TEXTS = {
  fr: {
    linking: "Connexion…",
    linked: "Relié",
    cut: "Coupé",
    busy: "Trop de connexions. La page réessaie.",
    trouble: (why) => `Agora signale un problème : ${why}`,
    close: "Fermer la séance",
    menu: "Menu",
    open: "La page est ouverte",
    empty: "Il n’y a encore rien ici.",
    locked: "Ouvre ta page",
    phrase: "Ta phrase",
    hint: "Celle que tu as choisie sur cet ordinateur.",
    unlock: "Ouvrir",
    opening: "Ouverture…",
    left: "La séance n’est peut-être pas fermée. Réessaie.",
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
    busy: "Too many connections. The page tries again.",
    trouble: (why) => `Agora reports a problem: ${why}`,
    close: "Close the session",
    menu: "Menu",
    open: "The page is open",
    empty: "There is nothing here yet.",
    locked: "Open your page",
    phrase: "Your passphrase",
    hint: "The one you chose on this computer.",
    unlock: "Open",
    opening: "Opening…",
    left: "The session may still be open. Try again.",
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

// The token stays in the tab, and a browser may give it back to a tab that it opens again. It goes
// in a header, never in an address or a cookie.
let token = sessionStorage.getItem("session");
let mark = "0";
let wake = () => {};

function call(route, headers, body) {
  if (token !== null) headers["Agora-Session"] = token;
  headers["Content-Type"] = "application/octet-stream";
  return fetch(route, { method: "POST", headers, body });
}

function show(state, words = text[state]) {
  const link = at("link");
  if (link.textContent === words) return;
  link.dataset.state = state;
  link.classList.toggle("wrong", !["linking", "linked"].includes(state));
  link.textContent = words;
}

/** Shows what an answer says of the program. It is linked when it answers what it was asked, or
 * that the session is over. */
function judge(answer, why) {
  if (answer.ok || answer.status === 401) show("linked");
  else if (answer.status === 503) show("busy");
  else show("trouble", text.trouble(why));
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
  at("left").textContent = "";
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
    const wrong = answer.status === 422;
    const wait = answer.headers.get("Retry-After");
    if (answer.ok) {
      token = said;
      sessionStorage.setItem("session", token);
    } else if (wait !== null) {
      words = text.wait(time(Number(wait)));
      if (wrong) words = `${text.wrong} ${words}`;
    } else if (wrong) {
      words = text.wrong;
    } else {
      words = answer.status === 503 ? text.busy : text.failed(said);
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
  // Until the program says that the session is over, a copy of the token may still open it.
  const used = token;
  at("left").textContent = "";
  try {
    const answer = await call("/api/do", { "Agora-Do": "close" }, "");
    judge(answer, await answer.text());
    if (answer.ok || answer.status === 401) {
      if (token === used) forget();
      return;
    }
  } catch {
    show("cut");
  }
  at("left").textContent = text.left;
}

/** Waits for news, again and again. It is also how the page knows that it is linked. */
async function listen() {
  for (;;) {
    const used = token;
    let rest = true;
    try {
      // An answer comes with the news: until the page is linked, it does not wait for them.
      const headers = { "Agora-Mark": mark };
      if (at("link").dataset.state !== "linked") headers["Agora-Wait"] = "no";
      const answer = await call("/api/news", headers, "");
      judge(answer, await answer.text());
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
