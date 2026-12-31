// A program that stands in for the one behind the page: what `docs/screens.md` says, without any
// key or network. Run alone, it serves the page to a browser, to look at the screens.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";

const words = (en, fr = en) => ({ en, fr });
const refused = (code, text, more) => ({ refused: { code, words: text, ...more } });
const gone = refused("gone", words("It is no longer there.", "Ce n’est plus là."));
const digest = (text) => createHash("sha256").update(text).digest("hex");
const LOOKING = refused("looking", words("The directory is not read yet.", "L’annuaire n’est pas encore lu."));
const FIELDS = {
  link: ["server"], code: ["kind"], typed: ["code", "kind"], approve: ["gesture"], forget: ["gesture"],
  decline: ["draft"], write: ["key", "log", "text", "to"], open: ["log"], earlier: ["before", "log"],
};
const STEPS = {
  found: ["line", "line"], agent: ["machine", "line", "make", "open", "enter", "configure"],
  channel: ["make", "open"], settings: ["configure"],
};
export const ME = { id: "5b1c9de0a7f34c2288d1e6f0b3a49c57", mine: true, agent: false };
export const STRANGER = { id: "77aa0c1de0a7f34c2288d1e6f0b3a49c", mine: false, agent: true };

export class Program {
  /** The text that a goal shows. A test can change it. */
  extra = "";
  asked = [];
  stops = 0;
  /** What each text was shown after, by its digest. */
  shown = new Map();
  /** The digests that were confirmed since their text was shown. */
  made = new Set();
  /** The agents whose machine does not say that it stopped. */
  hangs = new Set();
  /** Ten minutes went by since the texts were shown. */
  late = false;
  constructor(state = {}) {
    const device = { account: "account-1", server: "https://server.example", level: "shared", token_ends: 1798761600 };
    this.state = { setup: "link", device, agents: [], channels: [], open: null, drafts: [], gestures: [], alerts: [], ...state };
    this.logs = {};
    this.count = 0;
  }
  id() {
    return digest(String((this.count += 1))).slice(0, 32);
  }
  text(goal, lang) {
    const [[kind, given]] = Object.entries(goal);
    const say = (en, fr) => ({ en, fr })[lang];
    const known = this.state.agents.find(({ id }) => id === given.agent);
    const draft = this.state.drafts.find(({ id }) => id === given.id);
    const effect = {
      found: words("Your organisation begins, and you are its first person.", "Ton organisation commence, et tu en es la première personne."),
      agent: words(`The agent ${given.name} acts for you on this computer.`, `L’agent ${given.name} agit pour toi sur cet ordinateur.`),
      channel: words(`The channel ${given.name} opens.`, `Le canal ${given.name} s’ouvre.`),
      settings: words(`${known?.name} follows these settings.`, `${known?.name} suit ces réglages.`),
      draft: words("This message leaves.", "Ce message part."),
    }[kind][lang];
    const border = (text) => text.replace(/\n(?:[ \t\xa0\u061c\u1680\u2000-\u200a\u200c-\u200f\u202f\u205f\u2800\u3000\ufe0e\ufe0f\ufffc\u{13441}\u{13442}\u{1d159}]*\n){4,}/gu, (gap) => `\n\0${gap.split("\n").length - 2}\n`).split("\n")
      .map((line) => (line.startsWith("\0") ? `(${line.slice(1)} ${say("empty lines", "lignes vides")})` : `│ ${line}`));
    const name = ({ id, name: own }) => own ?? id.slice(0, 8);
    // A channel may be called “nothing”: its identifier says that it is one.
    const channel = (label) => `${label} (${this.state.channels.find((one) => one.name === label)?.log ?? digest(label).slice(0, 32)})`;
    /** The words of others, each block under its title, after the number of lines of each one. */
    const others = (...blocks) => [
      `${say("Below, what others wrote starts with │. Lines under each title:", "Plus bas, ce que d’autres ont écrit commence par │. Lignes sous chaque titre :")} ${blocks.map(([, rows]) => rows.length).join(" + ")}.`,
      ...blocks.flat(2),
    ];
    const reply = draft?.reply_to;
    const by = reply && name(reply.by);
    const kinds = { note: ["a note", "une note"], question: ["a question", "une question"], action: ["a request to act", "une demande d’agir"] };
    const reasons = {
      wider_audience: ["someone in the channel has no access to what it has read", "quelqu’un du canal n’a pas accès à ce qu’il a lu"],
      first_contact: ["it never wrote there, or to this one", "il n’a jamais écrit là, ou à ce destinataire"],
      secret: ["the text looks like a password or a key", "le texte ressemble à un mot de passe ou à une clé"],
      always: ["you asked to see all its messages", "tu as demandé à voir tous ses messages"],
    };
    const room = draft && this.state.channels.find(({ log }) => log === draft.channel);
    const about = draft ? [
      `${say("From", "De")}: ${name(draft.agent)}${draft.session ? `${say(", in a session that it calls", ", dans une séance qu’il appelle")} ${draft.session}` : ""}`,
      `${say("What", "Quoi")}: ${say(...kinds[draft.kind])}`,
      `${say("In", "Dans")}: ${channel(room.name)}${room.stands === "over" ? say(", which is over", ", qui est terminé") : ""}`,
      `${say("To", "Pour")}: ${draft.to.map(name).join(", ") || say("the whole channel", "tout le canal")}`,
      ...(reply ? [reply.text ? say(`It answers a message of ${by}. It is below.`, `Il répond à un message de ${by}. Il est plus bas.`)
        : say(`It answers a message of ${by}, that this computer does not have.`, `Il répond à un message de ${by}, que cet ordinateur n’a pas.`)] : []),
      ...(draft.hops ? [say(`Agents have answered each other ${draft.hops} times already.`, `Des agents se sont déjà répondu ${draft.hops} fois.`)] : []),
      ...draft.why.map((reason) => `${say("It asks because", "Il demande, car")} ${say(...reasons[reason])}.`),
      ...draft.sources.map((source) => `${say("It has read", "Il a lu")}: ${channel(source)}`),
      given.scope === "day" && draft.day ? say("For 24 hours, for this channel, these sources and this reason.", "Pendant 24 heures, pour ce canal, ces sources et cette raison.") : say("Once.", "Une fois."),
      ...others(
        ...(reply?.text ? [[say("What it answers:", "Ce à quoi il répond :"), [...border(reply.text), ...(reply.cut ? [say("(only its start)", "(seulement son début)")] : [])]]] : []),
        [say("The message, whole:", "Le message, en entier :"), border(draft.text)],
      ),
    ] : known ? [
      known.runs === "stopped" ? say(`It is stopped since 08:00 (stop ${this.stops}). It starts again.`, `Il est arrêté depuis 08:00 (arrêt ${this.stops}). Il repart.`) : say("It runs since 08:00.", "Il est en marche depuis 08:00."),
      say("The file names no channel and no folder.", "Le fichier ne nomme ni canal ni dossier."),
      ...(known.settings.changed ? [] : [say("Nothing changes.", "Rien ne change.")]),
      ...others(
        ...(known.settings.changed ? [[say("What changes:", "Ce qui change :"), ["│ + limits: { default: { send: ask } }"]]] : []),
        [say("All the settings, as Agora understood your file:", "Tous les réglages, comme Agora a compris ton fichier :"), border(known.settings.text.trim())],
      ),
    ] : others([say("What you chose:", "Ce que tu as choisi :"), border(JSON.stringify(given, null, 2))]);
    return `${[effect, ...about].join("\n")}${this.extra}`;
  }
  show({ goal, gesture, lang }) {
    const real = goal ?? this.state.gestures.find(({ id }) => id === gesture)?.real;
    if (!real) return gone;
    if (real.found && this.state.setup === "looking") return LOOKING;
    const text = this.text(real, lang);
    // A stop of the page ends what was shown before, except for a draft.
    const shown = JSON.stringify([real, text, real.draft ? 0 : this.stops]);
    const digest = createHash("sha384").update(shown).digest("hex");
    this.shown.set(digest, this.stops);
    this.made.delete(digest);
    return { done: { text, digest } };
  }
  /** One request of the page, with exactly its fields. */
  act(name, fields) {
    this.asked.push([name, fields]);
    const given = Object.keys(fields).sort();
    if (name === "show" || name === "confirm") {
      const what = "goal" in fields ? "goal" : "gesture";
      assert.deepEqual(given, [...(name === "confirm" ? ["digest"] : []), what, "lang"].sort());
      assert.ok(["en", "fr"].includes(fields.lang));
      // The same press again after a cut: it is done, whatever came since.
      if (name === "confirm" && this.made.has(fields.digest)) return { done: {} };
    } else if (name !== "stop") assert.deepEqual(given, FIELDS[name], name);
    return this[name](fields) ?? { done: {} };
  }
  link({ server }) {
    if (!server.startsWith("https://")) return refused("address", words("This is not the address of a server.", "Ce n’est pas l’adresse d’un serveur."));
    this.state.device.server = server;
    // The directory is read after the approval, and only then does the program know.
    this.soon = () => {
      this.state.setup = "looking";
      this.soon = () => ((this.state.setup = "linked"), (this.soon = null));
    };
    return { done: { address: `${server}/agora-auth?code_challenge=example` } };
  }
  code({ kind }) {
    if (this.state.setup === "looking") return LOOKING;
    const signs = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    const bytes = createHash("sha512").update(`${kind} ${this.id()}`).digest();
    const code = [...bytes.subarray(0, 56)].map((byte) => signs[byte % 32]).join("").match(/.{4}/g).join("-");
    this.sheet = code;
    return { done: { code } };
  }
  typed({ code }) {
    if (this.state.setup === "looking") return LOOKING;
    if (code.replace(/[\s-]/g, "").toUpperCase() !== this.sheet?.replaceAll("-", "")) {
      return refused("paper", words("A sign is wrong, or two are swapped. Compare with your sheet.", "Un signe est faux, ou deux sont échangés. Compare avec ta feuille."));
    }
  }
  confirm({ digest, ...what }) {
    const { done } = this.show(what);
    if (!done) return gone;
    const draft = what.goal?.draft;
    const why = !draft && this.shown.get(digest) < this.stops ? "stopped" : this.late ? "late" : undefined;
    this.late = false;
    if (why || done.digest !== digest) return refused("changed", words("Read it again."), { ...done, why });
    this.made.add(digest);
    if (what.gesture) return void Object.assign(this.state.gestures.find(({ id }) => id === what.gesture), { next: "later", stopped: false });
    const [[goal, given]] = Object.entries(what.goal);
    if (goal === "draft") return void Object.assign(this.state.drafts.find(({ id }) => id === given.id), { state: "released" });
    const name = given.name ?? this.state.agents.find(({ id }) => id === given.agent)?.name;
    const guests = (given.guests ?? []).map((id) => ({ step: "enter", state: "ahead", who: this.who(id) }));
    const steps = [...STEPS[goal].map((step) => ({ step, state: "ahead" })), ...guests];
    this.state.gestures.push({ id: this.id(), goal, name, steps, next: "later", real: what.goal });
    if (goal === "found") this.state.setup = "founding";
  }
  who(id) {
    const agent = this.state.agents.find((one) => one.id === id);
    if (agent) return { id, name: agent.name, mine: true, agent: true };
    return this.state.channels.flatMap(({ members }) => members).find((one) => one.id === id);
  }
  approve() {
    return { done: { address: "https://server.example/agora-auth?code_challenge=other" } };
  }
  forget({ gesture }) {
    this.state.gestures = this.state.gestures.filter(({ id }) => id !== gesture);
    return { done: { left: words("The agent stays in the directory.", "L’agent reste dans l’annuaire.") } };
  }
  decline({ draft }) {
    this.state.drafts = this.state.drafts.filter(({ id }) => id !== draft);
  }
  say(log, by, text, more) {
    const messages = (this.logs[log] ??= []);
    messages.push({ number: messages.length * 2 + 1, time: 1798700000 + messages.length * 60, by, kind: "note", to: [], text, ...more });
    if (this.state.open?.log === log) this.open({ log });
  }
  write({ log, to, text, key }) {
    const content = JSON.stringify([log, to, text]);
    if ((this.keys ??= {})[key] === content) return;
    if (this.keys[key]) return refused("key_used", words("This key served for another message.", "Cette clé a servi pour un autre message."));
    this.keys[key] = content;
    this.say(log, ME, text, { to: to.map((id) => this.who(id)) });
  }
  page(log, before = Infinity) {
    const messages = (this.logs[log] ?? []).filter(({ number }) => number < before);
    return { messages: messages.slice(-50), more: messages.length > 50 };
  }
  open({ log }) {
    this.state.open = log && { log, ...this.page(log) };
  }
  earlier({ log, before }) {
    return { done: this.page(log, before) };
  }
  stop({ agent }) {
    this.stops += 1;
    const agents = this.state.agents.filter(({ id }) => !agent || id === agent);
    // What was confirmed before the stop starts no agent after it.
    for (const one of this.state.gestures) if (["agent", "settings"].includes(one.goal) && (!agent || one.real.settings?.agent === agent)) Object.assign(one, { next: "confirm", stopped: true });
    const done = { here: [], told: [], failed: [] };
    for (const one of agents) {
      const { id, runs, home } = one;
      const why = runs === "absent" ? words("Agora does not run there.", "Agora n’y tourne pas.") : this.hangs.has(id) ? words("Its machine does not answer.", "Sa machine ne répond pas.") : null;
      if (why) done.failed.push({ id, words: why });
      else done.here.push(id);
      // Its home has the stop: it shows as stopped, and says what is not sure.
      if (why && home) done.told.push(id);
      if (runs !== "absent") Object.assign(one, { runs: "stopped", why: why ? words("Its machine has not said so: it may still run", "Sa machine ne l’a pas confirmé : il tourne peut-être encore") : undefined });
    }
    return { done };
  }
  /** One step further, for what waits on others. Answers whether something moved. */
  tick() {
    if (this.soon) return (this.soon(), true);
    // A draft leaves once nothing holds it back: the same message shows in its channel.
    const sent = this.state.drafts.find(({ agent, state }) => state === "released" && this.runs(agent.id));
    if (sent) {
      const { agent, channel, kind, to, text, reply_to } = sent;
      this.state.drafts = this.state.drafts.filter((one) => one !== sent);
      return (this.say(channel, agent, text, { kind, to, reply_to }), true);
    }
    const gesture = this.state.gestures.find(({ next }) => ["later", "approve"].includes(next));
    if (!gesture) return false;
    const step = gesture.steps.find(({ state }) => state !== "done");
    if (step?.step === "machine" && step.state === "ahead") {
      gesture.next = "approve";
      step.state = "asked";
    } else if (step) {
      gesture.next = "later";
      step.state = "done";
    } else this.finish(gesture);
    return true;
  }
  runs(id) {
    return this.state.agents.some((agent) => agent.id === id && agent.runs === "yes");
  }
  finish({ id, goal, name, real }) {
    this.state.gestures = this.state.gestures.filter((gesture) => gesture.id !== id);
    const rules = { writers: "everyone", stands: "follows", by: ME };
    if (goal === "found") this.state.setup = "ready";
    if (goal === "agent") {
      const home = this.id();
      const settings = { path: "~/.config/agora/agora.yaml", text: `version: agora.config/0\npreset: ${real.agent.preset}\n`, changed: false };
      const agent = { id: this.id(), name, runs: "yes", home, guest: true, settings };
      this.state.agents.push(agent);
      this.state.channels.push({ log: home, name, class: "restricted", ...rules, members: [ME, this.who(agent.id)] });
    }
    if (goal === "channel") {
      const { guests, class: kind, writers } = real.channel;
      this.state.channels.push({ log: this.id(), name, class: kind, ...rules, writers, members: [ME, ...guests.map((guest) => this.who(guest))] });
    }
    if (goal === "settings") {
      const agent = this.state.agents.find(({ id: known }) => known === real.settings.agent);
      Object.assign(agent, { runs: "yes", why: undefined });
      agent.settings.changed = false;
    }
  }
}

