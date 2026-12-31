"use strict";

// The screens. Each one is drawn whole, from the last state that the program gave and from what the
// person is doing here. See `docs/screens.md`.

let state;
let ui;
/** Forgets all that a session showed. */
function empty() {
  state = null;
  ui = { panel: null, address: null, sheet: null, past: null, busy: false, draft: 1, log: null, typed: {}, leaving: [], turn: 0, sure: new Map(), halts: new Map() };
  at("notice").textContent = at("note").textContent = at("stopped").textContent = "";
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
      // Not as an attribute: the caret then stands at the end of the words that come back.
      else if (name === "value") node.value = value ?? "";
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

// More than three empty lines in a row, or a long run of blanks: what comes after them could stay out
// of sight. The list of blanks is the one of `docs/screens.md`: some of them are hidden signs too.
const BLANK = "[ \\t\\xa0\\u061c\\u1680\\u2000-\\u200a\\u200c-\\u200f\\u202f\\u205f\\u2800\\u3000\\ufe0e\\ufe0f\\ufffc\\u{13441}\\u{13442}\\u{1d159}]";
const gaps = (border) => new RegExp(`\\n(?:${border}${BLANK}*\\n){4,}|${BLANK}{100,}`, "gu");
const EMPTY = gaps("");
/** In a text to sign, the lines of others start with a border: one that holds nothing else is empty. */
const BORDERED = gaps("│?");

/** A text from elsewhere, with its hidden signs in sight, and a long gap as its size. */
function seen(words, empty = EMPTY) {
  const kids = [];
  let from = 0;
  const found = [...words.matchAll(HIDDEN), ...words.matchAll(empty)].sort((a, b) => a.index - b.index || b[0].length - a[0].length);
  for (const { 0: gap, index } of found) {
    // A hidden sign in the middle of a gap is counted with it.
    if (index < from) continue;
    const code = `U+${gap.codePointAt(0).toString(16).toUpperCase().padStart(4, "0")}`;
    const lines = gap.split("\n").length - 2;
    const mark = h("mark", null, lines > 0 ? text.emptyLines(lines) : [...gap].length >= 100 ? text.blanks([...gap].length) : text.hiddenSign(code));
    kids.push(words.slice(from, index), lines > 0 ? ["\n", mark, "\n"] : mark);
    from = index + gap.length;
  }
  return [...kids, words.slice(from)];
}
/** The lines of a text to sign, each one a block, whose rows after the first are set back: a long line
 * does not look like two. One of someone else has its border along all its rows: in the middle of a
 * long one, nothing else says whose it is. From left to right whatever they say, or a row could reach
 * the edge. */
function lines(words) {
  const rows = [[]];
  for (const kid of seen(words, BORDERED).flat()) {
    if (typeof kid === "object") rows.at(-1).push(kid);
    else kid.split("\n").forEach((part, i) => (i ? rows.push([part]) : rows.at(-1).push(part)));
  }
  return rows.map((row) => h("span", { class: String(row[0]).startsWith("│") ? "line others" : "line", dir: "ltr" }, row, "\n"));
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
/** The last second that a date can hold. */
const LAST = 8_640_000_000_000;
const date = (time) =>
  new Intl.DateTimeFormat(lang, { dateStyle: "medium", timeStyle: "short" }).format(Math.min(time, LAST) * 1000);

/** The second click of a double one was meant for what stood there before: it does nothing. */
const once = (act) => (event) => (event?.detail > 1 ? undefined : act());
const button = (label, act, props) =>
  h("button", { key: typeof label === "string" ? label : "", type: "button", onclick: once(act), "aria-disabled": ui.busy && "true", ...props }, label);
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
const choices = (type, name, legend, options, taken = options[0]?.[0], onchange) =>
  h("fieldset", { onchange }, h("legend", null, legend), options.map(([value, [label, help], off]) =>
    h("label", { key: value, class: "choice", for: `${name}-${value}` },
      h("input", { type, name, id: `${name}-${value}`, required: type === "radio", checked: type === "radio" && value === taken, disabled: off }),
      h("span", null, label, help && h("span", { class: "quiet" }, help)))));
const chosen = (name, values) => values.filter((value) => at(`${name}-${value}`)?.checked);

// ---- What the person asks ----

/** How long a text to sign shows before "Confirm" acts, in milliseconds: a press that comes sooner
 * was meant for what stood there before. */
const READ = 1000;

/** One request at a time. What makes everything stop does not wait for its turn, and says what went
 * wrong in a place of its own. */
async function ask(name, fields = {}, wrong = notice) {
  const first = name === "stop";
  if (ui.busy && !first) return {};
  const [used, mine] = [token, ui];
  if (!first) mine.busy = true;
  if (!first) {
    notice();
    // How many stopped was the answer to an earlier press. Who did not stop stays.
    for (const [id, { why }] of mine.halts) if (!why) mine.halts.delete(id);
  }
  mine.counts = false;
  stopped();
  draw();
  let answer = {};
  try {
    const body = JSON.stringify(fields);
    const got = await call("/api/do", { "Agora-Do": name }, body, AbortSignal.timeout(PATIENCE));
    const words = await got.text();
    if (used !== token) return {};
    judge(got, words);
    if (got.status === 401) forget(text.ended);
    else if (!got.ok) wrong(got.status === 503 ? text.full : text.trouble(words));
    else answer = JSON.parse(words);
    if (answer.refused) wrong(said(answer.refused.words));
  } catch {
    if (used !== token) return {};
    show("cut");
    wrong(first ? text.stopLost : text.lost);
  }
  if (!first) mine.busy = false;
  draw();
  if (name !== "write") void leave();
  return answer;
}
/** What went wrong, or what was done. Each request starts without either. */
function notice(wrong = "", done = "") {
  fill(at("notice"), [wrong].flat());
  at("note").textContent = done;
  // The person may be far below, in a long conversation.
  if (wrong.length) at("notice").scrollIntoView({ block: "nearest" });
}

/** What came of the stops, for each agent. It takes the place of no other notice. Who did not stop
 * stays there until another screen opens, and so does a stop that nobody answered. How many comes
 * first: the names may be too many for the window. */
function stopped() {
  const halts = [...ui.halts].map(([id, one]) => ({ id, ...one }));
  const others = halts.filter(({ here }) => !here);
  const here = halts.length - others.length;
  const red = (...words) => h("span", { class: "wrong" }, words, " ");
  fill(at("stopped"), [ui.unsure && red(ui.unsure.words), others.length > 0 && red(text.notStopped(others.length)),
    ui.counts && (here || !others.length) && h("span", null, text.stopped(here), " "),
    ...others.map(({ id, why, told }) => red(agentName(id), ": ", why && [said(why), " "], told && text.told))].filter(Boolean));
}
async function stop(agent) {
  const mine = ui;
  const turn = (mine.turn += 1);
  // The latest press wins, whichever is answered first.
  const unsure = (words) => {
    const later = Math.max(mine.unsure?.turn ?? 0, mine.sure.get(undefined) ?? 0, mine.sure.get(agent) ?? 0);
    if (later <= turn) mine.unsure = { turn, agent, words };
    stopped();
  };
  const { done } = await ask("stop", agent ? { agent } : {}, unsure);
  if (!done || mine !== ui) return;
  const why = new Map(done.failed.map(({ id, words }) => [id, words]));
  for (const id of new Set([...done.here, ...done.told, ...why.keys()])) {
    if (ui.halts.get(id)?.turn > turn) continue;
    ui.halts.set(id, { turn, here: done.here.includes(id), told: done.told.includes(id), why: why.get(id) });
  }
  mine.sure.set(agent, Math.max(turn, mine.sure.get(agent) ?? 0));
  // A stop of one agent says nothing of the others.
  if (ui.unsure?.turn < turn && (!agent || ui.unsure.agent === agent)) ui.unsure = null;
  ui.counts = true;
  if (done.unwritten) unsure(said(done.unwritten));
  settled();
}
/** Forgets that an agent stopped, or would, once the state showed that it did, then that it runs
 * again. That it shows as stopped is no proof for one that did not: its home may have the stop, and
 * not its machine. */
function settled() {
  for (const [id, one] of ui.halts) {
    if (state.agents.find((agent) => agent.id === id)?.runs !== "yes") one.seen = true;
    else if (one.seen) {
      if (one.why) one.told = false;
      else ui.halts.delete(id);
      ui.counts &&= [...ui.halts.values()].some(({ here }) => here);
    }
  }
  stopped();
}

/** Sends the messages one after the other. Each one keeps its place, the one that it is for and its
 * key until the program has it. When one does not leave, those behind it wait for the person too. */
async function leave() {
  const mine = ui;
  const [one] = mine.leaving.filter(({ stays }) => !stays);
  if (!one || mine.busy) return;
  const { log, to, words, key } = one;
  const { done } = await ask("write", { log, to, text: words, key });
  if (mine !== ui) return;
  if (done) {
    mine.leaving = mine.leaving.filter((other) => other !== one);
    // The next one takes this away at once, when there is one.
    notice("", text.sent);
  } else for (const other of mine.leaving) other.stays = true;
  draw();
  void leave();
}
/** The messages that the program does not have yet, of one channel or of all. */
const unsent = (of) => ui.leaving.filter(({ log }) => !of || log === of).map((one) => {
  const { log, to, name, words, key, stays } = one;
  const out = () => (ui.leaving = ui.leaving.filter((other) => other !== one));
  return h("article", { key }, h("h2", null, stays ? text.stays : text.leaves), terms([text.draftIn, !of && channel(log)], [text.draftTo, name]), exact(words),
    stays && h("div", { class: "row" }, button(text.resend, () => ((one.stays = false), draw(), leave())),
      of && !ui.typed[log]?.words && button(text.edit, () => {
        out();
        ui.typed[log] = { words, to: to[0] };
        ui.draft += 1;
        draw();
        at("message")?.focus();
      }), button(text.takeOut, () => (out(), draw()))));
});
/** Shows what would be signed, for a goal or for the rest of a gesture. */
async function review(what) {
  const { done } = await ask("show", { ...what, lang });
  if (done) sign(what, done);
}
function sign(what, { text: words, digest }) {
  const panel = { name: "sign", what, text: words, digest, ready: false };
  open(panel);
  setTimeout(() => ((panel.ready = true), draw()), READ);
}
async function confirm() {
  const { what, digest, ready, text: read } = ui.panel;
  if (!ready) return;
  const { done, refused } = await ask("confirm", { ...what, digest, lang });
  if (refused?.code === "changed") {
    sign(what, refused);
    const why = text.again[refused.why];
    notice(why ? [why, refused.text !== read && ` ${text.otherText}`].filter(Boolean) : text.changed);
  } else if (done) {
    ui.sheet = null;
    open(null);
    notice("", what.goal?.draft ? text.released : text.begun);
  }
}
async function address(name, fields) {
  const { done } = await ask(name, fields);
  if (!done) return;
  const safe = /^https:\/\/|^http:\/\/127\.0\.0\.1:/.test(done.address) && URL.canParse(done.address);
  ui.address = safe ? { of: fields.gesture, url: done.address } : null;
  if (!safe) notice(text.badAddress);
  draw();
}
/** Opens a channel here. The state says so a little later. */
async function enter(log) {
  const { done } = await ask("open", { log });
  if (done) Object.assign(ui, { log, met: state?.open?.log === log, closed: false });
  focus();
  return done;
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
  return [
    h("p", { class: "quiet" }, text.signHelp),
    h("p", { class: "text sign" }, lines(words)),
    h("div", { class: "row" }, button(text.confirm, confirm, { class: "act", "aria-disabled": (ui.busy || !ui.panel.ready) && "true" }), button(text.cancel, () => open(null))),
  ];
}

function gesture({ id, goal, name, steps, next, why, stopped: came }) {
  const acts = {
    confirm: () => button(text.review, () => review({ gesture: id }), { class: "act" }),
    approve: () => [approval(id), button(text.getAddress, () => address("approve", { gesture: id }))],
    start: () => command("agora up"),
  };
  return h("article", { key: id },
    h("h2", null, text.goal[goal], name && [" ", h("strong", null, name)]),
    h("ol", { class: "steps" }, steps.map(({ step, state, who: guest }, i) =>
      h("li", { class: state }, goal === "found" ? text.foundStep[i] : text.step[step], guest && [" : ", who(guest)], h("span", { class: "quiet" }, ` (${text.progress[state]})`)))),
    h("p", { class: next === "refused" && "wrong" }, came && next === "confirm" ? text.stopCame : text.next[next], why && [" ", said(why)]),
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
      ui.address ? [approval(), button(text.back, () => ((ui.address = null), focus()))] : form("link", text.linkButton, () => address("link", { server: at("server").value.trim() }),
        field("server", text.server, text.serverHint, { type: "url" }))];
  }
  // Nobody knows yet whether an organisation lives: nothing here speaks of its sheets.
  if (state.setup === "looking") return [h("h2", null, text.lookingTitle), h("p", null, text.lookingHelp), state.why && h("p", { class: "wrong" }, said(state.why))];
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
    copy: () => [h("p", null, text[`${kind}Older`]), h("p", null, text[`${kind}Copy`]),
      h("ol", { class: "code", "aria-label": text[kind] }, code.split("-").map((group) => h("li", null, group))),
      h("div", { class: "row" }, button(text.copied, () => move({ kind, step: "type" }), { class: "act" }), button(text.another, reveal))],
    type: () => [form("typed", text.check, check, field("typed", text[kind], text[`${kind}Type`], { autocapitalize: "characters" })), button(text.another, reveal)],
    found: () => [h("p", null, text.foundHelp), button(text.goOn, () => review({ goal: { found: {} } }), { class: "act" })],
  };
  return [h("h2", null, step === "found" ? text.foundTitle : text[`${kind}Title`]), h("div", { key: kind + step }, steps[step]())];
}

