// The script of the page, against a false document, a false server and a clock of its own.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const read = (name) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const SCRIPT = process.env.PAGE_JS ? readFileSync(process.env.PAGE_JS, "utf8") : read("page.js");
const HTML = read("page.html");

/** Lets the script go as far as it can without the clock or the server. */
const settle = () => new Promise((done) => setImmediate(done));

class Element {
  constructor(tab, parent, tag, attributes) {
    this.parent = parent;
    this.attributes = attributes;
    this.id = attributes.get("id") ?? "";
    this.hidden = attributes.has("hidden");
    this.value = this.textContent = "";
    this.dataset = {};
    this.children = [];
    if (attributes.has("data-text")) this.dataset.text = attributes.get("data-text");
    this.classList = { toggle() {} };
    // A browser gives the focus to nothing that is hidden, nor to a text that has no `tabindex`.
    const takes = ["input", "button"].includes(tag) || attributes.has("tabindex");
    this.focus = () => void (takes && this.shown && (tab.focus = this.id));
    this.addEventListener = (_, act) => (this.act = act);
  }
  get shown() {
    return !this.hidden && (this.parent?.shown ?? true);
  }
  getAttribute(name) {
    return this.attributes.get(name) ?? null;
  }
  replaceChildren(...children) {
    this.children = children;
  }
  setAttribute(name, value) {
    this.attributes.set(name, value);
  }
  removeAttribute(name) {
    this.attributes.delete(name);
  }
}

