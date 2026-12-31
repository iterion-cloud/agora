"use strict";

// The screens. Each one is drawn whole, from the last state that the program gave and from what the
// person is doing here. See `docs/screens.md`.

let state;
let ui;
/** Forgets all that a session showed. */
function empty() {
  state = null;
  ui = { panel: null, address: null, sheet: null, past: null, busy: false, draft: 1 };
  at("notice").textContent = at("note").textContent = "";
  fill(at("tabs"), []);
  fill(at("screen"), []);
}

// ---- The document ----

/** An element to draw. With a `key`, it is the same one from one drawing to the next. */
function h(tag, props, ...kids) {
  return { tag, props: props ?? {}, kids: kids.flat(9).filter((kid) => kid || kid === 0) };
}

/** Makes the children of an element these ones. What was there already stays in place, with its
 * focus and what the person typed in it. */
function fill(parent, kids) {
  const old = [...parent.childNodes];
  const nodes = kids.map((kid) => {
    const plain = typeof kid !== "object";
    const name = plain ? "text" : `${kid.tag} ${kid.props.key ?? ""}`;
    const found = old.findIndex((node) => node.made === name);
    if (found >= 0) return old.splice(found, 1)[0];
    const node = plain ? document.createTextNode("") : document.createElement(kid.tag);
    node.made = name;
    return node;
  });
  for (const node of old) node.remove();
  kids.forEach((kid, i) => {
    const node = nodes[i];
    if (parent.childNodes[i] !== node) parent.insertBefore(node, parent.childNodes[i] ?? null);
    if (typeof kid !== "object") {
      if (node.data !== String(kid)) node.data = String(kid);
      return;
    }
    const before = node.props ?? {};
    for (const name of new Set([...Object.keys(before), ...Object.keys(kid.props)])) {
      const value = kid.props[name];
      if (name === "key" || value === before[name]) continue;
      if (name.startsWith("on")) node[name] = value ?? null;
      else if (value === undefined || value === null || value === false) node.removeAttribute(name);
      else node.setAttribute(name, value === true ? "" : String(value));
    }
    node.props = kid.props;
    fill(node, kid.kids);
  });
}

// The signs that no screen shows, or that reorder a text, and those that only show after another
// one. The list is the one of `agora.message/0`.
const HIDDEN =
  /[\0-\x08\x0b-\x1f\x7f-\x9f\xad\u034f\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b\u2028-\u202e\u2060-\u206f\u3164\ufe00-\ufe0d\ufeff\uffa0\ufff0-\ufffb\u{1bca0}-\u{1bca3}\u{1d173}-\u{1d17a}\u{e0000}-\u{e0fff}]|(?<![^\s\u061c\u200c-\u200f\ufe0e\ufe0f])[\u061c\u200c-\u200f\ufe0e\ufe0f](?<![\ufe0e\ufe0f]\u200d)/gu;

/** A text from elsewhere, with its hidden signs in sight. */
function seen(words) {
  const kids = [];
  let from = 0;
  for (const { 0: sign, index } of words.matchAll(HIDDEN)) {
    const code = `U+${sign.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}`;
    kids.push(words.slice(from, index), h("mark", null, text.hiddenSign(code)));
    from = index + sign.length;
  }
  return [...kids, words.slice(from)];
}
const exact = (words) => h("p", { class: "text", dir: "auto" }, seen(words));
/** What the program says, in the language of the page. */
const said = (words) => words && seen(words[lang]);
/** A name that someone else chose. */
const theirs = (name) => h("bdi", { class: "theirs" }, h("span", { class: "aside" }, text.theirs), seen(name));
/** A name that the person gave, or none. */
function who({ id, name, mine, agent }) {
  if (mine && !agent) return text.you;
  return name ? h("strong", null, name) : [text.unnamed(agent), " ", h("code", null, id.slice(0, 8))];
}
const list = (kids) => kids.flatMap((kid, i) => (i ? [", ", kid] : [kid]));
const terms = (...pairs) =>
  h("dl", null, pairs.filter(([, value]) => value).map(([name, value]) => [h("dt", null, name), h("dd", null, value)]));
const command = (line) => h("pre", { tabindex: 0 }, line);
const date = (time) =>
  new Intl.DateTimeFormat(lang, { dateStyle: "medium", timeStyle: "short" }).format(time * 1000);

const button = (label, act, props) =>
  h("button", { type: "button", onclick: act, "aria-disabled": ui.busy && "true", ...props }, label);