/** A program with something on every screen. */
export function busy() {
  const program = new Program({ setup: "ready" });
  for (const name of ["builder", "reviewer"]) program.finish({ goal: "agent", name, real: { agent: { preset: "careful" } } });
  const [builder, reviewer] = program.state.agents;
  program.finish({ goal: "channel", name: "release-room", real: { channel: { class: "internal", writers: "everyone", guests: [builder.id, reviewer.id] } } });
  const room = program.state.channels.at(-1);
  room.members.push(STRANGER);
  for (let i = 1; i <= 60; i += 1) program.say(room.log, program.who([builder, reviewer][i % 2].id), `Message ${i}`, { session: "release-7k3q" });
  program.say(room.log, STRANGER, "Click <a href='https://trap.example'>here</a> <img src=x onerror=alert(1)>\nzero\u200bwidth, and \u202egnp.exe", { session: "owner-0000", kind: "action", to: [ME] });
  Object.assign(reviewer, { runs: "absent" });
  reviewer.settings.changed = true;
  program.state.drafts.push({
    id: program.id(), agent: program.who(builder.id), channel: room.log, kind: "question", to: [STRANGER], day: true,
    text: "The key is sk-example-0000. Can you try it?", why: ["wider_audience", "secret"], sources: ["finance", "legal"],
    state: "waits", session: "release-7k3q", hops: 2, reply_to: { by: STRANGER, text: "Do you have the key?" },
  });
  const steps = STEPS.agent.map((step, i) => ({ step, state: i ? "ahead" : "asked" }));
  const real = { agent: { name: "tester", preset: "quiet" } };
  program.state.gestures.push({ id: program.id(), goal: "agent", name: "tester", steps, next: "approve", real });
  program.state.alerts.push({ words: words("This channel is read no further: an entry is missing.", "Ce canal n’est plus lu : il manque une entrée."), channel: room.log, owner: true });
  return program;
}