const waiting = () => state.gestures.filter(({ next }) => next !== "later");
const held = () => state.drafts.filter(({ state: now }) => now !== "released");
/** What waits for a decision. An alert that asks for none is not counted: the tab has a mark for it. */
const pending = () => held().length + state.alerts.filter(({ owner }) => owner).length + waiting().length;

/** The kind of a message is a word of its author: one that this page does not know has a frame. */
const kindOf = (kind) => (Object.hasOwn(text.kind, kind) ? text.kind[kind] : theirs(kind));
const answered = (to) => to && [who(to.by), " · ", to.text ? h("q", { dir: "auto" }, seen(to.text)) : text.unknown, to.cut && [" ", text.onlyStart]];
function draft({ id, agent, channel: log, kind, to, text: words, why, sources, day, reply_to: reply, state: now, stays }) {
  const go = (scope) => () => review({ goal: { draft: { id, scope } } });
  return h("article", { key: id },
    h("h2", null, now === "released" ? text.released : text.draftTitle), stays && h("p", null, said(stays)),
    terms([text.draftFrom, [who(agent), " · ", kindOf(kind)]], [text.draftIn, channel(log)], [text.draftTo, to.length ? list(to.map(who)) : text.everyone], [text.answers, answered(reply)]),
    exact(words),
    now !== "released" && [h("h3", null, text.whyHeld),
    h("ul", null, why.map((reason) => h("li", null, text.why[reason] ?? reason,
      reason === "wider_audience" && [" ", text.sources, " ", list(sources.map(theirs)), "."]))),
    h("div", { class: "row" }, button(text.letGo, go("once"), { class: "act" }),
      button(text.refuse, async () => (await ask("decline", { draft: id })).done && notice("", text.declined)), day && button(text.letDay, go("day")))]);
}
const alarm = ({ words, channel: log, owner }) =>
  h("article", { class: "alarm" }, h("h2", null, text.alert), h("p", null, said(words)), log && h("p", null, channel(log)),
    owner && h("p", null, text.noButton));