function form(key, label, act, ...kids) {
  const onsubmit = (event) => {
    event.preventDefault();
    act();
  };
  return h("form", { key, onsubmit }, kids, h("button", { type: "submit", "aria-disabled": ui.busy && "true" }, label));
}
const field = (id, label, hint, props) => [
  h("label", { for: id }, label),
  hint && h("p", { id: `${id}-hint`, class: "quiet" }, hint),
  h(props?.tag ?? "input", { id, required: true, autocomplete: "off", spellcheck: "false", "aria-describedby": hint && `${id}-hint`, ...props }),
];
/** Choices of one kind, each with what it means. The first one is taken at the start. */
const choices = (type, name, legend, options) =>
  h("fieldset", null, h("legend", null, legend), options.map(([value, [label, help], off], i) =>
    h("label", { class: "choice", for: `${name}-${value}` },
      h("input", { type, name, id: `${name}-${value}`, checked: type === "radio" && i === 0, disabled: off }),
      h("span", null, label, help && h("span", { class: "quiet" }, help)))));
const chosen = (name, values) => values.filter((value) => at(`${name}-${value}`)?.checked);

// ---- What the person asks ----

/** One request at a time. What makes everything stop does not wait for its turn. */
async function ask(name, fields = {}) {
  const first = name === "stop";
  if (ui.busy && !first) return {};
  const [used, mine] = [token, ui];
  if (!first) mine.busy = true;
  notice();
  draw();
  let answer = {};
  try {
    const body = JSON.stringify(fields);
    const got = await call("/api/do", { "Agora-Do": name }, body, AbortSignal.timeout(PATIENCE));
    const words = await got.text();
    if (used !== token) return {};
    judge(got, words);
    if (got.status === 401) forget(text.ended);
    else if (!got.ok) notice(got.status === 503 ? text.full : text.trouble(words));
    else answer = JSON.parse(words);
    if (answer.refused) notice(said(answer.refused.words));
  } catch {
    if (used !== token) return {};
    show("cut");
    notice(text.lost);
  }
  if (!first) mine.busy = false;
  draw();
  return answer;
}
/** What went wrong, or what was done. Each request starts without either. */
function notice(wrong = "", done = "") {
  fill(at("notice"), [wrong].flat());
  at("note").textContent = done;
}

async function stop(agent) {
  const { done } = await ask("stop", agent ? { agent } : {});
  if (!done) return;
  const failed = done.failed.map(({ id, words }) => [agentName(id), ": ", said(words), " "]);
  notice(failed.flat(9), text.stopped(done.here.length) + text.told(done.told.length));
}
/** Shows what would be signed, for a goal or for the rest of a gesture. */
async function review(what) {
  const { done } = await ask("show", { ...what, lang });
  if (done) open({ name: "sign", what, ...done });
}
async function confirm() {
  const { what, digest } = ui.panel;
  const { done, refused } = await ask("confirm", { ...what, digest, lang });
  if (refused?.code === "changed") {
    open({ name: "sign", what, text: refused.text, digest: refused.digest });
    notice(text.changed);
  } else if (done) {
    ui.sheet = null;
    open(null);
    notice("", what.goal?.draft ? text.released : text.begun);
  }
}
async function address(name, fields) {
  const { done } = await ask(name, fields);
  if (!done) return;
  const safe = /^https:\/\/|^http:\/\/127\.0\.0\.1:/.test(done.address);
  ui.address = safe ? { of: fields.gesture, url: done.address } : null;
  if (!safe) notice(text.badAddress);
  draw();
}
const approval = (of) => ui.address && ui.address.of === of && [
  h("p", null, text.approveHelp),
  h("p", { class: "text" }, seen(ui.address.url)),
  h("a", { href: ui.address.url, target: "_blank", rel: "noopener noreferrer" }, text.approveLink(new URL(ui.address.url).host)),
];

// ---- The screens ----

const agentName = (id) => state?.agents.find((agent) => agent.id === id)?.name ?? id.slice(0, 8);
const isHome = ({ log }) => state.agents.some(({ home }) => home === log);
/** A channel by its log. The home of an agent has the name that the person gave to this agent. */
function channel(log) {
  const home = state.agents.find((agent) => agent.home === log);
  if (home) return [text.homeOf, " ", h("strong", null, home.name)];
  const known = state.channels.find((channel) => channel.log === log);
  return known ? theirs(known.name) : h("code", null, log.slice(0, 8));
}

