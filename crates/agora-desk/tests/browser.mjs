// A false browser: the document, the clock and the requests, as far as the page uses them.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const read = (name) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
/** The scripts of the page, in the order of the page. A mutation comes in the place of one. */
export const SCRIPTS = ["texts.js", "screens.js", "page.js"].map((name) =>
  process.env.MUTANT?.endsWith(`-${name}`) ? readFileSync(process.env.MUTANT, "utf8") : read(name),
);
const HTML = read("page.html");
const VOID = ["meta", "link", "input"];
const TAG = /<(\/?)([a-z][a-z0-9]*)((?:\s+[a-z-]+(?:="[^"]*")?)*)\s*>/g;

/** Lets the script go as far as it can without the clock or the server. */
export const settle = () => new Promise((done) => setImmediate(done));

class Node {
  parentNode = null;
  childNodes = [];
  get isConnected() {
    return this.parentNode?.isConnected ?? false;
  }
  remove() {
    if (!this.parentNode) return;
    const { childNodes } = this.parentNode;
    childNodes.splice(childNodes.indexOf(this), 1);
    this.parentNode = null;
    // A browser forgets the focus of what leaves the document, also to come back at once.
    this.tab.blur();
  }
  insertBefore(node, next) {
    node.remove();
    const at = next === null ? this.childNodes.length : this.childNodes.indexOf(next);
    assert.ok(at >= 0, "the next node is a child");
    this.childNodes.splice(at, 0, node);
    node.parentNode = this;
  }
}
class Text extends Node {
  constructor(tab, data) {
    super();
    Object.assign(this, { tab, data });
  }
  get textContent() {
    return this.data;
  }
}
class Element extends Node {
  attributes = new Map();
  dataset = {};
  classList = { toggle() {} };
  constructor(tab, tag) {
    super();
    Object.assign(this, { tab, tag });
  }
  get isConnected() {
    return this.tag === "html" || super.isConnected;
  }
  get id() {
    return this.getAttribute("id") ?? "";
  }
  get hidden() {
    return this.attributes.has("hidden");
  }
  set hidden(value) {
    if (value) this.setAttribute("hidden", "");
    else this.removeAttribute("hidden");
  }
  get shown() {
    return !this.hidden && (this.tag === "html" || (this.parentNode?.shown ?? false));
  }
  get value() {
    return this.typed ?? this.getAttribute("value") ?? (this.tag === "textarea" ? this.textContent : "");
  }
  set value(value) {
    this.typed = value;
  }
  get checked() {
    return this.ticked ?? this.attributes.has("checked");
  }
  get textContent() {
    return this.childNodes.map((node) => node.textContent).join("");
  }
  set textContent(words) {
    for (const node of [...this.childNodes]) node.remove();
    if (words !== "") this.insertBefore(new Text(this.tab, String(words)), null);
  }
  getAttribute(name) {
    return this.attributes.get(name) ?? null;
  }
  setAttribute(name, value) {
    assert.equal(typeof value, "string");
    assert.ok(!name.startsWith("on"), "the policy forbids a script in an attribute");
    this.attributes.set(name, value);
    if (name.startsWith("data-")) this.dataset[name.slice(5)] = value;
  }
  removeAttribute(name) {
    this.attributes.delete(name);
  }
  addEventListener(kind, act) {
    this[`on${kind}`] = act;
  }
  /** Out of sight above the window, when the test says so. */
  getBoundingClientRect() {
    return { top: this.tab.above ? -1 : 1 };
  }
  scrollIntoView() {
    this.tab.looked = this.id;
  }
  /** A browser gives the focus to nothing that is hidden, nor to a text without `tabindex`. */
  focus() {
    const takes = ["input", "textarea", "button", "a", "summary"].includes(this.tag);
    if ((takes || this.attributes.has("tabindex")) && this.shown) this.tab.held = this;
  }
  /** This element, then all that it holds, in the order of the document. */
  *all() {
    yield this;
    for (const node of this.childNodes) if (node instanceof Element) yield* node.all();
  }
}

/** A tab that opens the page. Each request waits in `asked` until the test answers it. */
export class Tab {
  constructor({ session, blocked = false, languages = ["en"], hash = "" } = {}) {
    this.now = 0;
    this.timers = [];
    this.asked = [];
    this.stored = new Map(session ? [["session", session]] : []);
    let parent = null;
    for (const [, end, tag, all] of HTML.replaceAll("\n", " ").matchAll(TAG)) {
      if (end) {
        parent = parent.parentNode;
        continue;
      }
      const element = new Element(this, tag);
      for (const [, name, value] of all.matchAll(/([a-z-]+)(?:="([^"]*)")?/g)) {
        element.setAttribute(name, value ?? "");
      }
      if (parent) parent.insertBefore(element, null);
      else this.root = element;
      if (tag === "body") this.body = element;
      if (!VOID.includes(tag)) parent = element;
    }
    this.held = this.body;
    const tab = this;
    this.document = {
      documentElement: this.root,
      getElementById: (id) => this.at(id) ?? null,
      querySelectorAll: () => [...this.root.all()].filter((e) => e.dataset.text),
      createElement: (tag) => new Element(this, tag),
      createTextNode: (data) => new Text(this, data),
      get activeElement() {
        return tab.held;
      },
    };
    this.listeners = {};
    this.location = {
      get hash() {
        return hash && `#${hash}`;
      },
      set hash(next) {
        hash = next.replace("#", "");
        tab.listeners.hashchange();
      },
    };
    const world = {
      document: this.document,
      location: this.location,
      navigator: { languages },
      URL,
      crypto: { randomUUID: () => `key-${(this.keys = (this.keys ?? 0) + 1)}` },
      addEventListener: (kind, act) => (this.listeners[kind] = act),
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
    vm.createContext(world);
    for (const script of SCRIPTS) vm.runInContext(script, world);
  }
  blur() {
    if (this.held && !this.held.isConnected) this.held = this.body;
  }
  at(id) {
    return [...this.root.all()].find((element) => element.id === id);
  }
  /** The focus, by the identifier of its element or by its words. */
  get focus() {
    return this.held.id || this.held.textContent;
  }
  set focus(id) {
    this.at(id).focus();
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
    void this.at("form").onsubmit({ preventDefault() {} });
    await settle();
  }
  async close() {
    void this.at("close").onclick();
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