function decide() {
  const first = !state.agents.length ? ["agent", text.firstAgent, text.addAgent]
    : state.channels.every(isHome) && ["channel", text.firstChannel, text.addChannel];
  const released = state.drafts.filter((one) => !held().includes(one));
  return [state.alerts.map(alarm), held().map(draft), waiting().map(gesture),
    !pending() && h("p", null, text.nothing), released.map(draft),
    first && !state.gestures.length && [h("p", null, first[1]), button(first[2], () => open({ name: first[0] }), { class: "act" })]];
}

function channels() {
  if (ui.log && ui.met && state.channels.some(({ log }) => log === ui.log)) return conversation();
  const sorted = [...state.channels.filter((room) => !isHome(room)), ...state.channels.filter(isHome)];
  const entry = ({ log, stands }) => h("li", { key: log, class: "row" },
    button(channel(log), () => enter(log)), h("span", { class: "quiet" }, text.stands[stands]));
  return [ui.closed && h("p", { key: "closed", class: "wrong", role: "alert" }, text.elsewhere), under("channel"), state.channels.length ? h("ul", { class: "rows" }, sorted.map(entry)) : h("p", null, text.noChannel),
    state.agents.length ? button(text.addChannel, () => open({ name: "channel" }), { class: "act" }) : h("p", null, text.firstAgent), unsent(),
    sorted.some(isHome) && h("p", { class: "quiet" }, text.homeHelp), h("p", { class: "quiet" }, text.legend)];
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
  const kept = ui.typed[log] ?? {};
  const keep = (what) => (ui.typed[log] = { ...ui.typed[log], ...what });
  const earlier = async () => {
    const { done } = await ask("earlier", { log, before: messages[0].number });
    // More came meanwhile than one state holds: these ones no longer touch what shows.
    if (!done || ui.past?.log !== log || ui.past.messages[0].number !== messages[0].number) return;
    ui.past = { log, more: done.more, messages: [...done.messages, ...ui.past.messages] };
    draw();
  };
  const agentsHere = room.members.filter(({ agent }) => agent);
  const send = () => {
    const [to] = chosen("to", ["all", ...agentsHere.map(({ id }) => id)]);
    const words = at("message").value;
    // The browser asks for both. None is not everyone.
    if (!to || !words) return;
    const one = agentsHere.find(({ id }) => id === to);
    ui.leaving.push({ log, to: one ? [to] : [], name: one ? who(one) : text.everyone, words, key: crypto.randomUUID() });
    // The field is free at once for another message.
    ui.draft += 1;
    delete ui.typed[log];
    draw();
    at("message").focus();
    void leave();
  };
  const message = ({ number, time, by, session, kind, to, text: words, reply_to: reply }) => h("li", { key: number },
    h("p", { class: "quiet" }, who(by), session && [", ", text.session, " ", theirs(session)], to.length > 0 && [" → ", list(to.map(who))], " · ", kindOf(kind), ` · ${date(time)}`),
    reply && h("p", { class: "quiet" }, text.answers, " ", answered(reply)),
    exact(words));
  return [button(text.back, () => enter(null)), h("h2", null, channel(log)),
    terms([text.stands[room.stands], room.why ? said(room.why) : text.channelClass[room.class][0]], [text.members, list(room.members.map(who))], [text.enteredBy, who(room.by)]),
    more && button(text.earlier, earlier),
    messages.length ? h("ol", { class: "messages" }, messages.map(message)) : h("p", null, text.noMessage),
    // What the person was writing comes back with the one that it is for.
    room.stands === "over" ? kept.words && [h("p", null, text.unfinished), exact(kept.words)] : form(`write ${log} ${ui.draft}`, text.send, send,
      field("message", text.message, null, { tag: "textarea", rows: 3, required: !ui.leaving.length, value: kept.words, oninput: () => keep({ words: at("message").value }) }),
      choices("radio", "to", text.draftTo, [["all", [text.everyone]], ...agentsHere.map(({ id, name }) => [id, [name ?? id.slice(0, 8)]])],
        kept.to, () => keep({ to: chosen("to", ["all", ...agentsHere.map(({ id }) => id)])[0] }))),
    // Below the form: it moves nothing when it comes and goes.
    unsent(log),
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
    // Right after the status, which is always there: a file that changes does not move it.
    // One that shows as stopped, with a reason, may run still.
    (runs !== "stopped" || why) && button(text.stop, () => stop(id)),
    runs === "absent" && [h("p", null, text.absent), command("agora up")],
    runs === "stopped" && home && h("p", null, text.restart),
    settings.wrong && h("p", { class: "wrong" }, said(settings.wrong)),
    settings.changed && h("p", null, text.settingsChanged),
    h("div", { class: "row" },
      home && button(text.write, async () => (await enter(home)) && (location.hash = "channels")),
      home && !settings.wrong && (settings.changed || runs === "stopped") &&
        button(text.reviewSettings, () => review({ goal: { settings: { agent: id } } }), { class: "act" })),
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
const screen = () => {
  const name = location.hash.slice(1);
  return state.setup !== "ready" ? "setup" : Object.hasOwn(SCREENS, name) ? name : "decide";
};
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
  Object.assign(ui, { halts: new Map(), unsure: null, counts: false });
  stopped();
  notice();
  open(null);
}

/** The program gave its state. */
function tell(next) {
  const first = state === null;
  const before = state && pending();
  const heard = (state ?? next).alerts.map((one) => JSON.stringify(one));
  if (state && state.setup !== next.setup) notice();
  state = next;
  if (state.setup !== "link" && ui.address?.of === undefined) ui.address = null;
  // This page shows the channel that it opened, or the one that was open when it was loaded.
  const shown = state.open?.log ?? null;
  if (first) Object.assign(ui, { log: shown, met: true });
  if (shown === ui.log) ui.met = true;
  // The list of channels says that it closed. A notice would take the person away from what they read.
  if (ui.log !== null && ui.met && shown !== ui.log) Object.assign(ui, { log: null, closed: true });
  gather();
  draw();
  settled();
  const more = pending() > before;
  // One that takes the place of another changes neither the number nor the mark.
  const came = state.alerts.some((one) => !heard.includes(JSON.stringify(one)) && !(more && one.owner));
  if (more || came) at("note").textContent = [more && text.pending(pending()), came && text.alertCame].filter(Boolean).join(" ");
}

/** Draws the screen. One that cannot be drawn says so, and keeps nobody from stopping everything. */
function draw() {
  try {
    paint();
    if (ui.broken) notice();
    ui.broken = false;
  } catch (why) {
    ui.broken = true;
    fill(at("screen"), []);
    notice(text.trouble(why.message));
  }
}
function paint() {
  if (at("room").hidden) return;
  if (state === null) return void (at("title").textContent = text.waiting);
  at("stop").hidden = !state.agents.length;
  const now = screen();
  const count = now === "setup" ? 0 : pending();
  const [title, body] = PANELS[ui.panel?.name] ?? [now, now === "setup" ? setup : SCREENS[now]];
  at("title").textContent = text[title];
  document.title = `${count ? `(${count}) ` : ""}${text[title]} · Agora`;
  fill(at("tabs"), now === "setup" ? [] : Object.keys(SCREENS).map((name) =>
    h("li", { key: name }, h("a", { href: `#${name}`, "aria-current": name === now && "page", onclick: () => void (name === now && go()) }, text[name], name === "decide" && [count > 0 && ` (${count})`,
      state.alerts.some(({ owner }) => !owner) && [h("span", { class: "alerted", "aria-hidden": "true" }, " ●"), h("span", { class: "aside" }, text.alerted)]]))));
  const held = document.activeElement;
  fill(at("screen"), [h("div", { key: ui.panel?.name ?? now }, body(ui.panel))]);
  // What had the focus is gone: the title takes it, or a keyboard would start again from the top.
  if (held && !held.isConnected) at("title").focus();
}