function signing({ text: words }) {
  const [effect, ...rest] = words.split("\n");
  return [
    h("p", { class: "quiet" }, text.signHelp),
    h("div", { class: "sign" }, h("p", { class: "text effect", dir: "auto" }, seen(effect)), exact(rest.join("\n"))),
    h("div", { class: "row" }, button(text.confirm, confirm, { class: "act" }), button(text.cancel, () => open(null))),
  ];
}

function gesture({ id, goal, name, steps, next, why }) {
  const acts = {
    confirm: () => button(text.review, () => review({ gesture: id }), { class: "act" }),
    approve: () => [approval(id), button(text.getAddress, () => address("approve", { gesture: id }))],
    start: () => command("agora up"),
  };
  return h("article", { key: id },
    h("h2", null, text.goal[goal], name && [" ", h("strong", null, name)]),
    h("ol", { class: "steps" }, steps.map(({ step, state, who: guest }, i) =>
      h("li", { class: state }, goal === "found" ? text.foundStep[i] : text.step[step], guest && [" : ", who(guest)], h("span", { class: "quiet" }, ` (${text.progress[state]})`)))),
    h("p", { class: next === "refused" && "wrong" }, text.next[next], why && [" ", said(why)]),
    acts[next]?.(),
    goal !== "found" && h("details", null, h("summary", null, text.forget), h("p", null, text.forgetHelp),
      button(text.forget, async () => {
        const { done } = await ask("forget", { gesture: id });
        if (done) notice("", done.left[lang]);
      })));
}
const under = (...goals) => state.gestures.filter(({ goal }) => goals.includes(goal)).map(gesture);

function setup() {
  if (state.setup === "link") {
    return [h("h2", null, text.linkTitle), h("p", null, text.linkHelp),
      approval() || form("link", text.linkButton, () => address("link", { server: at("server").value.trim() }),
        field("server", text.server, text.serverHint, { type: "url" }))];
  }
  if (state.setup === "founding") return [h("h2", null, text.founding), under("found")];
  const { kind = "organisation", code, step = "draw" } = ui.sheet ?? {};
  const move = (sheet) => {
    ui.sheet = sheet;
    focus();
  };
  const reveal = async () => {
    const { done } = await ask("code", { kind });
    if (done) move({ kind, step: "copy", code: done.code });
  };
  const check = async () => {
    const { done } = await ask("typed", { kind, code: at("typed").value });
    if (done) move(kind === "organisation" ? { kind: "recovery" } : { step: "found" });
  };
  const steps = {
    draw: () => [h("p", null, text[`${kind}Help`]), kind === "organisation" && h("p", null, text.existing), button(text.draw, reveal, { class: "act" })],
    copy: () => [h("p", null, text[`${kind}Copy`]),
      h("ol", { class: "code", "aria-label": text[kind] }, code.split("-").map((group) => h("li", null, group))),
      h("div", { class: "row" }, button(text.copied, () => move({ kind, step: "type" }), { class: "act" }), button(text.another, reveal))],
    type: () => [form("typed", text.check, check, field("typed", text[kind], text[`${kind}Type`], { autocapitalize: "characters" })), button(text.another, reveal)],
    found: () => [h("p", null, text.foundHelp), button(text.goOn, () => review({ goal: { found: {} } }), { class: "act" })],
  };
  return [h("h2", null, step === "found" ? text.foundTitle : text[`${kind}Title`]), h("div", { key: kind + step }, steps[step]())];
}

const waiting = () => state.gestures.filter(({ next }) => next !== "later");
const pending = () => state.drafts.length + state.alerts.length + waiting().length;

function draft({ id, agent, channel: log, kind, to, text: words, why, sources, day }) {
  const go = (scope) => () => review({ goal: { draft: { id, scope } } });
  return h("article", { key: id },
    h("h2", null, text.draftTitle),
    terms([text.draftFrom, [who(agent), ` · ${text.kind[kind] ?? kind}`]], [text.draftIn, channel(log)], [text.draftTo, to.length ? list(to.map(who)) : text.everyone]),
    exact(words),
    h("h3", null, text.whyHeld),
    h("ul", null, why.map((reason) => h("li", null, text.why[reason] ?? reason,
      reason === "wider_audience" && [" ", text.sources, " ", list(sources.map(theirs)), "."]))),
    h("div", { class: "row" }, button(text.letGo, go("once"), { class: "act" }), day && button(text.letDay, go("day")),
      button(text.refuse, async () => (await ask("decline", { draft: id })).done && notice("", text.declined))));
}
const alarm = ({ words, channel: log, owner }) =>
  h("article", { class: "alarm" }, h("h2", null, text.alert), h("p", null, said(words)), log && h("p", null, channel(log)),
    owner && h("p", null, text.noButton));