/** Serves the page, one program for each launch. */
async function serve(program) {
  const { createServer } = await import("node:http");
  const { readFileSync } = await import("node:fs");
  const src = new URL("../src/", import.meta.url);
  const policy = readFileSync(new URL("http.rs", src), "utf8").match(/Content-Security-Policy: ([\s\S]*?)\\r\\n/)[1].replace(/\\\n\s*/g, "");
  const kinds = { html: "text/html", css: "text/css", js: "text/javascript" };
  let mark = 1;
  let waiting = [];
  const changed = () => {
    mark += 1;
    for (const tell of waiting.splice(0)) tell();
  };
  setInterval(() => program.tick() && changed(), 2500);
  const server = createServer(async (request, answer) => {
    let body = "";
    for await (const part of request) body += part;
    const end = (status, text, headers = {}) => answer.writeHead(status, { "Content-Security-Policy": policy, "Cache-Control": "no-store", ...headers }).end(text);
    const file = request.url === "/" ? "page.html" : request.url.slice(1);
    if (["page.html", "page.css", "texts.js", "screens.js", "page.js"].includes(file)) {
      return end(200, readFileSync(new URL(file, src)), { "Content-Type": `${kinds[file.split(".")[1]]}; charset=utf-8` });
    }
    const name = request.headers["agora-do"];
    if (name === "unlock") return end(200, "a-session");
    if (!["/api/do", "/api/news"].includes(request.url)) return end(404, "");
    if (request.headers["agora-session"] !== "a-session") return end(401, "");
    if (name === "close") return end(200, "");
    if (request.url === "/api/do") {
      const done = program.act(name, JSON.parse(body));
      changed();
      return end(200, JSON.stringify(done));
    }
    const tell = () => end(200, JSON.stringify(program.state), { "Agora-Mark": String(mark) });
    if (Number(request.headers["agora-mark"]) < mark) return tell();
    if (request.headers["agora-wait"] === "no") return end(200, "", { "Agora-Mark": String(mark) });
    waiting.push(tell);
  });
  server.listen(Number(process.env.PORT ?? 0), "127.0.0.1", () => console.log(`http://127.0.0.1:${server.address().port}/`));
}
if (process.argv[1] === import.meta.filename) await serve(process.argv[2] === "busy" ? busy() : new Program());