/** A tab that opens the page. Each request waits in `asked` until the test answers it. */
class Tab {
  constructor({ session, blocked = false, languages = ["en"] } = {}) {
    this.now = 0;
    this.timers = [];
    this.asked = [];
    this.stored = new Map(session ? [["session", session]] : []);
    this.elements = [];
    let parent = null;
    for (const [, end, tag, all] of HTML.matchAll(/<(\/?)([a-z][a-z0-9]*)((?:\s+[a-z-]+(?:="[^"]*")?)*)\s*>/g)) {
      if (end) {
        parent = parent.parent;
        continue;
      }
      const attributes = [...all.matchAll(/([a-z-]+)(?:="([^"]*)")?/g)];
      const named = new Map(attributes.map(([, name, value]) => [name, value ?? ""]));
      const element = new Element(this, parent, tag, named);
      this.elements.push(element);
      if (!["meta", "link", "input"].includes(tag)) parent = element;
    }
    this.document = {
      documentElement: {},
      getElementById: (id) => this.at(id),
      querySelectorAll: () => this.elements.filter((e) => e.dataset.text),
    };
    const world = {
      document: this.document,
      navigator: { languages },
      fetch: (route, init) => this.fetch(route, init),
      setTimeout: (act, wait) => void this.timers.push({ at: this.now + wait, act }),
      AbortSignal: { timeout: (wait) => ({ at: this.now + wait }) },
    };
    Object.defineProperty(world, "sessionStorage", {
      get: () => {
        if (blocked) throw new Error("the browser keeps nothing for this site");
        return {
          getItem: (key) => this.stored.get(key) ?? null,
          setItem: (key, value) => this.stored.set(key, value),
          removeItem: (key) => this.stored.delete(key),
        };
      },
    });
    vm.runInNewContext(SCRIPT, world);
  }
  at(id) {
    return this.elements.find((element) => element.id === id);
  }
  fetch(route, { method, headers, body, signal }) {
    const name = headers["Agora-Do"] ?? "news";
    // Without these, the server refuses the request.
    const asks = [method, route, headers["Content-Type"]];
    const right = ["POST", name === "news" ? "/api/news" : "/api/do", "application/octet-stream"];
    assert.deepEqual(asks, right);
    return new Promise((done, fail) => {
      const request = { name, headers, body, done, fail };
      this.asked.push(request);
      if (signal) {
        this.timers.push({ at: signal.at, act: () => (this.drop(request), fail(new Error("late"))) });
      }
    });
  }
  drop(request) {
    this.asked = this.asked.filter((other) => other !== request);
  }
  /** The oldest request of this name that waits. */
  waits(name) {
    return this.asked.find((request) => request.name === name);
  }
  async answer(name, status, text = "", headers = {}) {
    const request = this.waits(name);
    assert.ok(request, `the page does not ask for ${name}`);
    this.drop(request);
    if (name === "news" && status === 200) headers = { "Agora-Mark": "0", ...headers };
    request.done({
      ok: status === 200,
      status,
      headers: { get: (key) => headers[key] ?? null },
      text: async () => text,
    });
    await settle();
    return request;
  }
  async cut(name) {
    const request = this.waits(name);
    this.drop(request);
    request.fail(new Error("cut"));
    await settle();
  }
  /** The time goes by, in milliseconds. */
  async wait(time) {
    this.now += time;
    const due = this.timers.filter((timer) => timer.at <= this.now);
    this.timers = this.timers.filter((timer) => timer.at > this.now);
    for (const timer of due) timer.act();
    await settle();
  }
  async submit(phrase) {
    this.at("phrase").value = phrase;
    void this.at("form").act({ preventDefault() {} });
    await settle();
  }
  async close() {
    void this.at("close").act();
    await settle();
  }
  get link() {
    return this.at("link").textContent;
  }
  get said() {
    return this.at("said").textContent;
  }
  /** The view that shows, and where the focus is. */
  get view() {
    const shown = ["lock", "room", "leaving"].filter((id) => this.at(id).shown);
    return `${shown.join("+")} ${this.focus}`;
  }
}

/** A tab with an open session, that waits for its news. */
async function opened(options) {
  const tab = new Tab(options);
  await tab.answer("news", 401);
  await tab.submit("a phrase");
  await tab.answer("unlock", 200, "token-1");
  assert.equal(tab.view, "room title");
  assert.equal(tab.waits("news").headers["Agora-Session"], "token-1");
  return tab;
}

test("a session opens, listens and closes", async () => {
  const tab = new Tab();
  assert.equal(tab.view, "lock phrase");
  assert.equal(tab.link, "Connecting…");
  // Until it is linked, the page does not wait for news.
  assert.equal(tab.waits("news").headers["Agora-Wait"], "no");
  await tab.answer("news", 401);
  assert.equal(tab.link, "Connected");
  // The same letters, typed as other bytes.
  await tab.submit("cle\u0301");
  assert.equal(tab.waits("unlock").body, "cl\u00e9");
  // A second gesture does not ask again.
  await tab.submit("cle\u0301");
  assert.equal(tab.asked.length, 1);
  await tab.answer("unlock", 200, "token-1");
  assert.equal(tab.view, "room title");
  assert.equal(tab.at("phrase").value, "");
  assert.equal(tab.stored.get("session"), "token-1");
  const first = await tab.answer("news", 200, "", { "Agora-Mark": "4" });
  assert.equal(first.headers["Agora-Wait"], undefined);
  assert.equal(first.headers["Agora-Mark"], "0");
  assert.equal(tab.waits("news").headers["Agora-Mark"], "4");
  tab.at("screen").children = ["what this session showed"];
  await tab.close();
  await tab.answer("close", 200);
  assert.equal(tab.view, "lock phrase");
  assert.equal(tab.stored.size, 0);
  assert.deepEqual(tab.at("screen").children, []);
});

test("the page speaks French to a browser that asks for it", async () => {
  const tab = new Tab({ languages: ["de", "fr-CA", "en"] });
  assert.equal(tab.document.documentElement.lang, "fr");
  assert.equal(tab.document.title, "Ouvre ta page · Agora");
  for (const languages of [[], ["ja"]]) {
    assert.equal(new Tab({ languages }).document.documentElement.lang, "en");
  }
});

test("only a wrong passphrase is called wrong", async () => {
  const tab = new Tab();
  const wrong = "This is not the right passphrase.";
  for (const [status, text, headers, said] of [
    [422, "", {}, wrong],
    [422, "", { "Retry-After": "60" }, `${wrong} Too many errors. Try again in 60 seconds.`],
    [429, "", { "Retry-After": "61" }, "Too many errors. Try again in 2 minutes."],
    [403, "another origin", {}, "The page could not open: another origin"],
    [500, "<b>no disk</b>", {}, "The page could not open: <b>no disk</b>"],
    // Nothing tries again in the place of the person.
    [503, "", {}, "Too many connections. Try again in a moment."],
  ]) {
    await tab.submit("a phrase");
    await tab.answer("unlock", status, text, headers);
    assert.equal(tab.said, said);
    assert.equal(tab.view, "lock phrase");
    assert.equal(tab.at("phrase").getAttribute("aria-invalid"), "true");
  }
  await tab.submit("a phrase");
  await tab.cut("unlock");
  assert.equal(tab.said, "Agora does not answer. Run “agora desk” in a terminal.");
  assert.equal(tab.link, "Cut off");
});

test("the page is connected only when the program answers", async () => {
  const tab = await opened();
  for (const [status, text, link] of [
    [500, "no disk", "Agora reports a problem: no disk"],
    [503, "", "Too many connections. The page tries again."],
  ]) {
    await tab.answer("news", status, text);
    assert.equal(tab.link, link);
    // It rests before it asks again, and then does not wait for news.
    await tab.wait(2999);
    assert.equal(tab.asked.length, 0);
    await tab.wait(1);
    assert.equal(tab.waits("news").headers["Agora-Wait"], "no");
  }
  await tab.answer("news", 200);
  assert.equal(tab.link, "Connected");
  await tab.cut("news");
  assert.equal(tab.link, "Cut off");
});

test("a program that stays silent is cut off", async () => {
  const tab = await opened();
  await tab.wait(34_999);
  assert.equal(tab.link, "Connected");
  await tab.wait(1);
  assert.equal(tab.link, "Cut off");
});

test("another program that says yes to everything is cut off", async () => {
  const tab = new Tab();
  await tab.answer("news", 200, "", { "Agora-Mark": undefined });
  assert.equal(tab.link, "Cut off");
  assert.equal(tab.asked.length, 0, "the page rests");
});

test("a session that ends elsewhere brings the lock back", async () => {
  const tab = await opened();
  await tab.answer("news", 401);
  assert.equal(tab.view, "lock phrase");
  assert.equal(tab.said, "The session is closed. Give your passphrase to go on.");
  assert.equal(tab.stored.size, 0);
});

test("the room hides at once, and the token stays until the session is over", async () => {
  const tab = await opened();
  const left = () => tab.at("left").textContent;
  for (const fail of [
    () => tab.answer("close", 503),
    () => tab.cut("close"),
    // The program is there and does not answer.
    () => tab.wait(35_000),
  ]) {
    await tab.close();
    assert.equal(tab.view, "leaving shut");
    assert.equal(tab.document.title, "Closing the session · Agora");
    assert.equal(left(), "");
    await fail();
    assert.equal(tab.view, "leaving shut");
    assert.equal(left(), "The session may still be open. Try again.");
    assert.equal(tab.stored.get("session"), "token-1");
    assert.equal(tab.at("close").hidden, false);
  }
  await tab.close();
  assert.equal(tab.waits("close").headers["Agora-Session"], "token-1");
  await tab.answer("close", 401);
  assert.equal(tab.view, "lock phrase");
  assert.equal(tab.stored.size, 0);
});

test("a new session listens at once, from the start", async () => {
  const tab = await opened();
  await tab.answer("news", 200, "", { "Agora-Mark": "7" });
  await tab.close();
  await tab.answer("close", 200);
  await tab.submit("a phrase");
  await tab.answer("unlock", 200, "token-2");
  // The answer to the first session comes last, and says nothing of the second one.
  const old = await tab.answer("news", 401);
  assert.equal(old.headers["Agora-Session"], "token-1");
  assert.equal(tab.view, "room title");
  const { headers } = tab.waits("news");
  assert.deepEqual([headers["Agora-Session"], headers["Agora-Mark"]], ["token-2", "0"]);
});

test("a late answer to a closing leaves the next session alone", async () => {
  const tab = await opened();
  await tab.close();
  await tab.answer("news", 401);
  await tab.submit("a phrase");
  await tab.answer("unlock", 200, "token-2");
  await tab.answer("close", 401);
  assert.equal(tab.view, "room title");
  assert.equal(tab.stored.get("session"), "token-2");
});

test("the lock keeps its words and the focus while the page asks", async () => {
  const tab = new Tab();
  await tab.answer("news", 401);
  await tab.submit("a phrase");
  await tab.answer("unlock", 422);
  tab.focus = "unlock";
  await tab.answer("news", 401);
  assert.equal(tab.said, "This is not the right passphrase.");
  assert.equal(tab.focus, "unlock");
});

test("every text is in both languages", () => {
  const [, texts] = SCRIPT.match(/const TEXTS = (\{[\s\S]*?\n\});/);
  const { fr, en } = vm.runInNewContext(`(${texts})`);
  assert.deepEqual(Object.keys(fr), Object.keys(en));
});

test("a page that is loaded again keeps its session", async () => {
  const tab = new Tab({ session: "token-1" });
  assert.equal(tab.view, "room title");
  assert.equal(tab.waits("news").headers["Agora-Session"], "token-1");
});

test("a browser that keeps nothing still opens the page", async () => {
  const tab = await opened({ blocked: true });
  await tab.close();
  await tab.answer("close", 200);
  assert.equal(tab.view, "lock phrase");
});