function decide() {
  const first = !state.agents.length ? ["agent", text.firstAgent, text.addAgent]
    : state.channels.every(isHome) && ["channel", text.firstChannel, text.addChannel];
  return [state.alerts.map(alarm), state.drafts.map(draft), waiting().map(gesture),
    !pending() && h("p", null, text.nothing),
    first && !state.gestures.length && [h("p", null, first[1]), button(first[2], () => open({ name: first[0] }), { class: "act" })]];
}

function channels() {
  if (state.open) return conversation();
  const sorted = [...state.channels.filter((room) => !isHome(room)), ...state.channels.filter(isHome)];
  const entry = ({ log, stands }) => h("li", { key: log, class: "row" },
    button(channel(log), () => ask("open", { log }).then(focus)), h("span", { class: "quiet" }, text.stands[stands]));
  return [under("channel"), state.channels.length ? h("ul", { class: "rows" }, sorted.map(entry)) : h("p", null, text.noChannel),
    state.agents.length ? button(text.addChannel, () => open({ name: "channel" }), { class: "act" }) : h("p", null, text.firstAgent),
    h("p", { class: "quiet" }, text.legend)];
}

/** Keeps the earlier messages that were asked for, as long as nothing is missing in between. */
function gather() {
  const { open } = state;
  const past = ui.past?.log === open?.log && ui.past;
  const last = past && past.messages.at(-1)?.number;
  const joined = past && open.messages.some(({ number }) => number === last);
  if (!open || !joined) ui.past = open;
  else ui.past = { ...past, messages: [...past.messages.filter(({ number }) => number < open.messages[0].number), ...open.messages] };
}
function conversation() {
  const { log, messages, more } = ui.past;
  const room = state.channels.find((channel) => channel.log === log);
  const earlier = async () => {
    const { done } = await ask("earlier", { log, before: messages[0].number });
    if (!done || ui.past?.log !== log) return;
    ui.past = { log, more: done.more, messages: [...done.messages, ...ui.past.messages] };
    draw();
  };
  const send = async () => {
    const [to] = chosen("to", room.members.map(({ id }) => id));
    const { done } = await ask("write", { log, to: to ? [to] : [], text: at("message").value, key: ui.key ??= crypto.randomUUID() });
    if (!done) return;
    ui.key = null;
    ui.draft += 1;
    notice("", text.sent);
    draw();
    at("message").focus();
  };
  const message = ({ number, time, by, session, kind, to, text: words }) => h("li", { key: number },
    h("p", { class: "quiet" }, who(by), session && [", ", text.session, " ", theirs(session)], to.length > 0 && [" → ", list(to.map(who))], ` · ${text.kind[kind] ?? kind} · ${date(time)}`),
    exact(words));
  return [button(text.back, () => ask("open", { log: null }).then(focus)), h("h2", null, channel(log)),
    terms([text.stands[room.stands], room.why ? said(room.why) : text.channelClass[room.class][0]], [text.members, list(room.members.map(who))], [text.enteredBy, who(room.by)]),
    more && button(text.earlier, earlier),
    messages.length ? h("ol", { class: "messages" }, messages.map(message)) : h("p", null, text.noMessage),
    room.stands !== "over" && form(`write ${log} ${ui.draft}`, text.send, send,
      field("message", text.message, null, { tag: "textarea", rows: 3 }),
      choices("radio", "to", text.draftTo, [["all", [text.everyone]], ...room.members.filter(({ agent }) => agent).map(({ id, name }) => [id, [name ?? id.slice(0, 8)]])])),
    h("p", { class: "quiet" }, text.legend)];
}
const NAME = { pattern: "[a-z][a-z0-9\\-]*", autocapitalize: "none" };
function newChannel() {
  const [classes, writers] = [Object.keys(text.channelClass), Object.keys(text.writers)];
  const make = () => review({ goal: { channel: { name: at("name").value, class: chosen("class", classes)[0], writers: chosen("writers", writers)[0],
    guests: chosen("guest", state.agents.map(({ id }) => id)) } } });
  return [form("channel", text.goOn, make,
    field("name", text.channelName, text.nameHint, { ...NAME, maxlength: 32 }),
    choices("checkbox", "guest", text.guests, state.agents.map(({ id, name, guest }) => [id, [name, !guest && text.notReady], !guest])),
    choices("radio", "class", text.whoEnters, Object.entries(text.channelClass)),
    choices("radio", "writers", text.whoWrites, Object.entries(text.writers))),
  button(text.cancel, () => open(null))];
}

function agents() {
  const agent = ({ id, name, runs, why, home, settings }) => h("article", { key: id },
    h("h2", null, name), h("p", { class: runs !== "yes" && "wrong" }, text.runs[runs], why && [". ", said(why)]),
    runs === "absent" && [h("p", null, text.absent), command("agora up")],
    runs === "stopped" && h("p", null, text.restart),
    settings.wrong && h("p", { class: "wrong" }, said(settings.wrong)),
    settings.changed && h("p", null, text.settingsChanged),
    h("div", { class: "row" },
      home && !settings.wrong && (settings.changed || runs === "stopped") &&
        button(text.reviewSettings, () => review({ goal: { settings: { agent: id } } }), { class: "act" }),
      home && button(text.write, () => ask("open", { log: home }).then(({ done }) => done && (location.hash = "channels"))),
      runs !== "stopped" && button(text.stop, () => stop(id))),
    h("details", null, h("summary", null, text.settings), h("p", null, h("code", null, seen(settings.path))), h("pre", { tabindex: 0 }, seen(settings.text)),
      h("p", null, text.connect), command(`agora connect claude-code --agent ${name}`)));
  return [under("agent", "settings"), state.agents.length ? state.agents.map(agent) : h("p", null, text.noAgent),
    button(text.addAgent, () => open({ name: "agent" }), { class: "act" })];
}
function newAgent() {
  const presets = Object.keys(text.presets);
  const make = () => review({ goal: { agent: { name: at("name").value, preset: chosen("preset", presets)[0] } } });
  return [form("agent", text.goOn, make, field("name", text.agentName, text.nameHint, { ...NAME, maxlength: 24 }),
    choices("radio", "preset", text.preset, Object.entries(text.presets))), button(text.cancel, () => open(null))];
}

function device() {
  const { account, server, level, token_ends: ends } = state.device;
  return [terms([text.relay, seen(server)], [text.account, h("code", null, seen(account))], [text.level, text.levels[level]],
    [text.tokenEnds, ends ? date(ends) : text.never]), h("p", null, text.sharedHelp)];
}

const SCREENS = { decide, channels, agents, device };
/** What takes the place of a screen until it is done or left. */
const PANELS = { sign: ["signing", signing], channel: ["addChannel", newChannel], agent: ["addAgent", newAgent] };

/** The screen that the address names. */
const screen = () => (state.setup !== "ready" ? "setup" : location.hash.slice(1) in SCREENS ? location.hash.slice(1) : "decide");
function open(panel) {
  ui.panel = panel;
  focus();
}
function focus() {
  draw();
  if (token !== null) at("title").focus();
}
function go() {
  if (token === null || state === null) return;
  notice();
  open(null);
}

/** The program gave its state. */
function tell(next) {
  const before = state && pending();
  if (state && state.setup !== next.setup) notice();
  state = next;
  if (state.setup !== "link" && ui.address?.of === undefined) ui.address = null;
  gather();
  draw();
  if (pending() > before) at("note").textContent = text.pending(pending());
}

function draw() {
  if (at("room").hidden) return;
  if (state === null) return void (at("title").textContent = text.waiting);
  const now = screen();
  const count = now === "setup" ? 0 : pending();
  const [title, body] = PANELS[ui.panel?.name] ?? [now, now === "setup" ? setup : SCREENS[now]];
  at("title").textContent = text[title];
  document.title = `${count ? `(${count}) ` : ""}${text[title]} · Agora`;
  at("stop").hidden = !state.agents.length;
  fill(at("tabs"), now === "setup" ? [] : Object.keys(SCREENS).map((name) =>
    h("li", { key: name }, h("a", { href: `#${name}`, "aria-current": name === now && "page", onclick: () => void (name === now && go()) }, text[name], name === "decide" && count > 0 && ` (${count})`))));
  const held = document.activeElement;
  fill(at("screen"), [h("div", { key: ui.panel?.name ?? now }, body(ui.panel))]);
  // What had the focus is gone: the title takes it, or a keyboard would start again from the top.
  if (held && !held.isConnected) at("title").focus();
}
